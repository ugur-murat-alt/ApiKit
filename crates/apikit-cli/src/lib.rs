#![forbid(unsafe_code)]
//! Embedded application CLI. The application owns its router and test configuration.

use apikit::{
    axum::{
        body::{to_bytes, Body},
        http::{header, Method, Request},
        Router,
    },
    origin_uri, Access, Api, Endpoint,
};
use clap::{Parser, Subcommand};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    path::PathBuf,
    time::{Duration, Instant},
};
use tower::ServiceExt;

const MAX_RESPONSE: usize = 1024 * 1024;
const MAX_INPUT: u64 = 2 * 1024 * 1024;

#[derive(Parser, Debug)]
#[command(name = "apikit-app", about = "APIKit embedded development CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    Serve {
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: SocketAddr,
    },
    /// List managed endpoints without starting resources.
    Routes {
        #[arg(long)]
        json: bool,
    },
    /// Validate the resource graph, limits and endpoint contracts.
    Check {
        #[arg(long)]
        json: bool,
    },
    /// Start resources, perform one health probe and stop resources.
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Probe registered resources on demand, without exposing their secrets.
    Health {
        #[arg(long)]
        json: bool,
    },
    /// Export the registered OpenAPI contract subset without starting resources.
    Openapi {
        #[arg(long)]
        pretty: bool,
    },
    /// Execute a single in-process request; response bodies are printed.
    Call {
        method: String,
        path: String,
        #[arg(long)]
        body: Option<PathBuf>,
        #[arg(long)]
        allow_write: bool,
        #[arg(long)]
        local: bool,
        #[arg(long)]
        json: bool,
    },
    /// Capture in-process stages, without printing the response payload.
    Trace {
        method: String,
        path: String,
        #[arg(long)]
        body: Option<PathBuf>,
        #[arg(long)]
        allow_write: bool,
        #[arg(long)]
        json: bool,
    },
    /// Execute one request with an expected status, or every declared smoke case.
    Test {
        method: Option<String>,
        path: Option<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        body: Option<PathBuf>,
        #[arg(long)]
        expect: Option<u16>,
        /// Repeatable assertion: JSON_POINTER=JSON_VALUE, e.g. /id=1.
        #[arg(long = "assert-json", value_name = "POINTER=JSON")]
        assertions: Vec<String>,
        #[arg(long)]
        max_ms: Option<u64>,
        #[arg(long)]
        local: bool,
        #[arg(long)]
        allow_write: bool,
        #[arg(long)]
        json: bool,
    },
}

/// Exit codes: 0 success; 1 failed check/assertion; 2 incomplete or invalid usage;
/// 3 runtime/startup/shutdown failure. JSON mode writes exactly one report to stdout.
/// App construction must not perform I/O. Use managed resources for startup.
pub async fn run(api: Api) -> u8 {
    let cli = Cli::parse();
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .try_init();
    execute(api, cli.command).await
}

fn emit(machine: bool, mut value: Value, human: impl AsRef<str>) {
    if machine {
        if let Some(object) = value.as_object_mut() {
            object.insert("report_version".into(), json!(1));
        }
        println!("{value}");
    } else {
        println!("{}", human.as_ref());
    }
}

fn fail(machine: bool, message: impl ToString, exit: u8) -> u8 {
    let message = message.to_string();
    if machine {
        println!(
            "{}",
            json!({"report_version": 1, "ok": false, "exit_code": exit, "error": message})
        );
    } else {
        eprintln!("error: {message}");
    }
    exit
}

async fn execute(api: Api, command: Command) -> u8 {
    match command {
        Command::Serve { addr } => match api.build().await {
            Ok(running) => match running.serve(addr).await {
                Ok(()) => 0,
                Err(e) => fail(false, e, 3),
            },
            Err(e) => fail(false, e, 3),
        },
        Command::Routes { json: machine } => {
            if let Err(e) = api.check() {
                return fail(machine, e, 1);
            }
            let routes = api.endpoints();
            let human = routes
                .iter()
                .map(|e| {
                    format!(
                        "{:<6} {:<32} {:?} -> {}",
                        e.method.as_str(),
                        e.path,
                        e.access,
                        e.success
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            emit(machine, json!({"api": api.name(), "routes": routes}), human);
            0
        }
        Command::Check { json: machine } => match api.check() {
            Ok(()) => {
                emit(
                    machine,
                    json!({"ok": true, "endpoints": api.endpoints().len()}),
                    "OK: static configuration and route contracts",
                );
                0
            }
            Err(e) => fail(machine, e, 1),
        },
        Command::Openapi { pretty } => match api.openapi() {
            Ok(value) => {
                if pretty {
                    match serde_json::to_string_pretty(&value) {
                        Ok(s) => println!("{s}"),
                        Err(e) => return fail(false, e, 3),
                    }
                } else {
                    println!("{value}");
                }
                0
            }
            Err(e) => fail(false, e, 1),
        },
        Command::Doctor { json: machine } | Command::Health { json: machine } => {
            let running = match api.build().await {
                Ok(running) => running,
                Err(e) => return fail(machine, e, 3),
            };
            let reports = running.probe_resources().await;
            if let Err(e) = running.shutdown().await {
                return fail(machine, e, 3);
            }
            let Some(reports) = reports else {
                return fail(machine, "health probe unavailable", 3);
            };
            let human = reports
                .iter()
                .map(|r| format!("{}: {:?}", r.name, r.status))
                .collect::<Vec<_>>()
                .join("\n");
            let degraded = reports.iter().any(|r| !r.available());
            let unprobed = reports
                .iter()
                .filter(|r| r.status == apikit::core::ProbeStatus::Unprobed)
                .count();
            emit(
                machine,
                json!({"ok": !degraded, "basis": "on_demand", "unprobed": unprobed, "resources": reports}),
                format!(
                    "{} ({} unprobed)\n{}",
                    if degraded { "DEGRADED" } else { "READY" },
                    unprobed,
                    human
                ),
            );
            if degraded {
                1
            } else {
                0
            }
        }
        Command::Call {
            method,
            path,
            body,
            allow_write,
            local,
            json: machine,
        } => {
            let request = match prepare(&api, &method, &path, body, allow_write) {
                Ok(request) => request,
                Err(e) => return fail(machine, e, 2),
            };
            let running = match api.build().await {
                Ok(running) => running,
                Err(e) => return fail(machine, e, 3),
            };
            let result = dispatch(running.router(), request, local).await;
            if let Err(e) = running.shutdown().await {
                return fail(machine, e, 3);
            }
            match result {
                Ok(response) => {
                    let body =
                        serde_json::from_slice::<Value>(&response.body).unwrap_or_else(|_| {
                            Value::String(String::from_utf8_lossy(&response.body).into_owned())
                        });
                    let human = format!(
                        "HTTP {} · {:.2} ms\nrequest-id: {}\n{}",
                        response.status,
                        response.ms,
                        response.id.as_deref().unwrap_or("-"),
                        String::from_utf8_lossy(&response.body)
                    );
                    let ok = (200..300).contains(&response.status);
                    emit(
                        machine,
                        json!({"ok": ok, "status": response.status, "duration_ms": response.ms, "request_id": response.id, "body": body, "mode": mode(local)}),
                        human,
                    );
                    if ok {
                        0
                    } else {
                        1
                    }
                }
                Err(e) => fail(machine, e, 3),
            }
        }
        Command::Trace {
            method,
            path,
            body,
            allow_write,
            json: machine,
        } => {
            let request = match prepare(&api, &method, &path, body, allow_write) {
                Ok(request) => request,
                Err(e) => return fail(machine, e, 2),
            };
            let running = match api.build().await {
                Ok(running) => running,
                Err(e) => return fail(machine, e, 3),
            };
            let result = dispatch(running.router(), request, false).await;
            if let Err(e) = running.shutdown().await {
                return fail(machine, e, 3);
            }
            match result {
                Ok(response) => {
                    let human = response
                        .trace
                        .iter()
                        .map(|event| {
                            format!(
                                "{:>9.3} ms  {:<24} {}",
                                event.elapsed_ms, event.stage, event.outcome
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let ok = (200..300).contains(&response.status);
                    emit(
                        machine,
                        json!({"ok": ok, "status": response.status, "request_id": response.id, "duration_ms": response.ms, "stages": response.trace}),
                        format!("HTTP {}\n{human}", response.status),
                    );
                    if ok {
                        0
                    } else {
                        1
                    }
                }
                Err(e) => fail(machine, e, 3),
            }
        }
        Command::Test {
            method,
            path,
            all,
            body,
            expect,
            assertions,
            max_ms,
            local,
            allow_write,
            json: machine,
        } => {
            if max_ms == Some(0) {
                return fail(machine, "--max-ms must be positive", 2);
            }
            let assertions = match parse_assertions(assertions) {
                Ok(v) => v,
                Err(e) => return fail(machine, e, 2),
            };
            if all {
                if method.is_some()
                    || path.is_some()
                    || body.is_some()
                    || expect.is_some()
                    || !assertions.is_empty()
                {
                    return fail(
                        machine,
                        "--all cannot be combined with an explicit request/assertion",
                        2,
                    );
                }
                test_all(api, allow_write, machine, local, max_ms).await
            } else {
                let (Some(method), Some(path)) = (method, path) else {
                    return fail(
                        machine,
                        "use test METHOD PATH [--expect STATUS], or test --all",
                        2,
                    );
                };
                if let Err(e) = api.check() {
                    return fail(machine, e, 1);
                }
                let expect = match expect.or_else(|| infer_status(&api, &method, &path)) {
                    Some(status) if (100..=599).contains(&status) => status,
                    _ => {
                        return fail(
                            machine,
                            "no matching endpoint or invalid status; specify --expect STATUS",
                            2,
                        )
                    }
                };
                let request = match prepare(&api, &method, &path, body, allow_write) {
                    Ok(request) => request,
                    Err(e) => return fail(machine, e, 2),
                };
                let running = match api.build().await {
                    Ok(running) => running,
                    Err(e) => return fail(machine, e, 3),
                };
                let outcome = run_case(
                    running.router(),
                    request,
                    expect,
                    local,
                    &assertions,
                    max_ms,
                )
                .await;
                if let Err(e) = running.shutdown().await {
                    return fail(machine, e, 3);
                }
                report(vec![outcome], machine, local)
            }
        }
    }
}

fn request(method: Method, path: &str, body: Option<Vec<u8>>) -> Result<Request<Body>, String> {
    let uri = origin_uri(path).ok_or("only relative origin-form paths are accepted")?;
    let mut builder = Request::builder().method(method).uri(uri);
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    builder
        .body(Body::from(body.unwrap_or_default()))
        .map_err(|_| "invalid request".into())
}

fn prepare(
    api: &Api,
    method: &str,
    path: &str,
    body: Option<PathBuf>,
    allow_write: bool,
) -> Result<Request<Body>, String> {
    let method: Method = method.parse().map_err(|_| "invalid method")?;
    if !matches!(
        method.as_str(),
        "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT" | "PATCH" | "DELETE"
    ) {
        return Err("unsupported method".into());
    }
    if !matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS")
        && !(allow_write && api.is_isolated_test())
    {
        return Err(
            "write requests require --allow-write and application-selected isolated test resources"
                .into(),
        );
    }
    let body = body
        .map(|path| -> Result<Vec<u8>, String> {
            use std::io::Read;
            let file = std::fs::File::open(path).map_err(|_| "cannot open request body")?;
            let mut data = Vec::new();
            file.take(MAX_INPUT + 1)
                .read_to_end(&mut data)
                .map_err(|_| "cannot read request body")?;
            if data.len() as u64 > MAX_INPUT {
                return Err("request body exceeds CLI input limit".into());
            }
            serde_json::from_slice::<Value>(&data)
                .map_err(|_| "request body must be valid JSON")?;
            Ok(data)
        })
        .transpose()?;
    request(method, path, body)
}

struct ResponseData {
    status: u16,
    ms: f64,
    id: Option<String>,
    body: Vec<u8>,
    trace: Vec<apikit::TraceEvent>,
}
fn mode(local: bool) -> &'static str {
    if local {
        "loopback_http"
    } else {
        "in_process"
    }
}

async fn dispatch(
    router: Router,
    mut request: Request<Body>,
    local: bool,
) -> Result<ResponseData, String> {
    if local {
        return dispatch_local(router, request).await;
    }
    let trace = apikit::TraceCapture::default();
    request.extensions_mut().insert(trace.clone());
    let started = Instant::now();
    let response = router
        .oneshot(request)
        .await
        .map_err(|_| "router service failure")?;
    let status = response.status().as_u16();
    let id = response
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        to_bytes(response.into_body(), MAX_RESPONSE),
    )
    .await
    .map_err(|_| "response body deadline exceeded")?
    .map_err(|_| "response too large or body read failed")?
    .to_vec();
    trace.record("response_body", "read");
    Ok(ResponseData {
        status,
        ms: started.elapsed().as_secs_f64() * 1000.0,
        id,
        body,
        trace: trace.events(),
    })
}

/// Bind only an ephemeral loopback port and disable proxy/redirect handling.
/// Network tests never target arbitrary external or production hosts.
async fn dispatch_local(router: Router, request: Request<Body>) -> Result<ResponseData, String> {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, MAX_INPUT as usize)
        .await
        .map_err(|_| "request exceeds local test limit")?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| "could not create local client")?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| "could not bind loopback test listener")?;
    let address = listener
        .local_addr()
        .map_err(|_| "could not read test listener address")?;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let mut server = tokio::spawn(async move {
        apikit::axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
    });
    let started = Instant::now();
    let result = async {
        let mut response = client
            .request(parts.method, format!("http://{address}{}", parts.uri))
            .headers(parts.headers)
            .body(body)
            .send()
            .await
            .map_err(|_| "loopback HTTP request failed")?;
        let status = response.status().as_u16();
        let id = response
            .headers()
            .get("x-request-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut data = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "loopback response body failed")?
        {
            if chunk.len() > MAX_RESPONSE.saturating_sub(data.len()) {
                return Err("response exceeds CLI limit".into());
            }
            data.extend_from_slice(&chunk);
        }
        Ok(ResponseData {
            status,
            ms: started.elapsed().as_secs_f64() * 1000.0,
            id,
            body: data,
            trace: Vec::new(),
        })
    }
    .await;
    drop(client);
    let _ = stop.send(());
    match tokio::time::timeout(Duration::from_secs(2), &mut server).await {
        Ok(Ok(Ok(()))) => result,
        _ => {
            server.abort();
            Err("loopback server shutdown failed".into())
        }
    }
}

fn infer_status(api: &Api, method: &str, path: &str) -> Option<u16> {
    let routes = api.endpoints();
    let priority = |pattern: &str| {
        pattern
            .split('/')
            .map(|segment| !segment.starts_with('{'))
            .collect::<Vec<_>>()
    };
    let best = routes
        .iter()
        .filter(|e| apikit::matches_path(&e.path, path))
        .map(|e| priority(&e.path))
        .max()?;
    routes
        .iter()
        .find(|e| {
            e.method.as_str() == method
                && apikit::matches_path(&e.path, path)
                && priority(&e.path) == best
        })
        .map(|e| e.success)
}

struct Assertion {
    pointer: String,
    expected: Value,
}
fn parse_assertions(values: Vec<String>) -> Result<Vec<Assertion>, String> {
    values
        .into_iter()
        .map(|value| {
            let (pointer, expected) = value
                .split_once('=')
                .ok_or("assertion must be POINTER=JSON")?;
            if !pointer.is_empty() && !pointer.starts_with('/') {
                return Err("invalid JSON pointer".into());
            }
            let expected =
                serde_json::from_str(expected).map_err(|_| "assertion value must be valid JSON")?;
            Ok(Assertion {
                pointer: pointer.into(),
                expected,
            })
        })
        .collect()
}

fn assert_response(
    response: &ResponseData,
    expected: u16,
    assertions: &[Assertion],
    max_ms: Option<u64>,
) -> Option<String> {
    if response.status != expected {
        return Some("unexpected HTTP status".into());
    }
    if max_ms.is_some_and(|limit| response.ms > limit as f64) {
        return Some("response exceeded duration budget".into());
    }
    if !assertions.is_empty() {
        let Ok(value) = serde_json::from_slice::<Value>(&response.body) else {
            return Some("response is not valid JSON".into());
        };
        for (index, assertion) in assertions.iter().enumerate() {
            if value.pointer(&assertion.pointer) != Some(&assertion.expected) {
                // Avoid including expected or actual body values in test reports.
                return Some(format!("JSON assertion {} failed", index + 1));
            }
        }
    }
    None
}

#[derive(Serialize)]
struct Case {
    method: String,
    path: String,
    expected: u16,
    actual: Option<u16>,
    duration_ms: Option<f64>,
    request_id: Option<String>,
    result: &'static str,
    reason: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    trace: Vec<apikit::TraceEvent>,
}

fn skip(e: &Endpoint, reason: &str) -> Case {
    Case {
        method: e.method.as_str().into(),
        path: e.path.clone(),
        expected: e.success,
        actual: None,
        duration_ms: None,
        request_id: None,
        result: "skipped",
        reason: Some(reason.into()),
        trace: Vec::new(),
    }
}

async fn run_case(
    router: Router,
    req: Request<Body>,
    expected: u16,
    local: bool,
    assertions: &[Assertion],
    max_ms: Option<u64>,
) -> Case {
    let method = req.method().to_string();
    // Exclude query parameters from test reports.
    let path = req.uri().path().to_owned();
    match dispatch(router, req, local).await {
        Ok(r) => {
            let reason = assert_response(&r, expected, assertions, max_ms);
            Case {
                method,
                path,
                expected,
                actual: Some(r.status),
                duration_ms: Some(r.ms),
                request_id: r.id,
                result: if reason.is_none() { "passed" } else { "failed" },
                reason,
                trace: r.trace,
            }
        }
        Err(e) => Case {
            method,
            path,
            expected,
            actual: None,
            duration_ms: None,
            request_id: None,
            result: "runtime_error",
            reason: Some(e),
            trace: Vec::new(),
        },
    }
}

async fn test_all(
    api: Api,
    allow_write: bool,
    machine: bool,
    local: bool,
    max_ms: Option<u64>,
) -> u8 {
    if let Err(e) = api.check() {
        return fail(machine, e, 1);
    }
    let mut cases = Vec::new();
    let mut requests = Vec::new();
    for e in api.endpoints() {
        if e.access != Access::Public {
            cases.push(skip(
                &e,
                "positive authenticated smoke fixture not supported yet",
            ));
            continue;
        }
        if !e.method.read_only() && !(allow_write && api.is_isolated_test()) {
            cases.push(skip(
                &e,
                "write test requires isolated resources and --allow-write",
            ));
            continue;
        }
        let (path, body) = match &e.smoke {
            Some(smoke) => (
                smoke.path.as_str(),
                smoke.body.as_ref().map(|b| b.to_string().into_bytes()),
            ),
            None if e.method.read_only() && !e.path.contains('{') => (e.path.as_str(), None),
            None => {
                cases.push(skip(&e, "no concrete smoke fixture"));
                continue;
            }
        };
        match request(e.method.method(), path, body) {
            Ok(req) => requests.push((req, e.success)),
            Err(reason) => cases.push(skip(&e, &reason)),
        }
    }
    if requests.is_empty() {
        return report(cases, machine, local);
    }
    let running = match api.build().await {
        Ok(running) => running,
        Err(e) => return fail(machine, e, 3),
    };
    // Sequential by design; no unbounded task fan-out or concurrent writes.
    for (request, expected) in requests {
        cases.push(run_case(running.router(), request, expected, local, &[], max_ms).await);
    }
    if let Err(e) = running.shutdown().await {
        return fail(machine, e, 3);
    }
    report(cases, machine, local)
}

fn report(cases: Vec<Case>, machine: bool, local: bool) -> u8 {
    let passed = cases.iter().filter(|c| c.result == "passed").count();
    let failed = cases.iter().filter(|c| c.result == "failed").count();
    let runtime_errors = cases.iter().filter(|c| c.result == "runtime_error").count();
    let skipped = cases.iter().filter(|c| c.result == "skipped").count();
    let exit = if runtime_errors > 0 {
        3
    } else if failed > 0 {
        1
    } else if skipped > 0 || passed == 0 {
        2
    } else {
        0
    };
    let human = cases
        .iter()
        .map(|c| {
            format!(
                "{:<7} {} {} expected={} actual={} {}",
                c.result.to_uppercase(),
                c.method,
                c.path,
                c.expected,
                c.actual
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "-".into()),
                c.reason.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    emit(machine, json!({"ok": exit == 0, "mode": mode(local), "passed": passed, "failed": failed, "runtime_errors": runtime_errors, "skipped": skipped, "exit_code": exit, "cases": cases}), format!("{human}\n{passed} passed, {failed} failed, {runtime_errors} runtime errors, {skipped} skipped"));
    exit
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn write_requires_two_independent_opt_ins() {
        assert!(prepare(&Api::new("test"), "POST", "/x", None, true).is_err());
        let isolated = Api::new("test").isolated_test_environment(true);
        assert!(prepare(&isolated, "POST", "/x", None, false).is_err());
        assert!(prepare(&isolated, "POST", "/x", None, true).is_ok());
    }
    #[test]
    fn absolute_url_is_not_an_in_process_request() {
        assert!(prepare(&Api::new("test"), "GET", "https://example.com", None, false).is_err());
    }

    #[test]
    fn json_assertions_distinguish_missing_from_null() {
        let response = ResponseData {
            status: 200,
            ms: 1.0,
            id: None,
            body: br#"{"value":null}"#.to_vec(),
            trace: Vec::new(),
        };
        let assertions = parse_assertions(vec!["/value=null".into()]).unwrap();
        assert!(assert_response(&response, 200, &assertions, Some(10)).is_none());
        let assertions = parse_assertions(vec!["/missing=null".into()]).unwrap();
        assert!(assert_response(&response, 200, &assertions, None).is_some());
    }
    #[tokio::test]
    async fn loopback_uses_real_http() {
        let router = Router::new().route("/x", apikit::axum::routing::get(|| async { "hello" }));
        let response = dispatch(router, request(Method::GET, "/x", None).unwrap(), true)
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hello");
    }
}
