//! Who is calling, told by the first message instead of the handshake.
//!
//! The connection is not read beyond that message until its credential has been
//! verified, so nothing can run early and nothing piles up: TCP holds back what
//! the client has sent behind it.
use super::{guarded, socket::Shared, Incoming};
use crate::{
    auth::{AuthenticationError, PrincipalContext},
    realtime::{
        wire::{Message, Received, Utf8Bytes, Wire},
        Charge, ConnectionAdmission, ConnectionError,
    },
    ApiError, AppError, SecurityScheme,
};
use apikit_core::{metrics::OperationOutcome, OperationContext};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use futures_util::SinkExt;
use serde::de::DeserializeOwned;
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::Instant,
};

const DEFAULT_WITHIN: Duration = Duration::from_secs(5);
const MAX_WITHIN: Duration = Duration::from_secs(60);

type Credential = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
type Silent = Arc<dyn Fn(ConnectionError) -> bool + Send + Sync>;

/// The call that says who is calling, for clients that cannot send headers with
/// the handshake, such as a browser's `WebSocket`.
///
/// The first message must be a call to the named operation. The credential in
/// its input is checked by the application's `Authenticator`, like the header
/// of any other request. Then the operation runs as that caller, and so does
/// everything after it. The operation is an ordinary one: what it returns is
/// the application's choice.
///
/// Nothing else runs before that call has succeeded. Messages behind the first
/// one wait, so a client may send them at once. There is one attempt: a wrong
/// credential, any other first message or a failure of the operation is
/// answered with an error and ends the connection. The first message may have
/// up to 16 KiB.
///
/// The operation receives the credential as part of its input: it must not
/// return, log or store it. It cannot have an HTTP route as well, where the
/// credential could end up in an address.
///
/// ```
/// # use apikit_rs::{operations::{Call, Operation, Operations, OperationSocket, SignIn}, prelude::*, realtime::ConnectionPolicy, auth::*, core::OperationContext, axum::http::HeaderMap};
/// # struct Tokens;
/// # #[async_trait::async_trait]
/// # impl Authenticator for Tokens {
/// #     fn security_scheme(&self) -> SecurityScheme { SecurityScheme::Bearer }
/// #     async fn authenticate(&self, _: &HeaderMap, _: &OperationContext) -> Result<PrincipalContext, AuthenticationError> { Err(AuthenticationError::InvalidCredentials) }
/// # }
/// #[derive(serde::Deserialize, ApiModel, JsonSchema)]
/// # #[schemars(crate = "apikit_rs::schemars")]
/// struct SignInInput { token: String }
///
/// let api = Api::new("chat")
///     .authenticator(Tokens)
///     .operations(Operations::new().add(
///         Operation::new("session.open", Access::Authenticated),
///         |call: Call, _: SignInInput| async move {
///             Ok(call.principal().map(|principal| principal.subject().as_str().to_owned()))
///         },
///     ))
///     .operation_socket(
///         // Anyone may connect; only a verified caller gets further.
///         Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
///         OperationSocket::new(ConnectionPolicy {
///             allowed_origins: vec!["https://chat.example".into()],
///             ..ConnectionPolicy::default()
///         })
///         .sign_in(SignIn::new("session.open", |input: SignInInput| input.token)),
///     );
/// # api.check().unwrap();
/// ```
#[derive(Clone)]
pub struct SignIn {
    operation: Arc<str>,
    credential: Credential,
    within: Duration,
    waiting: Option<usize>,
    places: Arc<Semaphore>,
    pub(crate) or_headers: bool,
    silent: Option<Silent>,
}

impl SignIn {
    /// The first message calls `operation`; `credential` takes the token, key
    /// or whatever the `Authenticator` verifies out of its input. The value
    /// goes where the authenticator's [`SecurityScheme`] says, without a
    /// `Bearer` in front.
    pub fn new<I: DeserializeOwned>(
        operation: impl Into<String>,
        credential: impl Fn(I) -> String + Send + Sync + 'static,
    ) -> Self {
        Self {
            operation: operation.into().into(),
            credential: Arc::new(move |input| serde_json::from_str(input).ok().map(&credential)),
            within: DEFAULT_WITHIN,
            waiting: None,
            places: Arc::new(Semaphore::new(0)),
            or_headers: false,
            silent: None,
        }
    }

    /// Also accept callers who send the credential with the handshake, so that
    /// one path serves browsers and other clients.
    ///
    /// A handshake with the header the authenticator reads is verified like any
    /// other request; when that fails it is refused, and no first message gets a
    /// second chance. Such a caller is known at once and may call anything. The
    /// operation then is an ordinary one that may be called or not: the
    /// credential in its input is not looked at, `Call::principal` is the caller.
    /// Until it is answered a [`Relay`](super::Relay) sends nothing new, as after
    /// a first message; a long answer that has begun goes on.
    pub fn or_headers(mut self) -> Self {
        self.or_headers = true;
        self
    }

    /// Close without an error message when `silent` says so; the close code then
    /// tells everything. For clients that take every error at sign-in for a wrong
    /// credential and would ask their user for another one, although this server
    /// was only busy:
    ///
    /// ```
    /// # use apikit_rs::{operations::SignIn, realtime::ConnectionError};
    /// # fn quiet(sign_in: SignIn) -> SignIn {
    /// sign_in.silent_when(|error| {
    ///     matches!(
    ///         error,
    ///         ConnectionError::Capacity | ConnectionError::Refused { retry_after: Some(_), .. }
    ///     )
    /// })
    /// # }
    /// ```
    ///
    /// It gets what a `close_rule` gets, also when the operation itself failed:
    /// `Capacity` for a status of 429, 503 or 504, `Application` for any other
    /// server error and `Unauthorized` for the rest. `Operations::observe` sees
    /// the attempt either way.
    pub fn silent_when(
        mut self,
        silent: impl Fn(ConnectionError) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.silent = Some(Arc::new(silent));
        self
    }

    pub(super) fn is_silent(&self, error: ConnectionError) -> bool {
        self.silent.as_ref().is_some_and(|silent| {
            catch_unwind(AssertUnwindSafe(|| silent(error))).unwrap_or_else(|_| {
                tracing::error!("operation_sign_in_silent_panicked");
                false
            })
        })
    }

    /// How long a new connection may take until its credential is verified, 5
    /// seconds unless set and at most a minute.
    pub fn within(mut self, limit: Duration) -> Self {
        self.within = limit;
        self
    }

    /// How many connections of this route may be without a verified caller at
    /// the same time, a quarter of its `max_connections` unless set. Further
    /// ones are turned away, so that strangers cannot take every place.
    pub fn waiting(mut self, max: usize) -> Self {
        self.waiting = Some(max);
        self
    }

    pub(crate) fn operation(&self) -> &Arc<str> {
        &self.operation
    }

    /// Where `max_connections` is known.
    pub(super) fn prepare(mut self, max_connections: usize) -> Self {
        let places = self.waiting.unwrap_or((max_connections / 4).max(1));
        self.places = Arc::new(Semaphore::new(places.min(Semaphore::MAX_PERMITS)));
        self
    }

    pub(crate) fn check(&self, scheme: Option<&SecurityScheme>) -> Result<(), AppError> {
        let invalid = |error: &str| Err(AppError::Invalid(format!("operation socket: {error}")));
        if self.within.is_zero() || self.within > MAX_WITHIN || self.waiting == Some(0) {
            return invalid("sign_in needs a time of at most a minute and room for one connection");
        }
        match scheme {
            None => invalid("sign_in needs an authenticator"),
            Some(SecurityScheme::Cookie { .. }) => invalid(
                "sign_in cannot send a cookie; browsers send it with the handshake, so protect that instead",
            ),
            Some(_) => Ok(()),
        }
    }

    pub(super) fn place(&self) -> Option<OwnedSemaphorePermit> {
        self.places.clone().try_acquire_owned().ok()
    }

    /// Read the first message and find out who sent it. An error has been told
    /// to the client already and ends the connection.
    pub(super) async fn identify(
        &self,
        wire: &mut Wire,
        shared: &Shared,
        admission: &ConnectionAdmission,
    ) -> Result<(ConnectionAdmission, First), ConnectionError> {
        let context = &admission.context;
        let deadline = context.deadline.min(Instant::now() + self.within);
        let first = tokio::time::timeout_at(deadline, first_text(wire, admission))
            .await
            .map_err(|_| ConnectionError::SignInTimeout)??;
        // The verifier sees the same end as the client that waits for it.
        let operation = OperationContext::new(deadline, context.cancellation.child_token())
            .with_trace_context(context.trace_context().clone())
            .with_client(context.client.clone());
        let ticket = admission.ticket();
        let verified = self.verify(shared, admission, &first.text, &operation);
        let (close, refusal) = match verified.await {
            Ok(principal) => match admission.identified(principal, &ticket) {
                Ok(admission) => return Ok((admission, first)),
                Err((close, error)) => (close, Refusal::new(&first.text, shared, error)),
            },
            Err(refusal) => (reason_of(&refusal.error), refusal),
        };
        drop(ticket);
        let written = refusal.write(shared, &self.operation);
        if let Some(written) = written.filter(|_| !self.is_silent(close)) {
            if let Some(metrics) = &admission.metrics {
                metrics.sent.start().finish(OperationOutcome::Success);
            }
            let patience = admission.policy.send_timeout.min(Duration::from_secs(1));
            let _ = tokio::time::timeout(patience, wire.send(Message::Text(written))).await;
        }
        Err(close)
    }

    async fn verify(
        &self,
        shared: &Shared,
        admission: &ConnectionAdmission,
        text: &Utf8Bytes,
        operation: &OperationContext,
    ) -> Result<PrincipalContext, Refusal> {
        let refused = |error| Refusal::new(text, shared, error);
        let input = {
            let read = catch_unwind(AssertUnwindSafe(|| shared.envelope.read(text.as_str())))
                .map_err(|_| Refusal::notice(ApiError::internal()))?;
            match read {
                Ok(Incoming::Call { name, input, .. }) if *name == *self.operation => {
                    let credential = AssertUnwindSafe(|| (self.credential)(&input));
                    catch_unwind(credential).map_err(|_| refused(ApiError::internal()))?
                }
                Err(error) => return Err(Refusal::notice(error)),
                _ => {
                    return Err(refused(ApiError::new(
                        StatusCode::UNAUTHORIZED,
                        "authentication_required",
                        "The first message must be the call that signs in.",
                    )))
                }
            }
        };
        // What the input held is not repeated in the answer or the log.
        let credential = input.ok_or_else(|| {
            refused(ApiError::invalid(
                "The input of the call that signs in is invalid.",
            ))
        })?;
        let authenticator = admission
            .authenticator
            .as_ref()
            .ok_or_else(|| refused(ApiError::internal()))?;
        let work = guarded(async {
            let headers = headers(&authenticator.security_scheme(), &credential)?;
            let principal = operation
                .run(authenticator.authenticate(&headers, operation))
                .await
                .map_err(AuthenticationError::from)??;
            principal
                .check_validity()
                .map_err(|_| AuthenticationError::InvalidCredentials)?;
            Ok(principal)
        });
        work.await.map_err(refused)
    }
}

/// Why a connection ends whose sign-in failed with this.
pub(super) fn reason_of(error: &ApiError) -> ConnectionError {
    if let Some(reason) = error.refusal() {
        return reason.into();
    }
    match error.status() {
        // The credential may be good: the client should try again later.
        StatusCode::TOO_MANY_REQUESTS
        | StatusCode::SERVICE_UNAVAILABLE
        | StatusCode::GATEWAY_TIMEOUT => ConnectionError::Capacity,
        status if status.is_server_error() => ConnectionError::Application,
        _ => ConnectionError::Unauthorized,
    }
}

/// The header a credential of this kind travels in. A cookie shares its header
/// with others.
pub(crate) fn credential_header(scheme: &SecurityScheme) -> Option<HeaderName> {
    match scheme {
        SecurityScheme::Bearer | SecurityScheme::OpenIdConnect { .. } => {
            Some(header::AUTHORIZATION)
        }
        SecurityScheme::ApiKeyHeader { name } => HeaderName::from_bytes(name.as_bytes()).ok(),
        SecurityScheme::Cookie { .. } => None,
    }
}

/// The credential as a request would carry it, and nothing else.
fn headers(scheme: &SecurityScheme, credential: &str) -> Result<HeaderMap, AuthenticationError> {
    if credential.is_empty() {
        return Err(AuthenticationError::MissingCredentials);
    }
    let name = credential_header(scheme).ok_or(AuthenticationError::InvalidConfiguration)?;
    let value = match scheme {
        SecurityScheme::ApiKeyHeader { .. } => HeaderValue::try_from(credential),
        _ => HeaderValue::try_from(format!("Bearer {credential}")),
    };
    let mut value = value.map_err(|_| AuthenticationError::InvalidCredentials)?;
    value.set_sensitive(true);
    Ok(HeaderMap::from_iter([(name, value)]))
}

/// The message that signed in; the call it holds is still to run.
pub(super) struct First {
    pub text: Utf8Bytes,
    pub charge: Option<Arc<Charge>>,
}

async fn first_text(
    wire: &mut Wire,
    admission: &ConnectionAdmission,
) -> Result<First, ConnectionError> {
    loop {
        let received = wire.receive().await.ok_or(ConnectionError::Closed)??;
        let Received {
            message, charge, ..
        } = received;
        match message {
            Message::Text(text) => {
                if let Some(metrics) = &admission.metrics {
                    metrics.received.start().finish(OperationOutcome::Success);
                }
                return Ok(First { text, charge });
            }
            Message::Binary(_) => return Err(ConnectionError::InvalidMessage),
            Message::Close(_) => return Err(ConnectionError::Closed),
            // The library has queued the Pong.
            Message::Ping(_) => wire.flush().await?,
            Message::Pong(_) | Message::Frame(_) => {}
        }
    }
}

struct Refusal {
    /// The call to answer, when the message was one.
    id: Option<String>,
    error: ApiError,
}

impl Refusal {
    fn notice(error: ApiError) -> Self {
        Self { id: None, error }
    }

    fn new(text: &Utf8Bytes, shared: &Shared, error: ApiError) -> Self {
        let read = catch_unwind(AssertUnwindSafe(|| {
            match shared.envelope.read(text.as_str()) {
                Ok(Incoming::Call { id, .. } | Incoming::Refused { id, .. }) => {
                    shared.is_id(&id).then(|| id.into_owned())
                }
                _ => None,
            }
        }));
        Self {
            id: read.ok().flatten(),
            error,
        }
    }

    fn write(self, shared: &Shared, operation: &str) -> Option<Utf8Bytes> {
        // Whoever watches the calls sees a failed attempt as well.
        let error = shared.refuse(operation, self.error);
        match self.id {
            Some(id) => shared.error(&id, operation, &error),
            None => shared.notice(&error),
        }
        .map(|written| written.text.plain)
    }
}
