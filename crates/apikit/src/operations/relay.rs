//! Calls the application answers from one ordered source of its own.
//!
//! The application pulls nothing and pushes nothing: the connection hands it
//! every call as it arrives and asks for the next message when the network can
//! take one. The queue between the two, what is joined in it and how long it may
//! get belong to the application alone.
//!
//! A [`RelayedCall`] can outlive its connection on any thread. It therefore
//! holds the call's admission but nothing of the connection's own memory or
//! place.
use super::{
    outcome, panicked, socket::write_error, work::abandoned, Call, Definition, Envelope, Frame,
    FrameError, InputText, Operation, OperationInfo, Output, Reply, Runtime, Watch,
};
use crate::{
    realtime::{
        packed::Text, wire::Utf8Bytes, CloseReason, ConnectionContext, ConnectionError, READ_BYTES,
    },
    request::CallLease,
    ApiError, ApiResult, AppState,
};
use apikit_core::metrics::OperationOutcome;
use futures_util::task::AtomicWaker;
use serde::Serialize;
use std::{
    collections::VecDeque,
    future::Future,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    task::{Context, Poll},
};
use tokio::time::Instant;

/// One connection's calls and messages in the hands of the application; see
/// `OperationSocket::relay`.
///
/// Its methods run on the connection's task, one at a time, and must not block.
/// It is dropped when the connection ends. A panic ends the connection.
pub trait Relay: Send + 'static {
    /// The next call, in the order of arrival. Everything that decides whether
    /// it may run was checked. `input` is what the envelope read: JSON with the
    /// built-in one.
    ///
    /// Answer it now or later, from any thread, by handing the result of
    /// [`RelayedCall::answer`] out of [`poll_next`](Self::poll_next).
    fn call(&mut self, call: RelayedCall, input: &str);

    /// Whether the next call can be taken now, for a relay that passes calls on
    /// to a slower place and must not collect them. Asked when there is a call,
    /// which follows at once when this is `Ready`, so a place taken here is used.
    /// Always `Ready` unless implemented.
    ///
    /// Until then the call waits with the connection, its bytes counted in
    /// `RealtimeCapacity`, and its deadline runs. A call that is cancelled or late
    /// meanwhile is answered without this relay ever hearing of it. Further calls
    /// wait behind it up to 16 KiB together; the one that exceeds this is the last
    /// one read, and TCP slows the client down. Pings, cancellations and
    /// registered operations are served as long as the client is read. What this
    /// relay sends leaves all the while.
    ///
    /// `Pending` must arrange for a wake-up, like any future. It is also asked
    /// again after [`poll_next`](Self::poll_next) and [`stopped`](Self::stopped).
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let _ = cx;
        Poll::Ready(())
    }

    /// The client cancelled the call or its deadline has passed. A cancelled
    /// call still needs its answer; one past its deadline has got one, and
    /// whatever belongs to it is discarded. The answer may just have been made.
    fn stopped(&mut self, call: CallKey, why: Stopped) {
        let _ = (call, why);
    }

    /// The server shuts down. No call follows. The connection ends once all
    /// calls are answered and nothing is left to send, or a second later.
    /// `Pending` then says that nothing is left.
    fn draining(&mut self) {}

    /// The next message for this client. Asked only when it can be sent, so
    /// what waits can still be joined or dropped. They leave in this order.
    /// `Pending` must arrange for a wake-up, like any future.
    ///
    /// Being asked again also says that the last message is done with: all of it
    /// was handed to the socket, or it was discarded because its call is over. A
    /// relay that counts the bytes it has on their way takes them off here, and
    /// when it is dropped.
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Outgoing>;
}

/// Why a call is over before it was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stopped {
    Cancelled,
    Deadline,
}

/// Names one call among all of this process. The id a client chose may be used
/// again after its call has ended; this is not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CallKey(u64);

/// The connection a relay is made for.
pub struct RelayStart<'a> {
    pub(super) connection: &'a ConnectionContext,
    pub(super) state: &'a AppState,
    pub(super) session: Option<&'a (dyn std::any::Any + Send + Sync)>,
}

impl RelayStart<'_> {
    pub fn connection(&self) -> &ConnectionContext {
        self.connection
    }

    pub fn state(&self) -> &AppState {
        self.state
    }

    /// The state of `OperationSocket::session`.
    pub fn session<S: Send + Sync + 'static>(&self) -> Option<&S> {
        self.session?.downcast_ref()
    }
}

/// An encoded message. Clones share its bytes, so one message for many clients
/// is encoded and kept once.
#[derive(Clone)]
pub struct EncodedText(pub(super) Text);

impl EncodedText {
    pub fn as_str(&self) -> &str {
        self.0.plain.as_str()
    }

    /// Compress it where the socket and the client allow it; see
    /// `OperationSocket::compression`. Say so before cloning it: the clones then
    /// share the compressed form as well. It is made when the first client needs
    /// it and kept as long as the text, in the application's memory like that.
    ///
    /// Not for a text that joins a secret with something somebody else can
    /// choose; see [`Operation::compressed`].
    #[cfg(feature = "websocket-compression")]
    pub fn compressed(self) -> Self {
        Self(self.0.shared(true))
    }
}

impl std::fmt::Debug for EncodedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("EncodedText").field(&self.as_str()).finish()
    }
}

impl PartialEq for EncodedText {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for EncodedText {}

impl From<String> for EncodedText {
    fn from(text: String) -> Self {
        Self(Utf8Bytes::from(text).into())
    }
}

impl From<&'static str> for EncodedText {
    fn from(text: &'static str) -> Self {
        Self(Utf8Bytes::from_static(text).into())
    }
}

/// What a relay sends next.
pub struct Outgoing(pub(super) Item);

pub(super) enum Item {
    Message(EncodedText),
    /// Belongs to a call and is worthless after it.
    Of(Arc<Relayed>, EncodedText),
    Answer(Answer),
    Close(CloseReason),
}

impl Outgoing {
    /// A message of its own, such as an event. It may be as long as the longest
    /// reply of the socket; a longer one is a defect and ends the connection.
    pub fn message(text: impl Into<EncodedText>) -> Self {
        Self(Item::Message(text.into()))
    }

    /// End the connection once everything before this has been sent.
    pub fn close(reason: CloseReason) -> Self {
        Self(Item::Close(reason))
    }
}

/// The answer of a call until the connection takes it. Lost on the way, for
/// example in a queue that was emptied, it is replaced by an error.
pub(super) struct Answer {
    call: Arc<Relayed>,
    // `None`: not even an error could be written in the envelope.
    text: Option<Text>,
    taken: bool,
}

impl Answer {
    pub(super) fn call(&self) -> &Arc<Relayed> {
        &self.call
    }

    pub(super) fn take(mut self) -> Option<Text> {
        self.taken = true;
        self.call.state.store(ENDED, Ordering::Release);
        self.text.take()
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if !self.taken && self.call.state() == ANSWERED {
            self.call.outlet.lose(&self.call);
        }
    }
}

const OPEN: u8 = 0;
/// Whoever moves a call out of `OPEN` reports how it went.
const ANSWERED: u8 = 1;
const EXPIRED: u8 = 2;
const DISCONNECTED: u8 = 3;
/// After `ANSWERED`: the answer was taken or lost. The id may be used again.
const ENDED: u8 = 4;

/// One call, shared by the application's handle and the connection.
pub(super) struct Relayed {
    pub(super) key: CallKey,
    pub(super) id: Arc<str>,
    call: Call,
    started: Instant,
    state: AtomicU8,
    watch: Mutex<Option<Watch>>,
    outlet: Arc<Outlet>,
}

impl Relayed {
    fn state(&self) -> u8 {
        self.state.load(Ordering::Acquire)
    }

    pub(super) fn is_open(&self) -> bool {
        self.state() == OPEN
    }

    /// The client was told the end, or is gone.
    pub(super) fn is_over(&self) -> bool {
        matches!(self.state(), EXPIRED | DISCONNECTED | ENDED)
    }

    pub(super) fn deadline(&self) -> Instant {
        self.call.context().deadline()
    }

    fn settle(&self, state: u8) -> bool {
        self.state
            .compare_exchange(OPEN, state, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn report(&self, error: Option<&ApiError>) {
        let watch = self.watch.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut watch) = watch {
            watch.report(outcome(error), error);
        }
    }

    /// The error to answer with, unless there is an answer already.
    pub(super) fn expire(&self) -> Option<ApiError> {
        // Counted first: the handle may be given up at the same moment.
        self.outlet.overdue.fetch_add(1, Ordering::AcqRel);
        if !self.settle(EXPIRED) {
            self.outlet.overdue.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        let error = self.call.interrupted(apikit_core::OperationError::Deadline);
        self.report(Some(&error));
        Some(error)
    }

    pub(super) fn disconnect(&self) {
        self.give_up(&apikit_core::OperationError::Cancelled.into());
    }

    /// Nobody will answer it, for this reason.
    fn give_up(&self, error: &ApiError) {
        if self.settle(DISCONNECTED) {
            self.report(Some(error));
        }
    }

    pub(super) fn name(&self) -> &str {
        self.call.name()
    }

    pub(super) fn ends_connection(&self) -> bool {
        self.call.ends_connection()
    }

    pub(super) fn asks_for_end(&self) -> bool {
        self.call.asks_for_end()
    }
}

/// What the calls of one connection share with it.
pub(super) struct Outlet {
    runtime: Arc<Runtime>,
    envelope: Arc<dyn Envelope>,
    max_bytes: usize,
    /// Calls past their deadline which the application still holds. They keep
    /// their admission, so they count against the connection too.
    overdue: AtomicUsize,
    /// Calls that will not be answered any more.
    lost: Mutex<Vec<(CallKey, Arc<str>)>>,
    waker: AtomicWaker,
}

impl Outlet {
    fn lose(&self, call: &Relayed) {
        // Before the connection hears of it and frees the id.
        call.state.store(ENDED, Ordering::Release);
        let mut lost = self.lost.lock().unwrap_or_else(|e| e.into_inner());
        lost.push((call.key, call.id.clone()));
        drop(lost);
        self.waker.wake();
    }

    fn frame(&self) -> Frame {
        Frame::bounded(self.max_bytes)
    }

    fn write(&self, id: &str, name: &str, output: &Output) -> ApiResult<Utf8Bytes> {
        let mut frame = self.frame();
        let reply = Reply {
            id,
            name,
            result: Ok(output),
        };
        catch_unwind(AssertUnwindSafe(|| self.envelope.reply(&reply, &mut frame)))
            .map_err(panicked)??;
        String::from_utf8(frame.into_bytes())
            .map(Into::into)
            .map_err(ApiError::unexpected)
    }
}

/// A call the application answers.
///
/// While it exists the call counts against the limits of its operation and an
/// application drain waits for it, also after the connection has ended. Work
/// that has to be completed either way moves it into a job of
/// [`AppState::tasks`], which gives the job an owner and an end; work that is
/// not wanted any more watches `call().context()`, which is cancelled with the
/// connection, by the client and at the deadline.
///
/// Dropped without an answer the client gets an internal error.
pub struct RelayedCall {
    relayed: Arc<Relayed>,
    lease: Option<Arc<CallLease>>,
    after: Option<Box<str>>,
    compressed: bool,
}

impl RelayedCall {
    /// Compress its answer where the socket and the client allow it, unless it
    /// is an error; see `OperationSocket::compression`. Not for an answer that
    /// joins a secret with something somebody else can choose; see
    /// [`Operation::compressed`].
    #[cfg(feature = "websocket-compression")]
    pub fn compressed(mut self) -> Self {
        self.compressed = true;
        self
    }

    /// The id of the client, as the envelope read it.
    pub fn id(&self) -> &str {
        &self.relayed.id
    }

    pub fn key(&self) -> CallKey {
        self.relayed.key
    }

    /// Its name, caller, session, deadline and cancellation.
    pub fn call(&self) -> &Call {
        &self.relayed.call
    }

    /// The position in `Incoming::Call::after`.
    pub fn after(&self) -> Option<&str> {
        self.after.as_deref()
    }

    /// The reply in the format of the socket, for `Relay::poll_next` to return.
    /// It is written here, on the calling thread, and the call then no longer
    /// counts against its operation. It keeps its id and its place on the
    /// connection until the reply is taken.
    ///
    /// An error passes `Operations::present_errors`. When the deadline was
    /// earlier or the connection is gone the result goes nowhere; an error that
    /// is the server's fault then still reaches `Operations::observe`.
    pub fn answer<T: Serialize + Send + 'static>(self, result: ApiResult<T>) -> Outgoing {
        self.finish(|outlet, relayed| match result {
            Err(error) => (Some(error), None),
            // Nobody waits for it.
            Ok(_) if relayed.is_over() => (None, None),
            Ok(value) => match outlet.write(&relayed.id, relayed.name(), &Output::new(value)) {
                Ok(text) => (None, Some(text.into())),
                Err(error) => (Some(error), None),
            },
        })
    }

    /// The same with a reply that is encoded already, for example by the server
    /// calls are passed on to. The text has to name the call the way the format
    /// asks for. `outcome` is what observers and metrics see.
    pub fn answer_encoded(
        self,
        text: impl Into<EncodedText>,
        outcome: Result<(), ApiError>,
    ) -> Outgoing {
        let text = text.into().0;
        self.finish(|outlet, _| {
            if text.plain.len() > outlet.max_bytes {
                return (Some(FrameError::TooLarge.into()), None);
            }
            (outcome.err(), Some(text))
        })
    }

    /// A message that belongs to this call, such as its progress or a part of
    /// its reply. After the end of the call it is discarded, so it cannot reach
    /// a later call with the same id.
    pub fn message(&self, text: impl Into<EncodedText>) -> Outgoing {
        Outgoing(Item::Of(self.relayed.clone(), text.into()))
    }

    // `write` gives an error, or the text, or both when the text is the error.
    fn finish(
        mut self,
        write: impl FnOnce(&Outlet, &Relayed) -> (Option<ApiError>, Option<Text>),
    ) -> Outgoing {
        let relayed = self.relayed.clone();
        let outlet = &relayed.outlet;
        // From here on the deadline is met, however long the writing takes.
        let wanted = relayed.settle(ANSWERED);
        let (error, text) = write(outlet, &relayed);
        let text = if wanted {
            relayed.report(error.as_ref());
            match (error, text) {
                // An error, whatever was said of its text.
                (Some(_), Some(text)) => Some(text.plain.into()),
                (None, Some(text)) => Some(text.own(self.compressed)),
                (error, None) => {
                    let error = error.unwrap_or_else(ApiError::internal);
                    let error = outlet.runtime.present(error);
                    write_error(
                        &*outlet.envelope,
                        &relayed.id,
                        relayed.name(),
                        &error,
                        || outlet.frame(),
                    )
                    .and_then(|frame| String::from_utf8(frame.into_bytes()).ok())
                    .map(|text| Utf8Bytes::from(text).into())
                }
            }
        } else {
            let failed =
                error.filter(|error| outcome(Some(error)) == OperationOutcome::ServerError);
            if let Some(error) = failed {
                abandoned(&outlet.runtime, &relayed.call, relayed.started, &error);
            }
            None
        };
        self.release();
        Outgoing(Item::Answer(Answer {
            call: relayed,
            text,
            taken: false,
        }))
    }

    fn release(&mut self) {
        if self.lease.take().is_some() && self.relayed.state() == EXPIRED {
            self.relayed.outlet.overdue.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Drop for RelayedCall {
    fn drop(&mut self) {
        if self.lease.is_some() && self.relayed.settle(ANSWERED) {
            let error = ApiError::unexpected("the relay dropped a call without an answer");
            self.relayed.report(Some(&error));
            self.relayed.outlet.lose(&self.relayed);
        }
        self.release();
    }
}

type Opens = dyn Fn(&RelayStart<'_>) -> Box<dyn Relay> + Send + Sync;

/// The relay of a socket, as configured.
#[derive(Clone)]
pub(crate) struct RelayRoute {
    pub(crate) definition: Arc<Definition>,
    open: Arc<Opens>,
    /// Known once the application is built.
    pub(super) operation: OnceLock<Arc<OperationInfo>>,
}

impl RelayRoute {
    pub(super) fn new<R: Relay>(
        operation: Operation,
        open: impl Fn(&RelayStart<'_>) -> R + Send + Sync + 'static,
    ) -> Self {
        Self {
            definition: Arc::new(operation.definition),
            open: Arc::new(move |start| Box::new(open(start))),
            operation: OnceLock::new(),
        }
    }
}

/// A call the relay is not ready for.
pub(super) struct Parked {
    call: RelayedCall,
    input: InputText,
    /// Of its message.
    bytes: usize,
}

impl Parked {
    /// It ends here. Gives the id to answer.
    pub(super) fn give_up(self, error: &ApiError) -> Arc<str> {
        self.call.relayed.give_up(error);
        self.call.relayed.id.clone()
    }
}

/// The relay of one connection.
pub(super) struct Relaying {
    pub(super) operation: Arc<OperationInfo>,
    open: Arc<Opens>,
    relay: Option<Box<dyn Relay>>,
    outlet: Arc<Outlet>,
    held: Option<Item>,
    /// Calls it is not ready for, in their order.
    parked: VecDeque<Parked>,
    parked_bytes: usize,
    /// It had nothing to send when it was last asked, which was in this turn.
    pub(super) idle: bool,
    /// When to look for calls past their deadline.
    pub(super) due: Option<Instant>,
}

static NEXT_KEY: AtomicU64 = AtomicU64::new(0);

// The application's code must not take the whole server's task down with it.
fn guard<T>(work: impl FnOnce() -> T) -> Result<T, ConnectionError> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|_| {
        tracing::error!("operation_relay_panicked");
        ConnectionError::Application
    })
}

impl Relaying {
    pub(super) fn new(
        route: &RelayRoute,
        runtime: &Arc<Runtime>,
        envelope: &Arc<dyn Envelope>,
        max_bytes: usize,
    ) -> Option<Self> {
        Some(Self {
            operation: route.operation.get()?.clone(),
            open: route.open.clone(),
            relay: None,
            outlet: Arc::new(Outlet {
                runtime: runtime.clone(),
                envelope: envelope.clone(),
                max_bytes,
                overdue: AtomicUsize::new(0),
                lost: Mutex::default(),
                waker: AtomicWaker::new(),
            }),
            held: None,
            parked: VecDeque::new(),
            parked_bytes: 0,
            idle: false,
            due: None,
        })
    }

    pub(super) fn is_open(&self) -> bool {
        self.relay.is_some()
    }

    pub(super) fn open(
        &mut self,
        start: &RelayStart<'_>,
        draining: bool,
    ) -> Result<(), ConnectionError> {
        if self.relay.is_none() {
            self.relay = Some(guard(|| (self.open)(start))?);
            if draining {
                self.draining()?;
            }
        }
        Ok(())
    }

    fn with(&mut self, work: impl FnOnce(&mut dyn Relay)) -> Result<(), ConnectionError> {
        match &mut self.relay {
            Some(relay) => guard(|| work(&mut **relay)),
            None => Ok(()),
        }
    }

    pub(super) fn draining(&mut self) -> Result<(), ConnectionError> {
        self.with(|relay| relay.draining())
    }

    pub(super) fn stopped(&mut self, key: CallKey, why: Stopped) -> Result<(), ConnectionError> {
        self.with(|relay| relay.stopped(key, why))
    }

    /// Both halves of a new call.
    pub(super) fn accept(
        &mut self,
        id: Arc<str>,
        call: Call,
        lease: Arc<CallLease>,
        after: Option<&str>,
    ) -> (Arc<Relayed>, RelayedCall) {
        let relayed = Arc::new(Relayed {
            key: CallKey(NEXT_KEY.fetch_add(1, Ordering::Relaxed)),
            id,
            started: Instant::now(),
            state: AtomicU8::new(OPEN),
            watch: Mutex::new(Watch::start(&self.outlet.runtime, &call)),
            call,
            outlet: self.outlet.clone(),
        });
        // Later calls have later deadlines.
        self.due.get_or_insert(relayed.deadline());
        let handle = RelayedCall {
            relayed: relayed.clone(),
            lease: Some(lease),
            after: after.map(Into::into),
            compressed: false,
        };
        (relayed, handle)
    }

    /// Hand over a call.
    pub(super) fn call(&mut self, call: RelayedCall, input: &str) -> Result<(), ConnectionError> {
        let relayed = call.relayed.clone();
        self.with(|relay| relay.call(call, input))
            // It may have kept the call before it failed.
            .inspect_err(|_| relayed.disconnect())
    }

    /// Whether a new call can be handed over at once.
    pub(super) fn takes_next(&mut self, cx: &mut Context<'_>) -> Result<bool, ConnectionError> {
        Ok(self.parked.is_empty() && self.is_ready(cx)?)
    }

    fn is_ready(&mut self, cx: &mut Context<'_>) -> Result<bool, ConnectionError> {
        match &mut self.relay {
            Some(relay) => guard(|| relay.poll_ready(cx).is_ready()),
            None => Ok(false),
        }
    }

    pub(super) fn park(&mut self, call: RelayedCall, input: InputText, bytes: usize) {
        self.parked_bytes += bytes;
        self.parked.push_back(Parked { call, input, bytes });
    }

    pub(super) fn has_parked(&self) -> bool {
        !self.parked.is_empty()
    }

    /// So much waits behind the next call that no other may be read.
    pub(super) fn is_crowded(&self) -> bool {
        let next = self.parked.front().map_or(0, |next| next.bytes);
        self.parked_bytes - next > READ_BYTES
    }

    /// Hand over the calls that wait, as many as it takes. Whether there was one.
    pub(super) fn hand_over(&mut self, cx: &mut Context<'_>) -> Result<bool, ConnectionError> {
        let mut handed = false;
        for _ in 0..super::socket::TURN {
            if self.parked.is_empty() || !self.is_ready(cx)? {
                break;
            }
            if let Some(Parked { call, input, .. }) = self.take_parked(0) {
                self.call(call, (*input.text).as_ref())?;
                handed = true;
            }
        }
        Ok(handed)
    }

    fn take_parked(&mut self, index: usize) -> Option<Parked> {
        let parked = self.parked.remove(index)?;
        self.parked_bytes -= parked.bytes;
        Some(parked)
    }

    pub(super) fn next_parked(&mut self) -> Option<Parked> {
        self.take_parked(0)
    }

    /// The call with this key, unless the relay has got it.
    pub(super) fn withdraw(&mut self, key: CallKey) -> Option<Parked> {
        let index = self.parked.iter().position(|it| it.call.key() == key)?;
        self.take_parked(index)
    }

    pub(super) fn overdue(&self) -> usize {
        self.outlet.overdue.load(Ordering::Acquire)
    }

    pub(super) fn register(&self, cx: &Context<'_>) {
        self.outlet.waker.register(cx.waker());
    }

    pub(super) fn take_lost(&self) -> Vec<(CallKey, Arc<str>)> {
        std::mem::take(&mut *self.outlet.lost.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Whether there is something to send. What belongs to a call that is over
    /// is passed by.
    pub(super) fn has_next(&mut self, cx: &mut Context<'_>) -> Result<bool, ConnectionError> {
        let Some(relay) = &mut self.relay else {
            return Ok(false);
        };
        // A run of discarded messages is no reason to hold up the thread.
        for _ in 0..super::socket::TURN {
            if self.held.is_some() {
                return Ok(true);
            }
            // Tokio makes its channels say `Pending` now and then although they
            // are not empty. Here that would mean that nothing is left; the loop
            // is bounded already.
            let next = std::future::poll_fn(|cx| relay.poll_next(cx));
            let next = std::pin::pin!(tokio::task::unconstrained(next));
            let Poll::Ready(Outgoing(item)) = guard(|| next.poll(cx))? else {
                self.idle = true;
                return Ok(false);
            };
            let call = match &item {
                Item::Of(call, _) => Some(call),
                Item::Answer(answer) => Some(answer.call()),
                Item::Message(_) | Item::Close(_) => None,
            };
            if let Some(call) = call {
                if !Arc::ptr_eq(&call.outlet, &self.outlet) {
                    // It may be meant for somebody else: never send it.
                    tracing::error!("operation_relay_mixed_up_connections");
                    return Err(ConnectionError::Application);
                }
                if call.is_over() {
                    continue;
                }
            }
            if let Item::Message(EncodedText(text)) | Item::Of(_, EncodedText(text)) = &item {
                let bytes = text.plain.len();
                if bytes > self.outlet.max_bytes {
                    tracing::error!(bytes, "operation_relay_message_too_large");
                    return Err(ConnectionError::Application);
                }
            }
            self.held = Some(item);
        }
        cx.waker().wake_by_ref();
        Ok(self.held.is_some())
    }

    pub(super) fn next(&mut self) -> Option<Item> {
        self.held.take()
    }

    /// The connection is over: let go of the application's state.
    pub(super) fn end(&mut self) {
        let (relay, held) = (self.relay.take(), self.held.take());
        let _ = guard(|| drop((relay, held)));
        self.parked.clear();
        // A call that goes on would keep the memory of the finished task.
        drop(self.outlet.waker.take());
    }
}
