//! One executable acceptance brief for the two independently wired consumers.
use axum::{
    body::{to_bytes, Body, Bytes},
    http::{header, Request},
    response::Response,
    Router,
};
use serde_json::{json, Value};
use std::{convert::Infallible, task::Poll, time::Instant};
use tokio::{
    sync::oneshot,
    task::JoinSet,
    time::{timeout, Duration},
};
use tower::ServiceExt;

type Outcome<T = ()> = Result<T, String>;

fn request(method: &str, path: &str, body: Body) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .expect("fixed fixture request")
}

async fn exchange(router: &Router, request: Request<Body>, expected: u16) -> Outcome<Value> {
    let head = request.method() == axum::http::Method::HEAD;
    let response = timeout(Duration::from_secs(3), router.clone().oneshot(request))
        .await
        .map_err(|_| "fixture outer deadline exceeded")?
        .map_err(|_| "infallible router failed")?;
    response_value(response, expected, head).await
}

async fn response_value(response: Response, expected: u16, head: bool) -> Outcome<Value> {
    if response.status().as_u16() != expected {
        return Err(format!(
            "expected status {expected}, got {}",
            response.status()
        ));
    }
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let bytes = timeout(
        Duration::from_secs(3),
        to_bytes(response.into_body(), 32 * 1024),
    )
    .await
    .map_err(|_| "response consumption exceeded fixture deadline")?
    .map_err(|_| "response body exceeded fixture bound or failed")?;
    if bytes.is_empty() {
        return if (head && expected < 400) || matches!(expected, 204 | 205) {
            Ok(Value::Null)
        } else {
            Err("response omitted its required JSON document".into())
        };
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| "response was not JSON")?;
    if expected >= 400 {
        if content_type != "application/problem+json"
            || value["status"] != expected
            || value["type"] != "about:blank"
        {
            return Err("failure did not preserve the shared safe problem contract".into());
        }
        let text = String::from_utf8_lossy(&bytes);
        for private in [
            "SELECT ",
            "INSERT ",
            "sqlite",
            "UNIQUE constraint",
            "items.name",
        ] {
            if text.contains(private) {
                return Err("backend details escaped in an error".into());
            }
        }
    } else if !content_type.starts_with("application/json") {
        return Err("successful data response was not application/json".into());
    }
    Ok(value)
}

async fn json_request(
    router: &Router,
    method: &str,
    path: &str,
    value: Value,
    status: u16,
) -> Outcome<Value> {
    exchange(
        router,
        request(method, path, Body::from(value.to_string())),
        status,
    )
    .await
}

async fn read(router: &Router, path: &str, status: u16) -> Outcome<Value> {
    exchange(router, request("GET", path, Body::empty()), status).await
}

fn equal(actual: Value, expected: Value, label: &str) -> Outcome {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("business assertion failed: {label}"))
    }
}

async fn minimal(router: &Router) -> Outcome<usize> {
    equal(
        read(router, "/v1/status", 200).await?,
        json!({"status":"ready"}),
        "status",
    )?;
    equal(
        exchange(router, request("HEAD", "/v1/status", Body::empty()), 200).await?,
        Value::Null,
        "HEAD",
    )?;
    Ok(2)
}

fn stalled_body() -> (Body, oneshot::Receiver<()>) {
    let (sender, receiver) = oneshot::channel();
    let mut sender = Some(sender);
    let stream = futures_util::stream::poll_fn(move |_| {
        if let Some(sender) = sender.take() {
            let _ = sender.send(());
        }
        Poll::<Option<Result<Bytes, Infallible>>>::Pending
    });
    (Body::from_stream(stream), receiver)
}

async fn admission_and_deadline(router: &Router) -> Outcome<usize> {
    let mut tasks = JoinSet::new();
    for _ in 0..2 {
        let (body, started) = stalled_body();
        let owned_router = router.clone();
        tasks.spawn(async move {
            owned_router
                .oneshot(request("POST", "/v1/items", body))
                .await
        });
        timeout(Duration::from_secs(2), started)
            .await
            .map_err(|_| "body was never admitted")?
            .map_err(|_| "body owner exited before admission")?;
    }
    // The two signalled body polls establish occupied slots, without a sleep.
    read(router, "/v1/items", 503).await?;
    while let Some(result) = timeout(Duration::from_secs(2), tasks.join_next())
        .await
        .map_err(|_| "deadline did not release admitted request")?
    {
        let response = result
            .map_err(|_| "owned request task failed")?
            .map_err(|_| "router failed")?;
        response_value(response, 503, false).await?;
    }
    read(router, "/v1/items", 200).await?;
    Ok(4)
}

async fn sqlite(router: &Router) -> Outcome<usize> {
    let mut cases = 0;
    equal(
        read(router, "/v1/items", 200).await?,
        json!([]),
        "fresh database",
    )?;
    cases += 1;
    equal(
        json_request(router, "POST", "/v1/items", json!({"name":"alpha"}), 201).await?,
        json!({"id":1,"name":"alpha"}),
        "create",
    )?;
    cases += 1;
    equal(
        read(router, "/v1/items/1", 200).await?,
        json!({"id":1,"name":"alpha"}),
        "read",
    )?;
    cases += 1;
    json_request(router, "POST", "/v1/items", json!({"name":"alpha"}), 409).await?;
    cases += 1;
    equal(
        json_request(router, "POST", "/v1/items", json!({"name":"beta"}), 201).await?,
        json!({"id":2,"name":"beta"}),
        "second item",
    )?;
    cases += 1;
    equal(
        read(router, "/v1/items?limit=1", 200).await?,
        json!([{"id":1,"name":"alpha"}]),
        "first page",
    )?;
    equal(
        read(router, "/v1/items?after=1&limit=1", 200).await?,
        json!([{"id":2,"name":"beta"}]),
        "continuation",
    )?;
    cases += 2;
    equal(
        json_request(router, "PUT", "/v1/items/1", json!({"name":"renamed"}), 200).await?,
        json!({"id":1,"name":"renamed"}),
        "update",
    )?;
    json_request(router, "PUT", "/v1/items/1", json!({"name":"beta"}), 409).await?;
    equal(
        read(router, "/v1/items/1", 200).await?,
        json!({"id":1,"name":"renamed"}),
        "failed update preserved data",
    )?;
    cases += 3;

    for (path, status) in [
        ("/v1/items/999", 404),
        ("/v1/items/-1", 422),
        ("/v1/items/not-an-id", 400),
        ("/v1/items?limit=0", 422),
        ("/v1/items?limit=51", 422),
        ("/v1/items?limit=not-a-number", 400),
        ("/v1/items?after=-1", 422),
        ("/not-registered", 404),
    ] {
        read(router, path, status).await?;
        cases += 1;
    }
    for body in [
        json!({"name":" "}),
        json!({"name":"a".repeat(65)}),
        json!({"name":"good","unexpected":true}),
    ] {
        json_request(router, "POST", "/v1/items", body, 422).await?;
        cases += 1;
    }
    exchange(router, request("POST", "/v1/items", Body::from("{")), 400).await?;
    exchange(
        router,
        request("POST", "/v1/items", Body::from("x".repeat(2048))),
        413,
    )
    .await?;
    let mut wrong_media = request("POST", "/v1/items", Body::from("{}"));
    wrong_media
        .headers_mut()
        .insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
    exchange(router, wrong_media, 415).await?;
    cases += 3;
    let oversized_stream = futures_util::stream::iter([
        Ok::<_, Infallible>(Bytes::from_static(b"{\"name\":\"")),
        Ok(Bytes::from(vec![b'a'; 2048])),
    ]);
    exchange(
        router,
        request("POST", "/v1/items", Body::from_stream(oversized_stream)),
        413,
    )
    .await?;
    cases += 1;
    equal(
        exchange(router, request("DELETE", "/v1/items/2", Body::empty()), 204).await?,
        Value::Null,
        "delete",
    )?;
    exchange(router, request("DELETE", "/v1/items/2", Body::empty()), 404).await?;
    equal(
        read(router, "/v1/items", 200).await?,
        json!([{"id":1,"name":"renamed"}]),
        "delete persisted",
    )?;
    cases += 3;
    cases += admission_and_deadline(router).await?;

    for index in 0..127 {
        json_request(
            router,
            "POST",
            "/v1/items",
            json!({"name": format!("bounded-{index}")}),
            201,
        )
        .await?;
        cases += 1;
    }
    json_request(
        router,
        "POST",
        "/v1/items",
        json!({"name":"over-capacity"}),
        409,
    )
    .await?;
    if read(router, "/v1/items?limit=50", 200)
        .await?
        .as_array()
        .map(Vec::len)
        != Some(50)
    {
        return Err("page cap was not preserved".into());
    }
    cases += 2;
    Ok(cases)
}

async fn run() -> Value {
    let mut reports = Vec::new();
    for profile in ["minimal", "sqlite_crud"] {
        for variant in ["axum", "apikit"] {
            let start = Instant::now();
            let result: Outcome<usize> = async {
                if profile == "minimal" {
                    let mut cases = 0;
                    for _ in 0..2 {
                        if variant == "apikit" {
                            let app = productivity_apikit::minimal::build()
                                .await
                                .map_err(|_| "APIKit minimal startup failed")?;
                            let router = app.router();
                            let result = minimal(&router).await;
                            drop(router);
                            let cleanup = app.shutdown().await;
                            if cleanup.is_err() {
                                return Err("APIKit minimal cleanup failed".into());
                            }
                            cases += result?;
                        } else {
                            let router = productivity_axum::minimal::build();
                            cases += minimal(&router).await?;
                            drop(router);
                        }
                    }
                    Ok(cases)
                } else if variant == "apikit" {
                    let app = productivity_apikit::sqlite::build()
                        .await
                        .map_err(|_| "APIKit SQLite startup failed")?;
                    let router = app.router();
                    let result = sqlite(&router).await;
                    drop(router);
                    let cleanup = app.shutdown().await;
                    if cleanup.is_err() {
                        return Err("APIKit SQLite cleanup failed".into());
                    }
                    result
                } else {
                    let app = productivity_axum::sqlite::build()
                        .await
                        .map_err(|_| "Axum SQLite startup failed")?;
                    let router = app.router();
                    let result = sqlite(&router).await;
                    drop(router);
                    let cleanup = app.shutdown().await;
                    if cleanup.is_err() {
                        return Err("Axum SQLite cleanup failed".into());
                    }
                    result
                }
            }
            .await;
            reports.push(match result {
                Ok(cases) => json!({"profile":profile,"variant":variant,"passed":true,
                    "accepted_cases":cases,"elapsed_ms":start.elapsed().as_secs_f64()*1000.0}),
                Err(error) => json!({"profile":profile,"variant":variant,"passed":false,
                    "error":error,"elapsed_ms":start.elapsed().as_secs_f64()*1000.0}),
            });
        }
    }
    json!({"report_version":1,"kind":"scoped_reference_acceptance",
        "passed":reports.iter().all(|entry| entry["passed"] == true),"results":reports,
        "timing_scope":"fixture startup, acceptance and cleanup; not development time or runtime benchmark"})
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if std::env::args().skip(1).collect::<Vec<_>>() != ["--allow-write"] {
        println!(
            "{}",
            json!({"report_version":1,"passed":false,"error":"Run with --allow-write to authorize writes only to the owned in-memory SQLite fixtures."})
        );
        return std::process::ExitCode::from(2);
    }
    let result = run().await;
    let passed = result["passed"] == true;
    println!(
        "{}",
        serde_json::to_string_pretty(&result).expect("bounded JSON report")
    );
    std::process::ExitCode::from(if passed { 0 } else { 1 })
}
