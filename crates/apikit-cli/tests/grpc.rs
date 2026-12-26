#![cfg(feature = "grpc")]
//! Static CLI preflight tests. Live generated-client coverage lives in the
//! quickstart gRPC acceptance suite and its real CLI example.
use apikit::{
    axum::{
        body::Body,
        http::{Request, Response},
    },
    core::{Registry, Resource, ResourceError, ResourceSpec},
    grpc::{GrpcService, GrpcServicePolicy},
    Access, Api,
};
use apikit_rs_cli::{
    run_suite_with_services, run_suite_with_services_detailed, GrpcExchange, HeaderSource,
    RequestSpec, RunOptions, RunnerServices, TestFixture, TestSuite,
};
use async_trait::async_trait;
use prost::{Message, Name};
use std::{
    convert::Infallible,
    future::Ready,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    task::{Context, Poll},
};
use tonic::Code;
use tower::Service;

#[derive(Clone, PartialEq, Message)]
struct Payload {
    #[prost(string, tag = "1")]
    value: String,
}
impl Name for Payload {
    const NAME: &'static str = "Payload";
    const PACKAGE: &'static str = "cli.test";
}
#[derive(Clone, PartialEq, Message)]
struct Other {
    #[prost(string, tag = "1")]
    value: String,
}
impl Name for Other {
    const NAME: &'static str = "Other";
    const PACKAGE: &'static str = "cli.test";
}

// This test-only service fails loudly if a static or rejected fixture ever
// reaches transport execution. It is not a substitute for live acceptance.
#[derive(Clone)]
struct NoIo;
impl tonic::server::NamedService for NoIo {
    const NAME: &'static str = "cli.test.Service";
}
impl Service<Request<Body>> for NoIo {
    type Response = Response<tonic::body::Body>;
    type Error = Infallible;
    type Future = Ready<Result<Self::Response, Self::Error>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
    fn call(&mut self, _: Request<Body>) -> Self::Future {
        panic!("static preflight must not execute an RPC")
    }
}
struct NeverStart(Arc<AtomicUsize>);
#[async_trait]
impl Resource for NeverStart {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("invalid, skipped or changed-contract fixtures must not start resources");
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        panic!("a resource that never starts cannot be stopped")
    }
}

fn descriptor(output: &str) -> Vec<u8> {
    use prost_types::{
        DescriptorProto, FileDescriptorProto, FileDescriptorSet, MethodDescriptorProto,
        ServiceDescriptorProto,
    };
    FileDescriptorSet {
        file: vec![FileDescriptorProto {
            name: Some("cli.proto".into()),
            package: Some("cli.test".into()),
            syntax: Some("proto3".into()),
            message_type: ["Payload", "Other"]
                .iter()
                .map(|name| DescriptorProto {
                    name: Some((*name).into()),
                    ..Default::default()
                })
                .collect(),
            service: vec![ServiceDescriptorProto {
                name: Some("Service".into()),
                method: vec![MethodDescriptorProto {
                    name: Some("Unary".into()),
                    input_type: Some(".cli.test.Payload".into()),
                    output_type: Some(format!(".cli.test.{output}")),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
    }
    .encode_to_vec()
}
fn api(starts: &Arc<AtomicUsize>, output: &str) -> Api {
    Api::new("gRPC preflight")
        .isolated_test_environment(true)
        .allowed_hosts(apikit::AllowedHosts::new(["prices.example"]).unwrap())
        .resource(ResourceSpec::new(
            "must-not-start",
            NeverStart(starts.clone()),
        ))
        .grpc_service(GrpcService::__new(
            &descriptor(output),
            GrpcServicePolicy::new(Access::Public),
            |_, _| NoIo,
        ))
        .unwrap()
}
fn suite() -> TestSuite {
    TestSuite::new().case(TestFixture::new(
        "rpc",
        RequestSpec::new("POST", "/cli.test.Service/Unary"),
        200,
    ))
}
fn exchange() -> GrpcExchange {
    GrpcExchange::unary(
        Payload {
            value: "private-fixture-payload".into(),
        },
        Payload::default(),
    )
    .unwrap()
}
fn services(exchange: GrpcExchange) -> RunnerServices {
    RunnerServices::new()
        .with_grpc_exchange("rpc", exchange)
        .unwrap()
}
fn options() -> RunOptions {
    RunOptions {
        local: true,
        allow_write: true,
        include_smoke: false,
        ..Default::default()
    }
}

#[test]
fn typed_messages_have_finite_counts_bytes_and_redacted_debug() {
    assert!(GrpcExchange::unary(
        Payload {
            value: "x".repeat(64 * 1024)
        },
        Payload::default(),
    )
    .is_err());
    assert!(
        GrpcExchange::client_streaming(vec![Payload::default(); 17], Payload::default()).is_err()
    );
    assert!(
        GrpcExchange::server_streaming(Payload::default(), vec![Payload::default(); 17]).is_err()
    );
    assert!(
        GrpcExchange::bidirectional(vec![Payload::default(); 17], vec![Payload::default()])
            .is_err()
    );
    assert!(!format!("{:?}", exchange()).contains("private-fixture-payload"));
    assert!(RunnerServices::new()
        .with_grpc_exchange("bad id", exchange())
        .is_err());
    assert!(services(exchange())
        .with_grpc_exchange("rpc", exchange())
        .is_err());
}

#[tokio::test]
async fn wrong_protobuf_type_and_streaming_shape_fail_before_resource_startup() {
    let starts = Arc::new(AtomicUsize::new(0));
    let wrong_type = GrpcExchange::unary(Other::default(), Payload::default()).unwrap();
    let wrong_shape =
        GrpcExchange::server_streaming(Payload::default(), vec![Payload::default()]).unwrap();
    for binding in [wrong_type, wrong_shape] {
        let error = run_suite_with_services(
            || api(&starts, "Payload"),
            suite(),
            options(),
            services(binding),
        )
        .await
        .unwrap_err();
        assert_eq!(error.exit_code, 2);
    }
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn native_transport_headers_and_http_payload_assertions_are_not_accepted() {
    let starts = Arc::new(AtomicUsize::new(0));
    for header in ["grpc-timeout", "content-type", "host", "custom-bin"] {
        let mut suite = suite();
        suite.cases[0]
            .request
            .headers
            .insert(header.into(), HeaderSource::Literal("value".into()));
        let error = run_suite_with_services(
            || api(&starts, "Payload"),
            suite,
            options(),
            services(exchange()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.exit_code, 2);
    }
    let mut suite = suite();
    suite.cases[0]
        .checks
        .json
        .insert("/private".into(), serde_json::json!("assertion-secret"));
    let error = run_suite_with_services(
        || api(&starts, "Payload"),
        suite,
        options(),
        services(exchange()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.exit_code, 2);
    assert!(!error.message.contains("assertion-secret"));
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn local_transport_write_opt_in_and_typed_coverage_are_explicit() {
    let starts = Arc::new(AtomicUsize::new(0));
    let error = run_suite_with_services(
        || api(&starts, "Payload"),
        suite(),
        RunOptions {
            local: false,
            ..options()
        },
        services(exchange()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.exit_code, 2);

    let skipped = run_suite_with_services_detailed(
        || api(&starts, "Payload"),
        suite(),
        RunOptions {
            allow_write: false,
            ..options()
        },
        services(exchange()),
    )
    .await
    .unwrap();
    assert_eq!((skipped.exit_code, skipped.skipped), (2, 1));
    assert_eq!(skipped.grpc("rpc").unwrap().actual_code, None);
    let wire = serde_json::to_value(&skipped).unwrap();
    assert_eq!(
        wire["cases"][0]["grpc"],
        serde_json::json!({
            "kind": "unary",
            "expected_code": 0,
            "actual_code": null,
            "request_messages": 1,
            "response_messages": 0,
        })
    );
    assert!(wire["cases"][0]["actual"].is_null());
    assert_eq!(wire["cases"][0]["error_code"], "write_not_enabled");
    assert!(skipped.human_summary().contains("actual_code=-"));
    assert!(!wire.to_string().contains("private-fixture-payload"));

    let unbound = run_suite_with_services(
        || api(&starts, "Payload"),
        suite(),
        options(),
        RunnerServices::new(),
    )
    .await
    .unwrap();
    assert_eq!((unbound.exit_code, unbound.skipped), (2, 1));
    assert_eq!(unbound.cases[0].error_code, Some("grpc_exchange_required"));
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn negative_native_status_does_not_hide_missing_positive_rpc_coverage() {
    let starts = Arc::new(AtomicUsize::new(0));
    let report = run_suite_with_services(
        || api(&starts, "Payload"),
        suite(),
        RunOptions {
            allow_write: false,
            include_smoke: true,
            ..options()
        },
        services(exchange().expect_code(Code::Unauthenticated)),
    )
    .await
    .unwrap();
    assert_eq!((report.exit_code, report.total, report.skipped), (2, 2, 2));
    assert!(report
        .cases
        .iter()
        .any(|case| case.id.starts_with("smoke.GRPC.")));
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn changed_factory_protobuf_types_cannot_reuse_old_validation() {
    let starts = Arc::new(AtomicUsize::new(0));
    let constructions = AtomicUsize::new(0);
    let report = run_suite_with_services_detailed(
        || {
            api(
                &starts,
                if constructions.fetch_add(1, Ordering::SeqCst) == 0 {
                    "Payload"
                } else {
                    "Other"
                },
            )
        },
        suite(),
        options(),
        services(exchange()),
    )
    .await
    .unwrap();
    assert_eq!((report.exit_code, report.runtime_errors), (3, 1));
    assert!(report.cases[0]
        .reason
        .as_ref()
        .unwrap()
        .contains("protobuf contracts"));
    assert_eq!(report.grpc("rpc").unwrap().actual_code, None);
    let wire = serde_json::to_value(&report).unwrap();
    assert_eq!(wire["cases"][0]["result"], "runtime_error");
    assert_eq!(wire["cases"][0]["error_code"], "runtime_failure");
    assert_eq!(
        wire["cases"][0]["grpc"],
        serde_json::json!({
            "kind": "unary",
            "expected_code": 0,
            "actual_code": null,
            "request_messages": 1,
            "response_messages": 0,
        })
    );
    assert!(!wire["cases"][0]["lifecycle_errors"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!wire.to_string().contains("private-fixture-payload"));
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn explicit_http_request_clears_inactive_typed_grpc_bindings() {
    let exit = apikit_rs_cli::run_with_factory_services_from(
        || {
            Api::new("HTTP selection").route(
                apikit::Endpoint::new(apikit::HttpMethod::Get, "/ok", Access::Public, 200),
                || async { "ok" },
            )
        },
        suite(),
        services(exchange()),
        ["app", "test", "GET", "/ok", "--json"],
    )
    .await;
    assert_eq!(exit, 0);
}

#[cfg(feature = "jobs")]
mod jobs_integration {
    use super::*;
    use apikit::jobs::{Job, JobConfig, JobContext, JobFailure, JobPolicy, Jobs};
    use apikit_rs_cli::run_with_factory_services_from;
    use std::path::PathBuf;

    #[derive(Default)]
    struct Counts {
        started: AtomicUsize,
        stopped: AtomicUsize,
        executed: AtomicUsize,
    }

    struct OwnedResource(Arc<Counts>);
    #[async_trait]
    impl Resource for OwnedResource {
        type Handle = ();
        async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
            self.0.started.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
            Ok(Some(()))
        }
        async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
            self.0.stopped.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn combined(counts: &Arc<Counts>) -> Api {
        let executed = counts.clone();
        Api::new("combined job and gRPC CLI")
            .allowed_hosts(apikit::AllowedHosts::new(["prices.example"]).unwrap())
            .isolated_test_environment(true)
            .resource(ResourceSpec::new("owned", OwnedResource(counts.clone())))
            .jobs(Jobs::new(JobConfig::default()).register(
                Job::<u32, u32>::new("double"),
                JobPolicy::default(),
                move |context: JobContext, input: u32| {
                    let counts = executed.clone();
                    async move {
                        if !context.resources().contains("owned") {
                            return Err(JobFailure::Permanent);
                        }
                        counts.executed.fetch_add(1, Ordering::SeqCst);
                        Ok(input * 2)
                    }
                },
            ))
            .grpc_service(GrpcService::__new(
                &descriptor("Payload"),
                GrpcServicePolicy::new(Access::Public),
                |_, _| NoIo,
            ))
            .unwrap()
    }

    #[tokio::test]
    async fn combined_static_commands_keep_native_bindings_without_starting_work() {
        let counts = Arc::new(Counts::default());
        let inventory = combined(&counts).inventory().unwrap();
        assert_eq!(inventory["jobs"].as_array().unwrap().len(), 1);
        assert_eq!(inventory["grpc"].as_array().unwrap().len(), 1);
        for arguments in [
            vec!["app", "jobs", "list", "--json"],
            vec!["app", "discover", "--json"],
            vec!["app", "check", "--json"],
            vec!["app", "test", "--list", "--json"],
        ] {
            assert_eq!(
                run_with_factory_services_from(
                    || combined(&counts),
                    suite(),
                    services(exchange()),
                    arguments,
                )
                .await,
                0
            );
        }
        let wrong_type = GrpcExchange::unary(Other::default(), Payload::default()).unwrap();
        assert_eq!(
            run_with_factory_services_from(
                || combined(&counts),
                suite(),
                services(wrong_type),
                ["app", "check", "--json"],
            )
            .await,
            2
        );
        assert_eq!(counts.started.load(Ordering::SeqCst), 0);
        assert_eq!(counts.stopped.load(Ordering::SeqCst), 0);
        assert_eq!(counts.executed.load(Ordering::SeqCst), 0);
    }

    struct InputFile(PathBuf);
    impl Drop for InputFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[tokio::test]
    async fn doctor_and_job_execution_share_the_combined_application_lifecycle() {
        let counts = Arc::new(Counts::default());
        assert_eq!(
            run_with_factory_services_from(
                || combined(&counts),
                suite(),
                services(exchange()),
                ["app", "doctor", "--json"],
            )
            .await,
            0
        );
        assert_eq!(counts.started.load(Ordering::SeqCst), 1);
        assert_eq!(counts.stopped.load(Ordering::SeqCst), 1);
        assert_eq!(counts.executed.load(Ordering::SeqCst), 0);

        let path =
            std::env::temp_dir().join(format!("apikit-combined-job-{}.json", uuid::Uuid::new_v4()));
        let input = InputFile(path);
        std::fs::write(&input.0, "7").unwrap();
        assert_eq!(
            run_with_factory_services_from(
                || combined(&counts),
                suite(),
                services(exchange()),
                [
                    "app",
                    "jobs",
                    "test",
                    "double",
                    "--input",
                    input.0.to_str().unwrap(),
                    "--allow-write",
                    "--assert-json",
                    "=14",
                    "--json",
                ],
            )
            .await,
            0
        );
        assert_eq!(counts.started.load(Ordering::SeqCst), 2);
        assert_eq!(counts.stopped.load(Ordering::SeqCst), 2);
        assert_eq!(counts.executed.load(Ordering::SeqCst), 1);
    }
}
