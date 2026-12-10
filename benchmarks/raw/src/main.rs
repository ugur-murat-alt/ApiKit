#![forbid(unsafe_code)]
#[path = "../../common.rs"]
mod common;
#[cfg(all(
    feature = "auth-api-key",
    feature = "cache-memory",
    feature = "sqlite",
    feature = "schema-validation"
))]
mod active;

use axum::{
    body::{Body, Bytes},
    extract::{Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use http_body::{Body as HttpBody, Frame, SizeHint};
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, Sleep},
};
use tokio_util::sync::CancellationToken;
use tower_http::limit::RequestBodyLimitLayer;

#[derive(Clone)]
struct Limits {
    slots: Arc<Semaphore>,
    timeout: std::time::Duration,
    active: bool,
}

fn problem(status: StatusCode, code: &str, detail: &str, id: &str) -> Response {
    let mut response = (
        status,
        Json(serde_json::json!({
            "type": "about:blank", "title": status.canonical_reason().unwrap_or("Error"),
            "status": status.as_u16(), "code": code, "detail": detail,
            "instance": format!("urn:uuid:{id}"), "request_id": id,
        })),
    )
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    response
}

fn normalize(response: Response, id: &str) -> Response {
    #[cfg(all(
        feature = "auth-api-key",
        feature = "cache-memory",
        feature = "sqlite",
        feature = "schema-validation"
    ))]
    if let Some(failure) = response.extensions().get::<active::Failure>() {
        return failure.response(id);
    }
    let status = response.status();
    let (code, detail) = match status {
        StatusCode::BAD_REQUEST => ("bad_request", "Request could not be accepted."),
        StatusCode::NOT_FOUND => ("not_found", "No matching route."),
        StatusCode::METHOD_NOT_ALLOWED => (
            "method_not_allowed",
            "Method is not allowed for this route.",
        ),
        StatusCode::PAYLOAD_TOO_LARGE => (
            "payload_too_large",
            "Request body exceeds the configured limit.",
        ),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => (
            "unsupported_media_type",
            "Request content type is not supported.",
        ),
        StatusCode::UNPROCESSABLE_ENTITY => (
            "unprocessable_entity",
            "Request content could not be accepted.",
        ),
        _ => return response,
    };
    let mut normalized = problem(status, code, detail, id);
    if let Some(allow) = response.headers().get(header::ALLOW) {
        normalized
            .headers_mut()
            .insert(header::ALLOW, allow.clone());
    }
    normalized
}

async fn manage(State(limits): State<Limits>, mut request: Request, next: Next) -> Response {
    let deadline = Instant::now() + limits.timeout;
    let id = uuid::Uuid::new_v4().to_string();
    let trace = format!(
        "00-{}-{}-00",
        uuid::Uuid::new_v4().simple(),
        &uuid::Uuid::new_v4().simple().to_string()[..16]
    );
    let token = CancellationToken::new();
    #[cfg(all(
        feature = "auth-api-key",
        feature = "cache-memory",
        feature = "sqlite",
        feature = "schema-validation"
    ))]
    if limits.active {
        request.extensions_mut().insert(active::Operation {
            deadline,
            cancellation: token.clone(),
        });
    }
    let _ = (&mut request, limits.active);
    let mut cancel_on_drop = Some(token.clone().drop_guard());
    let mut permit = None;
    let mut response = match limits.slots.clone().try_acquire_owned() {
        Ok(slot) => {
            permit = Some(slot);
            match tokio::time::timeout_at(deadline, next.run(request)).await {
                Ok(response) if Instant::now() < deadline => normalize(response, &id),
                Ok(_) => problem(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "request_deadline_exceeded",
                    "Request deadline exceeded.",
                    &id,
                ),
                Err(_) => problem(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "request_deadline_exceeded",
                    "Request deadline exceeded.",
                    &id,
                ),
            }
        }
        Err(_) => problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "capacity_exceeded",
            "Service capacity exceeded.",
            &id,
        ),
    };
    response.headers_mut().insert(
        "x-request-id",
        HeaderValue::from_str(&id).expect("UUID header"),
    );
    response.headers_mut().insert(
        "traceparent",
        HeaderValue::from_str(&trace).expect("trace header"),
    );
    if Instant::now() >= deadline {
        permit.take();
    }
    if let Some(permit) = permit {
        let (parts, body) = response.into_parts();
        // Match capacity/deadline ownership through the response body without
        // importing APIKit. Internal policies/metrics are not the raw reference.
        let body = LimitedBody {
            body,
            permit: Some(permit),
            deadline: Box::pin(tokio::time::sleep_until(deadline)),
            token,
            done: false,
        };
        response = Response::from_parts(parts, Body::new(body));
        cancel_on_drop.take().expect("request guard").disarm();
    }
    response
}

struct LimitedBody {
    body: Body,
    permit: Option<OwnedSemaphorePermit>,
    deadline: Pin<Box<Sleep>>,
    token: CancellationToken,
    done: bool,
}

impl LimitedBody {
    fn finish(&mut self) {
        self.done = true;
        self.permit.take();
        self.token.cancel();
    }
}

impl HttpBody for LimitedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        if Instant::now() >= this.deadline.deadline() || this.deadline.as_mut().poll(cx).is_ready()
        {
            this.finish();
            return Poll::Ready(Some(Err(axum::Error::new(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "response deadline",
            )))));
        }
        let result = Pin::new(&mut this.body).poll_frame(cx);
        if Instant::now() >= this.deadline.deadline() {
            this.finish();
            return Poll::Ready(Some(Err(axum::Error::new(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "response deadline",
            )))));
        }
        if matches!(&result, Poll::Ready(None) | Poll::Ready(Some(Err(_))))
            || this.body.is_end_stream()
        {
            this.finish();
        }
        result
    }
    fn is_end_stream(&self) -> bool {
        self.done || self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

impl Drop for LimitedBody {
    fn drop(&mut self) {
        self.finish();
    }
}

async fn resources(
    State(state): State<Arc<BTreeMap<String, Arc<u64>>>>,
) -> Json<serde_json::Value> {
    let value = state.get("fixture-000").map(|value| **value).unwrap_or(0);
    Json(serde_json::json!({"value": value}))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = common::Options::parse()?;
    let startup = std::time::Instant::now();
    if options.metrics {
        return Err("raw reference does not implement APIKit metrics".into());
    }
    common::runtime(options)?.block_on(async move {
        let timeout = options.timeout;
        let state = Arc::new(
            (0..options.resources)
                .map(|index| (format!("fixture-{index:03}"), Arc::new(42u64)))
                .collect::<BTreeMap<_, _>>(),
        );
        let app = Router::new()
            .route("/plaintext", get(common::plaintext))
            .route("/json", get(common::json))
            .route("/echo", post(common::echo))
            .route("/resources", get(resources))
            .route(
                "/slow",
                get(move || async move {
                    println!("SLOW_ENTERED");
                    tokio::time::sleep(timeout + std::time::Duration::from_millis(50)).await;
                    "late"
                }),
            )
            .with_state(state);
        #[cfg(all(
            feature = "auth-api-key",
            feature = "cache-memory",
            feature = "sqlite",
            feature = "schema-validation"
        ))]
        let active = if options.active {
            Some(active::Fixture::new().await?)
        } else {
            None
        };
        #[cfg(all(
            feature = "auth-api-key",
            feature = "cache-memory",
            feature = "sqlite",
            feature = "schema-validation"
        ))]
        let app = if let Some(fixture) = &active {
            app.merge(fixture.router())
        } else {
            app
        };
        let app = app
            .layer(RequestBodyLimitLayer::new(common::BODY_LIMIT))
            .layer(middleware::from_fn_with_state(
                Limits {
                    slots: Arc::new(Semaphore::new(options.capacity)),
                    timeout,
                    active: options.active,
                },
                manage,
            ));
        let listener = tokio::net::TcpListener::bind(options.addr).await?;
        eprintln!("STARTUP_ELAPSED_NS={}", startup.elapsed().as_nanos());
        println!("LISTEN {}", listener.local_addr()?);
        let served = axum::serve(listener, app)
            .with_graceful_shutdown(common::stop_signal())
            .await;
        #[cfg(all(
            feature = "auth-api-key",
            feature = "cache-memory",
            feature = "sqlite",
            feature = "schema-validation"
        ))]
        if let Some(fixture) = active {
            tokio::time::timeout(std::time::Duration::from_secs(10), fixture.close()).await?;
        }
        served?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })
}
