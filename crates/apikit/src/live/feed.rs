//! One numbered sequence of events and the positions of its followers.
//!
//! Locks: `log` and `receivers` are never held together, and no application
//! code runs under either. A publication changes the log first and announces it
//! afterwards; a follower takes the announcement first and reads the log
//! afterwards. Whatever the order, one of the two sees the other.
use super::{
    lock,
    shelf::{Kind, Limits as Bounds, Member, Room, Shelf, Value},
    After, Counters, Ended, FeedBuilder, Hub, LiveError, Position, Restart, MAX_EVENTS,
};
#[cfg(feature = "websocket")]
use crate::realtime::{packed::Text, wire::Utf8Bytes};
use crate::{realtime::ConnectionContext, ApiError, ApiResult, PrincipalContext};
use apikit_core::metrics::{LiveEnd, LiveSample};
use axum::{body::Bytes, http::StatusCode};
use futures_util::task::AtomicWaker;
use serde::{de::DeserializeOwned, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    io::{self, Write},
    marker::PhantomData,
    ops::Range,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock, Weak,
    },
    task::Waker,
};

/// Room for everything written before the event's own JSON.
const HEAD_BYTES: usize = 160;
const TAIL: &[u8] = b"}\n\n";
/// Bookkeeping per kept event, estimated above what the maps and handles take.
const EVENT_OVERHEAD: usize = 256;
const MAX_KEY_BYTES: usize = 256;
const MAX_EVENT_BYTES: usize = 16 * 1024 * 1024;
const MAX_MERGED: usize = 256;

type Key<E> = Box<dyn Fn(&E) -> String + Send + Sync>;

pub(super) enum Shape<E> {
    Log,
    Latest(Key<E>),
}

type Join =
    Box<dyn Fn(&[Arc<Event>], usize) -> Result<(Vec<u8>, usize), PublishError> + Send + Sync>;

pub(super) struct Merge {
    behind: usize,
    join: Join,
}

impl Merge {
    pub(super) fn new<E: Serialize + DeserializeOwned>(
        behind: usize,
        join: impl Fn(&mut E, E) -> Option<E> + Send + Sync + 'static,
    ) -> Self {
        Self {
            behind,
            // Returns the joined JSON and how many events it stands for.
            join: Box::new(move |events, limit| {
                let read = |event: &Event| {
                    serde_json::from_slice::<E>(event.data())
                        .map_err(|_| PublishError::Serialization)
                };
                let mut joined = read(&events[0])?;
                let mut count = 1;
                for event in &events[1..] {
                    if join(&mut joined, read(event)?).is_some() {
                        break;
                    }
                    count += 1;
                }
                encode(&joined, limit, 0).map(|data| (data, count))
            }),
        }
    }
}

/// One encoded event. Every connection sends the same bytes:
///
/// ```text
/// id: STREAM:7
/// data: {"stream":"STREAM","seq":7,"data":...}
/// ```
///
/// Server-sent events use all of it, a WebSocket only the JSON object.
pub(crate) struct Event {
    pub(crate) after: Option<u64>,
    pub(crate) seq: u64,
    text: Bytes,
    #[cfg(feature = "websocket")]
    message: usize,
    data: Range<usize>,
    key: Option<Arc<str>>,
    #[cfg(feature = "websocket")]
    frame: OnceLock<Text>,
    /// The form of the first other message format that asked, and its owner.
    #[cfg(feature = "websocket")]
    custom: OnceLock<(usize, Text)>,
    /// Its texts may be compressed.
    #[cfg(feature = "websocket")]
    compressed: bool,
}

impl Event {
    /// `buffer` is what `encode` returned.
    fn new(
        mut buffer: Vec<u8>,
        stream: &str,
        after: Option<u64>,
        seq: u64,
        key: Option<Arc<str>>,
        #[cfg(feature = "websocket")] compressed: bool,
    ) -> Self {
        let mut head = [0_u8; HEAD_BYTES];
        let mut rest = &mut head[..];
        let id = writeln!(rest, "id: {stream}:{seq}").map(|()| HEAD_BYTES - rest.len());
        let object = match after {
            Some(after) => write!(
                rest,
                "data: {{\"stream\":\"{stream}\",\"after\":{after},\"seq\":{seq},\"data\":"
            ),
            None => write!(
                rest,
                "data: {{\"stream\":\"{stream}\",\"seq\":{seq},\"data\":"
            ),
        };
        let (Ok(id), Ok(())) = (id, object) else {
            unreachable!("the longest head fits");
        };
        #[cfg(not(feature = "websocket"))]
        let _ = id;
        let written = HEAD_BYTES - rest.len();
        let start = HEAD_BYTES - written;
        buffer[start..HEAD_BYTES].copy_from_slice(&head[..written]);
        let end = buffer.len() - TAIL.len();
        Self {
            after,
            seq,
            text: Bytes::from(buffer).slice(start..),
            #[cfg(feature = "websocket")]
            message: id + "data: ".len(),
            data: written..end - start,
            key,
            #[cfg(feature = "websocket")]
            frame: OnceLock::new(),
            #[cfg(feature = "websocket")]
            custom: OnceLock::new(),
            #[cfg(feature = "websocket")]
            compressed,
        }
    }

    /// The event as its application wrote it.
    pub(crate) fn data(&self) -> &[u8] {
        &self.text[self.data.clone()]
    }

    /// The complete server-sent event.
    pub(crate) fn sse(&self) -> Bytes {
        self.text.clone()
    }

    /// The JSON object, sharing the one buffer.
    #[cfg(feature = "websocket")]
    pub(crate) fn frame(&self) -> Text {
        self.frame
            .get_or_init(|| {
                let object = self.text.slice(self.message..self.text.len() - 2);
                let object: Utf8Bytes = object.try_into().expect("JSON is UTF-8");
                let text = Text::from(object);
                if self.after.is_some() {
                    // Written for one follower.
                    text.own(self.compressed)
                } else {
                    text.shared(self.compressed)
                }
            })
            .clone()
    }

    fn size(&self) -> usize {
        HEAD_BYTES
            + self.data.len()
            + TAIL.len()
            + EVENT_OVERHEAD
            + self.key.as_ref().map_or(0, |key| key.len())
    }
}

/// Unused room an event may keep; part of [`EVENT_OVERHEAD`].
const SLACK: usize = 32;

/// Encode into a buffer with room for the head, about as long as needed.
/// `expected` is the length of an earlier one: events of a feed resemble each
/// other, and growing in steps costs more than the encoding.
fn encode<E: Serialize>(event: &E, limit: usize, expected: usize) -> Result<Vec<u8>, PublishError> {
    struct Bounded {
        bytes: Vec<u8>,
        limit: usize,
        exceeded: bool,
    }
    impl Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.write_all(bytes).map(|()| bytes.len())
        }
        // JSON arrives in pieces of a few bytes; the provided loop is slower.
        #[inline]
        fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
            if bytes.len() > self.limit - self.bytes.len() {
                self.exceeded = true;
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            self.bytes.extend_from_slice(bytes);
            Ok(())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Bounded {
        bytes: Vec::with_capacity(expected.max(HEAD_BYTES + 64) + SLACK),
        limit: HEAD_BYTES + limit,
        exceeded: false,
    };
    writer.bytes.resize(HEAD_BYTES, 0);
    if serde_json::to_writer(&mut writer, event).is_err() {
        return Err(if writer.exceeded {
            PublishError::TooLarge
        } else {
            PublishError::Serialization
        });
    }
    let mut bytes = writer.bytes;
    // Embedded raw JSON may be spread over lines, which would end a server-sent
    // event early. Between tokens a line break and a space mean the same, and
    // inside a string JSON has no raw line break. Every byte is stored again, so
    // that the compiler can handle many at once.
    for byte in &mut bytes[HEAD_BYTES..] {
        let line_break = (*byte == b'\n') | (*byte == b'\r');
        *byte = if line_break { b' ' } else { *byte };
    }
    bytes.extend_from_slice(TAIL);
    if bytes.capacity() - bytes.len() > SLACK {
        bytes.shrink_to_fit();
    }
    Ok(bytes)
}

/// Why an event was not published. When it could not be encoded it still takes
/// its number: followers are ended and told that an event was lost, instead of
/// silently missing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PublishError {
    #[error("the event exceeds the feed's largest event or key")]
    TooLarge,
    #[error("the event could not be serialized")]
    Serialization,
    #[error("the feed is closed")]
    Closed,
}

struct Limits {
    event_bytes: usize,
    #[cfg_attr(not(feature = "websocket"), allow(dead_code))]
    closes: bool,
    #[cfg(feature = "websocket")]
    compressed: bool,
    reserved: Room,
}

struct Log {
    shelf: Shelf<Arc<Event>>,
    /// The newest event that could not be encoded.
    failed: u64,
    newest: HashMap<Arc<str>, u64>,
    closed: Option<Ended>,
}

/// `event` is not kept any more.
fn forget(newest: &mut HashMap<Arc<str>, u64>, event: &Event) {
    if let Some(key) = &event.key {
        if newest.get(key) == Some(&event.seq) {
            newest.remove(key);
        }
    }
}

pub(super) struct Core {
    id: u64,
    name: &'static str,
    stream: Arc<str>,
    hub: Arc<Hub>,
    counters: Arc<Counters>,
    limits: Limits,
    merge: Option<Merge>,
    log: Mutex<Log>,
    /// The length of the last buffer.
    expected: AtomicUsize,
    receivers: Mutex<Vec<Arc<Receiver>>>,
}

impl Drop for Core {
    fn drop(&mut self) {
        drop(lock(&self.log).shelf.retire(&self.hub.budget));
        self.hub.leave(self.name, self.id, self.limits.reserved);
    }
}

impl Member for Core {
    fn give_up(&self, kind: Kind, age: u64) -> Value {
        let Log { shelf, newest, .. } = &mut *lock(&self.log);
        let event = shelf.give_up(&self.hub.budget, kind, age)?;
        forget(newest, &event);
        // Nothing of the application is in it.
        None
    }

    fn sample(&self, sample: &mut LiveSample) {
        let slowest = {
            let receivers = lock(&self.receivers);
            sample.receivers += receivers.len() as u64;
            receivers
                .iter()
                .map(|receiver| receiver.cursor.load(Ordering::Relaxed))
                .min()
        };
        let shelf = &lock(&self.log).shelf;
        let used = shelf.used();
        sample.kept_events += used.events as u64;
        sample.kept_bytes += used.bytes as u64;
        if let Some(cursor) = slowest {
            let (events, bytes) = shelf
                .after(cursor)
                .fold((0, 0), |(events, bytes), (_, event, _)| {
                    (events + 1, bytes + event.data.len() as u64)
                });
            sample.pending_events = sample.pending_events.max(events);
            sample.pending_bytes = sample.pending_bytes.max(bytes);
        }
    }
}

impl Core {
    fn event(&self, buffer: Vec<u8>, after: Option<u64>, seq: u64, key: Option<Arc<str>>) -> Event {
        Event::new(
            buffer,
            &self.stream,
            after,
            seq,
            key,
            #[cfg(feature = "websocket")]
            self.limits.compressed,
        )
    }

    // The caller holds the log, and trims the budget afterwards.
    fn push(self: &Arc<Self>, log: &mut Log, event: Event) {
        let Log { shelf, newest, .. } = log;
        if let Some(key) = &event.key {
            if let Some(old) = newest.insert(key.clone(), event.seq) {
                shelf.remove(old);
            }
        }
        let size = event.size();
        shelf.push(
            &self.hub.budget,
            Arc::new(event),
            size,
            |old| forget(newest, &old),
            || Self::weak(self),
        );
    }

    fn weak(this: &Arc<Self>) -> Weak<dyn Member> {
        Arc::<Self>::downgrade(this) as Weak<dyn Member>
    }

    fn announce(&self) {
        for receiver in lock(&self.receivers).iter() {
            receiver.announce();
        }
    }

    fn close(&self, ended: Ended) {
        lock(&self.log).closed.get_or_insert(ended);
        self.announce();
    }

    fn position(&self) -> Position {
        Position {
            stream: self.stream.clone(),
            seq: lock(&self.log).shelf.head(),
        }
    }
}

/// The publishing side of one stream. Clones publish to the same stream.
///
/// The application keeps it beside the state it describes. Change the state,
/// then publish. When both happen under one lock and a snapshot reads the state
/// and [`Feed::position`] under the same lock, a follower sees every change
/// exactly once.
pub struct Feed<E> {
    core: Arc<Core>,
    shape: Arc<Shape<E>>,
    open: Arc<Open>,
}

struct Open(Arc<Core>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.close(Ended::CLOSED);
    }
}

impl<E> Clone for Feed<E> {
    fn clone(&self) -> Self {
        Self {
            core: self.core.clone(),
            shape: self.shape.clone(),
            open: self.open.clone(),
        }
    }
}

impl<E> fmt::Debug for Feed<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Feed")
            .field("name", &self.core.name)
            .field("position", &self.core.position())
            .finish_non_exhaustive()
    }
}

impl<E: Serialize> Feed<E> {
    pub(super) fn open(builder: FeedBuilder<E>) -> Result<Self, LiveError> {
        let FeedBuilder {
            hub,
            name,
            events,
            bytes,
            event_bytes,
            closes,
            #[cfg(feature = "websocket")]
            compressed,
            shape,
            merge,
            event: PhantomData,
        } = builder;
        if !(1..=MAX_EVENTS).contains(&events) || !(1..=MAX_EVENT_BYTES).contains(&event_bytes) {
            return Err(LiveError::Invalid(
                "a feed keeps 1..=1000000 events of at most 16 MiB each",
            ));
        }
        let largest = HEAD_BYTES + event_bytes + TAIL.len() + EVENT_OVERHEAD + MAX_KEY_BYTES;
        let reserved = Room {
            bytes: largest,
            events: 1,
        };
        let core = hub.enter(name, reserved, |id, stream, counters| {
            Arc::new(Core {
                id,
                name,
                stream,
                hub: hub.clone(),
                counters,
                limits: Limits {
                    event_bytes,
                    closes,
                    #[cfg(feature = "websocket")]
                    compressed,
                    reserved,
                },
                merge,
                expected: AtomicUsize::new(0),
                log: Mutex::new(Log {
                    shelf: Shelf::new(Bounds {
                        most: Room {
                            // The newest event always fits.
                            bytes: bytes.max(largest),
                            events,
                        },
                        reserved,
                        keeps_newest: true,
                    }),
                    failed: 0,
                    newest: HashMap::new(),
                    closed: None,
                }),
                receivers: Mutex::default(),
            })
        })?;
        hub.budget.trim();
        Ok(Self {
            open: Arc::new(Open(core.clone())),
            shape: Arc::new(shape),
            core,
        })
    }

    /// Encode `event` once and make it available to every follower.
    ///
    /// It waits for nobody and may be called under the application's own lock.
    /// Under [`Share::OldestFirst`](super::Share::OldestFirst) it can drop values of a
    /// [`Log`](super::Log), whose `Drop` must not take that lock then.
    /// After an error followers are told to start over; the application should
    /// record it, because the event itself is not delivered.
    pub fn publish(&self, event: &E) -> Result<Position, PublishError> {
        let core = &self.core;
        let encoded = catch_unwind(AssertUnwindSafe(|| {
            let key = match &*self.shape {
                Shape::Log => None,
                Shape::Latest(key) => {
                    let key = key(event);
                    if key.len() > MAX_KEY_BYTES {
                        return Err(PublishError::TooLarge);
                    }
                    Some(Arc::<str>::from(key))
                }
            };
            let expected = core.expected.load(Ordering::Relaxed);
            let buffer = encode(event, core.limits.event_bytes, expected)?;
            if buffer.len() != expected {
                core.expected.store(buffer.len(), Ordering::Relaxed);
            }
            Ok((buffer, key))
        }))
        .unwrap_or(Err(PublishError::Serialization));
        let result = {
            let mut log = lock(&core.log);
            if log.closed.is_some() {
                return Err(PublishError::Closed);
            }
            let seq = log.shelf.head() + 1;
            match encoded {
                Ok((buffer, key)) => {
                    core.push(&mut log, core.event(buffer, None, seq, key));
                    Ok(Position {
                        stream: core.stream.clone(),
                        seq,
                    })
                }
                Err(error) => {
                    // Nobody can continue across the missing event.
                    log.failed = seq;
                    log.newest.clear();
                    log.shelf.pass(&core.hub.budget, 1, drop);
                    Err(error)
                }
            }
        };
        core.counters.published.fetch_add(1, Ordering::Relaxed);
        core.announce();
        // Last, because it can drop values of the application, which may panic.
        core.hub.budget.trim();
        result
    }
}

impl<E> Feed<E> {
    /// The newest event so far. Read it together with the state a snapshot
    /// shows, under the lock that also covers changing and publishing.
    pub fn position(&self) -> Position {
        self.core.position()
    }

    pub fn followers(&self) -> usize {
        lock(&self.core.receivers).len()
    }

    /// End the subscriptions `revoked` selects, for example after a permission
    /// was taken away. Nothing further is sent to them, whatever is waiting.
    ///
    /// Change the permission first, then call this. A subscription that is just
    /// being made is included when its function checks the permission after
    /// [`Call::follow`](crate::operations::Call::follow).
    pub fn end_where(
        &self,
        code: &'static str,
        detail: &'static str,
        revoked: impl Fn(&Follower) -> bool,
    ) -> usize {
        let receivers = lock(&self.core.receivers).clone();
        let mut count = 0;
        for receiver in receivers {
            if revoked(&receiver.follower) && receiver.end(Ended::application(code, detail)) {
                count += 1;
            }
        }
        count
    }

    /// Publish nothing further. Followers receive what is kept, then this
    /// reason; a later attempt to follow is refused with it.
    pub fn close(&self, code: &'static str, detail: &'static str) {
        self.core.close(Ended::application(code, detail));
    }

    pub(crate) fn subscribe(
        &self,
        seats: &Arc<Seats>,
        follower: Follower,
        after: Option<&str>,
    ) -> ApiResult<(Subscription, Start)> {
        let core = &self.core;
        let largest = core.limits.event_bytes + HEAD_BYTES;
        if largest > seats.max_event_bytes {
            // Found by the first follower, not by the first large event.
            let error = format!(
                "feed {} may send {largest} bytes, but its connection takes {}: lower FeedBuilder::max_event_bytes or raise ConnectionPolicy::max_message_bytes",
                core.name, seats.max_event_bytes
            );
            tracing::error!(%error, "live_feed_does_not_fit");
            return Err(ApiError::unexpected(error));
        }
        let seat = seats.take(&core.stream)?;
        let receiver = Arc::new(Receiver {
            wake: seats.wake.clone(),
            announced: AtomicBool::new(true),
            cursor: AtomicU64::new(0),
            ended: OnceLock::new(),
            index: AtomicUsize::new(0),
            follower,
        });
        // From here on publications and revocations reach it.
        let mut receivers = lock(&core.receivers);
        receiver.index.store(receivers.len(), Ordering::Relaxed);
        receivers.push(receiver.clone());
        drop(receivers);
        let subscription = Subscription {
            core: core.clone(),
            receiver,
            more: true,
            delivered: false,
            settled: false,
            _seat: seat,
        };
        let log = lock(&core.log);
        if let Some(ended) = &log.closed {
            let error = ApiError::new(
                StatusCode::GONE,
                ended.code().to_owned(),
                ended.detail().to_owned(),
            );
            drop(log);
            return Err(error);
        }
        let start = match after {
            None => Start::Now,
            Some(after) => {
                let after = After::from(after);
                match after.check(&core.stream, log.shelf.head(), log.shelf.dropped()) {
                    Ok(()) => Start::Resume(after.seq),
                    Err(reason) => Start::Anew(reason),
                }
            }
        };
        let cursor = match start {
            Start::Resume(seq) => seq,
            _ => log.shelf.head(),
        };
        subscription
            .receiver
            .cursor
            .store(cursor, Ordering::Relaxed);
        drop(log);
        Ok((subscription, start))
    }
}

/// How a follower begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    Now,
    Resume(u64),
    /// It asked for a position that cannot be resumed.
    Anew(Restart),
}

/// Who follows, as [`Feed::end_where`] sees it.
pub struct Follower {
    pub(crate) principal: Option<PrincipalContext>,
    pub(crate) connection: Option<ConnectionContext>,
}

impl Follower {
    /// The verified identity the subscription was made with.
    pub fn principal(&self) -> Option<&PrincipalContext> {
        self.principal.as_ref()
    }
    /// `None` for a follower inside the process.
    pub fn connection(&self) -> Option<&ConnectionContext> {
        self.connection.as_ref()
    }
}

/// Wakes the task that serves one connection, whichever feed has news.
#[derive(Default)]
pub(crate) struct Wake(AtomicWaker);

impl Wake {
    /// Before looking for events, or a publication in between is missed.
    pub(crate) fn register(&self, waker: &Waker) {
        self.0.register(waker);
    }

    pub(crate) fn wake(&self) {
        self.0.wake();
    }
}

/// What one connection may follow.
pub(crate) struct Seats {
    pub(crate) wake: Arc<Wake>,
    taken: Mutex<HashSet<Arc<str>>>,
    max: usize,
    max_event_bytes: usize,
}

impl Seats {
    pub(crate) fn new(max: usize, max_event_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            wake: Arc::default(),
            taken: Mutex::default(),
            max,
            max_event_bytes,
        })
    }

    // Events name only their stream, so a connection follows it once. The seat
    // is taken before the function goes on: of two calls at once one is refused.
    fn take(self: &Arc<Self>, stream: &Arc<str>) -> ApiResult<Seat> {
        let mut taken = lock(&self.taken);
        if taken.contains(stream) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "already_following",
                "This connection already follows the stream.",
            ));
        }
        if taken.len() >= self.max {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "too_many_subscriptions",
                "This connection follows too many streams.",
            ));
        }
        taken.insert(stream.clone());
        Ok(Seat {
            seats: self.clone(),
            stream: stream.clone(),
        })
    }
}

struct Seat {
    seats: Arc<Seats>,
    stream: Arc<str>,
}

impl Drop for Seat {
    fn drop(&mut self) {
        lock(&self.seats.taken).remove(&self.stream);
    }
}

struct Receiver {
    wake: Arc<Wake>,
    /// Set by a publication, taken by the follower. Only the log says what is
    /// new; this saves waking a task that is going to look anyway.
    announced: AtomicBool,
    /// The last event sent.
    cursor: AtomicU64,
    ended: OnceLock<Ended>,
    /// Its place in the feed's list, changed under the list's lock.
    index: AtomicUsize,
    follower: Follower,
}

impl Receiver {
    fn announce(&self) {
        if !self.announced.swap(true, Ordering::AcqRel) {
            self.wake.wake();
        }
    }

    fn end(&self, ended: Ended) -> bool {
        let first = self.ended.set(ended).is_ok();
        self.announce();
        first
    }
}

pub(crate) enum Next {
    Event(Arc<Event>),
    Ended(Ended),
    /// The registered [`Wake`] says when to look again.
    Idle,
}

/// One follower, owned by whatever serves its connection. Dropping it ends it.
pub(crate) struct Subscription {
    core: Arc<Core>,
    receiver: Arc<Receiver>,
    /// The log may hold more than was read since the last announcement.
    more: bool,
    delivered: bool,
    settled: bool,
    _seat: Seat,
}

impl Subscription {
    pub(crate) fn stream(&self) -> &str {
        &self.core.stream
    }

    pub(crate) fn cursor(&self) -> u64 {
        self.receiver.cursor.load(Ordering::Relaxed)
    }

    /// The newest event of the feed.
    pub(crate) fn position(&self) -> Position {
        self.core.position()
    }

    /// Whether the connection has to close when this follower falls behind.
    #[cfg(feature = "websocket")]
    pub(crate) fn closes(&self) -> bool {
        self.core.limits.closes
    }

    /// Start after `position` instead. `Ok(false)` when events after it are
    /// gone already.
    pub(crate) fn start_after(&self, position: &Position) -> ApiResult<bool> {
        let log = lock(&self.core.log);
        if position.stream != self.core.stream || position.seq > log.shelf.head() {
            return Err(ApiError::unexpected(
                "the snapshot names a position of another stream",
            ));
        }
        self.receiver.cursor.store(position.seq, Ordering::Relaxed);
        Ok(position.seq >= log.shelf.dropped())
    }

    /// Whether [`Self::next`] is worth calling.
    #[cfg(feature = "websocket")]
    pub(crate) fn has_news(&self) -> bool {
        self.more || self.receiver.announced.load(Ordering::Acquire)
    }

    pub(crate) fn next(&mut self) -> Next {
        if let Some(ended) = self.receiver.ended.get() {
            let ended = ended.clone();
            return self.finish(ended);
        }
        // Take the announcement before reading: a later one is seen next time.
        if !self.receiver.announced.swap(false, Ordering::AcqRel) && !self.more {
            return Next::Idle;
        }
        self.more = false;
        let core = &self.core;
        let cursor = self.cursor();
        let waiting: Vec<Arc<Event>>;
        let event = {
            let log = lock(&core.log);
            if cursor < log.failed {
                drop(log);
                return self.finish(Ended::LOST);
            }
            if cursor < log.shelf.dropped() {
                drop(log);
                // Nothing was sent yet: waiting for the snapshot took too long.
                return self.finish(if self.delivered {
                    Ended::BEHIND
                } else {
                    Ended::OUTRUN
                });
            }
            let merges = core
                .merge
                .as_ref()
                .is_some_and(|merge| log.shelf.head() - cursor > merge.behind.max(1) as u64);
            let mut unread = log.shelf.after(cursor).map(|(_, event, _)| event);
            if merges {
                let mut bytes = 0;
                waiting = unread
                    .take(MAX_MERGED)
                    .take_while(|event| {
                        bytes += event.data.len();
                        bytes <= core.limits.event_bytes
                    })
                    .cloned()
                    .collect();
                None
            } else {
                waiting = Vec::new();
                match unread.next() {
                    Some(event) => Some(event.clone()),
                    None => {
                        let closed = log.closed.clone();
                        drop(unread);
                        drop(log);
                        return match closed {
                            Some(ended) => self.finish(ended),
                            None => Next::Idle,
                        };
                    }
                }
            }
        };
        let event = match event {
            // Everything in between was replaced by later events of its key.
            Some(event) if event.seq > cursor + 1 => {
                let mut buffer = vec![0; HEAD_BYTES];
                buffer.extend_from_slice(event.data());
                buffer.extend_from_slice(TAIL);
                Arc::new(core.event(buffer, Some(cursor), event.seq, None))
            }
            Some(event) => event,
            None if waiting.len() == 1 => waiting[0].clone(),
            None => {
                let merge = core.merge.as_ref().expect("a merging feed");
                let joined = catch_unwind(AssertUnwindSafe(|| {
                    (merge.join)(&waiting, core.limits.event_bytes)
                }));
                let Ok(Ok((buffer, count))) = joined else {
                    tracing::error!(feed = core.name, "live_merge_failed");
                    return self.finish(Ended::LOST);
                };
                if count == 1 {
                    waiting[0].clone()
                } else {
                    let seq = waiting[count - 1].seq;
                    Arc::new(core.event(buffer, Some(cursor), seq, None))
                }
            }
        };
        self.receiver.cursor.store(event.seq, Ordering::Relaxed);
        self.more = true;
        self.delivered = true;
        core.counters.delivered.fetch_add(1, Ordering::Relaxed);
        if event.after.is_some() {
            core.counters
                .skipped
                .fetch_add(event.seq - cursor - 1, Ordering::Relaxed);
        }
        Next::Event(event)
    }

    /// End it from the follower's side or for the whole server.
    pub(crate) fn finish(&mut self, ended: Ended) -> Next {
        self.settle(ended.cause);
        Next::Ended(ended)
    }

    fn settle(&mut self, cause: LiveEnd) {
        if !std::mem::replace(&mut self.settled, true) {
            self.core.counters.ended[cause as usize].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The event in another message format, encoded by the first follower that
    /// needs it. `owner` tells formats apart.
    #[cfg(feature = "websocket")]
    pub(crate) fn custom<X>(
        &self,
        event: &Arc<Event>,
        owner: usize,
        write: impl Fn() -> Result<Utf8Bytes, X>,
    ) -> Result<Text, X> {
        let kept = |(known, text): &(usize, Text)| (*known == owner).then(|| text.clone());
        if let Some(text) = event.custom.get().and_then(kept) {
            return Ok(text);
        }
        let text = Text::from(write()?);
        if event.after.is_none() && event.custom.get().is_none() {
            let text = text.clone().shared(event.compressed);
            let bytes = text.plain.len();
            if event.custom.set((owner, text)).is_ok() {
                self.count(event, bytes);
            }
            // Or somebody else was quicker.
            if let Some(text) = event.custom.get().and_then(kept) {
                return Ok(text);
            }
        }
        // Nobody else gets this one, so the event does not keep it.
        Ok(text.own(event.compressed))
    }

    /// `event` keeps so many bytes more.
    #[cfg(feature = "websocket")]
    fn count(&self, event: &Arc<Event>, bytes: usize) {
        let core = &self.core;
        lock(&core.log).shelf.grow(
            &core.hub.budget,
            event.seq,
            bytes,
            |kept| Arc::ptr_eq(kept, event),
            || Core::weak(core),
        );
        core.hub.budget.trim();
    }

    /// The same for the compressed form of `text`, one of its texts, before a
    /// connection makes it. It is taken to be as long as the text; it is not
    /// kept when it would be longer.
    #[cfg(feature = "websocket")]
    pub(crate) fn count_packed(&self, event: &Arc<Event>, text: &Text, min: Option<usize>) {
        if let Some(bytes) = text.first_packing(min) {
            self.count(event, bytes);
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.settle(LiveEnd::Disconnected);
        let mut receivers = lock(&self.core.receivers);
        let index = self.receiver.index.load(Ordering::Relaxed);
        receivers.swap_remove(index);
        if let Some(moved) = receivers.get(index) {
            moved.index.store(index, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{Live, LiveLimits},
        *,
    };
    use serde_json::{json, Value};

    fn live(max_bytes: usize) -> Live {
        Live::new(LiveLimits {
            max_bytes,
            max_feeds: 4,
            ..LiveLimits::default()
        })
    }

    fn follow<E>(feed: &Feed<E>, after: Option<&str>) -> (Subscription, Start) {
        let follower = Follower {
            principal: None,
            connection: None,
        };
        let seats = Seats::new(1, usize::MAX);
        feed.subscribe(&seats, follower, after).ok().unwrap()
    }

    /// Everything waiting: `(after, seq, data)`, and how it ended.
    fn drain(subscription: &mut Subscription) -> (Vec<(u64, u64, Value)>, Option<String>) {
        let mut events = Vec::new();
        loop {
            let cursor = subscription.cursor();
            match subscription.next() {
                Next::Event(event) => {
                    assert_eq!(event.after.unwrap_or(event.seq - 1), cursor);
                    let data = serde_json::from_slice(event.data()).unwrap();
                    events.push((cursor, event.seq, data));
                }
                Next::Idle => return (events, None),
                Next::Ended(ended) => return (events, Some(ended.code().into())),
            }
        }
    }

    #[test]
    fn both_transports_share_one_buffer() {
        let feed = live(1 << 20).feed::<Value>("a").open().unwrap();
        let (mut one, _) = follow(&feed, None);
        let (mut two, _) = follow(&feed, None);
        let at = feed.publish(&json!({"text": "ü\n"})).unwrap();
        let (Next::Event(first), Next::Event(second)) = (one.next(), two.next()) else {
            panic!("two events");
        };
        assert!(Arc::ptr_eq(&first, &second));
        let object = format!(
            "{{\"stream\":\"{}\",\"seq\":1,\"data\":{{\"text\":\"ü\\n\"}}}}",
            at.stream()
        );
        assert_eq!(first.text, format!("id: {at}\ndata: {object}\n\n"));
        #[cfg(feature = "websocket")]
        {
            assert_eq!(first.frame().plain.as_str(), object);
            assert_eq!(
                first.frame().plain.as_str().as_ptr(),
                second.frame().plain.as_str().as_ptr()
            );
        }
    }

    /// What the event keeps for all is counted once. What was written for one
    /// follower goes with it, or many of them would push out what others need.
    #[cfg(feature = "websocket-compression")]
    #[test]
    fn only_what_an_event_keeps_is_counted() {
        let hub = live(1 << 20);
        let feed = hub.feed::<String>("a").compressed().open().unwrap();
        let mut followers: Vec<_> = (0..20).map(|_| follow(&feed, None).0).collect();
        feed.publish(&"x".repeat(5000)).unwrap();
        let kept = || lock(&feed.core.log).shelf.used().bytes;
        let plain = kept();
        let format = |name: &str| Utf8Bytes::from(name.repeat(6000));
        let mut texts = Vec::new();
        for (index, follower) in followers.iter_mut().enumerate() {
            let Next::Event(event) = follower.next() else {
                panic!("an event");
            };
            let native = event.frame();
            follower.count_packed(&event, &native, Some(1024));
            let (owner, name) = [(1, "a"), (2, "b")][index % 2];
            let text = follower.custom(&event, owner, || Ok::<_, ()>(format(name)));
            let text = text.unwrap();
            assert!(text.may_be_packed());
            assert_eq!(text.plain, format(name));
            follower.count_packed(&event, &text, Some(1024));
            texts.push((text, native.plain.len()));
        }
        let first = &texts[0].0.plain;
        assert_eq!(texts[2].0.plain.as_str().as_ptr(), first.as_str().as_ptr());
        assert_eq!(kept(), plain + texts[0].1 + 2 * first.len());
    }

    #[test]
    fn a_position_resumes_or_says_why_not() {
        let hub = live(1 << 20);
        let feed = hub.feed::<u32>("a").replay(3, 1 << 20).open().unwrap();
        for n in 1..=5 {
            feed.publish(&n).unwrap();
        }
        let at = |seq: u64| format!("{}:{seq}", feed.position().stream());
        let start = |after: &str| follow(&feed, Some(after)).1;
        assert_eq!(start(&at(1)), Start::Anew(Restart::TooOld));
        assert_eq!(start(&at(6)), Start::Anew(Restart::Ahead));
        for other in ["", "7", "other:3", "::", &at(5)[1..]] {
            assert_eq!(start(other), Start::Anew(Restart::StreamChanged), "{other}");
        }
        let (mut back, start) = follow(&feed, Some(&at(2)));
        assert_eq!(start, Start::Resume(2));
        let seqs = |events: Vec<(u64, u64, Value)>| -> Vec<_> {
            events.into_iter().map(|(_, seq, _)| seq).collect()
        };
        assert_eq!(seqs(drain(&mut back).0), [3, 4, 5]);
        let (mut current, start) = follow(&feed, Some(&at(5)));
        assert_eq!(start, Start::Resume(5));
        assert_eq!(drain(&mut current), (vec![], None));
        feed.publish(&6).unwrap();
        assert_eq!(seqs(drain(&mut current).0), [6]);
    }

    #[test]
    fn a_follower_that_falls_behind_is_told() {
        let feed = live(1 << 20)
            .feed::<u32>("a")
            .replay(2, 1 << 20)
            .open()
            .unwrap();
        let (mut slow, _) = follow(&feed, None);
        feed.publish(&1).unwrap();
        assert_eq!(drain(&mut slow).0.len(), 1);
        for n in 2..=4 {
            feed.publish(&n).unwrap();
        }
        assert_eq!(drain(&mut slow), (vec![], Some("too_far_behind".into())));
    }

    #[test]
    fn only_the_newest_event_of_each_key_is_kept() {
        let hub = live(1 << 20);
        let feed = hub
            .feed::<(String, u32)>("a")
            .latest_by(|event| event.0.clone())
            .open()
            .unwrap();
        let (mut slow, _) = follow(&feed, None);
        for (key, value) in [("a", 1), ("b", 2), ("a", 3), ("a", 4)] {
            feed.publish(&(key.into(), value)).unwrap();
        }
        assert_eq!(
            drain(&mut slow).0,
            [(0, 2, json!(["b", 2])), (2, 4, json!(["a", 4]))]
        );
        let (_, sample) = hub.snapshot().remove(0);
        assert_eq!((sample.skipped, sample.kept_events), (2, 2));
        // A long absence costs nothing as long as the keys fit.
        let origin = format!("{}:0", feed.position().stream());
        for n in 0..5000 {
            feed.publish(&("a".into(), n)).unwrap();
        }
        let (mut back, start) = follow(&feed, Some(&origin));
        assert_eq!(start, Start::Resume(0));
        assert_eq!(drain(&mut back).0.len(), 2);
    }

    #[test]
    fn waiting_events_are_joined_in_order_and_exactly_once() {
        let feed = live(1 << 20)
            .feed::<String>("a")
            .max_event_bytes(64)
            .merge(2, |text, next| {
                if next == "|" {
                    return Some(next);
                }
                text.push_str(&next);
                None
            })
            .open()
            .unwrap();
        let (mut slow, _) = follow(&feed, None);
        let publish = |parts: &[&str]| {
            for part in parts {
                feed.publish(&(*part).to_owned()).unwrap();
            }
        };
        publish(&["a", "b"]);
        assert_eq!(drain(&mut slow).0.len(), 2);
        publish(&["c", "d", "e", "|", "f", "g"]);
        assert_eq!(
            drain(&mut slow).0,
            [(2, 5, json!("cde")), (5, 8, json!("|fg"))]
        );
        // The joined text cannot outgrow one event.
        publish(&["0123456789"; 20]);
        let (events, ended) = drain(&mut slow);
        assert_eq!(ended, None);
        let text: String = events
            .iter()
            .map(|(_, _, data)| data.as_str().unwrap())
            .collect();
        assert_eq!(text, "0123456789".repeat(20));
        assert!(
            events.len() > 1
                && events
                    .iter()
                    .all(|(_, _, data)| data.to_string().len() <= 64)
        );
    }

    #[test]
    fn a_failing_join_or_event_never_passes_silently() {
        let feed = live(1 << 20)
            .feed::<u32>("a")
            .merge(1, |_, _| panic!("application"))
            .open()
            .unwrap();
        let (mut slow, _) = follow(&feed, None);
        for n in 0..3 {
            feed.publish(&n).unwrap();
        }
        assert_eq!(drain(&mut slow), (vec![], Some("event_lost".into())));

        let feed = live(1 << 20)
            .feed::<String>("b")
            .max_event_bytes(8)
            .open()
            .unwrap();
        let (mut follower, _) = follow(&feed, None);
        let before = feed.publish(&"ok".into()).unwrap().to_string();
        assert_eq!(
            feed.publish(&"too long".into()),
            Err(PublishError::TooLarge)
        );
        assert_eq!(drain(&mut follower), (vec![], Some("event_lost".into())));
        assert_eq!(follow(&feed, Some(&before)).1, Start::Anew(Restart::TooOld));
        assert_eq!(feed.publish(&"ok".into()).unwrap().seq(), 3);
    }

    #[test]
    fn a_busy_feed_drops_only_its_own_events() {
        let reserved = 1024 + HEAD_BYTES + TAIL.len() + EVENT_OVERHEAD + MAX_KEY_BYTES;
        let hub = live(2 * reserved + 8 * 1024);
        let open = |name| hub.feed::<String>(name).max_event_bytes(1024).open();
        let (quiet, busy) = (open("quiet").unwrap(), open("busy").unwrap());
        quiet.publish(&"once".into()).unwrap();
        let start = format!("{}:0", quiet.position().stream());
        for _ in 0..200 {
            busy.publish(&"x".repeat(1000)).unwrap();
            assert!(hub.bytes() <= 2 * reserved + 8 * 1024);
        }
        assert_eq!(follow(&quiet, Some(&start)).1, Start::Resume(0));
        assert_eq!(open("third").unwrap_err(), LiveError::Full);
        // Nothing is left to share, and yet the newest event of each is kept.
        quiet.publish(&"y".repeat(1000)).unwrap();
        let last = quiet.publish(&"y".repeat(1000)).unwrap();
        let before = format!("{}:{}", last.stream(), last.seq() - 1);
        assert_eq!(follow(&quiet, Some(&before)).1, Start::Resume(2));
        drop((quiet, busy));
        assert_eq!(hub.bytes(), 0);
        assert!(open("third").is_ok());
    }

    /// A follower that was woken but has not read yet must not lose its place to
    /// others, however much they add.
    #[test]
    fn a_feed_keeps_its_newest_event_when_the_oldest_of_all_goes_first() {
        let live = Live::new(LiveLimits {
            max_bytes: 16 * 1024,
            share: super::super::Share::OldestFirst,
            ..LiveLimits::default()
        });
        let open = |name| live.feed::<String>(name).max_event_bytes(1024).open();
        let (feed, busy) = (open("feed").unwrap(), open("busy").unwrap());
        let prices = live.feed::<(u32, String)>("prices").max_event_bytes(1024);
        let prices = prices.latest_by(|price| price.0.to_string());
        let prices = prices.open().unwrap();
        let (mut follower, _) = follow(&feed, None);
        for text in ["one", "two"] {
            feed.publish(&text.repeat(300)).unwrap();
        }
        let origin = format!("{}:0", prices.position().stream());
        for key in 0..5 {
            prices.publish(&(key, "x".repeat(900))).unwrap();
        }
        assert_eq!(drain(&mut follower).0.len(), 2);
        feed.publish(&"three".repeat(200)).unwrap();
        let log = live.log::<u8>("log").open().unwrap();
        for n in 0..200 {
            busy.publish(&"x".repeat(1000)).unwrap();
            log.append(|batch| Ok::<_, ()>(batch.push(n, 1000)))
                .unwrap();
            assert!(live.bytes() <= 16 * 1024);
        }
        let used = |feed: &Core| lock(&feed.log).shelf.used().events;
        assert_eq!(used(&feed.core), 1);
        assert_eq!(drain(&mut follower).0.len(), 1);
        // The names of prices that had to go are gone as well.
        assert_eq!(used(&prices.core), 1);
        assert_eq!(lock(&prices.core.log).newest.len(), 1);
        let after = Some(&*origin);
        assert_eq!(follow(&prices, after).1, Start::Anew(Restart::TooOld));
        // An event that cannot be encoded leaves only the reservation.
        busy.publish(&"x".repeat(2000)).unwrap_err();
        drop((follower, feed, log, prices));
        assert_eq!(live.bytes(), busy.core.limits.reserved.bytes);
        drop(busy);
        assert_eq!(live.bytes(), 0);
    }

    /// Whoever waits hears of an event also when making room for it went wrong.
    #[test]
    fn a_panic_while_making_room_does_not_leave_followers_asleep() {
        #[derive(Clone)]
        struct Loud;
        impl Drop for Loud {
            fn drop(&mut self) {
                panic!("while dropping");
            }
        }
        let hub = Live::new(LiveLimits {
            max_bytes: 4000,
            share: super::super::Share::OldestFirst,
            ..LiveLimits::default()
        });
        let feed = hub.feed::<String>("feed").max_event_bytes(1000);
        let feed = feed.open().unwrap();
        let log = hub.log::<Loud>("loud").open().unwrap();
        log.append(|batch| Ok::<_, ()>(batch.push(Loud, 2300)))
            .unwrap();
        let (mut follower, _) = follow(&feed, None);
        feed.publish(&"x".repeat(900)).unwrap();
        assert_eq!(drain(&mut follower).0.len(), 1);
        let publish = || feed.publish(&"x".repeat(900));
        catch_unwind(AssertUnwindSafe(publish)).unwrap_err();
        assert_eq!(drain(&mut follower).0.len(), 1);
    }

    /// Forms made later can exceed the bound of all. That is no reason to drop
    /// events of a feed that stays within its reservation, or to open nothing.
    #[cfg(feature = "websocket")]
    #[test]
    fn a_reservation_holds_while_the_shared_room_is_exceeded() {
        let hub = live(4000);
        let open = |name| hub.feed::<String>(name).max_event_bytes(1000).open();
        let (quiet, grown) = (open("quiet").unwrap(), open("grown").unwrap());
        let (mut slow, _) = follow(&quiet, None);
        let (mut reader, _) = follow(&grown, None);
        grown.publish(&"x".repeat(900)).unwrap();
        let Next::Event(event) = reader.next() else {
            panic!("an event");
        };
        reader.count(&event, 2000);
        assert!(hub.bytes() > 4000);
        for _ in 0..3 {
            quiet.publish(&"a".into()).unwrap();
        }
        assert_eq!(drain(&mut slow).0.len(), 3);
        assert!(hub.log::<u8>("log").open().is_ok());

        // Where others make room, a feed is asked as soon as it has outgrown its
        // own, and not only when it publishes the next time.
        let hub = Live::new(LiveLimits {
            max_bytes: 4000,
            share: super::super::Share::OldestFirst,
            ..LiveLimits::default()
        });
        let feed = hub.feed::<String>("feed").max_event_bytes(1000);
        let feed = feed.open().unwrap();
        let (mut reader, _) = follow(&feed, None);
        for _ in 0..2 {
            feed.publish(&"a".into()).unwrap();
        }
        let Next::Event(event) = reader.next() else {
            panic!("an event");
        };
        reader.count(&event, 4000);
        assert_eq!(lock(&feed.core.log).shelf.oldest(), Some(2));
        assert_eq!(hub.bytes(), feed.core.limits.reserved.bytes);
        // But never for its newest event, however large that has become.
        let Next::Event(event) = follow(&feed, Some(&format!("{}:1", reader.stream())))
            .0
            .next()
        else {
            panic!("an event");
        };
        reader.count(&event, 4000);
        let log = hub.log::<u8>("log").open().unwrap();
        log.append(|batch| Ok::<_, ()>(batch.push(1, 100))).unwrap();
        assert_eq!(lock(&feed.core.log).shelf.oldest(), Some(2));
        assert_eq!(log.state().events, 0);
    }

    /// Publish, replace, fail, grow, open and end in any order: after every step
    /// the accounts are the sum of what is there, and at the end nothing is left.
    #[cfg(feature = "websocket")]
    #[test]
    fn accounts_are_right_after_every_step() {
        type Place = Option<(Feed<(usize, String)>, Subscription)>;
        for seed in 1..=300_u64 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut random = |below: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 11) as usize % below
            };
            let oldest_first = random(2) == 0;
            let limits = LiveLimits {
                max_bytes: 6000 + random(12_000),
                max_events: [usize::MAX, 6 + random(20)][random(2)],
                share: [super::super::Share::Own, super::super::Share::OldestFirst]
                    [usize::from(oldest_first)],
                ..LiveLimits::default()
            };
            let hub = Live::new(limits.clone());
            let mut feeds: [Place; 4] = Default::default();
            for step in 0..200 {
                let place = &mut feeds[random(4)];
                let Some((feed, follower)) = place else {
                    let feed = hub.feed("f").replay(1 + random(12), random(6000));
                    let feed = feed.max_event_bytes(1000);
                    let feed = if random(2) == 0 {
                        feed
                    } else {
                        feed.latest_by(|event: &(usize, String)| event.0.to_string())
                    };
                    if let Ok(feed) = feed.open() {
                        let follower = follow(&feed, None).0;
                        *place = Some((feed, follower));
                    }
                    continue;
                };
                match random(20) {
                    0 => *place = None,
                    1 => *follower = follow(feed, None).0,
                    2..=6 => {
                        if let Next::Event(event) = follower.next() {
                            follower.count(&event, random(500));
                        }
                    }
                    _ => {
                        let length = [random(900), 5000][usize::from(random(15) == 0)];
                        let before = feed.position().seq();
                        let sent = feed.publish(&(random(4), "x".repeat(length)));
                        let log = lock(&feed.core.log);
                        assert_eq!(log.shelf.head(), before + 1);
                        // The newest event is there, whatever the others have.
                        assert_eq!(log.shelf.after(before).count(), usize::from(sent.is_ok()));
                    }
                }
                let (mut sum, mut may_exceed) = ((0, 0), !oldest_first);
                for (feed, _) in feeds.iter().flatten() {
                    let Log { shelf, newest, .. } = &*lock(&feed.core.log);
                    let (used, reserved) = (shelf.used(), feed.core.limits.reserved);
                    assert_eq!(used.bytes, shelf.after(0).map(|it| it.2).sum::<usize>());
                    sum.0 += used.bytes.max(reserved.bytes);
                    sum.1 += used.events.max(reserved.events);
                    // One newest event that has outgrown its reservation stays.
                    may_exceed |= used.events == 1 && used.bytes > reserved.bytes;
                    let keys = shelf.after(0).filter(|it| it.1.key.is_some());
                    assert_eq!(newest.len(), keys.count());
                }
                let charged = hub.0.budget.charged();
                assert_eq!((charged.bytes, charged.events), sum, "{seed}/{step}");
                assert!(
                    may_exceed || charged.bytes <= limits.max_bytes,
                    "{seed}/{step}"
                );
                assert!(charged.events <= limits.max_events, "{seed}/{step}");
            }
            drop(feeds);
            assert!(hub.0.budget.is_unused());
        }
    }

    #[test]
    fn revocation_and_closing_end_followers() {
        let hub = live(1 << 20);
        let feed = hub.feed::<u32>("a").open().unwrap();
        let (mut one, _) = follow(&feed, None);
        let (mut two, _) = follow(&feed, None);
        feed.publish(&1).unwrap();
        // What waits is not sent any more.
        assert_eq!(feed.end_where("removed", "No access.", |_| true), 2);
        assert_eq!(feed.end_where("again", "No access.", |_| true), 0);
        assert_eq!(drain(&mut one), (vec![], Some("removed".into())));
        assert_eq!(drain(&mut two).1.as_deref(), Some("removed"));
        drop((one, two));
        assert_eq!(feed.followers(), 0);

        // Closing lets them read to the end.
        let (mut reader, _) = follow(&feed, None);
        feed.publish(&2).unwrap();
        let kept = feed.clone();
        drop(feed);
        kept.publish(&3).unwrap();
        drop(kept);
        let (events, ended) = drain(&mut reader);
        assert_eq!((events.len(), ended.as_deref()), (2, Some("stream_closed")));
        drop(reader);
        let (_, sample) = hub.snapshot().remove(0);
        assert_eq!((sample.feeds, sample.receivers), (0, 0));
        assert_eq!(sample.ended[LiveEnd::Application as usize], 3);
        assert_eq!(sample.ended.iter().sum::<u64>(), 3);
    }

    #[test]
    fn publishing_never_loses_a_wake() {
        use futures_util::future::poll_fn;
        use std::task::Poll;
        const EVENTS: u64 = 20_000;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let feed = live(64 << 20)
                .feed::<u64>("a")
                .replay(EVENTS as usize, 32 << 20)
                .open()
                .unwrap();
            let readers: Vec<_> = (0..4)
                .map(|_| {
                    let (mut subscription, _) = follow(&feed, None);
                    tokio::spawn(async move {
                        let mut last = 0;
                        while last < EVENTS {
                            poll_fn(|cx| {
                                subscription.receiver.wake.register(cx.waker());
                                loop {
                                    match subscription.next() {
                                        Next::Event(event) => {
                                            assert_eq!(event.seq, last + 1);
                                            last = event.seq;
                                        }
                                        Next::Idle if last < EVENTS => return Poll::Pending,
                                        _ => return Poll::Ready(()),
                                    }
                                }
                            })
                            .await;
                        }
                    })
                })
                .collect();
            let publisher = std::thread::spawn(move || {
                for n in 0..EVENTS {
                    feed.publish(&n).unwrap();
                    if n % 64 == 0 {
                        std::thread::yield_now();
                    }
                }
                feed
            });
            for reader in readers {
                tokio::time::timeout(std::time::Duration::from_secs(30), reader)
                    .await
                    .expect("a wake was lost")
                    .unwrap();
            }
            publisher.join().unwrap();
        });
    }
}
