//! Live streams: publish an event once, let any number of connections follow.
//!
//! A [`Feed`] numbers its events and keeps the newest ones. A follower is only a
//! position in that sequence, not a queue: a slow one costs no memory, and never
//! delays the publisher or anybody else. The same position resumes a lost
//! connection without a gap or a repeated event.
//!
//! ```
//! use apikit_rs::live::{Live, LiveLimits};
//! use serde::Serialize;
//!
//! #[derive(Serialize)]
//! struct Price { lot: String, price: u64 }
//!
//! let live = Live::new(LiveLimits::default());
//! let prices = live
//!     .feed::<Price>("lots.prices")
//!     .latest_by(|price| price.lot.clone()) // a slow follower skips old prices
//!     .open()?;
//! prices.publish(&Price { lot: "clock".into(), price: 1200 })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! An operation hands a feed to its caller with
//! [`Call::follow`](crate::operations::Call::follow), over a WebSocket or as
//! server-sent events. A server that distributes its events itself numbers and
//! keeps them in a [`Log`] instead. This is not the event bus of the `events`
//! feature, which runs handlers inside the server.
use crate::ApiError;
use apikit_core::metrics::{LiveEnd, LiveSample, Metrics, MetricsError, OperationKind};
use axum::http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    fmt,
    marker::PhantomData,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, Weak,
    },
};

mod feed;
mod log;
mod shelf;
#[cfg(feature = "websocket")]
pub(crate) use feed::Event;
pub use feed::{Feed, Follower, PublishError};
use feed::{Merge, Shape};
pub(crate) use feed::{Next, Seats, Start, Subscription};
pub use log::{Batch, Log, LogBuilder, LogState, Page, ReadError};
use shelf::{Budget, Member, Room};

const MAX_EVENTS: usize = 1_000_000;
const STREAM_BYTES: usize = 16;

/// Bounds of all feeds and logs together.
#[derive(Clone, Debug)]
pub struct LiveLimits {
    /// Bytes of kept events. Every feed has room for its newest event reserved,
    /// a log what [`LogBuilder::reserve`] says; [`share`](Self::share) decides
    /// about the rest.
    ///
    /// Two things can exceed it. Under [`Share::OldestFirst`] an event is added before
    /// others make room, so for a moment by what all threads add. And a further form of
    /// a kept event, compressed or in an own message format, is made when a connection
    /// needs it: the feed makes up for it when it publishes the next time, under
    /// `OldestFirst` at once unless it is the feed's only event.
    pub max_bytes: usize,
    /// Kept events, whatever their size. Not bounded unless set. Every feed, and
    /// every log that reserves anything, has room for one reserved.
    pub max_events: usize,
    /// Feeds and logs.
    pub max_feeds: usize,
    pub share: Share,
}

/// Who gives way when kept events have used up [`LiveLimits`].
///
/// What a feed or log has reserved is never taken from it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Share {
    /// Whoever adds an event drops its own oldest ones, never those of another.
    /// For tenants that must not harm each other. The quiet keep what they have, so
    /// a log without a reservation can find no room at all.
    #[default]
    Own,
    /// The oldest event of all goes first, whosever it is. For a server whose feeds
    /// and logs belong together: those in use get the room of those at rest. A busy
    /// one can push out everything the others keep beyond their reservation, in a
    /// log without one also the newest event.
    OldestFirst,
}

impl Default for LiveLimits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_events: usize::MAX,
            max_feeds: 10_000,
            share: Share::Own,
        }
    }
}

/// The owner of an application's feeds and logs. Cloning shares it.
#[derive(Clone)]
pub struct Live(Arc<Hub>);

struct Hub {
    limits: LiveLimits,
    budget: Budget,
    groups: Mutex<Groups>,
}

#[derive(Default)]
struct Groups {
    feeds: usize,
    next: u64,
    by_name: BTreeMap<&'static str, Group>,
}

/// Feeds of one name share their counters, which bounds the labels.
#[derive(Default)]
struct Group {
    counters: Arc<Counters>,
    feeds: HashMap<u64, Weak<dyn Member>>,
}

#[derive(Default)]
struct Counters {
    published: AtomicU64,
    delivered: AtomicU64,
    skipped: AtomicU64,
    ended: [AtomicU64; LiveEnd::ALL.len()],
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

impl Hub {
    /// Make and register a feed or log: `new` gets its id, stream and counters.
    /// The caller trims the budget once the result has an owner that gives it back.
    fn enter<C: Member + 'static>(
        &self,
        name: &'static str,
        reserved: Room,
        new: impl FnOnce(u64, Arc<str>, Arc<Counters>) -> Arc<C>,
    ) -> Result<Arc<C>, LiveError> {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-:/".contains(&byte))
        {
            return Err(LiveError::Invalid(
                "names are 1..=128 letters, digits or . _ - : /",
            ));
        }
        let mut stream = uuid::Uuid::new_v4().simple().to_string();
        stream.truncate(STREAM_BYTES);
        let mut groups = lock(&self.groups);
        if groups.feeds >= self.limits.max_feeds || !self.budget.open(reserved) {
            return Err(LiveError::Full);
        }
        groups.feeds += 1;
        groups.next += 1;
        let id = groups.next;
        let group = groups.by_name.entry(name).or_default();
        let core = new(id, stream.into(), group.counters.clone());
        let member = Arc::<C>::downgrade(&core);
        group.feeds.insert(id, member);
        Ok(core)
    }

    fn leave(&self, name: &'static str, id: u64, reserved: Room) {
        self.budget.close(reserved);
        let mut groups = lock(&self.groups);
        groups.feeds -= 1;
        // The group stays: its counters are cumulative and its names few.
        if let Some(group) = groups.by_name.get_mut(name) {
            group.feeds.remove(&id);
        }
    }
}

impl Live {
    pub fn new(limits: LiveLimits) -> Self {
        let most = Room {
            bytes: limits.max_bytes,
            events: limits.max_events,
        };
        Self(Arc::new(Hub {
            budget: Budget::new(most, limits.share),
            limits,
            groups: Mutex::default(),
        }))
    }

    /// Describe a feed of `E`; [`FeedBuilder::open`] creates it. `name` groups
    /// feeds of one kind in metrics, for example every chat room, so it must
    /// not be built from request data.
    pub fn feed<E: serde::Serialize>(&self, name: &'static str) -> FeedBuilder<E> {
        FeedBuilder {
            hub: self.0.clone(),
            name,
            events: 1024,
            bytes: 256 * 1024,
            event_bytes: 16 * 1024,
            closes: false,
            #[cfg(feature = "websocket")]
            compressed: false,
            shape: Shape::Log,
            merge: None,
            event: PhantomData,
        }
    }

    /// Describe a log of `T`; [`LogBuilder::open`] creates it. As for a feed,
    /// `name` groups logs of one kind in metrics.
    pub fn log<T: Clone + Send + 'static>(&self, name: &'static str) -> LogBuilder<T> {
        LogBuilder {
            hub: self.0.clone(),
            name,
            events: 1024,
            bytes: 256 * 1024,
            reserved: 0,
            value: PhantomData,
        }
    }

    /// Bytes of kept events, including the room reserved for new ones.
    pub fn bytes(&self) -> usize {
        self.0.budget.charged().bytes
    }

    /// The state of every kind of feed and log, by name. It visits every follower
    /// once. A log has none, and counts what was appended as published.
    pub fn snapshot(&self) -> Vec<(&'static str, LiveSample)> {
        let groups: Vec<_> = lock(&self.0.groups)
            .by_name
            .iter()
            .map(|(name, group)| {
                let feeds: Vec<_> = group.feeds.values().filter_map(Weak::upgrade).collect();
                (*name, group.counters.clone(), feeds)
            })
            .collect();
        groups
            .into_iter()
            .map(|(name, counters, feeds)| {
                let load = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
                let mut sample = LiveSample {
                    feeds: feeds.len() as u64,
                    published: load(&counters.published),
                    delivered: load(&counters.delivered),
                    skipped: load(&counters.skipped),
                    ended: std::array::from_fn(|index| load(&counters.ended[index])),
                    ..LiveSample::default()
                };
                for feed in feeds {
                    feed.sample(&mut sample);
                }
                (name, sample)
            })
            .collect()
    }

    /// Put the current state into `metrics`, for example before a scrape. There
    /// is no automatic sampling.
    pub fn record(&self, metrics: &Metrics) -> Result<(), MetricsError> {
        for (name, sample) in self.snapshot() {
            metrics
                .operation(OperationKind::Live, name)?
                .record_live(sample)?;
        }
        Ok(())
    }
}

impl fmt::Debug for Live {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Live")
            .field("limits", &self.0.limits)
            .field("bytes", &self.bytes())
            .finish_non_exhaustive()
    }
}

/// Why a feed or log could not be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LiveError {
    #[error("invalid feed or log: {0}")]
    Invalid(&'static str),
    #[error("the limits of all live feeds and logs are reached")]
    Full,
}

impl From<LiveError> for ApiError {
    fn from(error: LiveError) -> Self {
        match error {
            LiveError::Full => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "live_capacity",
                "No further stream can be opened now.",
            ),
            LiveError::Invalid(_) => Self::unexpected(error),
        }
    }
}

/// How a feed keeps its events and what a slow follower gets.
///
/// Unless told otherwise every event matters: a follower that falls behind the
/// kept events is ended with a reason and follows again from a new snapshot.
#[must_use = "a feed exists once it is opened"]
pub struct FeedBuilder<E> {
    hub: Arc<Hub>,
    name: &'static str,
    events: usize,
    bytes: usize,
    event_bytes: usize,
    closes: bool,
    #[cfg(feature = "websocket")]
    compressed: bool,
    shape: Shape<E>,
    merge: Option<Merge>,
    event: PhantomData<fn(E)>,
}

impl<E: serde::Serialize> FeedBuilder<E> {
    /// Keep at most this many events and bytes for followers that are behind or
    /// come back. 1024 events and 256 KiB unless set.
    pub fn replay(mut self, events: usize, bytes: usize) -> Self {
        self.events = events;
        self.bytes = bytes;
        self
    }

    /// The largest encoded event, 16 KiB unless set. It also is what every feed
    /// reserves, and it must fit the connections that follow.
    pub fn max_event_bytes(mut self, bytes: usize) -> Self {
        self.event_bytes = bytes;
        self
    }

    /// Only the newest event matters. A new one replaces the one before it.
    pub fn latest(self) -> Self {
        self.latest_by(|_| String::new())
    }

    /// Only the newest event of each key matters, for example the price of each
    /// article. A new one replaces the kept one of the same key at once, so a
    /// follower that is behind skips what is outdated, and a returning one
    /// resumes for as long as the keys fit. Keys have at most 256 bytes.
    pub fn latest_by<K: Into<String>>(
        mut self,
        key: impl Fn(&E) -> K + Send + Sync + 'static,
    ) -> Self {
        self.shape = Shape::Latest(Box::new(move |event| key(event).into()));
        self.merge = None;
        self
    }

    /// Once a follower has more than `behind` events waiting, send them joined.
    /// `join` adds the later event to the earlier one, or gives it back when the
    /// two cannot be one; the later one then starts the next message. It runs
    /// for each slow follower, on its connection, over at most 256 events and
    /// `max_event_bytes` at a time.
    pub fn merge(
        mut self,
        behind: usize,
        join: impl Fn(&mut E, E) -> Option<E> + Send + Sync + 'static,
    ) -> Self
    where
        E: serde::de::DeserializeOwned,
    {
        self.shape = Shape::Log;
        self.merge = Some(Merge::new(behind, join));
        self
    }

    /// Close the whole connection of a follower that falls behind the kept
    /// events, instead of ending only its subscription.
    pub fn close_connections_behind(mut self) -> Self {
        self.closes = true;
        self
    }

    /// Compress its events where the socket and the client allow it; see
    /// `OperationSocket::compression`. Each event is compressed once for all its
    /// followers, when the first of them needs it. An event of which there is a
    /// compressed form counts twice in [`replay`](Self::replay). Server-sent
    /// events are not compressed.
    ///
    /// Not for events that join a secret with something one of the followers, or
    /// anybody else, can choose; see [`Operation::compressed`].
    ///
    /// [`Operation::compressed`]: crate::operations::Operation::compressed
    #[cfg(feature = "websocket-compression")]
    pub fn compressed(mut self) -> Self {
        self.compressed = true;
        self
    }

    /// Create the feed. It lives until its last clone is dropped; followers then
    /// receive what is kept and are ended.
    pub fn open(self) -> Result<Feed<E>, LiveError> {
        Feed::open(self)
    }
}

/// Why a subscription ended, as its follower is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub(crate) cause: LiveEnd,
    code: Cow<'static, str>,
    detail: Cow<'static, str>,
}

impl Ended {
    pub(crate) const fn new(cause: LiveEnd, code: &'static str, detail: &'static str) -> Self {
        Self {
            cause,
            code: Cow::Borrowed(code),
            detail: Cow::Borrowed(detail),
        }
    }

    #[cfg(feature = "websocket")]
    pub(crate) const CANCELLED: Self = Self::new(
        LiveEnd::Client,
        "cancelled",
        "The subscription was cancelled.",
    );
    pub(crate) const SHUTDOWN: Self = Self::new(
        LiveEnd::Shutdown,
        "shutting_down",
        "The server is shutting down.",
    );
    const CLOSED: Self = Self::new(
        LiveEnd::Application,
        "stream_closed",
        "The stream has ended.",
    );
    const BEHIND: Self = Self::new(
        LiveEnd::Behind,
        "too_far_behind",
        "Events were dropped before they could be sent. Follow again.",
    );
    const OUTRUN: Self = Self::new(
        LiveEnd::Behind,
        "snapshot_outrun",
        "The events after the snapshot were dropped before it arrived. The stream keeps too few.",
    );
    pub(crate) const LOST: Self = Self::new(
        LiveEnd::Lost,
        "event_lost",
        "An event could not be sent. Follow again.",
    );

    pub(crate) const EXPIRED: Self = Self::new(
        LiveEnd::Disconnected,
        "connection_expired",
        "The connection reached its lifetime. Connect again.",
    );
    pub(crate) const CONNECTION: Self = Self::new(
        LiveEnd::Disconnected,
        "connection_closed",
        "The connection was closed.",
    );
    pub(crate) const UNREADABLE: Self = Self::new(
        LiveEnd::Lost,
        "event_unreadable",
        "The event is not of the expected type.",
    );

    pub(crate) fn application(
        code: impl Into<Cow<'static, str>>,
        detail: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            cause: LiveEnd::Application,
            code: code.into(),
            detail: detail.into(),
        }
    }

    pub fn code(&self) -> &str {
        &self.code
    }
    pub fn detail(&self) -> &str {
        &self.detail
    }
    /// The fixed category metrics use.
    pub fn cause(&self) -> LiveEnd {
        self.cause
    }
}

/// A place in one stream: everything up to and including event `seq`.
///
/// Written `stream:seq`, for example as the id of a server-sent event. A stream
/// has a new random name each time its feed is opened, so a position from
/// before a restart is recognized instead of misread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    stream: Arc<str>,
    seq: u64,
}

impl Position {
    pub fn stream(&self) -> &str {
        &self.stream
    }
    pub fn seq(&self) -> u64 {
        self.seq
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.stream, self.seq)
    }
}

/// Why a position could not be resumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Restart {
    /// It belongs to another stream, for example from before a restart.
    StreamChanged,
    /// The events after it are no longer kept.
    TooOld,
    /// The stream has not come that far.
    Ahead,
}

impl fmt::Display for Restart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::StreamChanged => "stream_changed",
            Self::TooOld => "too_old",
            Self::Ahead => "ahead",
        })
    }
}

/// The last event a client has, in its own words. Made from `stream:seq`, from
/// `(stream, seq)` or from a [`Position`]; text of another form is a position in
/// no stream.
#[derive(Clone, Copy, Debug)]
pub struct After<'a> {
    stream: &'a str,
    seq: u64,
}

impl After<'_> {
    fn check(&self, stream: &str, head: u64, dropped: u64) -> Result<(), Restart> {
        if self.stream != stream {
            Err(Restart::StreamChanged)
        } else if self.seq > head {
            Err(Restart::Ahead)
        } else if self.seq < dropped {
            Err(Restart::TooOld)
        } else {
            Ok(())
        }
    }
}

impl<'a> From<&'a str> for After<'a> {
    fn from(text: &'a str) -> Self {
        text.rsplit_once(':')
            .and_then(|(stream, seq)| Some((stream, seq.parse().ok()?)))
            .unwrap_or(("", 0))
            .into()
    }
}

impl<'a> From<(&'a str, u64)> for After<'a> {
    fn from((stream, seq): (&'a str, u64)) -> Self {
        Self { stream, seq }
    }
}

impl<'a> From<&'a Position> for After<'a> {
    fn from(position: &'a Position) -> Self {
        (&*position.stream, position.seq).into()
    }
}
