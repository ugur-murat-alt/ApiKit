//! One bounded serializer for every operation result and every transport.
use crate::ApiError;
use axum::http::StatusCode;
use serde::Serialize;
use std::{
    io::{self, Write},
    sync::Arc,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

type FrameSerializer<'a> = serde_json::Serializer<&'a mut Frame>;

// Only one serializer type exists, so each result type is compiled once no
// matter how many transports or envelopes can carry it.
trait ErasedOutput: Send {
    fn write(&self, serializer: &mut FrameSerializer<'_>) -> serde_json::Result<()>;
}

impl<T: Serialize + Send> ErasedOutput for T {
    fn write(&self, serializer: &mut FrameSerializer<'_>) -> serde_json::Result<()> {
        self.serialize(serializer)
    }
}

/// The value an operation returned, not yet encoded.
pub struct Output {
    value: Box<dyn ErasedOutput>,
    #[cfg(any(feature = "live", feature = "websocket"))]
    pub(super) follow: Option<Subscribed>,
}

/// The subscription a live operation made. It starts when the reply has left.
#[cfg(feature = "live")]
pub(super) type Subscribed = Box<crate::live::Subscription>;
#[cfg(all(feature = "websocket", not(feature = "live")))]
pub(super) type Subscribed = ();

impl Output {
    pub(super) fn new(value: impl Serialize + Send + 'static) -> Self {
        Self {
            value: Box::new(value),
            #[cfg(any(feature = "live", feature = "websocket"))]
            follow: None,
        }
    }
}

/// Why a reply could not be written.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("reply exceeds the configured bound")]
    TooLarge,
    #[error("reply could not be serialized")]
    Serialization(#[source] serde_json::Error),
}

impl From<FrameError> for ApiError {
    fn from(error: FrameError) -> Self {
        match error {
            FrameError::TooLarge => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "reply_too_large",
                "The result exceeds the configured reply limit.",
            ),
            FrameError::Serialization(_) => Self::internal(),
        }
        .with_source(error)
    }
}

/// The bounded buffer one reply is written into.
pub struct Frame {
    bytes: Vec<u8>,
    limit: usize,
    large: Option<LargeReplies>,
    permit: Option<OwnedSemaphorePermit>,
    refused: bool,
}

/// Replies above the ordinary bound share a fixed number of large buffers.
#[derive(Clone)]
pub(super) struct LargeReplies {
    pub slots: Arc<Semaphore>,
    pub max_bytes: usize,
}

impl Frame {
    pub(super) fn unbounded() -> Self {
        Self {
            bytes: Vec::with_capacity(128),
            limit: usize::MAX,
            large: None,
            permit: None,
            refused: false,
        }
    }

    /// Starts within `limit` and takes a large slot, when one is free, the
    /// moment the reply outgrows it.
    #[cfg(any(test, feature = "websocket"))]
    pub(super) fn bounded(limit: usize, large: Option<LargeReplies>) -> Self {
        Self {
            limit,
            large,
            ..Self::unbounded()
        }
    }

    /// Starts with a large slot the caller already waited for.
    #[cfg(feature = "websocket")]
    pub(super) fn with_slot(max_bytes: usize, permit: OwnedSemaphorePermit) -> Self {
        Self {
            limit: max_bytes,
            permit: Some(permit),
            ..Self::unbounded()
        }
    }

    /// The reply needed a large slot and none was free: wait, then encode again.
    #[cfg(any(test, feature = "websocket"))]
    pub(super) fn needs_slot(&self) -> bool {
        self.refused
    }

    #[cfg(feature = "live")]
    pub(super) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(super) fn into_parts(self) -> (Vec<u8>, Option<OwnedSemaphorePermit>) {
        (self.bytes, self.permit)
    }

    /// Append literal envelope text.
    #[cfg_attr(not(feature = "websocket"), allow(dead_code))]
    pub fn text(&mut self, text: &str) -> Result<(), FrameError> {
        self.write_all(text.as_bytes())
            .map_err(|_| FrameError::TooLarge)
    }

    /// Append any serializable envelope field, such as an error code.
    #[cfg_attr(not(feature = "websocket"), allow(dead_code))]
    pub fn json(&mut self, value: &(impl Serialize + ?Sized)) -> Result<(), FrameError> {
        let result = value.serialize(&mut serde_json::Serializer::new(&mut *self));
        self.checked(result)
    }

    /// Append the operation's result.
    pub fn output(&mut self, output: &Output) -> Result<(), FrameError> {
        let result = output
            .value
            .write(&mut serde_json::Serializer::new(&mut *self));
        self.checked(result)
    }

    fn checked(&mut self, result: serde_json::Result<()>) -> Result<(), FrameError> {
        result.map_err(|error| {
            if error.is_io() {
                FrameError::TooLarge
            } else {
                FrameError::Serialization(error)
            }
        })
    }
}

impl Write for Frame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    #[inline]
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > self.limit - self.bytes.len() {
            self.grow(bytes.len())?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Frame {
    #[cold]
    fn grow(&mut self, needed: usize) -> io::Result<()> {
        if let Some(large) = self.large.take() {
            match large.slots.try_acquire_owned() {
                Ok(permit) => {
                    self.permit = Some(permit);
                    self.limit = large.max_bytes;
                    if needed <= self.limit - self.bytes.len() {
                        return Ok(());
                    }
                }
                Err(_) => self.refused = true,
            }
        }
        Err(io::ErrorKind::FileTooLarge.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_takes_a_large_slot_only_when_it_outgrows_the_ordinary_bound() {
        let slots = Arc::new(Semaphore::new(1));
        let large = LargeReplies {
            slots: slots.clone(),
            max_bytes: 32,
        };
        let mut small = Frame::bounded(8, Some(large.clone()));
        small.json("12345").unwrap();
        assert_eq!(slots.available_permits(), 1);

        let mut first = Frame::bounded(8, Some(large.clone()));
        first.output(&Output::new("x".repeat(20))).unwrap();
        assert_eq!(slots.available_permits(), 0);

        let mut second = Frame::bounded(8, Some(large.clone()));
        assert!(second.output(&Output::new("x".repeat(20))).is_err());
        assert!(second.needs_slot());

        drop(first.into_parts());
        assert_eq!(slots.available_permits(), 1);
        let mut oversized = Frame::bounded(8, Some(large));
        assert!(matches!(
            oversized.output(&Output::new("x".repeat(40))),
            Err(FrameError::TooLarge)
        ));
        assert!(!oversized.needs_slot());
    }
}
