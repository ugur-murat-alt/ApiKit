//! How much was sent that the client has not confirmed yet.
//!
//! The operating system limits what it holds unsent itself, but a proxy, a
//! tunnel or a mobile network behind it takes megabytes and delivers them later.
//! The only word that comes back from the other end of all that is the answer to
//! a WebSocket ping. So pings are sent between the messages, and the answer to
//! one confirms all that was sent before it.
use crate::realtime::wire::Pace;
use std::{collections::VecDeque, time::Duration};
use tokio::time::Instant;

pub(super) struct Window {
    limit: u64,
    pace: Pace,
    sent: u64,
    confirmed: u64,
    /// The numbers of the pings on their way, each with what was sent before it.
    marks: VecDeque<(u64, u64)>,
    /// When the client last confirmed something, or could have begun to.
    moved: Instant,
}

impl Window {
    pub(super) fn new(limit: usize, pace: Pace) -> Self {
        Self {
            limit: limit as u64,
            pace,
            sent: 0,
            confirmed: 0,
            marks: VecDeque::new(),
            moved: Instant::now(),
        }
    }

    pub(super) fn sent(&mut self, bytes: usize) {
        self.sent += bytes as u64;
    }

    /// The last messages were so much shorter on the network. No ping has been
    /// sent behind them yet.
    pub(super) fn saved(&mut self, bytes: usize) {
        self.sent -= bytes as u64;
    }

    /// What the client has not confirmed.
    pub(super) fn ahead(&self) -> u64 {
        self.sent - self.confirmed
    }

    pub(super) fn confirmed(&self) -> u64 {
        self.confirmed
    }

    pub(super) fn is_full(&self) -> bool {
        self.ahead() >= self.limit
    }

    /// A quarter of the window is one step, so confirmations arrive while there
    /// is still room.
    pub(super) fn wants_ping(&self) -> bool {
        let marked = self.marks.back().map_or(self.confirmed, |mark| mark.1);
        let unmarked = self.sent - marked;
        unmarked >= (self.limit / 4).max(1) || (unmarked > 0 && self.is_full())
    }

    pub(super) fn pinged(&mut self, number: u64) {
        if self.marks.is_empty() {
            self.moved = Instant::now();
        }
        self.marks.push_back((number, self.sent));
    }

    /// A client may answer only the newest of several pings.
    pub(super) fn answered(&mut self, number: u64) {
        while let Some((_, sent)) = self.marks.pop_front_if(|mark| mark.0 <= number) {
            self.confirmed = sent;
            self.moved = Instant::now();
        }
    }

    /// The answer is behind something the client itself is sending.
    pub(super) fn wait(&mut self, now: Instant) {
        self.moved = now;
    }

    /// The client was busy sending this, with the answer behind it. It earns the
    /// time that takes at the slowest accepted pace and no more, or a client that
    /// always has a word to say need never confirm anything.
    pub(super) fn received(&mut self, bytes: usize, now: Instant) {
        let earned = self.pace.deadline(self.moved, bytes as u64, Duration::ZERO);
        self.moved = earned.min(now);
    }

    /// When the next confirmation has to be here, for a client that takes data
    /// at the slowest accepted pace. `None` when no data is ahead of the next
    /// answer: that one is a mere sign of life.
    pub(super) fn deadline(&self, patience: Duration) -> Option<Instant> {
        let (_, sent) = self.marks.front()?;
        let ahead = sent - self.confirmed;
        (ahead > 0).then(|| self.pace.deadline(self.moved, ahead, patience))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACE: Pace = Pace(16 * 1024);

    #[tokio::test(start_paused = true)]
    async fn one_answer_confirms_all_before_it() {
        let mut window = Window::new(400, PACE);
        assert!(!window.wants_ping() && window.deadline(Duration::ZERO).is_none());
        window.sent(99);
        assert!(!window.wants_ping());
        window.sent(1);
        assert!(window.wants_ping());
        window.pinged(1);
        assert!(!window.wants_ping());
        window.sent(150);
        window.pinged(3);
        window.sent(150);
        assert!(window.is_full());
        // The bytes behind the last ping need one of their own to get free.
        window.pinged(4);
        window.answered(0);
        assert!(window.is_full());
        window.answered(3);
        assert!(!window.is_full());
        assert_eq!(window.confirmed, 250);
        window.sent(260);
        assert!(window.is_full() && window.wants_ping());
        window.answered(4);
        assert_eq!(window.confirmed, 400);
        assert!(window.deadline(Duration::ZERO).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_client_sends_earns_its_time_and_no_credit() {
        let mut window = Window::new(64 * 1024, PACE);
        window.sent(16 * 1024);
        window.pinged(1);
        let patience = Duration::from_secs(10);
        let begin = Instant::now();
        let due = |window: &Window| window.deadline(patience).unwrap() - begin;
        // Far more than the slowest pace: as if it had just confirmed.
        tokio::time::advance(Duration::from_secs(4)).await;
        window.received(100 << 20, Instant::now());
        assert_eq!(due(&window), Duration::from_secs(4 + 11));
        // A word now and then hardly moves it.
        tokio::time::advance(Duration::from_secs(4)).await;
        window.received(16, Instant::now());
        assert!(due(&window) < Duration::from_millis(15_001));
    }

    #[tokio::test(start_paused = true)]
    async fn a_larger_step_has_more_time() {
        let mut window = Window::new(64 * 1024, PACE);
        let begin = Instant::now();
        window.sent(32 * 1024);
        window.pinged(1);
        let patience = Duration::from_secs(10);
        assert_eq!(
            window.deadline(patience),
            Some(begin + Duration::from_secs(12))
        );
        // And at half the pace twice as much of it.
        window.pace = Pace(8 * 1024);
        assert_eq!(
            window.deadline(patience),
            Some(begin + Duration::from_secs(14))
        );
    }
}
