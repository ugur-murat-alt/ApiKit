//! Native HTTP admission, request context and RFC 9457 error bridge.
use axum::{
    extract::{rejection::JsonRejection, Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use identity_session::{Error, Identity};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::{sync::Semaphore, time::Instant};

#[derive(Clone)]
pub struct AppState {
    pub service: Arc<identity_session::Services>,
    pub admission: Arc<Semaphore>,
}

#[derive(Clone)]
pub struct RequestContext {
    pub identity: Identity,
    pub traceparent: String,
}

#[derive(Clone)]
struct RequestTrace(String);

pub struct Problem(pub StatusCode, pub &'static str, pub &'static str);

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        let status = StatusCode::from_u16(error.status_code()).expect("fixed session status");
        let detail = match error {
            Error::Invalid => "The request is invalid",
            Error::Unauthenticated => "Authentication is required",
            Error::Forbidden => "The operation is not permitted",
            Error::NotFound => "The requested object was not found",
            Error::Conflict => "The operation conflicts with current state",
            Error::Unavailable => "The identity service is unavailable",
            Error::InvalidConfiguration => "The service configuration is invalid",
            Error::OutcomeUnknown => {
                "The operation outcome is unknown; reauthentication is required"
            }
        };
        Self(status, "identity_rejected", detail)
    }
}
impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let mut response = (
            self.0,
            Json(json!({
                "type":"about:blank", "title":self.0.canonical_reason().unwrap_or("Error"),
                "status":self.0.as_u16(), "code":self.1, "detail":self.2
            })),
        )
            .into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        if self.0 == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Session"),
            );
        }
        response
    }
}

pub fn input<T>(result: Result<Json<T>, JsonRejection>) -> Result<T, Problem> {
    result.map(|Json(value)| value).map_err(|error| {
        let status = error.status();
        Problem(status, "invalid_body", "The JSON request body is invalid")
    })
}

pub async fn manage(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    let request_id = uuid::Uuid::new_v4();
    let traceparent = format!(
        "00-{}-{}-01",
        request_id.simple(),
        &uuid::Uuid::new_v4().simple().to_string()[..16]
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = async {
        let _permit = state.admission.clone().try_acquire_owned().map_err(|_| {
            Problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "overloaded",
                "Request capacity is exhausted",
            )
        })?;
        let path = request.uri().path();
        if request.method() == Method::HEAD && matches!(path, "/auth/login" | "/auth/callback") {
            return Err(Problem(
                StatusCode::METHOD_NOT_ALLOWED,
                "protocol_method",
                "HEAD does not perform a login transition",
            ));
        }
        request
            .extensions_mut()
            .insert(RequestTrace(traceparent.clone()));
        Ok(next.run(request).await)
    };
    let mut response = match tokio::time::timeout_at(deadline, result).await {
        Ok(Ok(response)) => response,
        Ok(Err(problem)) => problem.into_response(),
        Err(_) => Problem(
            StatusCode::GATEWAY_TIMEOUT,
            "deadline_exceeded",
            "The original request deadline expired",
        )
        .into_response(),
    };
    // Finalization encloses authentication, extractors, handlers and deadline
    // failures; no private result can be cached on an early-return path.
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
        .headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response.headers_mut().insert(
        "x-request-id",
        HeaderValue::from_str(&request_id.to_string()).expect("UUID header"),
    );
    response.headers_mut().insert(
        "traceparent",
        HeaderValue::from_str(&traceparent).expect("generated trace header"),
    );
    response
}

/// Applied with MethodRouter::route_layer to registered methods only. Native
/// 404/405 fallbacks perform no identity I/O and retain their own HTTP status.
pub async fn authenticate(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let result = async {
        let unsafe_method = !matches!(
            *request.method(),
            Method::GET | Method::HEAD | Method::OPTIONS
        );
        let identity = state
            .service
            .authenticate(request.headers(), unsafe_method)
            .await
            .map_err(Problem::from)?;
        if unsafe_method {
            let mut values = request
                .headers()
                .get_all(identity_session::CSRF_HEADER)
                .iter();
            let valid = values.next().is_some_and(|value| {
                !value.as_bytes().is_empty()
                    && value.as_bytes().len() <= 8192
                    && value.to_str().is_ok()
            }) && values.next().is_none();
            if !valid {
                return Err(Problem::from(Error::Forbidden));
            }
        }
        if (request.uri().path() == "/users" || request.uri().path().starts_with("/users/"))
            && !identity
                .permissions
                .iter()
                .any(|grant| grant == "directory:read")
        {
            return Err(Problem::from(Error::Forbidden));
        }
        let traceparent = request
            .extensions()
            .get::<RequestTrace>()
            .ok_or_else(|| Problem::from(Error::InvalidConfiguration))?
            .0
            .clone();
        request.extensions_mut().insert(RequestContext {
            identity,
            traceparent,
        });
        Ok::<_, Problem>(next.run(request).await)
    }
    .await;
    result.unwrap_or_else(IntoResponse::into_response)
}

pub async fn not_found() -> Problem {
    Problem(
        StatusCode::NOT_FOUND,
        "not_found",
        "The route was not found",
    )
}
pub async fn method_not_allowed() -> Problem {
    Problem(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "The method is not allowed",
    )
}
