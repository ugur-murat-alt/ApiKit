use crate::{
    auth,
    error::Problem,
    state::{State as AppState, ROUTES},
    traffic,
};
use axum::{
    body::{to_bytes, Body},
    extract::{MatchedPath, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use tokio::time::Instant;

#[derive(Clone)]
pub struct RequestMeta {
    pub trace_id: String,
    pub span_id: String,
}
struct Active(Arc<AppState>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.metrics.active.fetch_sub(1, Ordering::Relaxed);
    }
}

pub async fn manage(
    State(state): State<Arc<AppState>>,
    mut request: Request,
    next: Next,
) -> Response {
    let started = Instant::now();
    let deadline = started + Duration::from_secs(5);
    let request_id = uuid::Uuid::new_v4().to_string();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
        .unwrap_or("unmatched")
        .to_owned();
    let method = request.method().clone();
    let index = ROUTES
        .iter()
        .position(|known| *known == route)
        .unwrap_or(ROUTES.len() - 1);
    let meta = trace_context(request.headers());
    let traceparent = format!("00-{}-{}-00", meta.trace_id, meta.span_id);
    request.extensions_mut().insert(meta);
    let permit = state.requests.clone().try_acquire_owned();
    state.metrics.active.fetch_add(1, Ordering::Relaxed);
    let _active = Active(state.clone());
    let response = match permit {
        Err(_) => Problem::unavailable().into_response(),
        Ok(_permit) => {
            let dispatched = async {
                let response = if route.starts_with("/health/") || route == "unmatched" {
                    next.run(request).await
                } else {
                    match authenticated(&state, &route, request, next).await {
                        Ok(response) => response,
                        Err(error) => error.into_response(),
                    }
                };
                let (parts, body) = response.into_parts();
                let body = to_bytes(body, 256 * 1024)
                    .await
                    .map_err(|_| Problem::unavailable())?;
                Ok::<_, Problem>(Response::from_parts(parts, Body::from(body)))
            };
            match tokio::time::timeout_at(deadline, dispatched).await {
                Ok(Ok(response)) => response,
                Ok(Err(error)) => error.into_response(),
                Err(_) => Problem(
                    StatusCode::GATEWAY_TIMEOUT,
                    "request_deadline",
                    "Request deadline exceeded.",
                )
                .into_response(),
            }
        }
    };
    let mut response = normalize(response, &request_id).await;
    response.headers_mut().insert(
        "x-request-id",
        HeaderValue::from_str(&request_id).expect("UUID is an HTTP header"),
    );
    response.headers_mut().insert(
        "traceparent",
        HeaderValue::from_str(&traceparent).expect("generated trace header"),
    );
    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        response.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from_str(&state.rate_window.to_string()).expect("bounded integer header"),
        );
    }
    if response.status() == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("ApiKey"));
    }
    state.metrics.requests[index].fetch_add(1, Ordering::Relaxed);
    state.metrics.failures[index].fetch_add(
        u64::from(response.status().is_client_error() || response.status().is_server_error()),
        Ordering::Relaxed,
    );
    state.metrics.duration_us[index].fetch_add(
        u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
        Ordering::Relaxed,
    );
    tracing::info!(route = %route, method = %method, status = response.status().as_u16(), request_id = %request_id, elapsed_us = started.elapsed().as_micros() as u64, "request completed");
    response
}

async fn authenticated(
    state: &AppState,
    route: &str,
    mut request: Request,
    next: Next,
) -> Result<Response, Problem> {
    let principal = auth::verify(request.headers())?;
    auth::authorize(&principal, route, request.method().as_str())?;
    traffic::rate(state, &principal).await?;
    let idempotent = route == "/v1/orders" && request.method() == axum::http::Method::POST;
    request.extensions_mut().insert(principal.clone());
    if idempotent {
        Ok(traffic::idempotent(state, &principal, request, next).await)
    } else {
        Ok(next.run(request).await)
    }
}

async fn normalize(response: Response, request_id: &str) -> Response {
    if !response.status().is_client_error() && !response.status().is_server_error() {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let mut problem = if parts
        .headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value == "application/problem+json")
    {
        match to_bytes(body, 256 * 1024).await {
            Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
                .unwrap_or(serde_json::Value::Null),
            Err(_) => serde_json::Value::Null,
        }
    } else {
        serde_json::Value::Null
    };
    if !problem.is_object() {
        problem = serde_json::json!({"type":"about:blank", "title":"Request failed", "status":parts.status.as_u16(), "code":"request_failed", "detail":"Request could not be accepted."});
    }
    problem["request_id"] = request_id.into();
    problem["instance"] = format!("urn:uuid:{request_id}").into();
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    parts
        .headers
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Response::from_parts(
        parts,
        Body::from(serde_json::to_vec(&problem).expect("JSON value serialization")),
    )
}
fn trace_context(headers: &axum::http::HeaderMap) -> RequestMeta {
    let remote = headers
        .get("traceparent")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            let parts: Vec<_> = value.split('-').collect();
            (headers.get_all("traceparent").iter().count() == 1
                && parts.len() == 4
                && parts[0] == "00"
                && parts[1].len() == 32
                && parts[2].len() == 16
                && parts[3].len() == 2
                && parts[1..]
                    .iter()
                    .all(|part| part.bytes().all(|byte| byte.is_ascii_hexdigit()))
                && parts[1] != "00000000000000000000000000000000"
                && parts[2] != "0000000000000000")
                .then(|| parts[1].to_ascii_lowercase())
        });
    RequestMeta {
        trace_id: remote.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()),
        span_id: uuid::Uuid::new_v4().simple().to_string()[..16].to_owned(),
    }
}
