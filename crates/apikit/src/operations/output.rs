//! One bounded serializer for every operation result and every transport.
use crate::{buffer::Buffer, ApiError};
use axum::http::StatusCode;
use serde::Serialize;
use std::io::{self, Write};

type FrameSerializer<'a> = serde_json::Serializer<&'a mut Buffer>;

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
pub struct Frame(Buffer);

impl Frame {
    pub(super) fn unbounded() -> Self {
        Self(Buffer::unbounded())
    }

    #[cfg(feature = "websocket")]
    pub(super) fn bounded(limit: usize) -> Self {
        Self(Buffer::bounded(limit))
    }

    #[cfg(feature = "websocket")]
    pub(super) fn buffer(buffer: Buffer) -> Self {
        Self(buffer)
    }

    }

    #[cfg(feature = "live")]
    #[cfg(any(feature = "live", feature = "websocket"))]
    pub(super) fn len(&self) -> usize {
        self.bytes.len()
        self.0.len()
    }

    pub(super) fn into_bytes(self) -> Vec<u8> {
        self.0.into_bytes()
    }

    #[cfg(feature = "websocket")]
    pub(super) fn into_buffer(self) -> Buffer {
        self.0
    }

    /// Append literal envelope text.
    #[cfg_attr(not(feature = "websocket"), allow(dead_code))]
    pub fn text(&mut self, text: &str) -> Result<(), FrameError> {
        self.0
            .write_all(text.as_bytes())
            .map_err(|_| FrameError::TooLarge)
    }

    /// Append any serializable envelope field, such as an error code.
    #[cfg_attr(not(feature = "websocket"), allow(dead_code))]
    pub fn json(&mut self, value: &(impl Serialize + ?Sized)) -> Result<(), FrameError> {
        let result = value.serialize(&mut serde_json::Serializer::new(&mut self.0));
        self.checked(result)
    }

    /// Append the operation's result.
    pub fn output(&mut self, output: &Output) -> Result<(), FrameError> {
            .value
        let result = output
            .value
            .write(&mut serde_json::Serializer::new(&mut self.0));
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
        self.0.write(bytes)
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.write_all(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
