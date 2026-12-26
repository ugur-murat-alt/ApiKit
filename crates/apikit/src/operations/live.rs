//! Operations whose reply is followed by the events of a feed.
use super::{events_mismatch, Call, CallOrigin, Frame, OperationsHandle, Output};
use crate::{
    live::{Ended, Feed, Follower, Next, Position, Seats, Start, Subscription},
    ApiError, ApiResult, PrincipalContext,
};
use axum::http::StatusCode;
use schemars::JsonSchema;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{future::Future, marker::PhantomData, sync::Arc, task::Poll};

/// How often a snapshot is read when the feed moves on faster.
const SNAPSHOTS: usize = 2;

impl Call {
    /// Where the caller of a live operation left off, as it says. Only
    /// [`Call::follow`] can tell whether that is still a valid place.
    pub fn after(&self) -> Option<&str> {
        self.0.origin.after.as_deref()
    }

    /// Let this connection follow `feed` once the reply has been sent.
    ///
    /// From this moment on [`Feed::end_where`] reaches the subscription, also
    /// before it is active. Check access to the followed object after this
    /// call, not before: then a permission that is taken away in between is
    /// seen by the check or by the revocation.
    ///
    /// ```
    /// # use apikit_rs::{live::{Feed, Live, LiveLimits}, operations::{Call, LiveReply, Operation, Operations}, prelude::*};
    /// # use std::sync::{Arc, Mutex};
    /// # #[derive(Clone, serde::Serialize, JsonSchema)] struct Message { text: String }
    /// struct Room { messages: Mutex<Vec<Message>>, feed: Feed<Message> }
    ///
    /// impl Room {
    ///     fn post(&self, message: Message) -> ApiResult<()> {
    ///         let mut messages = self.messages.lock().unwrap();
    ///         self.feed.publish(&message).map_err(ApiError::unexpected)?;
    ///         messages.push(message);
    ///         Ok(())
    ///     }
    /// }
    ///
    /// async fn watch(call: Call, room: Arc<Room>) -> ApiResult<LiveReply<Vec<Message>, Message>> {
    ///     let follow = call.follow(&room.feed)?;
    ///     // may_read(&call, &room)?;
    ///     follow
    ///         .or_snapshot(|_| async {
    ///             // The lock of `post`: the snapshot shows exactly what the
    ///             // events up to this position did.
    ///             let messages = room.messages.lock().unwrap();
    ///             Ok((room.feed.position(), messages.clone()))
    ///         })
    ///         .await
    /// }
    /// # let feed = Live::new(LiveLimits::default()).feed("room").open().unwrap();
    /// # let room = Arc::new(Room { messages: Mutex::default(), feed });
    /// let operations = Operations::new().add_live(
    ///     Operation::new("room.watch", Access::Public),
    ///     move |call, ()| watch(call, room.clone()),
    /// );
    /// ```
    pub fn follow<E>(&self, feed: &Feed<E>) -> ApiResult<Follow<E>> {
        let origin = &self.0.origin;
        let seats = origin
            .seats
            .as_ref()
            .filter(|_| self.0.operation.live)
            .ok_or_else(|| ApiError::unexpected("only a live operation can follow a feed"))?;
        let follower = Follower {
            principal: self.0.principal.clone(),
            connection: origin.connection.clone(),
        };
        let (subscription, start) = feed.subscribe(seats, follower, self.after())?;
        Ok(Follow {
            subscription,
            start,
            position: feed.position(),
            event: PhantomData,
        })
    }
}

/// A subscription that still needs its beginning.
#[must_use = "the subscription ends when this is dropped"]
pub struct Follow<E> {
    subscription: Subscription,
    start: Start,
    /// Read after the subscription was made.
    position: Position,
    event: PhantomData<fn(E)>,
}

impl<E> Follow<E> {
    /// Whether the caller continues where it left off and needs no snapshot.
    pub fn resumes(&self) -> bool {
        matches!(self.start, Start::Resume(_))
    }

    /// Continue where the caller left off or, when that is not possible, begin
    /// with a snapshot and the position it shows.
    ///
    /// Read both under the lock that covers changing and publishing: then every
    /// change is in the snapshot or in an event, never in both or neither. When
    /// the state has no such lock, for example a database, return the position
    /// `read` is given. It was taken before reading, so nothing is missing, but
    /// the first events may repeat what the snapshot already shows. That needs
    /// changes to be committed before they are published.
    ///
    /// `read` runs again when the feed dropped the events after it meanwhile.
    pub async fn or_snapshot<S, F, Fut>(self, read: F) -> ApiResult<LiveReply<S, E>>
    where
        F: Fn(Position) -> Fut,
        Fut: Future<Output = ApiResult<(Position, S)>>,
    {
        if self.resumes() {
            return Ok(self.begin(None));
        }
        let mut before = self.position.clone();
        for _ in 0..SNAPSHOTS {
            let (position, snapshot) = read(before).await?;
            if self.subscription.start_after(&position)? {
                return Ok(self.begin(Some(snapshot)));
            }
            before = self.subscription.position();
        }
        Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "snapshot_outrun",
            "The stream moves on faster than its snapshot can be read.",
        ))
    }

    /// Continue where the caller left off or begin with the next event. The
    /// reply says which, so that a caller can tell when it missed something.
    pub fn or_now(self) -> LiveReply<(), E> {
        self.begin(None)
    }

    fn begin<S>(self, snapshot: Option<S>) -> LiveReply<S, E> {
        let reason = match self.start {
            Start::Now | Start::Resume(_) => None,
            Start::StreamChanged => Some(Restart::StreamChanged),
            Start::TooOld => Some(Restart::TooOld),
            Start::Ahead => Some(Restart::Ahead),
        };
        LiveReply {
            followed: Followed {
                stream: self.subscription.stream().to_owned(),
                seq: self.subscription.cursor(),
                resumed: self.resumes(),
                reason,
                snapshot,
            },
            subscription: Box::new(self.subscription),
            event: PhantomData,
        }
    }
}

/// What a live operation returns: a reply and the subscription behind it. The
/// first event leaves after the whole reply.
#[must_use = "the subscription ends when this is dropped"]
pub struct LiveReply<S, E> {
    followed: Followed<S>,
    subscription: Box<Subscription>,
    event: PhantomData<fn(E)>,
}

impl<S: Serialize + Send + 'static, E> LiveReply<S, E> {
    pub(super) fn into_output(self) -> Output {
        let mut output = Output::new(self.followed);
        output.follow = Some(self.subscription);
        output
    }
}

/// The reply of a live operation as its caller receives it.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Followed<S> {
    /// Names the stream. Its events carry the same name; a restarted server or
    /// a reopened stream has another.
    pub stream: String,
    /// The events after this one follow. `stream:seq` is the position to resume
    /// after.
    pub seq: u64,
    /// The caller continues where it left off: nothing is missing or repeated.
    pub resumed: bool,
    /// Why the caller could not continue where it left off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Restart>,
    /// The state up to `seq`, unless the caller resumed or there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<S>,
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

impl OperationsHandle {
    /// Follow a live operation without a transport. `after` is the position an
    /// earlier call reached.
    pub async fn follow<S: DeserializeOwned, E: DeserializeOwned>(
        &self,
        name: &str,
        principal: Option<PrincipalContext>,
        input: impl Serialize,
        after: Option<&str>,
    ) -> ApiResult<Following<S, E>> {
        let seats = Seats::new(1, usize::MAX);
        let origin = CallOrigin {
            seats: Some(seats.clone()),
            after: after.map(Arc::from),
            ..CallOrigin::default()
        };
        let (reply, subscription) = self
            .run(name, principal, input, true, origin, |mut output| {
                let subscription = output.follow.take().ok_or_else(|| events_mismatch(false))?;
                let mut frame = Frame::unbounded();
                frame.output(&output)?;
                Ok((frame.into_parts().0, subscription))
            })
            .await?;
        Ok(Following {
            reply: serde_json::from_slice(&reply).map_err(ApiError::unexpected)?,
            seats,
            subscription,
            ended: None,
            event: PhantomData,
        })
    }
}

/// A live operation followed inside the process.
pub struct Following<S, E> {
    pub reply: Followed<S>,
    seats: Arc<Seats>,
    subscription: Box<Subscription>,
    ended: Option<Ended>,
    event: PhantomData<fn() -> E>,
}

/// One received event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received<E> {
    /// It continues after this event. More than one before `seq` when it also
    /// stands for skipped or joined events.
    pub after: u64,
    pub seq: u64,
    pub data: E,
}

impl<S, E: DeserializeOwned> Following<S, E> {
    /// Wait for the next event. The error says why there is none any more.
    /// Dropping the future loses nothing.
    pub async fn next(&mut self) -> Result<Received<E>, Ended> {
        std::future::poll_fn(|cx| {
            if let Some(ended) = &self.ended {
                return Poll::Ready(Err(ended.clone()));
            }
            self.seats.wake.register(cx.waker());
            let after = self.subscription.cursor();
            match self.subscription.next() {
                Next::Idle => Poll::Pending,
                Next::Ended(ended) => {
                    self.ended = Some(ended.clone());
                    Poll::Ready(Err(ended))
                }
                Next::Event(event) => match serde_json::from_slice(event.data()) {
                    Ok(data) => Poll::Ready(Ok(Received {
                        after,
                        seq: event.seq,
                        data,
                    })),
                    Err(_) => {
                        let ended = Ended::UNREADABLE;
                        self.ended = Some(ended.clone());
                        Poll::Ready(Err(ended))
                    }
                },
            }
        })
        .await
    }

    /// The position to resume after.
    pub fn position(&self) -> String {
        format!(
            "{}:{}",
            self.subscription.stream(),
            self.subscription.cursor()
        )
    }
}
