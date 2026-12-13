//! Active native gRPC cost probe over an owned HTTP/2 loopback listener.
//!
//! Set APIKIT_GRPC_KEY=runtime-cost-probe-disposable-grpc-key-32-bytes.
//! The public fixture credential is accepted only by this disposable example.
//! CPU/RSS describe this process, including both client and server; they are
//! not server CPU/request, direct-Axum overhead or production capacity evidence.
#![forbid(unsafe_code)]

use apikit::{core::CancellationToken, AppError, AppTasks, Config, LifecycleConfig};
use quickstart::grpc_example::{
    factory,
    proto::{pricing_client::PricingClient, ListQuotesRequest, QuoteReply, QuoteRequest},
};
use serde_json::{json, Value};
use std::{
    error::Error,
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, task::JoinHandle};
use tonic::{
    transport::{Channel, Endpoint},
    Code, Request,
};

type ProbeResult<T> = Result<T, Box<dyn Error + Send + Sync>>;
const FIXTURE_KEY: &str = "runtime-cost-probe-disposable-grpc-key-32-bytes";
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(10);

struct Options {
    mode: String,
    operations: u64,
    warmup: u64,
    timeout: Duration,
    deadline: Duration,
}

impl Options {
    fn parse() -> ProbeResult<Self> {
        let mut options = Self {
            mode: "unary".into(),
            operations: 2000,
            warmup: 100,
            timeout: Duration::from_secs(2),
            deadline: Duration::from_secs(120),
        };
        let mut args = std::env::args().skip(1);
        while let Some(flag) = args.next() {
            let value = args.next().ok_or("every argument requires a value")?;
            match flag.as_str() {
                "--mode" => options.mode = value,
                "--operations" => options.operations = value.parse()?,
                "--warmup" => options.warmup = value.parse()?,
                "--timeout-ms" => options.timeout = Duration::from_millis(value.parse()?),
                "--deadline-seconds" => options.deadline = Duration::from_secs(value.parse()?),
                _ => return Err("unknown gRPC probe argument".into()),
            }
        }
        if !matches!(options.mode.as_str(), "unary" | "server-streaming")
            || !(1..=100_000).contains(&options.operations)
            || options.warmup > 10_000
            || !(Duration::from_millis(10)..=Duration::from_secs(10)).contains(&options.timeout)
            || !(Duration::from_secs(1)..=Duration::from_secs(600)).contains(&options.deadline)
        {
            return Err("gRPC probe arguments exceed their finite bounds".into());
        }
        if std::env::var("APIKIT_GRPC_KEY").ok().as_deref() != Some(FIXTURE_KEY) {
            return Err("APIKIT_GRPC_KEY must equal the documented disposable probe key".into());
        }
        Ok(options)
    }
}

fn process_sample() -> Value {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let bytes = |name: &str| {
        status.lines().find_map(|line| {
            let value = line.strip_prefix(name)?.split_whitespace().next()?;
            value.parse::<u64>().ok()?.checked_mul(1024)
        })
    };
    let cpu = std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|stat| {
            let (_, rest) = stat.rsplit_once(") ")?;
            let fields: Vec<_> = rest.split_whitespace().collect();
            Some((
                fields.get(11)?.parse::<u64>().ok()?,
                fields.get(12)?.parse::<u64>().ok()?,
            ))
        });
    json!({
        "rss_bytes": bytes("VmRSS:"), "lifetime_peak_rss_bytes": bytes("VmHWM:"),
        "rss_anonymous_bytes": bytes("RssAnon:"), "rss_file_bytes": bytes("RssFile:"),
        "rss_shared_bytes": bytes("RssShmem:"),
        "user_cpu_ticks": cpu.map(|value| value.0), "system_cpu_ticks": cpu.map(|value| value.1),
    })
}

fn request<T>(value: T, timeout: Duration, authenticated: bool) -> Request<T> {
    let mut request = Request::new(value);
    request.set_timeout(timeout);
    if authenticated {
        request.metadata_mut().insert(
            "x-api-key",
            FIXTURE_KEY.parse().expect("static fixture key"),
        );
    }
    request
}

fn quote_request(product_id: &str, quantity: u32) -> QuoteRequest {
    QuoteRequest {
        product_id: product_id.into(),
        quantity,
    }
}

fn validate_quote(reply: &QuoteReply, product_id: &str, unit_price_minor: u64) -> ProbeResult<()> {
    if reply.product_id != product_id
        || reply.quantity != 2
        || reply.unit_price_minor != unit_price_minor
        || reply.total_minor != unit_price_minor * 2
    {
        return Err("gRPC response payload does not match the complete expected quote".into());
    }
    Ok(())
}

async fn completed(client: &mut PricingClient<Channel>, options: &Options) -> ProbeResult<()> {
    tokio::time::timeout(options.timeout, async {
        if options.mode == "unary" {
            let reply = client
                .get_quote(request(quote_request("coffee", 2), options.timeout, true))
                .await?
                .into_inner();
            validate_quote(&reply, "coffee", 1250)?;
        } else {
            let mut stream = client
                .list_quotes(request(
                    ListQuotesRequest { quantity: 2 },
                    options.timeout,
                    true,
                ))
                .await?
                .into_inner();
            let coffee = stream
                .message()
                .await?
                .ok_or("server stream omitted coffee")?;
            validate_quote(&coffee, "coffee", 1250)?;
            let tea = stream.message().await?.ok_or("server stream omitted tea")?;
            validate_quote(&tea, "tea", 700)?;
            // Tonic checks native terminal grpc-status before returning EOF.
            if stream.message().await?.is_some() {
                return Err("server stream returned more than two expected messages".into());
            }
        }
        Ok(())
    })
    .await?
}

async fn negative_controls(
    client: &mut PricingClient<Channel>,
    options: &Options,
) -> ProbeResult<()> {
    for (product, quantity, authenticated, expected) in [
        ("coffee", 2, false, Code::Unauthenticated),
        ("private", 2, true, Code::PermissionDenied),
        ("coffee", 0, true, Code::InvalidArgument),
    ] {
        let result = tokio::time::timeout(
            options.timeout,
            client.get_quote(request(
                quote_request(product, quantity),
                options.timeout,
                authenticated,
            )),
        )
        .await?;
        match result {
            Err(status) if status.code() == expected => {}
            _ => return Err("gRPC negative control returned an unexpected status".into()),
        }
    }
    let mut wrong_key = request(quote_request("coffee", 2), options.timeout, false);
    wrong_key.metadata_mut().insert(
        "x-api-key",
        "invalid-disposable-probe-key-00000000000000".parse()?,
    );
    match tokio::time::timeout(options.timeout, client.get_quote(wrong_key)).await? {
        Err(status) if status.code() == Code::Unauthenticated => Ok(()),
        _ => Err("gRPC wrong-key negative control was not rejected".into()),
    }
}

struct Server {
    shutdown: CancellationToken,
    task: Option<JoinHandle<Result<(), AppError>>>,
    tasks: AppTasks,
}

impl Server {
    async fn stop(mut self) -> ProbeResult<Value> {
        let started = Instant::now();
        self.shutdown.cancel();
        let mut task = self.task.take().ok_or("gRPC server ownership missing")?;
        match tokio::time::timeout(CLEANUP_TIMEOUT, &mut task).await {
            Ok(result) => result??,
            Err(_) => {
                task.abort();
                let _ = tokio::time::timeout(Duration::from_secs(2), &mut task).await;
                return Err("gRPC server failed bounded shutdown".into());
            }
        }
        let report = self.tasks.report();
        if report.unfinished != 0
            || report.failed != 0
            || report.panicked != 0
            || report.cancelled != 0
            || report.timed_out != 0
        {
            return Err("gRPC supervised work did not settle successfully".into());
        }
        Ok(json!({"elapsed_ns": started.elapsed().as_nanos(), "tasks": report, "joined": true}))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn run(options: &Options) -> ProbeResult<Value> {
    let setup = Instant::now();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let running = tokio::time::timeout(
        Duration::from_secs(5),
        factory()
            .config(Config {
                request_timeout: options.timeout,
                ..Config::default()
            })
            .lifecycle(LifecycleConfig {
                startup_timeout: Duration::from_secs(5),
                shutdown_timeout: Duration::from_secs(2),
                drain_timeout: Duration::from_secs(2),
                abort_timeout: Duration::from_secs(1),
                task_grace_timeout: Duration::from_secs(1),
                task_abort_timeout: Duration::from_secs(1),
                max_connections: 1,
                ..LifecycleConfig::default()
            })
            .build(),
    )
    .await??;
    let tasks = running.tasks().clone();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(running.serve_listener_with_shutdown(listener, shutdown.clone()));
    let server = Server {
        shutdown,
        task: Some(task),
        tasks,
    };
    // Even connect/preflight/workload failures take the explicit cleanup path.
    let result = tokio::time::timeout(options.deadline, async {
        let channel = Endpoint::from_shared(format!("http://{address}"))?
            .connect_timeout(Duration::from_secs(2))
            .timeout(options.timeout)
            .connect()
            .await?;
        let mut client = PricingClient::new(channel);
        negative_controls(&mut client, options).await?;
        completed(&mut client, options).await?;
        let setup_ns = setup.elapsed().as_nanos();
        for _ in 0..options.warmup {
            completed(&mut client, options).await?;
        }
        let mut latencies = Vec::with_capacity(options.operations as usize);
        let before = process_sample();
        let started = Instant::now();
        for _ in 0..options.operations {
            let request_started = Instant::now();
            completed(&mut client, options).await?;
            latencies.push(request_started.elapsed().as_nanos() as u64);
        }
        let elapsed = started.elapsed();
        let after = process_sample();
        // Drop the native HTTP/2 client before requesting server drain.
        drop(client);
        Ok::<_, Box<dyn Error + Send + Sync>>(json!({
            "setup_elapsed_ns": setup_ns,
            "measurement": {
                "completed_operations": options.operations, "elapsed_ns": elapsed.as_nanos(),
                "ns_per_completed_operation": elapsed.as_nanos() as f64 / options.operations as f64,
                "latency_ns": latencies, "process_before": before, "process_after": after,
            },
            "preflight": {"validated_positive": true, "unauthenticated": true, "wrong_key": true,
                "tenant_denied": true, "invalid_quantity": true},
            "messages_per_completed_operation": if options.mode == "unary" { 1 } else { 2 },
        }))
    })
    .await;
    let cleanup = server.stop().await;
    match (result, cleanup) {
        (Ok(Ok(mut observation)), Ok(cleanup)) => {
            observation["cleanup"] = cleanup;
            Ok(observation)
        }
        (Ok(Err(error)), Ok(_)) => Err(error),
        (Err(_), Ok(_)) => Err("gRPC probe workload exceeded its total deadline".into()),
        (result, Err(error)) => Err(format!(
            "gRPC cleanup failed; workload_success={}: {error}",
            matches!(result, Ok(Ok(_)))
        )
        .into()),
    }
}

fn main() -> ProbeResult<()> {
    let options = Options::parse()?;
    let ticks_per_second = std::process::Command::new("getconf")
        .arg("CLK_TCK")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|value| value.trim().parse::<u64>().ok());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let observation = runtime.block_on(run(&options))?;
    println!(
        "{}",
        serde_json::to_string(&json!({
            "schema_version": 1, "measurement_contract": "apikit-owned-grpc-probe-v1",
            "scenario": format!("grpc-{}", options.mode), "operations": options.operations,
            "warmup_operations": options.warmup, "request_timeout_ms": options.timeout.as_millis(),
            "total_deadline_seconds": options.deadline.as_secs(),
            "runtime": "Tokio multi-thread, two workers, one native HTTP/2 connection, one in-flight RPC",
            "timed_loop_scope": "request construction, authentication, domain checks, complete response validation and per-request timeout; excludes setup, preflight, warmup and cleanup",
            "cpu_ticks_per_second": ticks_per_second,
            "cpu_scope": "coarse same-process client plus server ticks, including sample overhead; short zero-tick runs do not establish CPU cost; not server CPU/request",
            "memory_scope": "same-process client plus server before/after RSS; VmHWM is process-lifetime peak including startup and warmup, not a sampled workload peak",
            "comparison_lane": "descriptive previous-APIKit revision using the identical probe source",
            "direct_axum_target_acceptance": "not_applicable", "production_acceptance": "unverified",
            "excluded": ["TLS/proxy", "separate load-generator CPU", "maximum throughput", "client-streaming", "bidirectional streaming"],
            "observation": observation,
        }))?
    );
    Ok(())
}
