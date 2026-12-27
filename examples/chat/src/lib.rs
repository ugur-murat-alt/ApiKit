//! A chat server with a fan-out of its own.
//!
//! Rooms come and go while it runs, so a call names one: `garden/say`. No list
//! of operations can hold such names. A [`Relay`] takes them all, in the order
//! they were sent, and gives each member one queue. What a slow member misses is
//! decided here: of "is typing" only the newest counts, spoken words never get
//! lost, and whoever is too far behind has to come again. Each room numbers and
//! keeps its words in a [`Log`], from which those who come again get what they
//! missed, in the same messages.
#![forbid(unsafe_code)]
use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId,
        SubjectId,
    },
    axum::http::HeaderMap,
    core::{ClientAddress, OperationContext},
    live::{Live, LiveLimits, Log, ReadError, Restart, Share},
    operations::{
        Call, EncodedText, EndedBy, Operation, OperationSocket, Operations, Outgoing, Relay,
        RelayStart, RelayedCall, SignIn, SocketEnd,
    },
    prelude::*,
    realtime::{CloseReason, CloseRule, Compression, ConnectionError, ConnectionPolicy},
    secrets::{EnvironmentSecretProvider, SecretRef},
    AppError, ErrorFormat, OwnError, TrustedProxies,
};
use async_trait::async_trait;
use futures_util::task::AtomicWaker;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard, Weak,
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

/// The members and the environment variables with their keys.
pub const MEMBERS: [(&str, &str); 2] = [("ada", "CHAT_KEY_ADA"), ("bob", "CHAT_KEY_BOB")];

/// Spoken words that may wait for one member.
const MAX_BEHIND: usize = 200;
/// Documents of one member that are being stored at the same time.
pub const MAX_STORING: usize = 2;

/// Words a room keeps for those who come back, and the bytes of their messages.
pub const KEPT: (usize, usize) = (500, 256 * 1024);
/// Words that one answer catches up with.
const PAGE: (usize, usize) = (100, 64 * 1024);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

struct Room {
    said: Log<EncodedText>,
    /// The lengths of the documents kept here.
    documents: Vec<usize>,
    members: Vec<Weak<Seat>>,
}

/// All rooms. Whoever speaks holds the lock until the log and every queue have the
/// words, so all members see one order, and whoever catches up finds no gap.
#[derive(Clone)]
pub struct Rooms {
    open: Arc<Mutex<BTreeMap<String, Room>>>,
    live: Live,
}

impl Default for Rooms {
    fn default() -> Self {
        Self {
            open: Arc::default(),
            live: Live::new(LiveLimits {
                // They belong to one community: a busy room may push out old words
                // of one where nobody speaks.
                share: Share::OldestFirst,
                ..LiveLimits::default()
            }),
        }
    }
}

impl Rooms {
    fn tell(room: &mut Room, item: &Item) {
        room.members.retain(|member| {
            let member = member.upgrade();
            member.inspect(|seat| seat.push(item.clone())).is_some()
        });
    }

    fn names(&self) -> Vec<String> {
        lock(&self.open).keys().cloned().collect()
    }

    fn say(&self, name: &str, from: &str, text: String) -> ApiResult<Said> {
        let mut rooms = lock(&self.open);
        let room = rooms.get_mut(name).ok_or_else(unknown_room)?;
        let (number, message) = room.said.append(|batch| {
            let number = batch.next_seq();
            let message = json!({"room": name, "from": from, "said": text, "number": number});
            // Long words are compressed once for the whole room. Nothing in it is a
            // secret from whoever spoke.
            let message = EncodedText::from(message.to_string()).compressed();
            // With the compressed form, which is made when somebody needs it.
            batch.push(message.clone(), 2 * message.as_str().len());
            Ok::<_, ApiError>((number, message))
        })?;
        // Only now: the number is final, and nobody can come in between.
        Self::tell(room, &Item::Said(message));
        Ok(Said { number })
    }
}

#[derive(Clone)]
enum Item {
    Said(EncodedText),
    /// Who types where, and the message for it.
    Typing(Arc<str>, EncodedText),
}

enum Waiting {
    Item(Item),
    Answer(Outgoing),
}

/// The queue of one connection. The session keeps it until the very end.
#[derive(Default)]
struct Seat {
    queue: Mutex<VecDeque<Waiting>>,
    waker: AtomicWaker,
    rooms: Mutex<BTreeSet<String>>,
    /// Documents of this member that are not stored yet.
    storing: AtomicUsize,
}

impl Seat {
    fn push(&self, item: Item) {
        let mut queue = lock(&self.queue);
        if let Item::Typing(new, _) = &item {
            queue.retain(|old| !matches!(old, Waiting::Item(Item::Typing(old, _)) if old == new));
        }
        queue.push_back(Waiting::Item(item));
        drop(queue);
        self.waker.wake();
    }

    fn answer(&self, answer: Outgoing) {
        lock(&self.queue).push_back(Waiting::Answer(answer));
        self.waker.wake();
    }
}

/// One connection. Its seats in the rooms end with it.
struct Member {
    name: String,
    rooms: Rooms,
    seat: Arc<Seat>,
}

#[derive(Deserialize)]
struct Words {
    text: String,
}

#[derive(Serialize)]
struct Said {
    number: u64,
}

/// The last word a member has heard in a room.
#[derive(Deserialize)]
struct Heard {
    stream: String,
    number: u64,
}

/// The answer to somebody who joins. The words they missed have been sent before
/// it, as they were when they were spoken.
#[derive(Serialize)]
struct Joined {
    /// Together with the number of a word, where to continue the next time.
    stream: String,
    /// The last word sent, or spoken before this member came.
    number: u64,
    /// There is more. The member is not in the room yet and asks again from
    /// `number` on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    more: bool,
    /// Why nothing was sent although the member had been here before.
    #[serde(skip_serializing_if = "Option::is_none")]
    anew: Option<Restart>,
}

impl Member {
    fn open(rooms: &Rooms, start: &RelayStart<'_>) -> Self {
        let caller = start.connection().principal();
        Self {
            name: caller.map_or_else(String::new, |it| it.subject().as_str().to_owned()),
            rooms: rooms.clone(),
            seat: start.session::<Arc<Seat>>().cloned().unwrap_or_default(),
        }
    }

    /// Enter a room, after the words since `input` if there is one. The last page
    /// and the seat are taken under one lock, or words in between were lost.
    fn join(&self, name: &str, input: &str) -> ApiResult<Joined> {
        let heard: Option<Heard> =
            serde_json::from_str(input).map_err(|_| ApiError::invalid("heard what?"))?;
        let mut rooms = lock(&self.rooms.open);
        if !rooms.contains_key(name) {
            let said = self.rooms.live.log("rooms").keep(KEPT.0, KEPT.1).open()?;
            let room = Room {
                said,
                documents: Vec::new(),
                members: Vec::new(),
            };
            rooms.insert(name.to_owned(), room);
        }
        let room = rooms.get_mut(name).ok_or_else(ApiError::internal)?;
        let seat = Arc::downgrade(&self.seat);
        let is_here = room.members.iter().any(|known| known.ptr_eq(&seat));
        let position = room.said.state().position;
        let mut joined = Joined {
            stream: position.stream().to_owned(),
            number: position.seq(),
            more: false,
            anew: None,
        };
        // Whoever is in the room has the words already, or in the queue.
        if let Some(heard) = heard.filter(|_| !is_here) {
            let after = (&*heard.stream, heard.number);
            match room.said.read(after, PAGE.0, PAGE.1) {
                Ok(page) => {
                    joined.number = page.events.last().map_or(heard.number, |(seq, _)| *seq);
                    joined.more = page.more;
                    for (_, message) in page.events {
                        self.seat.push(Item::Said(message));
                    }
                }
                Err(ReadError::Restart(reason)) => joined.anew = Some(reason),
                // One word longer than a page: nobody waits for that again.
                Err(ReadError::TooLarge { .. }) => joined.anew = Some(Restart::TooOld),
            }
        }
        if !joined.more && !is_here {
            room.members.push(seat);
            lock(&self.seat.rooms).insert(name.to_owned());
        }
        Ok(joined)
    }

    /// The speaker hears the words like everybody else, and then the answer.
    fn say(&self, name: &str, input: &str) -> ApiResult<Said> {
        let words: Words =
            serde_json::from_str(input).map_err(|_| ApiError::invalid("say what?"))?;
        self.rooms.say(name, &self.name, words.text)
    }

    fn typing(&self, name: &str) -> ApiResult<()> {
        let mut rooms = lock(&self.rooms.open);
        let room = rooms.get_mut(name).ok_or_else(unknown_room)?;
        let message = json!({"room": name, "typing": self.name}).to_string();
        let who = format!("{name}/{}", self.name).into();
        Rooms::tell(room, &Item::Typing(who, message.into()));
        Ok(())
    }

    /// Close a room and count its words. That takes a while and is finished also
    /// when the member has left: the call moves into a job of the application,
    /// for which a shutdown waits.
    fn close(&self, name: &str, call: RelayedCall) {
        let (rooms, seat, name) = (self.rooms.clone(), self.seat.clone(), name.to_owned());
        let tasks = call.call().state().tasks().clone();
        let job = move |_stop| async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            // Its log ends with it and leaves its share to the others.
            let room = lock(&rooms.open).remove(&name).ok_or_else(unknown_room);
            seat.answer(call.answer(room.map(|room| room.said.state().position.seq())));
            Ok(())
        };
        // Refused only during a shutdown. The call is dropped with the job then,
        // which answers it with an error.
        let _ = tasks.spawn_admitted("chat.close", job);
    }
}

/// One of the documents that are being stored.
struct Storing(Arc<Seat>);

impl Storing {
    fn begin(seat: &Arc<Seat>) -> Self {
        seat.storing.fetch_add(1, Ordering::AcqRel);
        Self(seat.clone())
    }
}

impl Drop for Storing {
    fn drop(&mut self) {
        self.0.storing.fetch_sub(1, Ordering::AcqRel);
        self.0.waker.wake();
    }
}

impl Member {
    /// Keep a document for the room. The store is slow, so this ends later.
    fn store(&self, name: &str, call: RelayedCall, input: &str) {
        let words: Words = match serde_json::from_str(input) {
            Ok(words) => words,
            Err(_) => {
                let error = ApiError::invalid("store what?");
                return self.seat.answer(call.answer::<()>(Err(error)));
            }
        };
        let (rooms, name) = (self.rooms.clone(), name.to_owned());
        let storing = Storing::begin(&self.seat);
        let tasks = call.call().state().tasks().clone();
        let job = move |_stop| async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let number = match lock(&rooms.open).get_mut(&name) {
                Some(room) => {
                    room.documents.push(words.text.len());
                    Ok(room.documents.len())
                }
                None => Err(unknown_room()),
            };
            storing.0.answer(call.answer(number));
            Ok(())
        };
        let _ = tasks.spawn_admitted("chat.store", job);
    }
}

/// Tell the rooms of a member that this connection is over. Whoever closed the
/// page has left; whoever was cut off will probably be back in a moment.
fn gone(rooms: &Rooms, end: &SocketEnd<'_>) {
    let (Some(seat), Some(member)) = (end.session::<Arc<Seat>>(), end.connection().principal())
    else {
        return;
    };
    let member = member.subject().as_str();
    let back_soon = *end.by() == EndedBy::Lost;
    let mut rooms = lock(&rooms.open);
    for name in lock(&seat.rooms).iter() {
        if let Some(room) = rooms.get_mut(name) {
            let message = json!({"room": name, "gone": member, "back_soon": back_soon});
            Rooms::tell(room, &Item::Said(message.to_string().into()));
        }
    }
}

fn unknown_room() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "unknown_room", "no such room")
}

impl Relay for Member {
    fn call(&mut self, call: RelayedCall, input: &str) {
        let name = call.call().name().to_owned();
        let answer = match name.rsplit_once('/') {
            Some((room, "join")) => call.answer(self.join(room, input)),
            Some((room, "say")) => call.answer(self.say(room, input)),
            Some((room, "typing")) => call.answer(self.typing(room)),
            Some((room, "close")) => return self.close(room, call),
            Some((room, "store")) => return self.store(room, call, input),
            _ => call.answer::<()>(Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "unknown_action",
                "a call names a room and what to do there",
            ))),
        };
        self.seat.answer(answer);
    }

    /// Whoever sends documents faster than they are stored has to wait. Without
    /// this they would all be in this program's memory.
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        self.seat.waker.register(cx.waker());
        if self.seat.storing.load(Ordering::Acquire) < MAX_STORING {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }

    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Outgoing> {
        // Before looking, or a message in between would not wake anybody.
        self.seat.waker.register(cx.waker());
        let mut queue = lock(&self.seat.queue);
        if queue.len() > MAX_BEHIND {
            return Poll::Ready(Outgoing::close(
                CloseReason::new(4008, "too far behind").expect("an application's code"),
            ));
        }
        match queue.pop_front() {
            Some(Waiting::Item(Item::Said(text) | Item::Typing(_, text))) => {
                Poll::Ready(Outgoing::message(text))
            }
            Some(Waiting::Answer(answer)) => Poll::Ready(answer),
            None => Poll::Pending,
        }
    }
}

#[derive(Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Key {
    key: String,
}

fn keys() -> ApiKeyAuthenticator {
    let credential = |(name, variable): (&str, &str)| {
        let member = PrincipalContext::from_verified(
            PrincipalId::new(
                IssuerId::new("chat").expect("static issuer"),
                SubjectId::new(name).expect("static subject"),
            ),
            None,
            [],
            [],
            AuthenticationMethod::ApiKey,
            None,
        )
        .expect("static principal");
        let secret = SecretRef::parse(&format!("env:{variable}")).expect("static reference");
        ApiKeyCredential::new(secret, member)
    };
    ApiKeyAuthenticator::new(
        "x-api-key",
        Arc::new(EnvironmentSecretProvider),
        MEMBERS.map(credential).into(),
    )
    .expect("static key configuration")
}

/// Wrong keys one address may send in a minute.
pub const MAX_WRONG_KEYS: u32 = 5;
const MINUTE: Duration = Duration::from_secs(60);
/// Addresses remembered at the same time.
const MAX_ADDRESSES: usize = 10_000;

/// Checks keys, but not as many as somebody likes to try.
struct Door {
    keys: ApiKeyAuthenticator,
    /// Wrong keys by address, and when their minute began.
    wrong: Mutex<HashMap<ClientAddress, (u32, Instant)>>,
}

impl Door {
    /// Counts an attempt as wrong until it has proved to be right, so that many
    /// at once are no way around the limit. An error says how long to wait.
    fn attempt(&self, mut from: ClientAddress) -> Result<ClientAddress, Duration> {
        let mut wrong = lock(&self.wrong);
        if !wrong.contains_key(&from) && wrong.len() >= MAX_ADDRESSES {
            wrong.retain(|_, (_, since)| since.elapsed() < MINUTE);
            if wrong.len() >= MAX_ADDRESSES {
                // Too many to tell apart: the rest counts together.
                from = ClientAddress::Unknown;
            }
        }
        let (count, since) = wrong.entry(from).or_insert((0, Instant::now()));
        let left = MINUTE.saturating_sub(since.elapsed());
        if left.is_zero() {
            (*count, *since) = (0, Instant::now());
        } else if *count >= MAX_WRONG_KEYS {
            return Err(left);
        }
        *count += 1;
        Ok(from)
    }

    /// Only this attempt is forgiven: with a key of their own nobody can go on
    /// guessing those of others.
    fn was_right(&self, from: ClientAddress) {
        if let Some((count, _)) = lock(&self.wrong).get_mut(&from) {
            *count = count.saturating_sub(1);
        }
    }
}

#[async_trait]
impl Authenticator for Door {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        // Whoever comes through an unknown proxy counts as one.
        let client = context.client();
        let from = client.map_or(ClientAddress::Unknown, |it| it.address().network());
        let from = self
            .attempt(from)
            .map_err(AuthenticationError::too_many_attempts)?;
        let member = self.keys.authenticate(headers, context).await?;
        self.was_right(from);
        Ok(member)
    }

    fn security_scheme(&self) -> SecurityScheme {
        self.keys.security_scheme()
    }

    fn check(&self) -> Result<(), AppError> {
        self.keys.check()
    }
}

/// Programs such as a build server speak in a room with one request. They were
/// written for other chats and know one form of answer: `ok`, and `error` with a
/// short name when it is `false`.
async fn hook(
    rooms: Rooms,
    caller: AuthenticatedRequest,
    Path(room): Path<String>,
    Json(words): Json<Words>,
) -> Result<Json<Value>, OwnError<(StatusCode, Json<Value>)>> {
    let from = caller.principal.subject().as_str();
    match rooms.say(&room, from, words.text) {
        Ok(_) => Ok(Json(json!({"ok": true}))),
        Err(error) => {
            let answer = json!({"ok": false, "error": error.code(), "rooms": rooms.names()});
            Err(OwnError((error.status(), Json(answer))))
        }
    }
}

/// The same answer for what [`hook`] is not asked about, such as a wrong key.
fn refused() -> ErrorFormat {
    let schema = json!({
        "type": "object", "required": ["ok", "error"],
        "properties": {
            "ok": {"const": false}, "error": {"type": "string"},
            "rooms": {"type": "array", "items": {"type": "string"}}
        }
    });
    ErrorFormat::new("application/json", schema, |error, _| {
        json!({"ok": false, "error": error.code()}).to_string()
    })
}

/// An open connection of the member who asks.
#[derive(Serialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Device {
    id: String,
    address: String,
    /// What the program calls itself.
    program: Option<String>,
    /// The page or desktop application it was opened from.
    site: Option<String>,
    /// For how many seconds it has been connected.
    seconds: u64,
    /// The one that asks.
    this: bool,
}

fn devices(call: &Call) -> Vec<Device> {
    let member = call.principal().map(PrincipalContext::identity);
    let this = call.connection().map(|it| it.request_id());
    let open = call.state().connections().list();
    open.iter()
        .filter(|it| it.principal().map(PrincipalContext::identity) == member)
        .map(|it| Device {
            id: it.request_id().to_owned(),
            address: it
                .client()
                .map_or_else(String::new, |client| client.address().to_string()),
            program: it
                .client()
                .and_then(|client| client.user_agent())
                .map(str::to_owned),
            site: it.origin().map(str::to_owned),
            seconds: it.age().as_secs(),
            this: Some(it.request_id()) == this,
        })
        .collect()
}

#[derive(Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Which {
    id: String,
}

/// What a disconnected device is told.
const GONE: (&str, &str) = ("disconnected", "This device was disconnected.");

/// Disconnect one of the member's own devices. The one that asks gets its answer
/// first; any other is gone at once.
async fn disconnect(call: Call, which: Which) -> ApiResult<()> {
    if call
        .connection()
        .is_some_and(|it| it.request_id() == which.id)
    {
        call.end_connection(GONE.0, GONE.1);
        return Ok(());
    }
    let member = call.principal().map(|it| it.identity().clone());
    let connections = call.state().connections();
    let ended = connections.end_where(GONE.0, GONE.1, move |it| {
        it.request_id() == which.id
            && it.principal().map(PrincipalContext::identity) == member.as_ref()
    });
    if ended == 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "unknown_device",
            "no such device of yours",
        ));
    }
    Ok(())
}

/// `proxies` are those in front of this server, if any.
pub fn application(proxies: TrustedProxies) -> Api {
    let rooms = Rooms::default();
    let (known, hooked, left) = (rooms.clone(), rooms.clone(), rooms.clone());
    let policy = ConnectionPolicy {
        // The web page and the desktop application.
        allowed_origins: vec!["https://chat.example".into(), "app://chat".into()],
        // A conversation has no end of its own.
        max_lifetime: None,
        // Members on the train, at the edge of a network.
        min_bytes_per_second: 4 * 1024,
        heartbeat_timeout: Duration::from_secs(30),
        close_rule: Some(CloseRule::new(|error| match error {
            ConnectionError::Unauthorized | ConnectionError::SignInTimeout => {
                CloseReason::new(4001, "sign in again")
            }
            // The key may be right: the application should wait, not ask for it.
            ConnectionError::Refused { .. } => CloseReason::new(4029, "too many attempts"),
            ConnectionError::Revoked { .. } => CloseReason::new(4003, "disconnected"),
            // The standard code for it: come back in a moment.
            ConnectionError::Cancelled => CloseReason::new(1012, "restarting"),
            _ => None,
        })),
        ..ConnectionPolicy::default()
    };
    Api::new("Chat")
        .client_info(proxies)
        .authenticator(Door {
            keys: keys(),
            wrong: Mutex::default(),
        })
        .operations(
            Operations::new()
                .add(
                    Operation::new("session.open", Access::Authenticated).read_only(),
                    |call: Call, _: Key| async move {
                        let member = call.principal().ok_or_else(ApiError::internal)?;
                        Ok(member.subject().as_str().to_owned())
                    },
                )
                .add(
                    Operation::new("rooms.list", Access::Authenticated).read_only(),
                    move |_: Call, (): ()| std::future::ready(Ok(known.names())),
                )
                .add(
                    Operation::new("devices.list", Access::Authenticated).read_only(),
                    |call: Call, (): ()| std::future::ready(Ok(devices(&call))),
                )
                .add(
                    Operation::new("devices.disconnect", Access::Authenticated),
                    disconnect,
                ),
        )
        .route(
            Endpoint::new(
                HttpMethod::Post,
                "/hooks/{room}",
                Access::Authenticated,
                200,
            )
            .contract(Contract::default().errors(refused())),
            move |caller, room, words| hook(hooked.clone(), caller, room, words),
        )
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/chat", Access::Public, 101),
            OperationSocket::new(policy)
                // Programs send the key with the handshake, browsers right after.
                .sign_in(
                    SignIn::new("session.open", |input: Key| input.key)
                        .or_headers()
                        // The page takes every error for a wrong key and forgets
                        // it. A busy server only closes, and it tries again.
                        .silent_when(|error| error == ConnectionError::Capacity),
                )
                .session(|_| Arc::<Seat>::default(), |_, _, _| Ok(()))
                .on_end(move |end| gone(&left, end))
                // The page names its calls after the room, which may be long.
                .max_id_bytes(256)
                // On a slow line a short answer waits for no more than this.
                .max_in_flight(64 * 1024)
                .compression(Compression::default())
                .relay(
                    Operation::new("rooms", Access::Authenticated),
                    move |start| Member::open(&rooms, start),
                ),
        )
}
