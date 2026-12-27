//! What `permessage-deflate` (RFC 7692) asks of one connection: the agreement in
//! the handshake, and a received message made whole again.
//!
//! Every message is a DEFLATE stream of its own, in both directions. So nothing
//! is kept between messages, and what was compressed for one client is right for
//! all others.
use super::{
    capacity::{Charge, Memory, READ_BYTES, SMALL_BYTES},
    wire::{Message, Received, Turn},
    ConnectionError,
};
use axum::{
    body::Bytes,
    http::{header, HeaderMap, HeaderValue},
};
use flate2::{Decompress, FlushDecompress, Status};
use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{ready, Context, Poll},
    time::Duration,
};
use tokio::time::Sleep;

const NAME: &str = "permessage-deflate";
/// A server may ask for both whether or not they were offered.
const ANSWER: &str = "permessage-deflate; server_no_context_takeover; client_no_context_takeover";
const ANSWER_WITH_WINDOW: &str = "permessage-deflate; server_no_context_takeover; client_no_context_takeover; server_max_window_bits=15";

/// The answer to the first offer this server can keep to.
pub(crate) fn answer(headers: &HeaderMap) -> Option<HeaderValue> {
    headers
        .get_all(header::SEC_WEBSOCKET_EXTENSIONS)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .find_map(answer_to)
        .map(HeaderValue::from_static)
}

/// An offer with anything unknown, repeated or out of range has to be declined.
fn answer_to(offer: &str) -> Option<&'static str> {
    let mut parts = offer.split(';').map(str::trim);
    if !parts.next()?.eq_ignore_ascii_case(NAME) {
        return None;
    }
    let mut seen = [false; 4];
    let mut answer = ANSWER;
    for part in parts {
        let (name, value) = match part.split_once('=') {
            Some((name, value)) => (name.trim_end(), Some(unquoted(value.trim_start())?)),
            None => (part, None),
        };
        let index = match (name, value) {
            ("server_no_context_takeover", None) => 0,
            ("client_no_context_takeover", None) => 1,
            // Compressing with a smaller window is not worth a second form of
            // every shared message.
            ("server_max_window_bits", Some("15")) => {
                answer = ANSWER_WITH_WINDOW;
                2
            }
            // A client may limit itself. Any window can be read.
            ("client_max_window_bits", None) => 3,
            ("client_max_window_bits", Some(bits)) if is_window(bits) => 3,
            _ => return None,
        };
        if std::mem::replace(&mut seen[index], true) {
            return None;
        }
    }
    Some(answer)
}

fn unquoted(value: &str) -> Option<&str> {
    match value.strip_prefix('"') {
        Some(value) => value.strip_suffix('"'),
        None => Some(value),
    }
}

fn is_window(bits: &str) -> bool {
    matches!(bits, "8" | "9" | "10" | "11" | "12" | "13" | "14" | "15")
}

/// The end every message is sent without, and then an empty last block. The
/// stream is over after it exactly when the message was complete.
const TAIL: [u8; 6] = [0, 0, 0xff, 0xff, 3, 0];
/// What is read at once. Input made to be slow takes about 0.1 ms for it.
const STEP_BYTES: usize = 4 * 1024;

type Wait = Pin<Box<dyn Future<Output = Result<Charge, ConnectionError>> + Send>>;

fn wait_for(length: usize, memory: &Arc<Memory>) -> Wait {
    let mut charge = memory.receive();
    Box::pin(async move {
        charge.wait_shared(length).await?;
        Ok(charge)
    })
}

/// A compressed message that has arrived and is being read.
///
/// A longer one is read twice. The first time only its length is found out, so
/// that its memory is taken once and in full: whoever took it piece by piece
/// would wait for others who hold a part as well.
pub(crate) struct Inflating {
    input: Bytes,
    read: usize,
    ended: usize,
    decoder: Decompress,
    /// What one step writes, at most the length of a message that is read once.
    output: Vec<u8>,
    /// What was written before that.
    passed: usize,
    /// The message, when it is read again.
    whole: Vec<u8>,
    stage: Stage,
    limit: usize,
    patience: Duration,
    memory: Arc<Memory>,
    /// What the input is charged with.
    _held: Option<Arc<Charge>>,
}

enum Stage {
    Measuring,
    /// For memory of so many bytes, until the time is over.
    Waiting(usize, Wait, Pin<Box<Sleep>>),
    Keeping(Option<Charge>),
}

impl Inflating {
    pub(crate) fn new(
        input: Bytes,
        held: Option<Arc<Charge>>,
        limit: usize,
        patience: Duration,
        memory: &Arc<Memory>,
    ) -> Self {
        Self {
            input,
            read: 0,
            ended: 0,
            decoder: Decompress::new(false),
            // One byte more than a message may have that is read only once.
            output: Vec::with_capacity(limit.min(READ_BYTES) + 1),
            passed: 0,
            whole: Vec::new(),
            stage: Stage::Measuring,
            limit,
            patience,
            memory: memory.clone(),
            _held: held,
        }
    }

    pub(crate) fn is_waiting(&self) -> bool {
        matches!(self.stage, Stage::Waiting(..))
    }

    /// It is not asked for until [`Inflating::resume`]. Its place in the queue for
    /// memory goes to others, who would wait for it as long.
    #[cfg(feature = "operations")]
    pub(crate) fn pause(&mut self) {
        if let Stage::Waiting(_, waiting, _) = &mut self.stage {
            *waiting = Box::pin(std::future::pending());
        }
    }

    /// After so long, which does not count.
    pub(crate) fn resume(&mut self, pause: Duration) {
        if let Stage::Waiting(length, waiting, until) = &mut self.stage {
            *waiting = wait_for(*length, &self.memory);
            let deadline = until.deadline() + pause;
            until.as_mut().reset(deadline);
        }
    }

    /// How many bytes arrived for it.
    pub(crate) fn arrived(&self) -> usize {
        self.input.len()
    }

    pub(crate) fn poll(
        &mut self,
        cx: &mut Context<'_>,
        turn: &mut Turn,
    ) -> Poll<Result<Received, ConnectionError>> {
        loop {
            if let Stage::Waiting(_, waiting, until) = &mut self.stage {
                let Poll::Ready(charge) = waiting.as_mut().poll(cx) else {
                    ready!(until.as_mut().poll(cx));
                    return Poll::Ready(Err(ConnectionError::Capacity));
                };
                let charge = charge?;
                if let Some(received) = self.keep(Some(charge)) {
                    return Poll::Ready(received);
                }
            }
            if !turn.may_read() {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            let done = turn.work(|| self.step())?;
            let length = self.passed + self.output.len();
            if length > self.limit {
                return Poll::Ready(Err(ConnectionError::MessageTooLarge));
            }
            if matches!(self.stage, Stage::Keeping(_)) {
                self.whole.extend_from_slice(&self.output);
                self.passed = length;
                self.output.clear();
                if done {
                    return Poll::Ready(self.finish());
                }
            } else if done {
                if let Some(received) = self.pay(length) {
                    return Poll::Ready(received);
                }
            } else if self.output.len() == self.output.capacity() {
                self.passed = length;
                self.output.clear();
            }
        }
    }

    /// The length is known. A small message belongs to the base.
    fn pay(&mut self, length: usize) -> Option<Result<Received, ConnectionError>> {
        if length <= SMALL_BYTES {
            return self.keep(None);
        }
        let mut charge = self.memory.receive();
        if charge.take_shared(length).is_ok() {
            return self.keep(Some(charge));
        }
        let until = Box::pin(tokio::time::sleep(self.patience));
        self.stage = Stage::Waiting(length, wait_for(length, &self.memory), until);
        None
    }

    fn keep(&mut self, charge: Option<Charge>) -> Option<Result<Received, ConnectionError>> {
        let length = self.passed + self.output.len();
        self.stage = Stage::Keeping(charge);
        if self.passed == 0 {
            // All of it is still here.
            self.whole = std::mem::take(&mut self.output);
            self.whole.shrink_to_fit();
            return Some(self.finish());
        }
        (self.read, self.ended, self.passed) = (0, 0, 0);
        self.decoder.reset(false);
        self.output.clear();
        self.whole = Vec::with_capacity(length);
        None
    }

    /// Whether the message is complete.
    fn step(&mut self) -> Result<bool, ConnectionError> {
        let rest = &self.input[self.read..];
        let of_tail = rest.is_empty();
        let input = if of_tail {
            &TAIL[self.ended..]
        } else {
            &rest[..rest.len().min(STEP_BYTES)]
        };
        let (read, written) = (self.decoder.total_in(), self.output.len());
        let status = self
            .decoder
            .decompress_vec(input, &mut self.output, FlushDecompress::Sync)
            .map_err(|_| ConnectionError::Protocol)?;
        let read = (self.decoder.total_in() - read) as usize;
        if of_tail {
            self.ended += read;
        } else {
            self.read += read;
        }
        match status {
            // With nothing of the tail read, the end was the client's own, and
            // came out late because the output was full before it.
            Status::StreamEnd if of_tail && (self.ended == 0 || self.ended == TAIL.len()) => {
                Ok(true)
            }
            // A client may end the stream itself; then only an empty block can
            // follow. Going on behind it would let a message of nothing but ends
            // reset the decoder thousands of times.
            Status::StreamEnd if !of_tail && matches!(self.input[self.read..], [] | [0]) => {
                Ok(true)
            }
            Status::StreamEnd => Err(ConnectionError::Protocol),
            // Cut off in the middle of a block.
            _ if read == 0 && self.output.len() == written => Err(ConnectionError::Protocol),
            _ => Ok(false),
        }
    }

    fn finish(&mut self) -> Result<Received, ConnectionError> {
        let bytes = std::mem::take(&mut self.whole);
        let text = String::from_utf8(bytes).map_err(|_| ConnectionError::Protocol)?;
        let charge = match std::mem::replace(&mut self.stage, Stage::Measuring) {
            Stage::Keeping(charge) => charge.map(Arc::new),
            _ => None,
        };
        Ok(Received {
            message: Message::Text(text.into()),
            charge,
            arrived: self.input.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offer_is_accepted_only_when_all_of_it_can_be_kept() {
        let answered = |offers: &[&str]| {
            let mut headers = HeaderMap::new();
            for offer in offers {
                let offer = HeaderValue::from_str(offer).unwrap();
                headers.append(header::SEC_WEBSOCKET_EXTENSIONS, offer);
            }
            answer(&headers).map(|answer| answer.to_str().unwrap().to_owned())
        };
        for offer in [
            // What browsers send.
            "permessage-deflate; client_max_window_bits",
            "permessage-deflate",
            "Permessage-Deflate ;client_max_window_bits = 10",
            "permessage-deflate; client_max_window_bits=\"12\"",
            "permessage-deflate; server_no_context_takeover; client_no_context_takeover",
            "x-other, permessage-deflate",
            "permessage-deflate; server_max_window_bits=10, permessage-deflate",
        ] {
            assert_eq!(answered(&[offer]).as_deref(), Some(ANSWER), "{offer}");
        }
        assert_eq!(
            answered(&["x-other", "permessage-deflate"]).as_deref(),
            Some(ANSWER)
        );
        assert_eq!(
            answered(&["permessage-deflate; server_max_window_bits=15"]).as_deref(),
            Some(ANSWER_WITH_WINDOW)
        );
        for offer in [
            "",
            ",;,=",
            "permessage-deflate-x",
            "x-webkit-deflate-frame",
            "permessage-deflate;",
            "permessage-deflate; unknown",
            "permessage-deflate; server_max_window_bits",
            "permessage-deflate; server_max_window_bits=10",
            "permessage-deflate; server_max_window_bits=16",
            "permessage-deflate; client_max_window_bits=7",
            "permessage-deflate; client_max_window_bits=08",
            "permessage-deflate; client_max_window_bits=\"12",
            "permessage-deflate; client_max_window_bits; client_max_window_bits=9",
            "permessage-deflate; server_no_context_takeover=1",
            "permessage-deflate; client_no_context_takeover; client_no_context_takeover",
        ] {
            assert_eq!(answered(&[offer]), None, "{offer}");
        }
        assert_eq!(answered(&[]), None);
    }
}
