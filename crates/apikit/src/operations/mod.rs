//! Typed operations: one definition and one function, callable over a
//! persistent connection, as an HTTP endpoint and in process.
//!
//! ```
//! use apikit_rs::{operations::{Call, Operation, Operations}, prelude::*};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Deserialize, JsonSchema, ApiModel)]
//! #[api_model(validate = check_post)]
//! struct Post { room: u64, text: String }
//!
//! fn check_post(post: &Post) -> ApiResult<()> {
//!     if post.text.is_empty() { Err(ApiError::invalid("text is empty")) } else { Ok(()) }
//! }
//!
//! #[derive(Serialize, JsonSchema)]
//! struct Posted { id: u64 }
//!
//! async fn post(call: Call, input: Post) -> ApiResult<Posted> {
//!     call.check()?; // still connected, in time and authorized
//!     Ok(Posted { id: input.room })
//! }
//!
//! let operations = Operations::new()
//!     .add(Operation::new("messages.post", Access::Public), post);
//! let api = Api::new("chat").operations(operations);
//! # api.check().unwrap();
//! ```
//!
//! A cancelled, late or disconnected call has its future dropped at the next
//! await. That stops the function; it does not undo what it already did.
use crate::{
    error::Interruption,
    policy::{resolve_limits, RequestBudget, ResolvedLimits},
    request::{CallLease, RequestControl},
    Access, ApiError, ApiResult, AppError, AppState, Config, HttpMethod, PolicyProfile,
    PrincipalContext, RequestLimits, TenantId,
};
use apikit_core::{
    identity::{AuthorizationPolicy, Permission},
    metrics::{Metrics, OperationKind, OperationMetrics, OperationObservation, OperationOutcome},
    OperationContext,
};
use axum::http::StatusCode;
use futures_util::FutureExt;
use schemars::JsonSchema;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
#[cfg(any(feature = "websocket", feature = "live"))]
use std::sync::atomic::{AtomicU8, Ordering};
use std::{
    any::Any,
    collections::{HashMap, HashSet},
    future::Future,
    marker::PhantomData,
    panic::AssertUnwindSafe,
    pin::Pin,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{sync::Semaphore, time::Instant};
use tokio_util::sync::CancellationToken;

#[cfg(feature = "websocket")]
mod end;
#[cfg(feature = "websocket")]
mod envelope;
mod http;
mod input;
#[cfg(feature = "live")]
mod live;
mod output;
#[cfg(feature = "websocket")]
mod relay;
#[cfg(feature = "websocket")]
pub(crate) mod sign_in;
#[cfg(feature = "websocket")]
pub(crate) mod socket;
#[cfg(feature = "live")]
mod sse;
#[cfg(feature = "websocket")]
mod subscriptions;
#[cfg(feature = "websocket")]
mod window;
mod work;

#[cfg(feature = "live")]
pub use crate::live::Restart;
#[cfg(all(feature = "live", feature = "websocket"))]
pub use envelope::{LiveEnvelope, LiveEvent};
pub(crate) use http::handler;
use http::{endpoint, HttpRoute};
use input::invalid_input;
#[doc(hidden)]
pub use input::Fields;
pub use input::{OperationInput, RawJson};
#[cfg(feature = "live")]
pub use live::{Follow, Followed, Following, LiveReply, Received};
#[cfg(not(feature = "websocket"))]
use output::Frame;
pub use output::Output;
#[cfg(feature = "live")]
pub(crate) use sse::handler as sse_handler;
#[cfg(feature = "websocket")]
pub use {
    end::{EndedBy, SocketEnd},
    envelope::{Envelope, Incoming, JsonEnvelope, Reply},
    output::{Frame, FrameError},
    relay::{CallKey, EncodedText, Outgoing, Relay, RelayStart, RelayedCall, Stopped},
    sign_in::SignIn,
    socket::OperationSocket,
};

const MAX_NAME_BYTES: usize = 128;
const DEFAULT_BLOCKING_THREADS: usize = 64;
// Tokio's own ceiling for blocking threads.
const MAX_BLOCKING_THREADS: usize = 512;

/// An operation served over connections and in process only.
pub struct Callable;
/// An operation that is also an HTTP endpoint; see [`Operation::http`].
pub struct Http;
/// A live operation that is also served as server-sent events; see
/// [`Operation::sse`].
#[cfg(feature = "live")]
pub struct EventStream;

mod exposure {
    use super::{input::Fields, OperationInput};
    pub type FieldsDecoder<I> = fn(Fields) -> Result<I, serde_json::Error>;

    // Assembling input from paths and queries is a second decoder per input
    // type. The type state compiles it only for operations that ask for HTTP.
    pub trait Exposure {
        fn fields<I: OperationInput>() -> Option<FieldsDecoder<I>>;
    }
    impl Exposure for super::Callable {
        fn fields<I: OperationInput>() -> Option<FieldsDecoder<I>> {
            None
        }
    }
    impl Exposure for super::Http {
        fn fields<I: OperationInput>() -> Option<FieldsDecoder<I>> {
            Some(I::decode_fields)
        }
    }
    /// What an operation with one reply may be exposed as.
    pub trait Single: Exposure {}
    impl Single for super::Callable {}
    impl Single for super::Http {}
    /// Exposures with an endpoint of their own.
    pub trait Routed {}
    impl Routed for super::Http {}
    #[cfg(feature = "live")]
    mod live {
        use super::*;
        impl Exposure for super::super::EventStream {
            fn fields<I: OperationInput>() -> Option<FieldsDecoder<I>> {
                Some(I::decode_fields)
            }
        }
        impl Routed for super::super::EventStream {}
        /// What an operation with events may be exposed as.
        pub trait Streaming: Exposure {}
        impl Streaming for super::super::Callable {}
        impl Streaming for super::super::EventStream {}
    }
    #[cfg(feature = "live")]
    pub use live::Streaming;
}

/// The definition of one operation. Every transport reads the same one.
pub struct Operation<T = Callable> {
    definition: Definition,
    transport: PhantomData<fn() -> T>,
}

pub(crate) struct Definition {
    name: String,
    summary: Option<String>,
    pub(crate) access: Access,
    profile: Option<String>,
    limits: RequestLimits,
    authorization: Option<AuthorizationPolicy>,
    read_only: bool,
    in_order: Option<Arc<str>>,
    #[cfg(feature = "websocket")]
    compressed: bool,
    http: Option<HttpRoute>,
}

impl Operation {
    /// `name` is what callers send. Access is explicit: there is no default.
    pub fn new(name: impl Into<String>, access: Access) -> Self {
        Self {
            definition: Definition {
                name: name.into(),
                summary: None,
                access,
                profile: None,
                limits: RequestLimits::default(),
                authorization: None,
                read_only: false,
                in_order: None,
                #[cfg(feature = "websocket")]
                compressed: false,
                http: None,
            },
            transport: PhantomData,
        }
    }
}

impl<T> Operation<T> {
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.definition.summary = Some(summary.into());
        self
    }

    /// The deadline of one call, covering decoding and the function. Without it
    /// [`Operations::default_timeout`] applies. It cannot exceed the named
    /// profile or `Config::request_timeout`.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.definition.limits.timeout = Some(timeout);
        self
    }

    /// At most this many calls of this operation run at once across every
    /// transport. Further calls are refused, never queued.
    pub fn concurrency(mut self, calls: usize) -> Self {
        self.definition.limits.concurrency = Some(calls);
        self
    }

    /// Use a [`PolicyProfile`] registered with `Api::policy`.
    pub fn policy(mut self, profile: impl Into<String>) -> Self {
        self.definition.profile = Some(profile.into());
        self
    }

    /// Add verified role, permission or tenant requirements.
    pub fn authorization(mut self, policy: AuthorizationPolicy) -> Self {
        self.definition.authorization = Some(policy);
        self
    }

    /// Declare that the operation changes nothing. Connection rules and
    /// tooling can read it; the framework cannot verify it.
    pub fn read_only(mut self) -> Self {
        self.definition.read_only = true;
        self
    }

    /// Run the calls of one connection to all operations of this `lane` one
    /// after another, in the order they arrived. A client can then send the
    /// next call without waiting for the reply to the last one. Calls to other
    /// lanes, to operations without one and on other connections go on.
    ///
    /// The next call starts when the one before it has ended, whatever its
    /// outcome, and so has work it handed to [`Call::finish`] or a blocking
    /// thread. While it waits it counts against its own deadline and every
    /// limit, like a running one. The replies name their calls as always; a
    /// long one can still arrive after a short one behind it.
    ///
    /// Calls that arrive on no connection, over HTTP or inside the process, are
    /// not put in order: their caller waits for the reply instead.
    pub fn in_order(mut self, lane: impl Into<String>) -> Self {
        self.definition.in_order = Some(lane.into().into());
        self
    }

    /// Compress its replies where the socket and the client allow it; see
    /// `OperationSocket::compression`. Its errors are not compressed, and
    /// neither are the events that follow a live operation: their feed decides.
    ///
    /// Not for a reply that joins a secret, such as a token, with text somebody
    /// else can choose, such as a search term: the length of the encrypted
    /// message would tell, after some tries, what the secret is.
    #[cfg(feature = "websocket-compression")]
    pub fn compressed(mut self) -> Self {
        self.definition.compressed = true;
        self
    }

    /// Also serve this operation as an HTTP endpoint. Path captures and, for
    /// GET and DELETE, query pairs fill input fields of the same name; other
    /// methods read the remaining fields from a JSON object body.
    pub fn http(
        mut self,
        method: HttpMethod,
        path: impl Into<String>,
        success: u16,
    ) -> Operation<Http> {
        self.definition.http = Some(HttpRoute::new(method, path.into(), success));
        Operation {
            definition: self.definition,
            transport: PhantomData,
        }
    }

    /// Also serve this live operation as server-sent events with GET. Path
    /// captures and query pairs fill input fields of the same name. The first
    /// event, named `followed`, is the reply; the events of the stream carry
    /// their position as id, so a browser that reconnects resumes by itself.
    #[cfg(feature = "live")]
    pub fn sse(
        mut self,
        path: impl Into<String>,
        policy: crate::realtime::ConnectionPolicy,
    ) -> Operation<EventStream> {
        self.definition.http = Some(HttpRoute::stream(path.into(), policy));
        Operation {
            definition: self.definition,
            transport: PhantomData,
        }
    }
}

impl<T: exposure::Routed> Operation<T> {
    /// Adjust the generated endpoint, for example its version or CSRF header.
    pub fn endpoint(
        mut self,
        configure: impl FnOnce(crate::Endpoint) -> crate::Endpoint + Send + Sync + 'static,
    ) -> Self {
        if let Some(route) = &mut self.definition.http {
            route.configure(configure);
        }
        self
    }
}

type OperationFuture = Pin<Box<dyn Future<Output = ApiResult<Output>> + Send>>;
type Invoke = Box<dyn Fn(Call, Input) -> OperationFuture + Send + Sync>;

/// The undecoded input of one call.
enum Input {
    Json(InputText),
    // Boxed: only some HTTP calls have it, and every call's task reserves
    // room for the larger of the two.
    Fields(Box<Fields>),
}

/// Input text and whatever must be released once it has been decoded.
struct InputText {
    text: Box<dyn AsRef<str> + Send>,
}

impl InputText {
    fn new(text: impl AsRef<str> + Send + 'static) -> Self {
        Self {
            text: Box::new(text),
        }
    }
}

struct Registration {
    definition: Definition,
    invoke: Invoke,
    input_schema: fn() -> Option<Value>,
    output_schema: fn() -> Value,
    /// Only a live operation has events.
    events_schema: Option<fn() -> Value>,
}

impl Registration {
    fn new<T, I, O, F, Fut>(operation: Operation<T>, function: F) -> Self
    where
        T: exposure::Exposure,
        I: OperationInput,
        O: Serialize + JsonSchema + Send + 'static,
        F: Fn(Call, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ApiResult<O>> + Send + 'static,
    {
        Self::finishing(
            operation,
            function,
            Output::new,
            crate::response_schema::<O>,
        )
    }

    fn finishing<T, I, O, F, Fut>(
        operation: Operation<T>,
        function: F,
        finish: fn(O) -> Output,
        output_schema: fn() -> Value,
    ) -> Self
    where
        T: exposure::Exposure,
        I: OperationInput,
        O: Send + 'static,
        F: Fn(Call, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ApiResult<O>> + Send + 'static,
    {
        let fields = T::fields::<I>();
        Self {
            definition: operation.definition,
            // Decoding finishes, and frees the raw text, before the function
            // starts. It stays out of the future so every call state is small.
            invoke: Box::new(move |call, input| {
                let decoded = match input {
                    Input::Json(text) => I::decode((*text.text).as_ref()),
                    Input::Fields(input) => match fields {
                        Some(decode) => decode(*input),
                        None => Err(serde::de::Error::custom("operation has no HTTP input")),
                    },
                };
                let ready = decoded.map_err(invalid_input).and_then(|input| {
                    input.check()?;
                    Ok(input)
                });
                match ready {
                    Ok(input) => {
                        let running = function(call, input);
                        Box::pin(async move { running.await.map(finish) })
                    }
                    Err(error) => Box::pin(std::future::ready(Err(error))),
                }
            }),
            input_schema: I::schema,
            output_schema,
            events_schema: None,
        }
    }
}

type Observer = Arc<dyn Fn(&OperationEvent<'_>) + Send + Sync>;
type Presenter = Arc<dyn Fn(ApiError) -> ApiError + Send + Sync>;

/// The operations of one application, installed with `Api::operations`.
#[derive(Default)]
pub struct Operations {
    registrations: Vec<Registration>,
    fallback: Option<Registration>,
    observer: Option<Observer>,
    presenter: Option<Presenter>,
    default_timeout: Option<Duration>,
    blocking_threads: Option<usize>,
}

impl Operations {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `async fn(Call, Input) -> ApiResult<Output>`.
    pub fn add<T, I, O, F, Fut>(mut self, operation: Operation<T>, function: F) -> Self
    where
        T: exposure::Single,
        I: OperationInput,
        O: Serialize + JsonSchema + Send + 'static,
        F: Fn(Call, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ApiResult<O>> + Send + 'static,
    {
        self.registrations
            .push(Registration::new(operation, function));
        self
    }

    /// Register a live operation: `async fn(Call, Input) ->
    /// ApiResult<LiveReply<Snapshot, Event>>`. Its caller gets one reply and
    /// then the events of the feed the function chose with [`Call::follow`],
    /// until either side ends it.
    #[cfg(feature = "live")]
    pub fn add_live<T, I, S, E, F, Fut>(mut self, operation: Operation<T>, function: F) -> Self
    where
        T: exposure::Streaming,
        I: OperationInput,
        S: Serialize + JsonSchema + Send + 'static,
        E: Serialize + JsonSchema + 'static,
        F: Fn(Call, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ApiResult<LiveReply<S, E>>> + Send + 'static,
    {
        let mut registration = Registration::finishing(
            operation,
            function,
            LiveReply::into_output,
            crate::response_schema::<Followed<S>>,
        );
        registration.events_schema = Some(crate::response_schema::<E>);
        self.registrations.push(registration);
        self
    }

    /// Register a blocking `fn(Call, Input) -> ApiResult<Output>`. It runs as
    /// by [`Call::blocking`]; the async threads never wait for it.
    pub fn add_blocking<T, I, O>(
        self,
        operation: Operation<T>,
        function: impl Fn(Call, I) -> ApiResult<O> + Send + Sync + 'static,
    ) -> Self
    where
        T: exposure::Single,
        I: OperationInput,
        O: Serialize + JsonSchema + Send + 'static,
    {
        let function = Arc::new(function);
        self.add(operation, move |call: Call, input: I| {
            let function = function.clone();
            async move {
                let inner = call.clone();
                call.blocking(move || function(inner, input)).await
            }
        })
    }

    /// The deadline of every operation that names neither a timeout nor a
    /// profile. Set it when `Config::request_timeout`, the ceiling of all
    /// deadlines, has to admit a few much longer operations.
    pub fn default_timeout(mut self, timeout: Duration) -> Self {
        self.default_timeout = Some(timeout);
        self
    }

    /// How many blocking functions run at once, 64 unless set. Further ones
    /// wait within their call's deadline.
    pub fn blocking_threads(mut self, threads: usize) -> Self {
        self.blocking_threads = Some(threads);
        self
    }

    /// Serve every name that is not registered, under the access, deadline and
    /// limits of `operation`; its own name labels metrics. The requested name
    /// is [`Call::name`]. Take and return [`RawJson`] to pass documents along
    /// untouched, for example while moving from another server step by step.
    pub fn fallback<I, O, F, Fut>(mut self, operation: Operation, function: F) -> Self
    where
        I: OperationInput,
        O: Serialize + JsonSchema + Send + 'static,
        F: Fn(Call, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ApiResult<O>> + Send + 'static,
    {
        self.fallback = Some(Registration::new(operation, function));
        self
    }

    /// See every finished call once: name, time, outcome and the original
    /// error with its private cause. Runs on the calling task, so hand slow
    /// work to a queue. Without an observer no clock is read.
    pub fn observe(
        mut self,
        observer: impl Fn(&OperationEvent<'_>) + Send + Sync + 'static,
    ) -> Self {
        self.observer = Some(Arc::new(observer));
        self
    }

    /// Decide what callers see of an error, after the observer saw the
    /// original. Without this, status, code, detail and data are sent as they
    /// are and the private cause never is.
    pub fn present_errors(
        mut self,
        present: impl Fn(ApiError) -> ApiError + Send + Sync + 'static,
    ) -> Self {
        self.presenter = Some(Arc::new(present));
        self
    }

    fn all(&self) -> impl Iterator<Item = &Registration> {
        self.registrations.iter().chain(&self.fallback)
    }

    // Before anything reads the limits: routes, contracts and checks agree.
    pub(crate) fn apply_defaults(&mut self) {
        for registration in self.registrations.iter_mut().chain(&mut self.fallback) {
            let definition = &mut registration.definition;
            if definition.profile.is_none() && definition.limits.timeout.is_none() {
                definition.limits.timeout = self.default_timeout;
            }
        }
    }

    pub(crate) fn http_routes(
        &mut self,
    ) -> impl Iterator<Item = Result<OperationRoute, String>> + '_ {
        self.registrations
            .iter_mut()
            .enumerate()
            .filter_map(|(index, registration)| {
                let route = registration.definition.http.take()?;
                #[cfg(feature = "live")]
                let stream = route.stream.clone();
                Some(
                    endpoint(registration, route).map(|(endpoint, policy)| OperationRoute {
                        index,
                        name: registration.definition.name.clone(),
                        endpoint,
                        policy,
                        #[cfg(feature = "live")]
                        stream,
                    }),
                )
            })
    }

    #[cfg(feature = "websocket")]
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.registrations
            .iter()
            .any(|registration| registration.definition.name.as_str() == name)
    }

    #[cfg(feature = "websocket")]
    pub(crate) fn is_compressed(&self, name: &str) -> bool {
        self.registrations.iter().any(|registration| {
            registration.definition.name.as_str() == name && registration.definition.compressed
        })
    }

    #[cfg(feature = "websocket")]
    pub(crate) fn has_http_route(&self, name: &str) -> bool {
        self.registrations.iter().any(|registration| {
            registration.definition.name.as_str() == name && registration.definition.http.is_some()
        })
    }

    #[cfg(feature = "websocket")]
    pub(crate) fn any_protected(&self) -> bool {
        self.all()
            .any(|registration| registration.definition.access != Access::Public)
    }

    pub(crate) fn contracts(&self, config: &Config) -> Vec<OperationContract> {
        self.registrations
            .iter()
            .map(|registration| {
                let definition = &registration.definition;
                OperationContract {
                    name: definition.name.clone(),
                    summary: definition.summary.clone(),
                    access: definition.access.clone(),
                    policy: definition.profile.clone(),
                    read_only: definition.read_only,
                    in_order: definition.in_order.as_deref().map(str::to_owned),
                    timeout_ms: definition
                        .limits
                        .timeout
                        .unwrap_or(config.request_timeout)
                        .as_millis() as u64,
                    input: (registration.input_schema)(),
                    output: (registration.output_schema)(),
                    events: registration.events_schema.map(|schema| schema()),
                    transports: Vec::new(),
                }
            })
            .collect()
    }

    #[cfg(all(feature = "live", feature = "websocket"))]
    pub(crate) fn live_names(&self) -> impl Iterator<Item = &str> {
        self.all()
            .filter(|registration| registration.events_schema.is_some())
            .map(|registration| registration.definition.name.as_str())
    }

    fn limits(&self, definition: &Definition) -> RequestLimits {
        let mut limits = definition.limits;
        if definition.profile.is_none() && limits.timeout.is_none() {
            limits.timeout = self.default_timeout;
        }
        limits
    }

    /// `relays` are the definitions of the sockets that have one.
    pub(crate) fn check<'a>(
        &'a self,
        relays: impl Iterator<Item = &'a Definition>,
        config: &Config,
        profiles: &HashMap<&str, &PolicyProfile>,
        verified_identity: bool,
    ) -> Result<(), AppError> {
        if self
            .blocking_threads
            .is_some_and(|threads| !(1..=MAX_BLOCKING_THREADS).contains(&threads))
        {
            return Err(AppError::Invalid(
                "operations: blocking_threads must be 1..=512".into(),
            ));
        }
        let mut names = HashSet::new();
        let own = self.all().map(|registration| &registration.definition);
        for definition in own.chain(relays) {
            let name = definition.name.as_str();
            let invalid = |reason: &str| {
                Err(AppError::InvalidAt {
                    subject: format!("operation {name}"),
                    reason: reason.into(),
                })
            };
            if name.is_empty()
                || name.len() > MAX_NAME_BYTES
                || !name.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':' | b'/')
                })
            {
                return invalid("names are 1..=128 letters, digits or . _ - : /");
            }
            if !names.insert(name) {
                return invalid("registered twice");
            }
            if definition
                .in_order
                .as_ref()
                .is_some_and(|lane| lane.is_empty() || lane.len() > MAX_NAME_BYTES)
            {
                return invalid("the name of an in_order lane is 1..=128 bytes");
            }
            let profile = match &definition.profile {
                Some(profile) => match profiles.get(profile.as_str()) {
                    Some(profile) if profile.access == definition.access => Some(*profile),
                    Some(_) => return invalid("access differs from its policy profile"),
                    None => return invalid("unknown policy profile"),
                },
                None => None,
            };
            resolve_limits(config, profile, self.limits(definition))
                .map_err(|error| error.at(format!("operation {name}")))?;
            if let Access::Permission(permission) = &definition.access {
                if Permission::new(permission.clone()).is_err() {
                    return invalid("invalid permission");
                }
            }
            if definition.access != Access::Public && !verified_identity {
                return invalid("protected operations require a verified authenticator");
            }
            if let Some(policy) = &definition.authorization {
                if definition.access == Access::Public {
                    return invalid("an authorization policy requires protected access");
                }
                if policy.requires_resource() {
                    return invalid("resource rules need the function to load the resource");
                }
            }
        }
        Ok(())
    }

    pub(crate) fn prepare(
        mut self,
        config: &Config,
        profiles: &HashMap<String, (PolicyProfile, Arc<Semaphore>)>,
        control: &RequestControl,
        metrics: Option<&Metrics>,
        #[cfg(feature = "websocket")] sockets: &[Arc<OperationSocket>],
    ) -> Result<Runtime, AppError> {
        let registrations = std::mem::take(&mut self.registrations);
        let fallback = self.fallback.take();
        let prepare = |definition: &Definition, invoke: Invoke, live: bool| {
            let profile = definition.profile.as_ref().map(|name| &profiles[name]);
            let limits = resolve_limits(
                config,
                profile.map(|(profile, _)| profile),
                self.limits(definition),
            )?;
            let metrics = metrics
                .map(|metrics| {
                    metrics.operation(OperationKind::Inbound, &format!("op {}", definition.name))
                })
                .transpose()
                .map_err(|error| AppError::Invalid(format!("operation metrics: {error}")))?;
            Ok::<_, AppError>(Arc::new(OperationInfo {
                name: definition.name.as_str().into(),
                access: definition.access.clone(),
                read_only: definition.read_only,
                in_order: definition.in_order.clone(),
                #[cfg(feature = "websocket")]
                compressed: definition.compressed,
                authorization: definition.authorization.clone(),
                limits,
                budget: RequestBudget::new(
                    control.permits.clone(),
                    profile.map(|(_, permits)| permits.clone()),
                    limits.endpoint_concurrency,
                ),
                invoke,
                live,
                metrics,
            }))
        };
        #[cfg(feature = "websocket")]
        for relay in sockets.iter().filter_map(|socket| socket.relay.as_ref()) {
            // The relay of the connection gets the calls instead.
            let invoke: Invoke =
                Box::new(|_, _| Box::pin(std::future::ready(Err(ApiError::internal()))));
            let _ = relay
                .operation
                .set(prepare(&relay.definition, invoke, false)?);
        }
        let registered = |registration: Registration| {
            let live = registration.events_schema.is_some();
            prepare(&registration.definition, registration.invoke, live)
        };
        let list = registrations
            .into_iter()
            .map(registered)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Runtime {
            by_name: list
                .iter()
                .enumerate()
                .map(|(index, operation)| (operation.name.clone(), index))
                .collect(),
            list,
            fallback: fallback.map(registered).transpose()?,
            observer: self.observer,
            presenter: self.presenter,
            blocking: Arc::new(Semaphore::new(
                self.blocking_threads.unwrap_or(DEFAULT_BLOCKING_THREADS),
            )),
            control: control.clone(),
        })
    }
}

/// The public contract of one operation, from the same registration the
/// runtime dispatches. Schemas are generated when this is read.
#[derive(Clone, Debug, Serialize)]
pub struct OperationContract {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub access: Access,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    pub read_only: bool,
    /// The lane of [`Operation::in_order`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_order: Option<String>,
    pub timeout_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    pub output: Value,
    /// What follows the reply of a live operation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events: Option<Value>,
    /// Where callers outside this process reach it; empty when nowhere.
    pub transports: Vec<OperationTransport>,
}

/// One way callers outside the process reach an operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum OperationTransport {
    Http {
        method: HttpMethod,
        path: String,
        success: u16,
    },
    WebSocket {
        path: String,
        /// `json` for the built-in message format, `custom` for the
        /// application's own.
        format: &'static str,
        /// The operation the first message must call; see [`SignIn`].
        #[serde(skip_serializing_if = "Option::is_none")]
        sign_in: Option<String>,
        /// A credential in the handshake serves instead of `sign_in`.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        or_headers: bool,
    },
    /// Server-sent events of a live operation.
    Sse { path: String },
}

/// An operation's own endpoint.
pub(crate) struct OperationRoute {
    pub index: usize,
    pub name: String,
    pub endpoint: crate::Endpoint,
    pub policy: crate::RoutePolicy,
    #[cfg(feature = "live")]
    pub stream: Option<crate::realtime::ConnectionPolicy>,
}

/// A registered operation as connection rules and observers see it.
pub struct OperationInfo {
    name: Arc<str>,
    access: Access,
    read_only: bool,
    in_order: Option<Arc<str>>,
    #[cfg(feature = "websocket")]
    compressed: bool,
    authorization: Option<AuthorizationPolicy>,
    limits: ResolvedLimits,
    budget: RequestBudget,
    invoke: Invoke,
    live: bool,
    metrics: Option<OperationMetrics>,
}

impl OperationInfo {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn access(&self) -> &Access {
        &self.access
    }
    /// As declared by [`Operation::read_only`].
    pub fn read_only(&self) -> bool {
        self.read_only
    }
    /// The lane of [`Operation::in_order`].
    pub fn in_order(&self) -> Option<&str> {
        self.in_order.as_deref()
    }
    /// Whether events follow its reply.
    pub fn is_live(&self) -> bool {
        self.live
    }

    fn authorize(&self, principal: Option<&PrincipalContext>) -> ApiResult<()> {
        if self.access == Access::Public {
            return Ok(());
        }
        let principal = principal.ok_or(crate::auth::AuthorizationError::Unauthenticated)?;
        principal
            .check_validity()
            .map_err(|_| crate::auth::AuthorizationError::Expired)?;
        if matches!(&self.access, Access::Permission(permission) if !principal.has_permission(permission))
        {
            return Err(crate::auth::AuthorizationError::MissingPermission.into());
        }
        if let Some(policy) = &self.authorization {
            policy.authorize(principal, None)?;
        }
        Ok(())
    }
}

/// The context of one call. Cloning is cheap, and a clone may move to another
/// thread or task.
#[derive(Clone)]
pub struct Call(Arc<CallContext>);

struct CallContext {
    state: AppState,
    operation: Arc<OperationInfo>,
    // Only a fallback serves a name other than its own.
    requested: Option<Box<str>>,
    principal: Option<PrincipalContext>,
    context: OperationContext,
    // The transport owns the admission. A `Call` that outlives its function
    // must not keep capacity occupied by merely existing.
    lease: Weak<CallLease>,
    origin: CallOrigin,
    /// Whether it asked for the end of its connection.
    #[cfg(any(feature = "websocket", feature = "live"))]
    ending: AtomicU8,
}

#[cfg(any(feature = "websocket", feature = "live"))]
const RUNNING: u8 = 0;
#[cfg(any(feature = "websocket", feature = "live"))]
const ASKED: u8 = 1;
/// Its connection has looked and will not look again.
#[cfg(any(feature = "websocket", feature = "live"))]
const FINISHED: u8 = 2;

/// What a call takes from the connection it arrived on.
#[derive(Clone, Default)]
struct CallOrigin {
    session: Option<Arc<dyn Any + Send + Sync>>,
    #[cfg(any(feature = "websocket", feature = "live"))]
    connection: Option<crate::realtime::ConnectionContext>,
    #[cfg(feature = "live")]
    seats: Option<Arc<crate::live::Seats>>,
    /// Where the caller of a live operation left off.
    #[cfg(feature = "live")]
    after: Option<Arc<str>>,
}

impl Call {
    /// The name the caller used.
    pub fn name(&self) -> &str {
        self.0
            .requested
            .as_deref()
            .unwrap_or(&self.0.operation.name)
    }

    pub fn state(&self) -> &AppState {
        &self.0.state
    }

    /// A typed resource this operation needs; see [`AppState::require`].
    pub fn require<R: Send + Sync + 'static>(
        &self,
        key: &apikit_core::ResourceKey<R>,
    ) -> ApiResult<Arc<R>> {
        self.0.state.require(key)
    }

    /// The verified caller. Always present when access is not public.
    pub fn principal(&self) -> Option<&PrincipalContext> {
        self.0.principal.as_ref()
    }

    pub fn tenant(&self) -> Option<&TenantId> {
        self.principal()?.tenant()
    }

    /// The state the application keeps for this connection; see
    /// `OperationSocket::session`. `None` when the call did not arrive on a
    /// connection with a session of this type, for example over HTTP.
    pub fn session<S: Send + Sync + 'static>(&self) -> Option<&S> {
        self.0.origin.session.as_deref()?.downcast_ref()
    }

    /// The connection this call arrived on, to identify or close it.
    #[cfg(any(feature = "websocket", feature = "live"))]
    pub fn connection(&self) -> Option<&crate::realtime::ConnectionContext> {
        self.0.origin.connection.as_ref()
    }

    /// End the connection this call arrived on, once its reply has been sent: to
    /// sign out, to take away the access of this very device, after a changed
    /// password. `false` when it did not arrive on one, for example over HTTP.
    ///
    /// From now on no further call starts on the connection, also of those that
    /// were sent already and wait for their turn. Until this call has finished
    /// they get the error `connection_ending`. Then, however it finished, its reply
    /// is the last one. Calls that still run are cancelled and get no reply,
    /// though what they did stays done; long replies on their way and the events
    /// the client follows stop. The connection closes with this reason, which a
    /// `close_rule` sees as `ConnectionError::Revoked`, like after
    /// [`Connections::end_where`](crate::realtime::Connections::end_where). That is
    /// for all others: it ends a connection at once and lets no reply through.
    ///
    /// A client that does not take the reply is closed too, within the limits for
    /// every slow client: `send_timeout`, or `heartbeat_timeout` where
    /// `max_in_flight` is set, and the time its data needs at
    /// `min_bytes_per_second`.
    /// Server-sent events of an HTTP response end as soon as the client reads on.
    /// The first reason counts when several calls ask. Work that asks after its
    /// call has finished ends the connection at once, unless another call is about
    /// to end it with its reply.
    ///
    /// Make the change first and ask then, or the client may be told that it is
    /// signed out while its session goes on. Other connections of the caller are
    /// ended with `end_where`, leaving out this one by its `request_id`.
    ///
    /// ```
    /// # use apikit_rs::{operations::Call, prelude::*};
    /// async fn sign_out(call: Call, (): ()) -> ApiResult<()> {
    ///     // sessions.end(call.principal()).await?;
    ///     call.end_connection("signed_out", "You signed out.");
    ///     Ok(())
    /// }
    /// ```
    #[cfg(any(feature = "websocket", feature = "live"))]
    pub fn end_connection(&self, code: &'static str, detail: &'static str) -> bool {
        let Some(connection) = self.connection() else {
            return false;
        };
        let reason = crate::realtime::ConnectionError::Revoked { code, detail };
        let first = connection.leave(reason);
        let asked =
            self.0
                .ending
                .compare_exchange(RUNNING, ASKED, Ordering::AcqRel, Ordering::Acquire);
        // Whoever asked first ends it; the reply of that call may be on its way.
        if first && asked == Err(FINISHED) {
            connection.fail(reason);
        }
        // Server-sent events look for it themselves.
        #[cfg(feature = "live")]
        if let Some(seats) = &self.0.origin.seats {
            seats.wake.wake();
        }
        true
    }

    #[cfg(feature = "websocket")]
    fn asks_for_end(&self) -> bool {
        self.0.ending.load(Ordering::Acquire) == ASKED
    }

    /// Whether the connection has to end with this call, which is over.
    #[cfg(feature = "websocket")]
    fn ends_connection(&self) -> bool {
        self.0.ending.swap(FINISHED, Ordering::AcqRel) == ASKED
    }

    fn interrupted(&self, error: apikit_core::OperationError) -> ApiError {
        match error {
            apikit_core::OperationError::Cancelled => error.into(),
            apikit_core::OperationError::Deadline => {
                self.0.operation.limits.deadline_scope.deadline_error()
            }
        }
    }

    /// Deadline, cancellation and trace context, for adapters that take them
    /// and for work that outlives a dropped future.
    pub fn context(&self) -> &OperationContext {
        &self.0.context
    }

    /// Ask again whether this call may still act: not cancelled, in time and
    /// still authorized. Call it right before an effect that cannot be undone.
    pub fn check(&self) -> ApiResult<()> {
        self.0.context.check()?;
        self.0.operation.authorize(self.principal())
    }
}

/// One finished call, as given to [`Operations::observe`].
pub struct OperationEvent<'a> {
    name: &'a str,
    operation: Option<&'a OperationInfo>,
    principal: Option<&'a PrincipalContext>,
    elapsed: Duration,
    outcome: OperationOutcome,
    error: Option<&'a ApiError>,
    abandoned: bool,
}

impl OperationEvent<'_> {
    /// The requested name. When [`Self::operation`] is `None` or a fallback it
    /// is caller-supplied text: do not use it as an unbounded metric label.
    pub fn name(&self) -> &str {
        self.name
    }
    /// `None` when nothing serves the requested name.
    pub fn operation(&self) -> Option<&OperationInfo> {
        self.operation
    }
    pub fn principal(&self) -> Option<&PrincipalContext> {
        self.principal
    }
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }
    /// This is not a call but the failure of work it handed over with
    /// [`Call::finish`] or [`Call::blocking`] and no longer waited for. The
    /// call itself was reported when it ended; do not count it twice.
    pub fn abandoned(&self) -> bool {
        self.abandoned
    }
    /// `ServerError` is the application's fault; a wrong input, a refused
    /// caller or a missing object is `ClientError`; a full limit `Rejected`.
    /// Cancelled, late and rejected are what the framework did, never a guess
    /// from an error's code.
    pub fn outcome(&self) -> OperationOutcome {
        self.outcome
    }
    /// The error before [`Operations::present_errors`], with its cause.
    pub fn error(&self) -> Option<&ApiError> {
        self.error
    }
}

fn outcome(error: Option<&ApiError>) -> OperationOutcome {
    let Some(error) = error else {
        return OperationOutcome::Success;
    };
    match error.interruption() {
        Some(Interruption::Cancelled) => OperationOutcome::Cancelled,
        Some(Interruption::Deadline) => OperationOutcome::Deadline,
        Some(Interruption::Capacity) => OperationOutcome::Rejected,
        None if error.status().is_server_error() => OperationOutcome::ServerError,
        None => OperationOutcome::ClientError,
    }
}

// Reports exactly once, also when the call future is dropped midway.
struct Watch {
    call: Call,
    observer: Option<(Observer, Instant)>,
    metrics: Option<OperationObservation>,
}

impl Watch {
    fn start(runtime: &Runtime, call: &Call) -> Option<Self> {
        let metrics = call.0.operation.metrics.as_ref();
        if runtime.observer.is_none() && metrics.is_none() {
            return None;
        }
        Some(Self {
            call: call.clone(),
            observer: runtime
                .observer
                .clone()
                .map(|observer| (observer, Instant::now())),
            metrics: metrics.map(OperationMetrics::start),
        })
    }

    fn report(&mut self, outcome: OperationOutcome, error: Option<&ApiError>) {
        if let Some(metrics) = self.metrics.take() {
            metrics.finish(outcome);
        }
        if let Some((observer, started)) = self.observer.take() {
            notify(
                &observer,
                &OperationEvent {
                    name: self.call.name(),
                    operation: Some(&self.call.0.operation),
                    principal: self.call.principal(),
                    elapsed: started.elapsed(),
                    outcome,
                    error,
                    abandoned: false,
                },
            );
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.metrics.is_some() || self.observer.is_some() {
            let late = Instant::now() >= self.call.0.context.deadline();
            self.report(
                if late {
                    OperationOutcome::Deadline
                } else {
                    OperationOutcome::Cancelled
                },
                None,
            );
        }
    }
}

// A broken observer must not change the reply or stop the connection.
fn notify(observer: &Observer, event: &OperationEvent<'_>) {
    if std::panic::catch_unwind(AssertUnwindSafe(|| observer(event))).is_err() {
        tracing::error!("operation_observer_panicked");
    }
}

#[derive(Debug, thiserror::Error)]
#[error("operation panicked: {0}")]
struct Panicked(String);

fn panicked(payload: Box<dyn std::any::Any + Send>) -> ApiError {
    let message = payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-text payload".into());
    ApiError::unexpected(Panicked(message))
}

/// Operations bound to one running application.
pub(crate) struct Runtime {
    by_name: HashMap<Arc<str>, usize>,
    list: Vec<Arc<OperationInfo>>,
    fallback: Option<Arc<OperationInfo>>,
    observer: Option<Observer>,
    presenter: Option<Presenter>,
    blocking: Arc<Semaphore>,
    control: RequestControl,
}

impl Runtime {
    fn find(&self, name: &str) -> ApiResult<&Arc<OperationInfo>> {
        self.find_or(name, None)
    }

    /// With what serves other names here instead of the fallback.
    fn find_or<'a>(
        &'a self,
        name: &str,
        other: Option<&'a Arc<OperationInfo>>,
    ) -> ApiResult<&'a Arc<OperationInfo>> {
        self.by_name
            .get(name)
            .map(|index| &self.list[*index])
            .or(other
                .or(self.fallback.as_ref())
                .filter(|_| !name.is_empty() && name.len() <= MAX_NAME_BYTES))
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    "operation_not_found",
                    "No operation has this name.",
                )
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn call(
        &self,
        state: AppState,
        operation: &Arc<OperationInfo>,
        name: &str,
        principal: Option<PrincipalContext>,
        context: OperationContext,
        lease: &Arc<CallLease>,
        origin: CallOrigin,
    ) -> Call {
        Call(Arc::new(CallContext {
            state,
            requested: (name != &*operation.name).then(|| name.into()),
            operation: operation.clone(),
            principal,
            context,
            lease: Arc::downgrade(lease),
            origin,
            #[cfg(any(feature = "websocket", feature = "live"))]
            ending: AtomicU8::new(RUNNING),
        }))
    }

    // Decode and validate now, run when awaited. Callers wrap this and the
    // writing of the reply in one `guarded`, so that every panic between
    // admission and the last byte becomes the ordinary internal error.
    fn execute(&self, call: Call, input: Input) -> OperationFuture {
        let operation = call.0.operation.clone();
        (operation.invoke)(call, input)
    }

    /// The same, for transports that do not already enforce the deadline.
    async fn execute_within(&self, call: Call, input: Input) -> ApiResult<Output> {
        let running = call.clone();
        running
            .0
            .context
            .run(self.execute(call, input))
            .await
            .unwrap_or_else(|error| Err(running.interrupted(error)))
    }

    fn admit(&self, operation: &OperationInfo) -> ApiResult<Arc<CallLease>> {
        self.control.admit_call(&operation.budget).map(Arc::new)
    }

    #[cfg(all(feature = "websocket", feature = "live"))]
    fn any_live(&self) -> bool {
        self.list.iter().any(|operation| operation.live)
    }

    fn present(&self, error: ApiError) -> ApiError {
        match &self.presenter {
            Some(present) => std::panic::catch_unwind(AssertUnwindSafe(|| present(error)))
                .unwrap_or_else(|_| {
                    tracing::error!("operation_error_presenter_panicked");
                    ApiError::internal()
                }),
            None => error,
        }
    }

    // A call refused before it had a context is still one finished call.
    fn refuse(
        &self,
        name: &str,
        operation: Option<&OperationInfo>,
        principal: Option<&PrincipalContext>,
        error: ApiError,
    ) -> ApiError {
        let outcome = outcome(Some(&error));
        if let Some(metrics) = operation.and_then(|operation| operation.metrics.as_ref()) {
            metrics.start().finish(outcome);
        }
        if let Some(observer) = &self.observer {
            notify(
                observer,
                &OperationEvent {
                    name,
                    operation,
                    principal,
                    elapsed: Duration::ZERO,
                    outcome,
                    error: Some(&error),
                    abandoned: false,
                },
            );
        }
        self.present(error)
    }
}

async fn guarded<T>(work: impl Future<Output = ApiResult<T>>) -> ApiResult<T> {
    AssertUnwindSafe(work)
        .catch_unwind()
        .await
        .unwrap_or_else(|payload| Err(panicked(payload)))
}

/// Call operations of a running application without a transport: the same
/// decoding, access rules, limits, deadline and error shape. The principal is
/// taken as given, so this exercises authorization, not authentication.
#[derive(Clone)]
pub struct OperationsHandle {
    pub(crate) runtime: Arc<Runtime>,
    pub(crate) state: AppState,
    pub(crate) session: Option<Arc<dyn Any + Send + Sync>>,
}

impl OperationsHandle {
    /// Calls made through the returned handle see `session` as
    /// [`Call::session`]. The rule of an `OperationSocket` is not applied.
    pub fn with_session<S: Send + Sync + 'static>(&self, session: S) -> Self {
        Self {
            session: Some(Arc::new(session)),
            ..self.clone()
        }
    }

    /// Dropping the returned future cancels the call.
    pub async fn call<O: DeserializeOwned>(
        &self,
        name: &str,
        principal: Option<PrincipalContext>,
        input: impl Serialize,
    ) -> ApiResult<O> {
        let bytes = self
            .run(
                name,
                principal,
                input,
                false,
                CallOrigin::default(),
                |output| {
                    let mut frame = Frame::unbounded();
                    frame.output(&output)?;
                    Ok(frame.into_bytes())
                },
            )
            .await?;
        serde_json::from_slice(&bytes).map_err(ApiError::unexpected)
    }

    async fn run<R>(
        &self,
        name: &str,
        principal: Option<PrincipalContext>,
        input: impl Serialize,
        live: bool,
        mut origin: CallOrigin,
        finish: impl FnOnce(Output) -> ApiResult<R>,
    ) -> ApiResult<R> {
        let runtime = &self.runtime;
        let input = serde_json::to_string(&input).map_err(ApiError::unexpected)?;
        let refuse = |operation: Option<&OperationInfo>, error| {
            runtime.refuse(name, operation, principal.as_ref(), error)
        };
        let operation = runtime.find(name).map_err(|error| refuse(None, error))?;
        if operation.live != live {
            return Err(refuse(Some(operation), events_mismatch(operation.live)));
        }
        operation
            .authorize(principal.as_ref())
            .map_err(|error| refuse(Some(operation), error))?;
        let lease = runtime
            .admit(operation)
            .map_err(|error| refuse(Some(operation), error))?;
        origin.session = self.session.clone();
        let cancellation = CancellationToken::new();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let context = OperationContext::new(
            Instant::now() + operation.limits.timeout,
            cancellation.clone(),
        );
        let call = runtime.call(
            self.state.clone(),
            operation,
            name,
            principal.clone(),
            context,
            &lease,
            origin,
        );
        let mut watch = Watch::start(runtime, &call);
        let result = guarded(async {
            let output = runtime
                .execute_within(call, Input::Json(InputText::new(input)))
                .await?;
            finish(output)
        })
        .await;
        if let Some(watch) = &mut watch {
            let error = result.as_ref().err();
            watch.report(outcome(error), error);
        }
        result.map_err(|error| runtime.present(error))
    }
}

/// The caller cannot take what the operation sends, or expects more.
fn events_mismatch(live: bool) -> ApiError {
    let (code, detail) = if live {
        (
            "events_unsupported",
            "This operation sends events, which cannot be received this way.",
        )
    } else {
        ("no_events", "This operation sends no events to follow.")
    };
    ApiError::new(StatusCode::NOT_IMPLEMENTED, code, detail)
}
