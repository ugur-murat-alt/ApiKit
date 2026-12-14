//! Typed native Tonic calls bound to cases in the existing fixture runner.
//! Messages and status details are never included in discovery or reports.
use crate::{RunnerError, RunnerServices, TestSuite};
use apikit::axum::body::Body;
use apikit::axum::http::{uri::PathAndQuery, Request};
use prost::{Message, Name};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    future::Future,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};
use tonic::{client::Grpc, metadata::MetadataMap, transport::Channel, Code, Streaming};
use tonic_prost::ProstCodec;

const MAX_MESSAGES: usize = 16;
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const MAX_EXCHANGE_BYTES: usize = 1024 * 1024;
type CallFuture = Pin<Box<dyn Future<Output = Result<NativeOutcome, String>> + Send>>;
type Call = dyn Fn(Channel, MetadataMap, PathAndQuery, Duration) -> CallFuture + Send + Sync;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Unary,
    ServerStreaming,
    ClientStreaming,
    Bidirectional,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Unary => "unary",
            Self::ServerStreaming => "server_streaming",
            Self::ClientStreaming => "client_streaming",
            Self::Bidirectional => "bidirectional",
        }
    }
    fn streaming(self) -> (bool, bool) {
        match self {
            Self::Unary => (false, false),
            Self::ServerStreaming => (false, true),
            Self::ClientStreaming => (true, false),
            Self::Bidirectional => (true, true),
        }
    }
}

/// Additive native gRPC evidence. HTTP status is not inferred from a gRPC code.
#[derive(Debug, Serialize)]
pub struct GrpcReport {
    pub kind: &'static str,
    pub expected_code: i32,
    pub actual_code: Option<i32>,
    pub request_messages: usize,
    pub response_messages: usize,
}

/// A bounded, type-checked RPC invocation through native Tonic.
///
/// Generate Prost Name implementations with Config::enable_type_names().
/// The runner verifies both message names and streaming shape against the
/// application's registered protobuf descriptors before starting resources.
/// All calls require --local, --allow-write and an isolated per-case factory.
#[derive(Clone)]
pub struct GrpcExchange {
    kind: Kind,
    input_type: String,
    output_type: String,
    expected_code: Code,
    request_messages: usize,
    prepared_bytes: usize,
    call: Arc<Call>,
}
impl std::fmt::Debug for GrpcExchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GrpcExchange([REDACTED])")
    }
}

impl GrpcExchange {
    pub fn unary<I, O>(request: I, expected: O) -> Result<Self, RunnerError>
    where
        I: Message + Name + Default + Clone + Send + Sync + 'static,
        O: Message + Name + Default + Clone + PartialEq + Send + Sync + 'static,
    {
        let bytes = bounded(&[&request], &[&expected])?;
        Ok(Self::new::<I, O>(
            Kind::Unary,
            1,
            bytes,
            move |channel, metadata, path, deadline| {
                let request = request.clone();
                let expected = expected.clone();
                Box::pin(async move {
                    let mut client = ready(channel).await?;
                    let response = client
                        .unary(
                            rpc_request(request, metadata, deadline),
                            path,
                            ProstCodec::<I, O>::default(),
                        )
                        .await;
                    Ok(unary_outcome(response, &expected))
                })
            },
        ))
    }

    pub fn server_streaming<I, O>(request: I, expected: Vec<O>) -> Result<Self, RunnerError>
    where
        I: Message + Name + Default + Clone + Send + Sync + 'static,
        O: Message + Name + Default + Clone + PartialEq + Send + Sync + 'static,
    {
        let bytes = bounded(&[&request], &expected.iter().collect::<Vec<_>>())?;
        let expected = Arc::new(expected);
        Ok(Self::new::<I, O>(
            Kind::ServerStreaming,
            1,
            bytes,
            move |channel, metadata, path, deadline| {
                let request = request.clone();
                let expected = expected.clone();
                Box::pin(async move {
                    let mut client = ready(channel).await?;
                    let response = client
                        .server_streaming(
                            rpc_request(request, metadata, deadline),
                            path,
                            ProstCodec::<I, O>::default(),
                        )
                        .await;
                    stream_outcome(response, &expected).await
                })
            },
        ))
    }

    pub fn client_streaming<I, O>(requests: Vec<I>, expected: O) -> Result<Self, RunnerError>
    where
        I: Message + Name + Default + Clone + Send + Sync + 'static,
        O: Message + Name + Default + Clone + PartialEq + Send + Sync + 'static,
    {
        let bytes = bounded(&requests.iter().collect::<Vec<_>>(), &[&expected])?;
        let count = requests.len();
        Ok(Self::new::<I, O>(
            Kind::ClientStreaming,
            count,
            bytes,
            move |channel, metadata, path, deadline| {
                let requests = requests.clone();
                let expected = expected.clone();
                Box::pin(async move {
                    let mut client = ready(channel).await?;
                    let response = client
                        .client_streaming(
                            rpc_request(futures_util::stream::iter(requests), metadata, deadline),
                            path,
                            ProstCodec::<I, O>::default(),
                        )
                        .await;
                    Ok(unary_outcome(response, &expected))
                })
            },
        ))
    }

    pub fn bidirectional<I, O>(requests: Vec<I>, expected: Vec<O>) -> Result<Self, RunnerError>
    where
        I: Message + Name + Default + Clone + Send + Sync + 'static,
        O: Message + Name + Default + Clone + PartialEq + Send + Sync + 'static,
    {
        let bytes = bounded(
            &requests.iter().collect::<Vec<_>>(),
            &expected.iter().collect::<Vec<_>>(),
        )?;
        let count = requests.len();
        let expected = Arc::new(expected);
        Ok(Self::new::<I, O>(
            Kind::Bidirectional,
            count,
            bytes,
            move |channel, metadata, path, deadline| {
                let requests = requests.clone();
                let expected = expected.clone();
                Box::pin(async move {
                    let mut client = ready(channel).await?;
                    let response = client
                        .streaming(
                            rpc_request(futures_util::stream::iter(requests), metadata, deadline),
                            path,
                            ProstCodec::<I, O>::default(),
                        )
                        .await;
                    stream_outcome(response, &expected).await
                })
            },
        ))
    }

    fn new<I: Name, O: Name>(
        kind: Kind,
        request_messages: usize,
        prepared_bytes: usize,
        call: impl Fn(Channel, MetadataMap, PathAndQuery, Duration) -> CallFuture
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self {
            kind,
            input_type: I::full_name(),
            output_type: O::full_name(),
            expected_code: Code::Ok,
            request_messages,
            prepared_bytes,
            call: Arc::new(call),
        }
    }

    /// Expect an exact native gRPC status. For non-OK statuses, successful
    /// response-value assertions do not apply. Status text/details stay private.
    pub fn expect_code(mut self, code: Code) -> Self {
        self.expected_code = code;
        self
    }

    pub(crate) fn pending_report(&self) -> GrpcReport {
        GrpcReport {
            kind: self.kind.name(),
            expected_code: self.expected_code as i32,
            actual_code: None,
            request_messages: self.request_messages,
            response_messages: 0,
        }
    }

    pub(crate) fn prepared_bytes(&self) -> usize {
        self.prepared_bytes
    }

    fn validate_case(&self, case: &crate::TestFixture) -> Result<(), RunnerError> {
        if case.request.method != "POST"
            || case.expected != 200
            || case.request.body.is_some()
            || case.request.raw_body.is_some()
            || case.request.byte_body.is_some()
            || case.request.path.contains('?')
            || !case.checks.json.is_empty()
            || !case.checks.headers.is_empty()
            || case.checks.schema.is_some()
            || case.checks.bytes.is_some()
            || case.checks.byte_length.is_some()
            || case.checks.sha256.is_some()
        {
            return Err(RunnerError::usage(
                "gRPC fixtures require bodyless POST, expected 200 for the HTTP envelope, and typed exchange assertions; use expect_code for native status",
            ));
        }
        if case.request.headers.keys().any(|name| {
            let name = name.to_ascii_lowercase();
            name.starts_with("grpc-")
                || name.ends_with("-bin")
                || matches!(
                    name.as_str(),
                    "content-type"
                        | "content-length"
                        | "host"
                        | "te"
                        | "connection"
                        | "transfer-encoding"
                )
        }) {
            return Err(RunnerError::usage(
                "gRPC transport headers and binary metadata are owned by the native typed client",
            ));
        }
        Ok(())
    }
}

fn bounded<I: Message, O: Message>(inputs: &[&I], outputs: &[&O]) -> Result<usize, RunnerError> {
    if inputs.len() > MAX_MESSAGES || outputs.len() > MAX_MESSAGES {
        return Err(RunnerError::usage(
            "gRPC exchanges allow at most 16 messages in each direction",
        ));
    }
    let lengths = inputs
        .iter()
        .map(|message| message.encoded_len())
        .chain(outputs.iter().map(|message| message.encoded_len()));
    let mut total = 0usize;
    for bytes in lengths {
        if bytes > MAX_MESSAGE_BYTES {
            return Err(RunnerError::usage("gRPC fixture message exceeds 64 KiB"));
        }
        total = total.saturating_add(bytes);
        if total > MAX_EXCHANGE_BYTES {
            return Err(RunnerError::usage("gRPC fixture messages exceed 1 MiB"));
        }
    }
    Ok(total)
}

fn rpc_request<T>(message: T, metadata: MetadataMap, deadline: Duration) -> tonic::Request<T> {
    let mut request = tonic::Request::new(message);
    *request.metadata_mut() = metadata;
    request.set_timeout(deadline);
    request
}

async fn ready(channel: Channel) -> Result<Grpc<Channel>, String> {
    let mut client = Grpc::new(channel)
        .max_decoding_message_size(MAX_MESSAGE_BYTES)
        .max_encoding_message_size(MAX_MESSAGE_BYTES);
    client
        .ready()
        .await
        .map_err(|_| "native gRPC client is unavailable".to_string())?;
    Ok(client)
}

struct NativeOutcome {
    code: Code,
    received: usize,
    values_match: bool,
}
fn unary_outcome<O: PartialEq>(
    response: Result<tonic::Response<O>, tonic::Status>,
    expected: &O,
) -> NativeOutcome {
    match response {
        Ok(response) => NativeOutcome {
            code: Code::Ok,
            received: 1,
            values_match: response.get_ref() == expected,
        },
        Err(status) => NativeOutcome {
            code: status.code(),
            received: 0,
            values_match: false,
        },
    }
}
async fn stream_outcome<O: Message + Default + PartialEq>(
    response: Result<tonic::Response<Streaming<O>>, tonic::Status>,
    expected: &[O],
) -> Result<NativeOutcome, String> {
    let mut stream = match response {
        Ok(response) => response.into_inner(),
        Err(status) => {
            return Ok(NativeOutcome {
                code: status.code(),
                received: 0,
                values_match: false,
            })
        }
    };
    let mut count = 0usize;
    let mut matches = true;
    loop {
        match stream.message().await {
            Ok(Some(message)) => {
                if count >= MAX_MESSAGES {
                    return Err("gRPC response message count exceeds CLI limit".into());
                }
                matches &= expected.get(count) == Some(&message);
                count += 1;
            }
            Ok(None) => {
                return Ok(NativeOutcome {
                    code: Code::Ok,
                    received: count,
                    values_match: matches && count == expected.len(),
                })
            }
            Err(status) => {
                return Ok(NativeOutcome {
                    code: status.code(),
                    received: count,
                    values_match: false,
                })
            }
        }
    }
}

pub(crate) fn validate_inventory(
    api: &apikit::Api,
    suite: &TestSuite,
    services: &RunnerServices,
) -> Result<(), RunnerError> {
    let contracts = api.grpc_contracts();
    for (id, exchange) in &services.grpc_exchanges {
        let case = suite
            .cases
            .iter()
            .find(|case| case.id == *id)
            .ok_or_else(|| RunnerError::usage("gRPC exchange has no matching fixture"))?;
        exchange.validate_case(case)?;
        #[cfg(any(feature = "websocket", feature = "sse"))]
        if services.exchanges.contains_key(id) {
            return Err(RunnerError::usage(
                "a fixture cannot register both realtime and gRPC exchanges",
            ));
        }
        let contract = contracts
            .iter()
            .find(|contract| contract.endpoint.path == case.request.path)
            .ok_or_else(|| {
                RunnerError::usage("gRPC fixture path is not registered by a protobuf service")
            })?;
        if (contract.client_streaming, contract.server_streaming) != exchange.kind.streaming()
            || contract.input_type.trim_start_matches('.') != exchange.input_type
            || contract.output_type.trim_start_matches('.') != exchange.output_type
        {
            return Err(RunnerError::usage("gRPC fixture message types or streaming shape do not match the registered protobuf method"));
        }
    }
    Ok(())
}

pub(crate) struct GrpcResponse {
    pub report: GrpcReport,
    pub failures: Vec<String>,
    pub ms: f64,
}

pub(crate) async fn dispatch(
    request: Request<Body>,
    address: SocketAddr,
    exchange: &GrpcExchange,
    deadline: Duration,
) -> Result<GrpcResponse, String> {
    let started = Instant::now();
    let path = request
        .uri()
        .path_and_query()
        .cloned()
        .ok_or_else(|| "gRPC fixture requires a canonical method path".to_string())?;
    let metadata = MetadataMap::from_headers(request.into_parts().0.headers);
    let channel = Channel::from_shared(format!("http://{address}"))
        .map_err(|_| "invalid owned gRPC listener address")?
        .connect_timeout(deadline)
        .timeout(deadline)
        .concurrency_limit(1)
        .buffer_size(1)
        .connect()
        .await
        .map_err(|_| "owned loopback gRPC connection failed")?;
    let remaining = deadline
        .checked_sub(started.elapsed())
        .ok_or_else(|| "gRPC connection consumed the exchange deadline".to_string())?;
    let outcome = (exchange.call)(channel, metadata, path, remaining).await?;
    let mut report = exchange.pending_report();
    report.actual_code = Some(outcome.code as i32);
    report.response_messages = outcome.received;
    let mut failures = Vec::new();
    if outcome.code != exchange.expected_code {
        failures.push(format!(
            "gRPC code: expected {}, got {}",
            exchange.expected_code as i32, outcome.code as i32
        ));
    } else if outcome.code == Code::Ok && !outcome.values_match {
        failures
            .push("gRPC typed response messages did not match the declared expectations".into());
    }
    Ok(GrpcResponse {
        report,
        failures,
        ms: started.elapsed().as_secs_f64() * 1000.0,
    })
}

pub(crate) fn validate_bindings(
    suite: &TestSuite,
    exchanges: &BTreeMap<String, GrpcExchange>,
) -> Result<(), RunnerError> {
    for (id, exchange) in exchanges {
        let case = suite
            .cases
            .iter()
            .find(|case| case.id == *id)
            .ok_or_else(|| RunnerError::usage("gRPC exchange has no matching fixture"))?;
        exchange.validate_case(case)?;
    }
    Ok(())
}

/// Negative native-status fixtures do not substitute for positive RPC coverage.
pub(crate) fn complete_inventory(
    api: &apikit::Api,
    mut suite: TestSuite,
    services: &RunnerServices,
    include_smoke: bool,
) -> Result<TestSuite, RunnerError> {
    if include_smoke {
        for (index, contract) in api.grpc_contracts().iter().enumerate() {
            let positive = suite.cases.iter().any(|case| {
                case.request.path == contract.endpoint.path
                    && services
                        .grpc_exchanges
                        .get(&case.id)
                        .is_some_and(|exchange| exchange.expected_code == Code::Ok)
            });
            let missing_smoke = suite.cases.iter().any(|case| {
                case.request.path == contract.endpoint.path
                    && case.id.starts_with("smoke.")
                    && case.skip.is_some()
            });
            if !positive && !missing_smoke {
                let mut case = crate::TestFixture::new(
                    format!("smoke.GRPC.{}", index + 1),
                    crate::RequestSpec::new("POST", &contract.endpoint.path),
                    200,
                );
                case.skip = Some("no registered positive typed gRPC fixture".into());
                suite.cases.push(case);
                suite.dependency_map_complete = false;
            }
        }
    }
    suite.validate()?;
    Ok(suite)
}
