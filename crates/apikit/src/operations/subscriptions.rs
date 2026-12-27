//! What one operation socket follows. Without the `live` feature the same
//! questions have constant answers, so the driver has a single shape.
#[cfg(feature = "live")]
use super::Frame;
use super::{Envelope, FrameError};
use crate::realtime::packed::Text;
use std::{sync::Arc, task::Waker};

#[cfg_attr(not(feature = "live"), allow(dead_code))]
pub(super) enum Step {
    Text(Text),
    /// The feed closes connections that fall behind.
    Close,
}

#[cfg(feature = "live")]
pub(super) use enabled::Subscriptions;

#[cfg(feature = "live")]
mod enabled {
    use super::{super::output::Subscribed, *};
    use crate::{
        live::{Ended, Event, Next, Seats, Subscription},
        operations::{CallOrigin, LiveEnvelope, LiveEvent, Runtime},
        realtime::wire::Utf8Bytes,
    };
    use apikit_core::metrics::LiveEnd;

    #[derive(Default)]
    pub(in crate::operations) struct Subscriptions {
        seats: Option<Arc<Seats>>,
        list: Vec<(Arc<str>, Subscribed)>,
        /// Streams take turns.
        turn: usize,
        /// The kept bytes of an event are already in this connection's format.
        native: bool,
    }

    impl Subscriptions {
        pub(in crate::operations) fn new(
            runtime: &Runtime,
            max: usize,
            max_event_bytes: usize,
            native: bool,
        ) -> Self {
            Self {
                seats: runtime.any_live().then(|| Seats::new(max, max_event_bytes)),
                native,
                ..Self::default()
            }
        }

        pub(in crate::operations) fn origin(&self) -> CallOrigin {
            CallOrigin {
                seats: self.seats.clone(),
                ..CallOrigin::default()
            }
        }

        pub(in crate::operations) fn register(&self, waker: &Waker) {
            if let Some(seats) = &self.seats {
                seats.wake.register(waker);
            }
        }

        pub(in crate::operations) fn is_empty(&self) -> bool {
            self.list.is_empty()
        }

        pub(in crate::operations) fn contains(&self, id: &str) -> bool {
            self.list.iter().any(|(known, _)| &**known == id)
        }

        pub(in crate::operations) fn has_news(&self) -> bool {
            self.list.iter().any(|(_, follower)| follower.has_news())
        }

        /// The reply has left; events may follow. `Some` is the end instead.
        pub(in crate::operations) fn start(
            &mut self,
            id: Arc<str>,
            mut follower: Subscribed,
            cancelled: bool,
            draining: bool,
            envelope: &dyn Envelope,
        ) -> Result<Option<String>, FrameError> {
            let ended = if cancelled {
                Ended::CANCELLED
            } else if draining {
                Ended::SHUTDOWN
            } else {
                self.list.push((id, follower));
                return Ok(None);
            };
            follower.finish(ended.clone());
            end(envelope, follower.stream(), &ended).map(Some)
        }

        pub(in crate::operations) fn cancel(
            &mut self,
            id: &str,
            envelope: &dyn Envelope,
        ) -> Result<Option<String>, FrameError> {
            let Some(index) = self.list.iter().position(|(known, _)| &**known == id) else {
                return Ok(None);
            };
            let (_, mut follower) = self.list.swap_remove(index);
            follower.finish(Ended::CANCELLED);
            end(envelope, follower.stream(), &Ended::CANCELLED).map(Some)
        }

        pub(in crate::operations) fn shut_down(
            &mut self,
            envelope: &dyn Envelope,
        ) -> Result<Vec<String>, FrameError> {
            self.list
                .drain(..)
                .map(|(_, mut follower)| {
                    follower.finish(Ended::SHUTDOWN);
                    end(envelope, follower.stream(), &Ended::SHUTDOWN)
                })
                .collect()
        }

        /// The next event of any stream, or the end of one. This client gets
        /// events of `min_packed` bytes and more compressed.
        pub(in crate::operations) fn next(
            &mut self,
            envelope: &Arc<dyn Envelope>,
            max_bytes: usize,
            min_packed: Option<usize>,
        ) -> Result<Option<Step>, FrameError> {
            for _ in 0..self.list.len() {
                self.turn %= self.list.len();
                let (_, follower) = &mut self.list[self.turn];
                if !follower.has_news() {
                    self.turn += 1;
                    continue;
                }
                match follower.next() {
                    Next::Idle => self.turn += 1,
                    Next::Event(event) => {
                        self.turn += 1;
                        let text = if self.native {
                            Ok(event.frame())
                        } else {
                            custom(follower, &event, envelope, max_bytes)
                        };
                        if let Ok(text) = text {
                            follower.count_packed(&event, &text, min_packed);
                            return Ok(Some(Step::Text(text)));
                        }
                        // This format cannot carry the event. The rest of the
                        // connection is not affected.
                        let (_, mut follower) = self.list.swap_remove(self.turn - 1);
                        follower.finish(Ended::LOST);
                        let text = end(&**envelope, follower.stream(), &Ended::LOST)?;
                        return Ok(Some(Step::Text(Utf8Bytes::from(text).into())));
                    }
                    Next::Ended(ended) => {
                        let (_, follower) = self.list.swap_remove(self.turn);
                        if ended.cause() == LiveEnd::Behind && follower.closes() {
                            return Ok(Some(Step::Close));
                        }
                        let text = end(&**envelope, follower.stream(), &ended)?;
                        return Ok(Some(Step::Text(Utf8Bytes::from(text).into())));
                    }
                }
            }
            Ok(None)
        }
    }

    fn custom(
        follower: &Subscription,
        event: &Arc<Event>,
        envelope: &Arc<dyn Envelope>,
        max_bytes: usize,
    ) -> Result<Text, FrameError> {
        // One envelope serves all connections of a socket and lives as long as
        // the server, so its address names the format.
        let owner = Arc::as_ptr(envelope).cast::<()>() as usize;
        follower.custom(event, owner, || {
            let mut frame = Frame::bounded(max_bytes);
            live(&**envelope)?.event(
                &LiveEvent {
                    stream: follower.stream(),
                    after: event.after.unwrap_or(event.seq - 1),
                    seq: event.seq,
                    data: std::str::from_utf8(event.data()).unwrap_or("null"),
                },
                &mut frame,
            )?;
            text(frame).map(Into::into)
        })
    }

    fn live(envelope: &dyn Envelope) -> Result<&dyn LiveEnvelope, FrameError> {
        // Calls of live operations are refused without it.
        envelope.live().ok_or(FrameError::TooLarge)
    }

    fn end(envelope: &dyn Envelope, stream: &str, ended: &Ended) -> Result<String, FrameError> {
        let mut frame = Frame::bounded(16 * 1024);
        live(envelope)?.ended(stream, ended, &mut frame)?;
        text(frame)
    }

    fn text(frame: Frame) -> Result<String, FrameError> {
        String::from_utf8(frame.into_bytes())
            .map_err(|error| FrameError::Serialization(serde::ser::Error::custom(error)))
    }
}

#[cfg(not(feature = "live"))]
#[derive(Default)]
pub(super) struct Subscriptions;

#[cfg(not(feature = "live"))]
impl Subscriptions {
    pub(super) fn new(_: &super::Runtime, _: usize, _: usize, _: bool) -> Self {
        Self
    }
    pub(super) fn origin(&self) -> super::CallOrigin {
        super::CallOrigin::default()
    }
    pub(super) fn register(&self, _: &Waker) {}
    pub(super) fn is_empty(&self) -> bool {
        true
    }
    pub(super) fn contains(&self, _: &str) -> bool {
        false
    }
    pub(super) fn has_news(&self) -> bool {
        false
    }
    pub(super) fn start(
        &mut self,
        _: Arc<str>,
        (): super::output::Subscribed,
        _: bool,
        _: bool,
        _: &dyn Envelope,
    ) -> Result<Option<String>, FrameError> {
        Ok(None)
    }
    pub(super) fn cancel(
        &mut self,
        _: &str,
        _: &dyn Envelope,
    ) -> Result<Option<String>, FrameError> {
        Ok(None)
    }
    pub(super) fn shut_down(&mut self, _: &dyn Envelope) -> Result<Vec<String>, FrameError> {
        Ok(Vec::new())
    }
    pub(super) fn next(
        &mut self,
        _: &Arc<dyn Envelope>,
        _: usize,
        _: Option<usize>,
    ) -> Result<Option<Step>, FrameError> {
        Ok(None)
    }
}
