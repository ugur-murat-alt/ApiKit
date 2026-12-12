//! Bounded W3C Trace Context. Correlation is not authentication or a sampling
//! instruction: the application/exporter owns its recording policy.
use rand::RngCore;
use serde::{Serialize, Serializer};
use std::{collections::BTreeSet, fmt};

pub const MAX_TRACEPARENT_BYTES: usize = 512;
pub const MAX_TRACESTATE_BYTES: usize = 512;
pub const MAX_TRACESTATE_MEMBERS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct TraceId([u8; 16]);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpanId([u8; 8]);

macro_rules! identifier {
    ($name:ident, $len:expr) => {
        impl $name {
            pub fn as_bytes(&self) -> &[u8; $len] {
                &self.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let mut encoded = [0; $len * 2];
                encode_hex(&self.0, &mut encoded);
                f.write_str(std::str::from_utf8(&encoded).expect("hex is ASCII"))
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(self, f)
            }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }
    };
}
identifier!(TraceId, 16);
identifier!(SpanId, 8);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TraceContextError {
    #[error("invalid traceparent")]
    InvalidTraceParent,
}

/// A validated context for one span. The received parent and the locally
/// created child are distinct contexts; call `child` before forwarding work.
/// Vendor state is bounded and excluded from Debug and serialization.
#[derive(Clone, PartialEq, Eq)]
pub struct TraceContext {
    trace_id: TraceId,
    span_id: SpanId,
    sampled: bool,
    tracestate: Option<String>,
}

impl fmt::Debug for TraceContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TraceContext")
            .field("trace_id", &self.trace_id)
            .field("span_id", &self.span_id)
            .field("sampled", &self.sampled)
            .field(
                "tracestate",
                &self.tracestate.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl TraceContext {
    /// Generate IDs using the existing rand provider, never request/user data.
    /// New traces start unsampled; this does not create an exporter or task.
    pub fn new_root() -> Self {
        Self {
            trace_id: TraceId(random_nonzero()),
            span_id: SpanId(random_nonzero()),
            sampled: false,
            tracestate: None,
        }
    }

    /// Parse v00 or the known prefix of a future version as W3C specifies.
    /// Unknown flags/extensions are not propagated. Invalid vendor state is
    /// discarded without discarding a valid parent. Oversized input is rejected
    /// before allocation; state is limited to 512 bytes and 32 list members.
    pub fn parse(traceparent: &str, tracestate: Option<&str>) -> Result<Self, TraceContextError> {
        let bytes = traceparent.as_bytes();
        if !(55..=MAX_TRACEPARENT_BYTES).contains(&bytes.len())
            || !bytes.is_ascii()
            || bytes[2] != b'-'
            || bytes[35] != b'-'
            || bytes[52] != b'-'
        {
            return Err(TraceContextError::InvalidTraceParent);
        }
        let version = decode_hex::<1>(&bytes[..2])?[0];
        if version == 255
            || (version == 0 && bytes.len() != 55)
            || (bytes.len() > 55 && bytes[55] != b'-')
        {
            return Err(TraceContextError::InvalidTraceParent);
        }
        let trace_id = decode_hex::<16>(&bytes[3..35])?;
        let span_id = decode_hex::<8>(&bytes[36..52])?;
        if trace_id.iter().all(|byte| *byte == 0) || span_id.iter().all(|byte| *byte == 0) {
            return Err(TraceContextError::InvalidTraceParent);
        }
        let flags = decode_hex::<1>(&bytes[53..55])?[0];
        Ok(Self {
            trace_id: TraceId(trace_id),
            span_id: SpanId(span_id),
            sampled: flags & 1 != 0,
            tracestate: tracestate.and_then(validated_tracestate),
        })
    }

    pub fn child(&self) -> Self {
        self.child_with_sampling(self.sampled)
    }

    /// A local recording decision may change sampled only with a new span ID.
    pub fn child_with_sampling(&self, sampled: bool) -> Self {
        let mut span_id = SpanId(random_nonzero());
        while span_id == self.span_id {
            span_id = SpanId(random_nonzero());
        }
        Self {
            trace_id: self.trace_id,
            span_id,
            sampled,
            tracestate: self.tracestate.clone(),
        }
    }

    pub fn trace_id(&self) -> TraceId {
        self.trace_id
    }

    pub fn span_id(&self) -> SpanId {
        self.span_id
    }

    pub fn sampled(&self) -> bool {
        self.sampled
    }

    pub fn traceparent(&self) -> String {
        String::from_utf8(self.traceparent_bytes().to_vec()).expect("traceparent is ASCII")
    }

    /// The same canonical v00 header as `traceparent`, without allocating a
    /// temporary String. Only the known sampled flag is propagated.
    pub fn traceparent_bytes(&self) -> [u8; 55] {
        let mut parent = *b"00-00000000000000000000000000000000-0000000000000000-00";
        encode_hex(self.trace_id.as_bytes(), &mut parent[3..35]);
        encode_hex(self.span_id.as_bytes(), &mut parent[36..52]);
        parent[54] = b'0' + u8::from(self.sampled);
        parent
    }

    /// Opaque, validated vendor state. Never use it as a metric label, identity,
    /// error detail, or log field. Forward only to an explicitly trusted peer.
    pub fn tracestate(&self) -> Option<&str> {
        self.tracestate.as_deref()
    }

    /// Privacy boundary for peers which should receive trace IDs only.
    pub fn without_tracestate(mut self) -> Self {
        self.tracestate = None;
        self
    }
}

impl Default for TraceContext {
    fn default() -> Self {
        Self::new_root()
    }
}

fn random_nonzero<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    loop {
        rand::thread_rng().fill_bytes(&mut bytes);
        if bytes.iter().any(|byte| *byte != 0) {
            return bytes;
        }
    }
}

fn encode_hex(input: &[u8], output: &mut [u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (byte, pair) in input.iter().zip(output.as_chunks_mut::<2>().0) {
        pair[0] = HEX[(byte >> 4) as usize];
        pair[1] = HEX[(byte & 0x0f) as usize];
    }
}

fn decode_hex<const N: usize>(input: &[u8]) -> Result<[u8; N], TraceContextError> {
    let mut bytes = [0; N];
    if input.len() != N * 2 {
        return Err(TraceContextError::InvalidTraceParent);
    }
    let (pairs, _) = input.as_chunks::<2>();
    for (output, pair) in bytes.iter_mut().zip(pairs) {
        let digit = |byte: u8| match byte {
            b'0'..=b'9' => Ok(byte - b'0'),
            b'a'..=b'f' => Ok(byte - b'a' + 10),
            _ => Err(TraceContextError::InvalidTraceParent),
        };
        *output = digit(pair[0])? * 16 + digit(pair[1])?;
    }
    Ok(bytes)
}

fn valid_key(key: &str) -> bool {
    fn part(value: &str, max: usize, digit_start: bool) -> bool {
        !value.is_empty()
            && value.len() <= max
            && (value.as_bytes()[0].is_ascii_lowercase()
                || (digit_start && value.as_bytes()[0].is_ascii_digit()))
            && value.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'_' | b'-' | b'*' | b'/')
            })
    }
    match key.split_once('@') {
        Some((tenant, system)) => part(tenant, 241, true) && part(system, 14, false),
        None => part(key, 256, false),
    }
}

fn validated_tracestate(input: &str) -> Option<String> {
    if input.len() > MAX_TRACESTATE_BYTES || !input.is_ascii() {
        return None;
    }
    let mut keys = BTreeSet::new();
    let mut normalized = String::with_capacity(input.len());
    for (index, member) in input.split(',').enumerate() {
        if index >= MAX_TRACESTATE_MEMBERS {
            return None;
        }
        let member = member.trim_matches([' ', '\t']);
        if member.is_empty() {
            continue;
        }
        let (key, value) = member.split_once('=')?;
        if !valid_key(key)
            || !keys.insert(key)
            || value.is_empty()
            || value.len() > 256
            || value.ends_with(' ')
            || !value
                .bytes()
                .all(|byte| (0x20..=0x7e).contains(&byte) && !matches!(byte, b',' | b'='))
        {
            return None;
        }
        if !normalized.is_empty() {
            normalized.push(',');
        }
        normalized.push_str(member);
    }
    (!normalized.is_empty()).then_some(normalized)
}
