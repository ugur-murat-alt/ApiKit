//! Bounded real-connection exchanges for the existing fixture runner.
//! Exchange payloads are assertions, never report or tracing content.
use crate::{inputs, transport::ResponseData, RequestSpec, RunnerError, RunnerServices, TestSuite};
use apikit::axum::{
    body::Body,
    http::{HeaderMap, Request},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, io::Write, net::SocketAddr, path::Path, time::Instant};

const MAX_MESSAGES: usize = 16;
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const MAX_EXCHANGE_BYTES: usize = 1024 * 1024;
const MAX_EXCHANGES: usize = 1024;

/// Ordered JSON message assertions on a real, owned loopback connection.
/// WebSocket sends require isolated resources, a per-case factory and allow-write.
#[derive(Clone, Deserialize)]
#[serde(tag = "transport", rename_all = "snake_case", deny_unknown_fields)]
pub enum RealtimeExchange {
    #[cfg(feature = "websocket")]
    #[serde(rename = "websocket")]
    WebSocket {
        #[serde(default)]
        send: Vec<Value>,
        receive: Vec<Value>,
    },
    /// Opaque binary messages; vector boundaries are WebSocket messages.
    #[cfg(all(feature = "websocket", feature = "byte-streams"))]
    #[serde(rename = "websocket_binary")]
    WebSocketBinary {
        #[serde(default)]
        send: Vec<Vec<u8>>,
        receive: Vec<Vec<u8>>,
    },
    #[cfg(feature = "sse")]
    Sse { receive: Vec<Value> },
}

impl std::fmt::Debug for RealtimeExchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RealtimeExchange([REDACTED])")
    }
}

impl RealtimeExchange {
    pub(crate) fn validate(&self) -> Result<usize, RunnerError> {
        let (send, receive): (&[Value], &[Value]) = match self {
            #[cfg(all(feature = "websocket", feature = "byte-streams"))]
            Self::WebSocketBinary { send, receive } => {
                if send.len() > MAX_MESSAGES || receive.is_empty() || receive.len() > MAX_MESSAGES {
                    return Err(RunnerError::usage(
                        "binary exchanges require 1..=16 received messages and at most 16 sends",
                    ));
                }
                let mut bytes = 0usize;
                for value in send.iter().chain(receive) {
                    bytes = bytes.saturating_add(value.len());
                    if value.len() > MAX_MESSAGE_BYTES || bytes > MAX_EXCHANGE_BYTES {
                        return Err(RunnerError::usage(
                            "binary exchange exceeds its message or total byte limit",
                        ));
                    }
                }
                return Ok(bytes);
            }
            #[cfg(feature = "websocket")]
            Self::WebSocket { send, receive } => (send, receive),
            #[cfg(feature = "sse")]
            Self::Sse { receive } => (&[], receive),
        };
        if send.len() > MAX_MESSAGES || receive.is_empty() || receive.len() > MAX_MESSAGES {
            return Err(RunnerError::usage(
                "realtime exchanges require 1..=16 received messages and at most 16 sends",
            ));
        }
        let mut bytes = 0usize;
        for value in send.iter().chain(receive) {
            check_json_bounds(value, 0, &mut 0)?;
            let mut writer = BoundedSize(0);
            serde_json::to_writer(&mut writer, value)
                .map_err(|_| RunnerError::usage("realtime message exceeds 64 KiB"))?;
            bytes = bytes.saturating_add(writer.0);
            if bytes > MAX_EXCHANGE_BYTES {
                return Err(RunnerError::usage("realtime exchange exceeds 1 MiB"));
            }
        }
        Ok(bytes)
    }

    pub(crate) fn requires_write(&self) -> bool {
        match self {
            #[cfg(all(feature = "websocket", feature = "byte-streams"))]
            Self::WebSocketBinary { .. } => true,
            #[cfg(feature = "websocket")]
            Self::WebSocket { .. } => true,
            #[cfg(feature = "sse")]
            Self::Sse { .. } => false,
        }
    }

    pub(crate) fn validate_case(
        &self,
        request: &RequestSpec,
        expected: u16,
        checks: &crate::ResponseChecks,
    ) -> Result<(), RunnerError> {
        let status = match self {
            #[cfg(all(feature = "websocket", feature = "byte-streams"))]
            Self::WebSocketBinary { .. } => 101,
            #[cfg(feature = "websocket")]
            Self::WebSocket { .. } => 101,
            #[cfg(feature = "sse")]
            Self::Sse { .. } => 200,
        };
        if request.method != "GET"
            || request.body.is_some()
            || request.raw_body.is_some()
            || request.byte_body.is_some()
            || expected != status
        {
            return Err(RunnerError::usage(
                "realtime exchanges require bodyless GET and the transport success status",
            ));
        }
        if !checks.json.is_empty()
            || checks.schema.is_some()
            || checks.bytes.is_some()
            || checks.byte_length.is_some()
            || checks.sha256.is_some()
        {
            return Err(RunnerError::usage(
                "use exchange receive values for message assertions; HTTP body assertions do not describe a stream",
            ));
        }
        if request
            .headers
            .keys()
            .any(|name| name.to_ascii_lowercase().starts_with("sec-websocket-"))
        {
            return Err(RunnerError::usage(
                "WebSocket handshake headers are owned by the native test client",
            ));
        }
        Ok(())
    }
}

fn check_json_bounds(value: &Value, depth: usize, nodes: &mut usize) -> Result<(), RunnerError> {
    *nodes += 1;
    if depth > 64 || *nodes > 4096 {
        return Err(RunnerError::usage(
            "realtime JSON exceeds nesting or node limits",
        ));
    }
    match value {
        Value::Array(values) => {
            for value in values {
                check_json_bounds(value, depth + 1, nodes)?;
            }
        }
        Value::Object(values) => {
            for value in values.values() {
                check_json_bounds(value, depth + 1, nodes)?;
            }
        }
        _ => {}
    }
    Ok(())
}

struct BoundedSize(usize);
impl Write for BoundedSize {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_MESSAGE_BYTES.saturating_sub(self.0) {
            return Err(std::io::Error::other("bounded JSON"));
        }
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An additive fixture document: the v1 suite plus an optional top-level
/// `exchanges` map keyed by explicit fixture ID. The original TestSuite remains
/// unchanged; this type feeds the same runner and report format.
pub struct RealtimeSuite {
    suite: TestSuite,
    exchanges: BTreeMap<String, RealtimeExchange>,
    replaces_registered: bool,
}

impl RealtimeSuite {
    pub fn from_file(path: &Path) -> Result<Self, RunnerError> {
        Self::from_slice(&inputs::read_bounded(path).map_err(RunnerError::usage)?)
    }

    pub fn from_slice(bytes: &[u8]) -> Result<Self, RunnerError> {
        if bytes.len() > inputs::MAX_INPUT {
            return Err(RunnerError::usage("fixture file exceeds CLI limit"));
        }
        let document: FixtureDocument = serde_json::from_slice(bytes).map_err(|_| {
            RunnerError::usage("invalid fixture document or unavailable exchange transport")
        })?;
        let FixtureDocument {
            fixture_version,
            dependency_map_complete,
            cases,
            exchanges,
        } = document;
        let replaces_registered = exchanges.is_some();
        let exchanges = exchanges.unwrap_or_default();
        let suite = TestSuite {
            fixture_version,
            dependency_map_complete,
            cases,
        };
        suite.validate()?;
        validate_inventory(&suite, &exchanges)?;
        Ok(Self {
            suite,
            exchanges,
            replaces_registered,
        })
    }

    pub(crate) fn replaces_registered(&self) -> bool {
        self.replaces_registered
    }

    pub fn into_runner_parts(
        self,
        mut services: RunnerServices,
    ) -> Result<(TestSuite, RunnerServices), RunnerError> {
        for (id, exchange) in self.exchanges {
            services = services.with_realtime_exchange(id, exchange)?;
        }
        Ok((self.suite, services))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureDocument {
    fixture_version: u32,
    #[serde(default)]
    dependency_map_complete: bool,
    cases: Vec<crate::TestFixture>,
    #[serde(default, deserialize_with = "optional_unique_exchanges")]
    exchanges: Option<BTreeMap<String, RealtimeExchange>>,
}

fn optional_unique_exchanges<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, RealtimeExchange>>, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = BTreeMap<String, RealtimeExchange>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a bounded map of unique fixture IDs")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut values = BTreeMap::new();
            while let Some((id, exchange)) = map.next_entry::<String, RealtimeExchange>()? {
                if values.len() >= MAX_EXCHANGES || values.insert(id, exchange).is_some() {
                    return Err(serde::de::Error::custom("invalid exchange map"));
                }
            }
            Ok(values)
        }
    }
    deserializer.deserialize_map(Visitor).map(Some)
}

pub(crate) fn validate_inventory(
    suite: &TestSuite,
    exchanges: &BTreeMap<String, RealtimeExchange>,
) -> Result<(), RunnerError> {
    if exchanges.len() > MAX_EXCHANGES {
        return Err(RunnerError::usage("too many realtime exchanges"));
    }
    let mut bytes = 0usize;
    for (id, exchange) in exchanges {
        let case = suite
            .cases
            .iter()
            .find(|case| case.id == *id)
            .ok_or_else(|| {
                RunnerError::usage("realtime exchange refers to an unknown fixture ID")
            })?;
        bytes = bytes.saturating_add(exchange.validate()?);
        if bytes > 16 * 1024 * 1024 {
            return Err(RunnerError::usage("realtime suite payloads exceed 16 MiB"));
        }
        exchange.validate_case(&case.request, case.expected, &case.checks)?;
    }
    Ok(())
}

/// Retain an unfinished native client response until the owned server has
/// stopped and joined. Closing an SSE prefix probe first can make its deliberate
/// early disconnect look like a server I/O failure, particularly on Windows.
pub(crate) struct ExchangeResult {
    pub response: Result<ResponseData, String>,
    #[cfg(feature = "sse")]
    pub client: Option<(reqwest::Response, reqwest::Client)>,
}

impl ExchangeResult {
    fn new(response: Result<ResponseData, String>) -> Self {
        Self {
            response,
            #[cfg(feature = "sse")]
            client: None,
        }
    }
}

pub(crate) async fn dispatch(
    request: Request<Body>,
    address: SocketAddr,
    exchange: &RealtimeExchange,
) -> Result<ExchangeResult, String> {
    let started = Instant::now();
    let (parts, _) = request.into_parts();
    match exchange {
        #[cfg(feature = "websocket")]
        RealtimeExchange::WebSocket { send, receive } => Ok(ExchangeResult::new(
            websocket(
                parts,
                address,
                WebSocketFixtures::Json { send, receive },
                started,
            )
            .await,
        )),
        #[cfg(all(feature = "websocket", feature = "byte-streams"))]
        RealtimeExchange::WebSocketBinary { send, receive } => Ok(ExchangeResult::new(
            websocket(
                parts,
                address,
                WebSocketFixtures::Binary { send, receive },
                started,
            )
            .await,
        )),
        #[cfg(feature = "sse")]
        RealtimeExchange::Sse { receive } => sse(parts, address, receive, started).await,
    }
}

fn response(
    status: u16,
    headers: HeaderMap,
    started: Instant,
    failures: Vec<String>,
) -> Result<ResponseData, String> {
    if headers.len() > 128
        || headers
            .iter()
            .map(|(name, value)| name.as_str().len() + value.as_bytes().len())
            .sum::<usize>()
            > 64 * 1024
    {
        return Err("realtime handshake headers exceed CLI limit".into());
    }
    Ok(ResponseData {
        status,
        headers,
        ms: started.elapsed().as_secs_f64() * 1000.0,
        body: Vec::new(),
        trace: Vec::new(),
        exchange_failures: failures,
    })
}

fn compare_message(bytes: &[u8], expected: &Value, index: usize, failures: &mut Vec<String>) {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(value) if &value == expected => {}
        Ok(_) => failures.push(format!("realtime message {} assertion failed", index + 1)),
        Err(_) => failures.push(format!("realtime message {} is not valid JSON", index + 1)),
    }
}

#[cfg(feature = "websocket")]
enum WebSocketFixtures<'a> {
    Json {
        send: &'a [Value],
        receive: &'a [Value],
    },
    #[cfg(feature = "byte-streams")]
    Binary {
        send: &'a [Vec<u8>],
        receive: &'a [Vec<u8>],
    },
}

#[cfg(feature = "websocket")]
async fn websocket(
    parts: apikit::axum::http::request::Parts,
    address: SocketAddr,
    fixtures: WebSocketFixtures<'_>,
    started: Instant,
) -> Result<ResponseData, String> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        client::IntoClientRequest, protocol::WebSocketConfig, Error, Message,
    };
    let mut request = format!("ws://{address}{}", parts.uri)
        .into_client_request()
        .map_err(|_| "could not prepare WebSocket handshake")?;
    request.headers_mut().extend(parts.headers);
    let config = WebSocketConfig::default()
        .read_buffer_size(MAX_MESSAGE_BYTES)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE_BYTES + 1024)
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let (mut socket, handshake) =
        match tokio_tungstenite::connect_async_with_config(request, Some(config), true).await {
            Ok(connection) => connection,
            Err(Error::Http(handshake)) => {
                return response(
                    handshake.status().as_u16(),
                    handshake.headers().clone(),
                    started,
                    Vec::new(),
                );
            }
            Err(_) => return Err("loopback WebSocket handshake failed".into()),
        };
    let status = handshake.status().as_u16();
    let headers = handshake.headers().clone();
    let mut failures = Vec::new();
    let (outgoing, expected_messages): (Vec<Message>, usize) = match &fixtures {
        WebSocketFixtures::Json { send, receive } => (
            send.iter()
                .map(|value| {
                    serde_json::to_string(value)
                        .map(|text| Message::Text(text.into()))
                        .map_err(|_| "could not encode WebSocket fixture message")
                })
                .collect::<Result<Vec<_>, _>>()?,
            receive.len(),
        ),
        #[cfg(feature = "byte-streams")]
        WebSocketFixtures::Binary { send, receive } => (
            send.iter()
                .map(|value| Message::Binary(value.clone().into()))
                .collect(),
            receive.len(),
        ),
    };
    for message in outgoing {
        socket
            .send(message)
            .await
            .map_err(|_| "loopback WebSocket send failed")?;
    }
    let mut messages = 0usize;
    let mut controls = 0usize;
    let mut closed = false;
    let mut received_bytes = 0usize;
    while messages < expected_messages {
        let message = socket.next().await;
        if let Some(Ok(message)) = &message {
            received_bytes = received_bytes.saturating_add(message.len());
            if received_bytes > MAX_EXCHANGE_BYTES {
                return Err("WebSocket exchange exceeds 1 MiB".into());
            }
        }
        match message {
            Some(Ok(Message::Text(text))) => {
                match &fixtures {
                    WebSocketFixtures::Json { receive, .. } => compare_message(
                        text.as_bytes(),
                        &receive[messages],
                        messages,
                        &mut failures,
                    ),
                    #[cfg(feature = "byte-streams")]
                    WebSocketFixtures::Binary { .. } => {
                        failures.push(format!("realtime message {} was not binary", messages + 1))
                    }
                }
                messages += 1;
            }
            Some(Ok(Message::Binary(bytes))) => {
                match &fixtures {
                    #[cfg(feature = "byte-streams")]
                    WebSocketFixtures::Binary { receive, .. } => {
                        if bytes.as_ref() != receive[messages].as_slice() {
                            failures.push(format!(
                                "realtime binary message {} assertion failed",
                                messages + 1
                            ));
                        }
                    }
                    WebSocketFixtures::Json { .. } => {
                        let _ = bytes;
                        failures.push(format!(
                            "realtime message {} was not JSON text",
                            messages + 1
                        ));
                    }
                }
                messages += 1;
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {
                controls += 1;
                if controls > 128 {
                    return Err("WebSocket control-frame limit exceeded".into());
                }
                socket
                    .flush()
                    .await
                    .map_err(|_| "WebSocket control response failed")?;
            }
            Some(Ok(Message::Close(_))) | None => {
                closed = true;
                failures.push("realtime connection closed before all expected messages".into());
                break;
            }
            Some(Ok(Message::Frame(_))) | Some(Err(_)) => {
                return Err("loopback WebSocket receive failed".into());
            }
        }
    }
    if !closed {
        match socket.close(None).await {
            Ok(()) | Err(Error::ConnectionClosed | Error::AlreadyClosed) => {}
            Err(_) => return Err("loopback WebSocket close failed".into()),
        }
        loop {
            let message = socket.next().await;
            if let Some(Ok(message)) = &message {
                received_bytes = received_bytes.saturating_add(message.len());
                if received_bytes > MAX_EXCHANGE_BYTES {
                    return Err("WebSocket exchange exceeds 1 MiB".into());
                }
            }
            match message {
                None
                | Some(Ok(Message::Close(_)))
                | Some(Err(Error::ConnectionClosed | Error::AlreadyClosed)) => break,
                Some(Ok(_)) => {
                    controls += 1;
                    if controls > 128 {
                        return Err("WebSocket close-frame limit exceeded".into());
                    }
                }
                Some(Err(_)) => {
                    return Err("loopback WebSocket close acknowledgement failed".into())
                }
            }
        }
    } else {
        match socket.flush().await {
            Ok(()) | Err(Error::ConnectionClosed | Error::AlreadyClosed) => {}
            Err(_) => return Err("loopback WebSocket close acknowledgement failed".into()),
        }
    }
    response(status, headers, started, failures)
}

#[cfg(feature = "sse")]
async fn sse(
    parts: apikit::axum::http::request::Parts,
    address: SocketAddr,
    receive: &[Value],
    started: Instant,
) -> Result<ExchangeResult, String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .http1_only()
        .pool_max_idle_per_host(0)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| "could not create loopback SSE client")?;
    let mut received = client
        .get(format!("http://{address}{}", parts.uri))
        .headers(parts.headers)
        .send()
        .await
        .map_err(|_| "loopback SSE handshake failed")?;
    let result = async {
        let status = received.status().as_u16();
        let headers = received.headers().clone();
        let mut failures = Vec::new();
        if status != 200 {
            return response(status, headers, started, failures);
        }
        let media = headers
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .unwrap_or("")
            .trim();
        if !media.eq_ignore_ascii_case("text/event-stream") {
            failures.push("SSE handshake did not declare text/event-stream".into());
            return response(status, headers, started, failures);
        }
        let mut parser = SseMessages::default();
        let mut bytes = 0usize;
        while parser.received < receive.len() {
            let Some(chunk) = received
                .chunk()
                .await
                .map_err(|_| "loopback SSE body failed")?
            else {
                failures.push("SSE stream ended before all expected messages".into());
                break;
            };
            bytes = bytes.saturating_add(chunk.len());
            if bytes > MAX_EXCHANGE_BYTES {
                return Err("SSE exchange exceeds 1 MiB".into());
            }
            parser.feed(&chunk, receive, &mut failures)?;
        }
        response(status, headers, started, failures)
    }
    .await;
    let mut completed = ExchangeResult::new(result);
    completed.client = Some((received, client));
    Ok(completed)
}

/// Only the SSE data field is interpreted, for JSON fixture assertions. Framing
/// accepts LF, CRLF and CR across arbitrary HTTP chunks; comments/metadata do not
/// count as messages. This is a bounded test decoder, not a runtime transport.
#[cfg(feature = "sse")]
#[derive(Default)]
struct SseMessages {
    line: Vec<u8>,
    data: Vec<u8>,
    skip_lf: bool,
    first_line: bool,
    received: usize,
}

#[cfg(feature = "sse")]
impl SseMessages {
    fn feed(
        &mut self,
        bytes: &[u8],
        expected: &[Value],
        failures: &mut Vec<String>,
    ) -> Result<(), String> {
        for &byte in bytes {
            if self.received == expected.len() {
                break;
            }
            if self.skip_lf {
                self.skip_lf = false;
                if byte == b'\n' {
                    continue;
                }
            }
            if byte == b'\r' || byte == b'\n' {
                self.finish_line(expected, failures)?;
                self.skip_lf = byte == b'\r';
            } else {
                if self.line.len() >= MAX_MESSAGE_BYTES {
                    return Err("SSE line exceeds 64 KiB".into());
                }
                self.line.push(byte);
            }
        }
        Ok(())
    }

    fn finish_line(
        &mut self,
        expected: &[Value],
        failures: &mut Vec<String>,
    ) -> Result<(), String> {
        let mut line = std::mem::take(&mut self.line);
        if !self.first_line {
            self.first_line = true;
            if line.starts_with(&[0xef, 0xbb, 0xbf]) {
                line.drain(..3);
            }
        }
        if line.is_empty() {
            if !self.data.is_empty() {
                self.data.pop();
                compare_message(
                    &self.data,
                    &expected[self.received],
                    self.received,
                    failures,
                );
                self.received += 1;
                self.data.clear();
            }
        } else {
            let (field, mut value) = match line.iter().position(|byte| *byte == b':') {
                Some(at) => (&line[..at], &line[at + 1..]),
                None => (&line[..], &[][..]),
            };
            if value.first() == Some(&b' ') {
                value = &value[1..];
            }
            if field == b"data" {
                if value.len().saturating_add(1) > MAX_MESSAGE_BYTES.saturating_sub(self.data.len())
                {
                    return Err("SSE message exceeds 64 KiB".into());
                }
                self.data.extend_from_slice(value);
                self.data.push(b'\n');
            }
        }
        line.clear();
        self.line = line;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(feature = "sse")]
    #[test]
    fn sse_handles_every_chunk_boundary_multiline_comments_and_crlf() {
        let wire = b"\xef\xbb\xbf: heartbeat\r\ndata: {\r\ndata: \"value\": 7}\r\n\r\ndata: 9\r\r";
        for split in 0..=wire.len() {
            let mut parser = SseMessages::default();
            let mut failures = Vec::new();
            let expected = [json!({"value": 7}), json!(9)];
            parser
                .feed(&wire[..split], &expected, &mut failures)
                .unwrap();
            parser
                .feed(&wire[split..], &expected, &mut failures)
                .unwrap();
            assert_eq!(parser.received, 2);
            assert!(failures.is_empty());
        }
    }

    #[test]
    fn fixture_document_rejects_unknown_exchange_ids_and_transport() {
        let invalid = json!({"fixture_version":1,"cases":[],"exchanges":{
            "missing":{"transport":"unavailable","receive":[1]}
        }});
        assert!(RealtimeSuite::from_slice(&serde_json::to_vec(&invalid).unwrap()).is_err());
    }
}
