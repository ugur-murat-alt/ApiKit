//! The kept events of one feed or log, and the room all of them share.
//!
//! Locks, in the order they are taken: [`Budget::trimming`], the state of one
//! feed or log, which holds its [`Shelf`], and [`Budget::queues`]. The states of
//! two are never held together. Removed values are handed out, so that their
//! `Drop`, which may be the application's, runs under none of these.
use super::{lock, LiveSample, Share};
use std::{
    collections::BTreeMap,
    ops::Bound,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Room {
    pub(super) bytes: usize,
    pub(super) events: usize,
}

impl Room {
    fn max(self, other: Self) -> Self {
        Self {
            bytes: self.bytes.max(other.bytes),
            events: self.events.max(other.events),
        }
    }

    /// What this has more than `other`.
    fn beyond(self, other: Self) -> Self {
        Self {
            bytes: self.bytes.saturating_sub(other.bytes),
            events: self.events.saturating_sub(other.events),
        }
    }

    fn fits(self, other: Self) -> bool {
        self.bytes <= other.bytes && self.events <= other.events
    }

    fn of(self, kind: Kind) -> usize {
        match kind {
            Kind::Bytes => self.bytes,
            Kind::Events => self.events,
        }
    }
}

/// What is bounded.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Bytes,
    Events,
}

impl Kind {
    const ALL: [Self; 2] = [Self::Bytes, Self::Events];
}

#[derive(Default)]
struct Sum {
    bytes: AtomicUsize,
    events: AtomicUsize,
}

impl Sum {
    fn get(&self) -> Room {
        Room {
            bytes: self.bytes.load(Ordering::Relaxed),
            events: self.events.load(Ordering::Relaxed),
        }
    }

    fn add(&self, room: Room) {
        self.bytes.fetch_add(room.bytes, Ordering::Relaxed);
        self.events.fetch_add(room.events, Ordering::Relaxed);
    }

    fn subtract(&self, room: Room) {
        self.bytes.fetch_sub(room.bytes, Ordering::Relaxed);
        self.events.fetch_sub(room.events, Ordering::Relaxed);
    }

    fn try_add(&self, room: Room, most: Room) -> bool {
        let take = |sum: &AtomicUsize, more: usize, most: usize| {
            // Nothing always fits, also when `grow` has exceeded the bound.
            let add = |used: usize| used.checked_add(more).filter(|used| *used <= most);
            more == 0
                || sum
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, add)
                    .is_ok()
        };
        if !take(&self.bytes, room.bytes, most.bytes) {
            return false;
        }
        let taken = take(&self.events, room.events, most.events);
        if !taken {
            self.bytes.fetch_sub(room.bytes, Ordering::Relaxed);
        }
        taken
    }
}

/// A feed or log, as the others see it.
pub(super) trait Member: Send + Sync {
    /// Give the oldest event away, unless the queue of `kind` has an outdated
    /// `age` for it: that is corrected then. The accounts are settled afterwards;
    /// the value is still to be dropped.
    fn give_up(&self, kind: Kind, age: u64) -> Value;
    fn sample(&self, sample: &mut LiveSample);
}

/// A value of whatever type, only to be dropped.
pub(super) type Value = Option<Box<dyn Send>>;

/// By age.
type Queue = BTreeMap<u64, Weak<dyn Member>>;

pub(super) struct Budget {
    most: Room,
    share: Share,
    charged: Sum,
    /// All reservations. Counted for [`Share::OldestFirst`] only.
    reserved: Sum,
    clock: AtomicU64,
    /// For each [`Kind`] those that use more of it than they have reserved, by the
    /// age of their oldest event or, if that one has gone meanwhile, of an earlier
    /// one. Apart, so that nobody looks for bytes among those that have none.
    queues: Mutex<[Queue; 2]>,
    trimming: Mutex<()>,
}

impl Budget {
    pub(super) fn new(most: Room, share: Share) -> Self {
        Self {
            most,
            share,
            charged: Sum::default(),
            reserved: Sum::default(),
            clock: AtomicU64::new(0),
            queues: Mutex::default(),
            trimming: Mutex::default(),
        }
    }

    pub(super) fn charged(&self) -> Room {
        self.charged.get()
    }

    /// Reserve `room` for a new feed or log. Call [`Self::trim`] afterwards.
    pub(super) fn open(&self, room: Room) -> bool {
        match self.share {
            Share::Own => self.charged.try_add(room, self.most),
            Share::OldestFirst => {
                // Kept events make room for it, other reservations do not.
                let fits = self.reserved.try_add(room, self.most);
                if fits {
                    self.charged.add(room);
                }
                fits
            }
        }
    }

    /// Its [`Shelf::retire`] has given back what was charged.
    pub(super) fn close(&self, room: Room) {
        if self.share == Share::OldestFirst {
            self.reserved.subtract(room);
        }
    }

    /// Change what a shelf is charged for, unless there is no room for it.
    fn change(&self, charged: &mut Room, needed: Room, reserved: Room) -> bool {
        let more = needed.beyond(*charged);
        match self.share {
            Share::Own => {
                if more != Room::default() && !self.charged.try_add(more, self.most) {
                    return false;
                }
            }
            Share::OldestFirst => {
                // With everything given away that can be.
                let others = self.reserved.get().beyond(reserved);
                if !needed.fits(self.most.beyond(others)) {
                    return false;
                }
                self.charged.add(more);
            }
        }
        self.charged.subtract(charged.beyond(needed));
        *charged = needed;
        true
    }

    #[cfg(all(test, feature = "websocket"))]
    pub(super) fn is_unused(&self) -> bool {
        let sums = [self.charged.get(), self.reserved.get()];
        sums == [Room::default(); 2] && lock(&self.queues).iter().all(BTreeMap::is_empty)
    }

    /// The bounds that are exceeded.
    fn over(&self) -> impl Iterator<Item = Kind> + '_ {
        let charged = self.charged.get();
        let over = move |kind: &Kind| charged.of(*kind) > self.most.of(*kind);
        Kind::ALL.into_iter().filter(over)
    }

    /// Under [`Share::OldestFirst`]: drop the oldest events of all until the
    /// rest fits. The caller holds no lock of this module.
    pub(super) fn trim(&self) {
        if self.share == Share::OldestFirst {
            while let Some(left) = self.trim_once() {
                drop(left);
            }
        }
    }

    /// One step. What it returns is dropped after the lock is released: a value
    /// of the application, and perhaps the last handle of a feed.
    fn trim_once(&self) -> Option<(Value, Option<Arc<dyn Member>>)> {
        // Most of the time there is nothing to do, or somebody else has done it.
        self.over().next()?;
        let _trimming = lock(&self.trimming);
        let (kind, age, member) = {
            let mut queues = lock(&self.queues);
            let oldest = |kind: Kind| Some((kind, *queues[kind as usize].first_key_value()?.0));
            let (kind, age) = self.over().filter_map(oldest).min_by_key(|it| it.1)?;
            let queue = &mut queues[kind as usize];
            let member = queue.get(&age).and_then(Weak::upgrade);
            if member.is_none() {
                // It is just being dropped.
                queue.remove(&age);
            }
            (kind, age, member)
        };
        let value = member.as_ref().and_then(|it| it.give_up(kind, age));
        Some((value, member))
    }
}

pub(super) struct Limits {
    pub(super) most: Room,
    /// Nobody else can take this away.
    pub(super) reserved: Room,
    /// The newest event stays, even when it has outgrown the reservation.
    pub(super) keeps_newest: bool,
}

struct Kept<V> {
    value: V,
    bytes: usize,
    age: u64,
}

pub(super) struct Shelf<V> {
    limits: Limits,
    /// The number of the newest event.
    head: u64,
    /// The newest event that is neither kept nor replaced by a kept one. Whoever
    /// is before it would miss something.
    dropped: u64,
    kept: BTreeMap<u64, Kept<V>>,
    bytes: usize,
    charged: Room,
    /// Its places in [`Budget::queues`].
    queued: [Option<u64>; 2],
}

impl<V> Shelf<V> {
    /// [`Budget::open`] has reserved the room.
    pub(super) fn new(limits: Limits) -> Self {
        Self {
            head: 0,
            dropped: 0,
            kept: BTreeMap::new(),
            bytes: 0,
            charged: limits.reserved,
            queued: [None; 2],
            limits,
        }
    }

    pub(super) fn limits(&self) -> &Limits {
        &self.limits
    }
    pub(super) fn head(&self) -> u64 {
        self.head
    }
    pub(super) fn dropped(&self) -> u64 {
        self.dropped
    }
    pub(super) fn oldest(&self) -> Option<u64> {
        self.kept.first_key_value().map(|(seq, _)| *seq)
    }

    pub(super) fn used(&self) -> Room {
        Room {
            bytes: self.bytes,
            events: self.kept.len(),
        }
    }

    /// Events after `cursor`: number, value, bytes.
    pub(super) fn after(&self, cursor: u64) -> impl Iterator<Item = (u64, &V, usize)> {
        self.kept
            .range((Bound::Excluded(cursor), Bound::Unbounded))
            .map(|(seq, kept)| (*seq, &kept.value, kept.bytes))
    }

    /// Remove an event that a later one replaces.
    pub(super) fn remove(&mut self, seq: u64) -> Option<V> {
        let kept = self.kept.remove(&seq)?;
        self.bytes -= kept.bytes;
        Some(kept.value)
    }

    fn drop_oldest(&mut self) -> Option<V> {
        let seq = self.oldest()?;
        self.dropped = seq;
        self.remove(seq)
    }

    /// Give `events` events their numbers without keeping them. What is before
    /// them is of no use then.
    pub(super) fn pass(&mut self, budget: &Budget, events: u64, gone: impl FnMut(V)) {
        self.head += events;
        self.dropped = self.head;
        self.bytes = 0;
        let kept = std::mem::take(&mut self.kept);
        self.settle(budget);
        kept.into_values().map(|kept| kept.value).for_each(gone);
    }

    /// Number an event and keep it if there is room. Only events of this shelf
    /// go for it here; [`Budget::trim`] follows once the state is unlocked.
    pub(super) fn push(
        &mut self,
        budget: &Budget,
        value: V,
        bytes: usize,
        mut gone: impl FnMut(V),
        me: impl Fn() -> Weak<dyn Member>,
    ) {
        let most = self.limits.most;
        if bytes > most.bytes {
            self.pass(budget, 1, &mut gone);
            return gone(value);
        }
        while self.kept.len() >= most.events || self.bytes > most.bytes - bytes {
            let Some(old) = self.drop_oldest() else { break };
            gone(old);
        }
        loop {
            let needed = Room {
                bytes: self.bytes + bytes,
                events: self.kept.len() + 1,
            }
            .max(self.limits.reserved);
            if budget.change(&mut self.charged, needed, self.limits.reserved) {
                break;
            }
            let Some(old) = self.drop_oldest() else {
                self.pass(budget, 1, &mut gone);
                return gone(value);
            };
            gone(old);
        }
        self.head += 1;
        self.bytes += bytes;
        let age = match budget.share {
            Share::Own => 0,
            Share::OldestFirst => budget.clock.fetch_add(1, Ordering::Relaxed),
        };
        self.kept.insert(self.head, Kept { value, bytes, age });
        self.enlist(budget, me);
    }

    /// The event `seq` takes `more` bytes than it was kept with, if it is the
    /// one `same` means.
    #[cfg(feature = "websocket")]
    pub(super) fn grow(
        &mut self,
        budget: &Budget,
        seq: u64,
        more: usize,
        same: impl FnOnce(&V) -> bool,
        me: impl Fn() -> Weak<dyn Member>,
    ) {
        let Some(kept) = self.kept.get_mut(&seq).filter(|kept| same(&kept.value)) else {
            return;
        };
        kept.bytes += more;
        self.bytes += more;
        let needed = self.used().max(self.limits.reserved);
        // The bytes exist already; the next publication or `trim` makes up for it.
        budget.charged.add(needed.beyond(self.charged));
        self.charged = self.charged.max(needed);
        self.enlist(budget, me);
    }

    /// Give back what is not used any more.
    fn settle(&mut self, budget: &Budget) {
        let needed = self.used().max(self.limits.reserved);
        budget.charged.subtract(self.charged.beyond(needed));
        self.charged = needed;
    }

    /// Whether others gain anything of `kind` when it drops its oldest event.
    fn gives(&self, kind: Kind) -> bool {
        self.kept.len() > usize::from(self.limits.keeps_newest)
            && self.used().of(kind) > self.limits.reserved.of(kind)
    }

    fn oldest_age(&self) -> Option<u64> {
        self.kept.first_key_value().map(|(_, kept)| kept.age)
    }

    fn enlist(&mut self, budget: &Budget, me: impl Fn() -> Weak<dyn Member>) {
        if budget.share == Share::Own {
            return;
        }
        for kind in Kind::ALL {
            let place = kind as usize;
            let is_bounded = budget.most.of(kind) < usize::MAX;
            if is_bounded && self.queued[place].is_none() && self.gives(kind) {
                self.queued[place] = self.oldest_age();
                if let Some(age) = self.queued[place] {
                    lock(&budget.queues)[place].insert(age, me());
                }
            }
        }
    }

    /// The part of [`Member::give_up`] under the state's lock.
    pub(super) fn give_up(&mut self, budget: &Budget, kind: Kind, age: u64) -> Option<V> {
        let place = kind as usize;
        if self.queued[place] != Some(age) {
            // Retired meanwhile, and so no longer in the queue.
            return None;
        }
        let mut value = None;
        if self.oldest_age() == Some(age) && self.gives(kind) {
            value = self.drop_oldest();
            self.settle(budget);
        }
        self.queued[place] = self.oldest_age().filter(|_| self.gives(kind));
        let queue = &mut lock(&budget.queues)[place];
        let me = queue.remove(&age);
        if let (Some(age), Some(me)) = (self.queued[place], me) {
            queue.insert(age, me);
        }
        value
    }

    /// Give everything back. Nothing may be pushed afterwards.
    #[must_use = "dropped after the lock is released"]
    pub(super) fn retire(&mut self, budget: &Budget) -> impl Sized + use<V> {
        for (place, queued) in self.queued.iter_mut().enumerate() {
            if let Some(age) = queued.take() {
                lock(&budget.queues)[place].remove(&age);
            }
        }
        budget.charged.subtract(std::mem::take(&mut self.charged));
        self.bytes = 0;
        std::mem::take(&mut self.kept)
    }
}
