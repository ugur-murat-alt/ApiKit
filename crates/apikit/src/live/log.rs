//! A numbered log of the application's own values.
//!
//! Locks: `writer` serializes appends and is the only one the application's
//! function runs under. `state` is held to read or to change, so neither readers
//! nor others that need room ever wait for that function. The order is `writer`,
//! `state`; what a full budget then requires happens after both are released.
use super::{
    lock,
    shelf::{Kind, Limits, Member, Room, Shelf, Value},
    After, Counters, Hub, LiveError, LiveSample, Position, Restart, MAX_EVENTS,
};
use std::{
    fmt,
    marker::PhantomData,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard, Weak,
    },
};

/// How much a [`Log`] keeps. Made by [`Live::log`](super::Live::log).
#[must_use = "a log exists once it is opened"]
pub struct LogBuilder<T> {
    pub(super) hub: Arc<Hub>,
    pub(super) name: &'static str,
    pub(super) events: usize,
    pub(super) bytes: usize,
    pub(super) reserved: usize,
    pub(super) value: PhantomData<fn(T)>,
}

impl<T: Clone + Send + 'static> LogBuilder<T> {
    /// Keep at most this many events and bytes. 1024 events and 256 KiB unless
    /// set. A larger event is not kept, and nothing before it.
    pub fn keep(mut self, events: usize, bytes: usize) -> Self {
        self.events = events;
        self.bytes = bytes;
        self
    }

    /// Set so many bytes of [`LiveLimits::max_bytes`](super::LiveLimits::max_bytes)
    /// aside for this log, and room for one event. Nothing unless set: the log
    /// then lives on what the others leave, which may be nothing at all.
    pub fn reserve(mut self, bytes: usize) -> Self {
        self.reserved = bytes;
        self
    }

    pub fn open(self) -> Result<Log<T>, LiveError> {
        if !(1..=MAX_EVENTS).contains(&self.events) || self.reserved > self.bytes {
            return Err(LiveError::Invalid(
                "a log keeps 1..=1000000 events and reserves no more bytes than it keeps",
            ));
        }
        let reserved = Room {
            bytes: self.reserved,
            events: usize::from(self.reserved > 0),
        };
        let core = self
            .hub
            .enter(self.name, reserved, |id, stream, counters| {
                Arc::new(Core {
                    id,
                    name: self.name,
                    stream,
                    hub: self.hub.clone(),
                    counters,
                    reserved,
                    writer: Mutex::new(()),
                    writing: AtomicUsize::new(0),
                    state: Mutex::new(Shelf::new(Limits {
                        most: Room {
                            bytes: self.bytes,
                            events: self.events,
                        },
                        reserved,
                        keeps_newest: false,
                    })),
                })
            })?;
        let log = Log(core);
        log.0.hub.budget.trim();
        Ok(log)
    }
}

/// Numbered events of a server that distributes them itself.
///
/// It numbers, keeps the newest, and tells a client that returns what it missed or
/// why that is impossible. It has no followers and wakes nobody: the application
/// encodes, sends and decides who may read. [`Feed`](super::Feed) does all of that
/// and is on the same ground.
///
/// ```
/// use apikit_rs::live::{Live, LiveLimits};
/// use std::sync::Arc;
///
/// let live = Live::new(LiveLimits::default());
/// let log = live.log::<Arc<str>>("rooms").keep(500, 256 * 1024).open()?;
/// log.append(|batch| {
///     for word in ["hello", "world"] {
///         let text: Arc<str> = format!("{} {word}", batch.next_seq()).into();
///         let bytes = text.len();
///         batch.push(text, bytes);
///     }
///     Ok::<_, std::fmt::Error>(())
/// })?;
///
/// let state = log.state();
/// let page = log.read((state.position.stream(), 1), 100, 64 * 1024)?;
/// assert_eq!(page.events, [(2, "2 world".into())]);
/// assert!(!page.more);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # One order for everybody
///
/// Append and hand out under one lock of the application, and let a client that
/// returns read the last page and take its place under the same lock. Then nobody
/// misses an event or gets one twice. Nothing may be sent from within
/// [`append`](Self::append): it can still fail, and the number would be used again.
///
/// # Locks
///
/// All methods wait only for short work and may be called under a lock of the
/// application. In return the application's code that runs in here has rules:
///
/// - The function given to `append` runs while other appends to this log wait.
///   It must not take a lock that is held anywhere around an `append`. It must not
///   append to this log; that panics. If such functions append to other logs, those
///   need one order in the whole program, as locks do.
/// - `T::clone` runs under the log's lock in [`read`](Self::read). It should be
///   cheap, as for an `Arc`, and must not use any log.
/// - `T::drop` runs under no lock of this package, but in whatever call removes the
///   value. Under [`Share::OldestFirst`](super::Share::OldestFirst) that can be any
///   that needs room: an `append` to another log, publishing to a feed, opening a feed
///   or log, or a connection that sends an event. It must not take a lock that is held
///   around one of these.
///
/// A panic in any of them leaves all logs and feeds in order. One in the function or
/// in `T::clone` changes nothing. One in `T::drop` comes out of the call that removed
/// the value, although that call has done its work: do not repeat it. When a second
/// value panics meanwhile the process ends, as always in Rust.
///
/// # End
///
/// Dropping the log ends it and gives its share back at once. To share it, put it
/// into an `Arc`; the last handle counts then.
pub struct Log<T>(Arc<Core<T>>);

struct Core<T> {
    id: u64,
    name: &'static str,
    stream: Arc<str>,
    hub: Arc<Hub>,
    counters: Arc<Counters>,
    reserved: Room,
    writer: Mutex<()>,
    /// The thread that appends, to tell a mistake from waiting for ever.
    writing: AtomicUsize,
    state: Mutex<Shelf<T>>,
}

/// Different for all threads that exist at the same time, and never 0.
fn this_thread() -> usize {
    thread_local!(static MARK: u8 = const { 0 });
    MARK.with(|mark| std::ptr::from_ref(mark) as usize)
}

struct Writing<'a> {
    thread: &'a AtomicUsize,
    _guard: MutexGuard<'a, ()>,
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        self.thread.store(0, Ordering::Relaxed);
    }
}

impl<T> Core<T> {
    fn write(&self) -> Writing<'_> {
        let thread = this_thread();
        // Nobody else stores this value.
        assert!(
            self.writing.load(Ordering::Relaxed) != thread,
            "the function given to Log::append appends to the same log"
        );
        let guard = lock(&self.writer);
        self.writing.store(thread, Ordering::Relaxed);
        Writing {
            thread: &self.writing,
            _guard: guard,
        }
    }

    fn describe(&self, shelf: &Shelf<T>) -> LogState {
        let used = shelf.used();
        LogState {
            position: Position {
                stream: self.stream.clone(),
                seq: shelf.head(),
            },
            oldest: shelf.oldest(),
            events: used.events,
            bytes: used.bytes,
        }
    }
}

impl<T: Send + 'static> Member for Core<T> {
    fn give_up(&self, kind: Kind, age: u64) -> Value {
        let value = lock(&self.state).give_up(&self.hub.budget, kind, age)?;
        Some(Box::new(value))
    }

    fn sample(&self, sample: &mut LiveSample) {
        let used = lock(&self.state).used();
        sample.kept_events += used.events as u64;
        sample.kept_bytes += used.bytes as u64;
    }
}

/// The events of one [`Log::append`], until it succeeds.
pub struct Batch<'a, T> {
    stream: &'a str,
    next: u64,
    values: Vec<(T, usize)>,
}

impl<T> Batch<'_, T> {
    /// The name of the log's stream, as in its positions.
    pub fn stream(&self) -> &str {
        self.stream
    }

    /// The number the next pushed event gets.
    pub fn next_seq(&self) -> u64 {
        self.next
    }

    /// Add an event that counts `bytes` bytes, and get its number. The count is
    /// the application's. It does not include the log's own part, about 100 bytes for
    /// each event, nor the compressed form of an `EncodedText`.
    pub fn push(&mut self, value: T, bytes: usize) -> u64 {
        self.values.push((value, bytes));
        self.next += 1;
        self.next - 1
    }
}

/// What a [`Log`] has at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LogState {
    /// The newest event, whether it is kept or not.
    pub position: Position,
    /// The number of the oldest kept event.
    pub oldest: Option<u64>,
    /// Kept events, and the bytes they count.
    pub events: usize,
    pub bytes: usize,
}

/// Events after a position, from [`Log::read`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Page<T> {
    /// Numbers and values without a gap. Empty when there is nothing newer.
    pub events: Vec<(u64, T)>,
    /// Whether the log has further events after these.
    pub more: bool,
    /// The log at the moment of reading.
    pub state: LogState,
}

/// Why [`Log::read`] returned no events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    /// The client has to begin anew.
    #[error("the position cannot be resumed: {0}")]
    Restart(Restart),
    /// The next event is there, but alone exceeds the bytes asked for.
    #[error("event {seq} has {bytes} bytes, more than asked for")]
    TooLarge { seq: u64, bytes: usize },
}

impl<T: Clone + Send + 'static> Log<T> {
    /// Append the events `write` pushes, all or none.
    ///
    /// `write` knows the number of each event before it makes it, and nobody else
    /// gets the same. When it fails or panics neither numbers nor events have
    /// changed. Otherwise all of them appear at once, and none that it did not name
    /// is in between.
    ///
    /// An event for which there is no room still takes its number, and nothing up to
    /// it is kept: a client that needs it gets [`Restart::TooOld`]. Those that are
    /// connected can still be sent it.
    pub fn append<R, E>(
        &self,
        write: impl FnOnce(&mut Batch<'_, T>) -> Result<R, E>,
    ) -> Result<R, E> {
        let core = &self.0;
        let budget = &core.hub.budget;
        // Declared before the locks and so dropped after them.
        let mut gone = Vec::new();
        let mut batch = Batch {
            stream: &core.stream,
            next: 0,
            values: Vec::new(),
        };
        let result = {
            let _writing = core.write();
            batch.next = lock(&core.state).head() + 1;
            let result = write(&mut batch)?;
            let mut values = std::mem::take(&mut batch.values);
            let count = values.len() as u64;
            let mut shelf = lock(&core.state);
            // Nobody has to make room for what would push itself out.
            let most = shelf.limits().most;
            let (mut events, mut bytes) = (0, 0_usize);
            let kept = values.iter().rev().take_while(|(_, size)| {
                events += 1;
                bytes = bytes.saturating_add(*size);
                events <= most.events && bytes <= most.bytes
            });
            let passed = values.len() - kept.count();
            if passed > 0 {
                shelf.pass(budget, passed as u64, |value| gone.push(value));
                gone.extend(values.drain(..passed).map(|(value, _)| value));
            }
            for (value, bytes) in values {
                let me = || -> Weak<dyn Member> { Arc::<Core<T>>::downgrade(core) };
                shelf.push(budget, value, bytes, |value| gone.push(value), me);
            }
            core.counters.published.fetch_add(count, Ordering::Relaxed);
            result
        };
        budget.trim();
        Ok(result)
    }

    /// The events after a position: at most `max_events`, but at least one, and as
    /// many as together count at most `max_bytes`.
    ///
    /// The position is what the client says: `stream:seq` as text, both apart as
    /// `(stream, seq)`, or a [`Position`]. The values are clones, so an `Arc` or an
    /// `EncodedText` is shared and not copied.
    pub fn read<'a>(
        &self,
        after: impl Into<After<'a>>,
        max_events: usize,
        max_bytes: usize,
    ) -> Result<Page<T>, ReadError> {
        let after = after.into();
        let mut events = Vec::new();
        let shelf = lock(&self.0.state);
        after
            .check(&self.0.stream, shelf.head(), shelf.dropped())
            .map_err(ReadError::Restart)?;
        let mut bytes = 0_usize;
        let count = shelf
            .after(after.seq)
            .take(max_events.max(1))
            .take_while(|(_, _, size)| {
                bytes = bytes.saturating_add(*size);
                bytes <= max_bytes
            })
            .count();
        let mut rest = shelf.after(after.seq);
        events.reserve_exact(count);
        events.extend(
            rest.by_ref()
                .take(count)
                .map(|(seq, value, _)| (seq, value.clone())),
        );
        let next = rest.next();
        if let (0, Some((seq, _, bytes))) = (count, next) {
            return Err(ReadError::TooLarge { seq, bytes });
        }
        Ok(Page {
            events,
            more: next.is_some(),
            state: self.0.describe(&shelf),
        })
    }
}

impl<T> Log<T> {
    pub fn state(&self) -> LogState {
        self.0.describe(&lock(&self.0.state))
    }
}

impl<T> fmt::Debug for Log<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Log")
            .field("name", &self.0.name)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl<T> Drop for Log<T> {
    fn drop(&mut self) {
        let core = &self.0;
        // Somebody may be looking at the core, but nobody appends any more.
        let kept = lock(&core.state).retire(&core.hub.budget);
        core.hub.leave(core.name, core.id, core.reserved);
        drop(kept);
    }
}
