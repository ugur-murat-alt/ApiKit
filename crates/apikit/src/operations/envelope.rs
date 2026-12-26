//! How calls and replies look inside one text message.
use super::{Frame, FrameError, Output};
use crate::{ApiError, ApiResult};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::borrow::Cow;

/// The message format of an operation socket.
///
/// [`JsonEnvelope`] is the built-in one. Implement this trait to keep the
/// format existing clients already speak, for example JSON-RPC. An envelope
/// only translates: names, access, limits and errors stay with the operations.
pub trait Envelope: Send + Sync + 'static {
    /// Read one message. An error is answered with [`Envelope::notice`]; the
    /// connection stays open.
    fn read<'a>(&self, message: &'a str) -> ApiResult<Incoming<'a>>;

    /// Write the single reply of a call.
    fn reply(&self, reply: &Reply<'_>, frame: &mut Frame) -> Result<(), FrameError>;

    /// Write an error that belongs to no call, such as an unreadable message.
    /// It must not look like the reply of a call.
    fn notice(&self, error: &ApiError, frame: &mut Frame) -> Result<(), FrameError>;

    /// Write `text`, the next piece of a long reply, so that other messages can
    /// pass between the pieces. Joined in order they are the text `reply`
    /// wrote. Return `false`, the default, when the format has no such message:
    /// a long reply is then sent whole and delays the ones behind it.
    fn part(
        &self,
        id: &str,
        text: &str,
        last: bool,
        frame: &mut Frame,
    ) -> Result<bool, FrameError> {
        let _ = (id, text, last, frame);
        Ok(false)
    }

    /// How events look in this format. Without it live operations are refused.
    #[cfg(feature = "live")]
    fn live(&self) -> Option<&dyn LiveEnvelope> {
        None
    }
}

/// The part of an [`Envelope`] that carries live events.
#[cfg(feature = "live")]
pub trait LiveEnvelope: Send + Sync {
    /// Write one event. It is encoded once for all connections of a socket, so
    /// it must depend on nothing else.
    fn event(&self, event: &LiveEvent<'_>, frame: &mut Frame) -> Result<(), FrameError>;

    /// Write the end of a subscription. Nothing of its stream follows.
    fn ended(
        &self,
        stream: &str,
        ended: &crate::live::Ended,
        frame: &mut Frame,
    ) -> Result<(), FrameError>;
}

/// An event as an envelope writes it.
#[cfg(feature = "live")]
pub struct LiveEvent<'a> {
    /// The stream the reply of the live operation named.
    pub stream: &'a str,
    /// The event continues after this one. More than one number before `seq`
    /// when it also stands for skipped or joined events.
    pub after: u64,
    pub seq: u64,
    /// The event as JSON.
    pub data: &'a str,
}

/// What a client sent. `id` is any text that names the call on its connection;
/// it comes back unchanged in [`Reply::id`].
#[derive(Debug)]
#[non_exhaustive]
pub enum Incoming<'a> {
    Call {
        id: Cow<'a, str>,
        name: Cow<'a, str>,
        /// The input document. Borrow it from the message to avoid a copy.
        input: Cow<'a, str>,
        /// For a live operation: the position to resume after, `stream:seq`.
        after: Option<Cow<'a, str>>,
    },
    /// Stop a running call. It still gets its reply: usually the cancellation,
    /// or the result when that came first. After the reply of a live operation
    /// this ends its events.
    Cancel { id: Cow<'a, str> },
    /// The message names its call but cannot be served.
    Refused { id: Cow<'a, str>, error: ApiError },
    /// Nothing to do, such as a client's own keep-alive.
    Ignore,
}

/// The end of one call.
pub struct Reply<'a> {
    pub id: &'a str,
    /// The operation name the client used; empty when it named none.
    pub name: &'a str,
    pub result: Result<&'a Output, &'a ApiError>,
}

/// The built-in format, one JSON object per message.
///
/// ```text
/// > {"id":1,"op":"messages.post","input":{"room":4,"text":"hi"}}
/// < {"id":1,"result":{"id":9}}
/// < {"id":1,"error":{"status":403,"code":"forbidden","detail":"Access is denied."}}
/// > {"id":1,"cancel":true}
/// > {"id":2,"op":"messages.follow","after":"4be1c06d92f3a857:41"}
/// < {"id":2,"result":{"stream":"4be1c06d92f3a857","seq":41,"resumed":true}}
/// < {"stream":"4be1c06d92f3a857","seq":42,"data":{"text":"hi"}}
/// < {"stream":"4be1c06d92f3a857","after":42,"seq":45,"data":{"text":"newest"}}
/// < {"stream":"4be1c06d92f3a857","end":{"code":"too_far_behind","detail":"..."}}
/// < {"error":{"status":400,"code":"invalid_message","detail":"..."}}
/// ```
///
/// An id is a JSON number or string. A long reply arrives in pieces, each a
/// header line and raw text: `{"id":1,"part":"more"}\n...`, the final one with
/// `"part":"last"`. Joined, the pieces are the ordinary reply message.
///
/// The events of a live operation name their stream instead of a call. One with
/// `after` also stands for the events between; cancelling the call ends them.
#[derive(Clone, Copy, Debug, Default)]
pub struct JsonEnvelope;

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    id: &'a RawValue,
    #[serde(borrow, default)]
    op: Cow<'a, str>,
    #[serde(borrow, default)]
    input: Option<&'a RawValue>,
    #[serde(borrow, default)]
    after: Option<Cow<'a, str>>,
    #[serde(default)]
    cancel: bool,
}

#[derive(Serialize)]
struct WireError<'a> {
    status: u16,
    code: &'a str,
    detail: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<&'a serde_json::Value>,
    /// Seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after: Option<u64>,
}

impl<'a> From<&'a ApiError> for WireError<'a> {
    fn from(error: &'a ApiError) -> Self {
        Self {
            status: error.status().as_u16(),
            code: error.code(),
            detail: error.detail(),
            data: error.data(),
            retry_after: error.retry_after_seconds(),
        }
    }
}

fn unreadable(detail: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "invalid_message", detail)
}

impl Envelope for JsonEnvelope {
    fn read<'a>(&self, message: &'a str) -> ApiResult<Incoming<'a>> {
        const NOT_A_CALL: &str = "The message is not a call or a cancellation.";
        // A derived struct also reads an array, taking its items as fields.
        if !message.trim_start().starts_with('{') {
            return Err(unreadable(NOT_A_CALL));
        }
        let message: Message<'a> = serde_json::from_str(message)
            .map_err(|error| unreadable(NOT_A_CALL).with_source(error))?;
        let id = message.id.get();
        if !id.starts_with(|first: char| first == '"' || first == '-' || first.is_ascii_digit()) {
            return Err(unreadable("The id of a call is a number or a string."));
        }
        let id = Cow::Borrowed(id);
        Ok(if message.cancel {
            Incoming::Cancel { id }
        } else if message.op.is_empty() {
            Incoming::Refused {
                id,
                error: unreadable("The call names no operation."),
            }
        } else {
            Incoming::Call {
                id,
                name: message.op,
                input: Cow::Borrowed(message.input.map_or("null", RawValue::get)),
                after: message.after,
            }
        })
    }

    fn reply(&self, reply: &Reply<'_>, frame: &mut Frame) -> Result<(), FrameError> {
        frame.text("{\"id\":")?;
        frame.text(reply.id)?;
        match reply.result {
            Ok(output) => {
                frame.text(",\"result\":")?;
                frame.output(output)?;
            }
            Err(error) => {
                frame.text(",\"error\":")?;
                frame.json(&WireError::from(error))?;
            }
        }
        frame.text("}")
    }

    fn notice(&self, error: &ApiError, frame: &mut Frame) -> Result<(), FrameError> {
        frame.text("{\"error\":")?;
        frame.json(&WireError::from(error))?;
        frame.text("}")
    }

    fn part(
        &self,
        id: &str,
        text: &str,
        last: bool,
        frame: &mut Frame,
    ) -> Result<bool, FrameError> {
        frame.text("{\"id\":")?;
        frame.text(id)?;
        frame.text(if last {
            ",\"part\":\"last\"}\n"
        } else {
            ",\"part\":\"more\"}\n"
        })?;
        frame.text(text)?;
        Ok(true)
    }

    #[cfg(feature = "live")]
    fn live(&self) -> Option<&dyn LiveEnvelope> {
        Some(self)
    }
}

// A socket with this envelope sends the kept bytes of an event as they are;
// this writes the same for an envelope that wraps the built-in one.
#[cfg(feature = "live")]
impl LiveEnvelope for JsonEnvelope {
    fn event(&self, event: &LiveEvent<'_>, frame: &mut Frame) -> Result<(), FrameError> {
        frame.text("{\"stream\":")?;
        frame.json(event.stream)?;
        if event.after + 1 != event.seq {
            frame.text(",\"after\":")?;
            frame.json(&event.after)?;
        }
        frame.text(",\"seq\":")?;
        frame.json(&event.seq)?;
        frame.text(",\"data\":")?;
        frame.text(event.data)?;
        frame.text("}")
    }

    fn ended(
        &self,
        stream: &str,
        ended: &crate::live::Ended,
        frame: &mut Frame,
    ) -> Result<(), FrameError> {
        frame.text("{\"stream\":")?;
        frame.json(stream)?;
        frame.text(",\"end\":{\"code\":")?;
        frame.json(ended.code())?;
        frame.text(",\"detail\":")?;
        frame.json(ended.detail())?;
        frame.text("}}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_borrow_their_parts_and_bad_messages_are_told_apart() {
        let read = |text| JsonEnvelope.read(text);
        assert!(matches!(
            read(r#"{"id":"a","op":"x.y","input":{"n":1}}"#).unwrap(),
            Incoming::Call {
                id: Cow::Borrowed("\"a\""),
                name: Cow::Borrowed("x.y"),
                input: Cow::Borrowed(r#"{"n":1}"#),
                after: None,
            }
        ));
        assert!(matches!(
            read(r#"{"op":"x","id":-7}"#).unwrap(),
            Incoming::Call { id, input, .. } if id == "-7" && input == "null"
        ));
        assert!(matches!(
            read(r#"{"id":1,"cancel":true}"#).unwrap(),
            Incoming::Cancel { .. }
        ));
        assert!(matches!(
            read(r#"{"id":1}"#).unwrap(),
            Incoming::Refused { .. }
        ));
        for text in [
            "",
            "[]",
            r#"[1,"x"]"#,
            "{",
            r#"{"op":"x"}"#,
            r#"{"id":null,"op":"x"}"#,
            r#"{"id":{"a":1},"op":"x"}"#,
            r#"{"id":1,"op":2}"#,
        ] {
            assert_eq!(read(text).unwrap_err().code(), "invalid_message", "{text}");
        }
    }
}
