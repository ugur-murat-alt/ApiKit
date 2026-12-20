#![cfg(feature = "byte-streams")]

use apikit::{
    axum::body::{Body, Bytes},
    byte_streams::{ByteCapacityPolicy, ByteDownload, ByteUpload},
    Access, Api, ApiResult, ByteStreamContract, Contract, Endpoint, HttpMethod,
};
use apikit_rs_cli::{
    run_suite, ByteBody, CaseResult, RequestSpec, ResponseChecks, RunOptions, TestFixture,
    TestSuite,
};
use sha2::{Digest, Sha256};

async fn digest(mut upload: ByteUpload<1024>) -> ApiResult<ByteDownload> {
    let mut digest = Sha256::new();
    while let Some(bytes) = upload.next_chunk().await? {
        digest.update(bytes);
    }
    ByteDownload::bytes(Bytes::copy_from_slice(&digest.finalize()), 32)
}

fn app() -> Api {
    Api::new("binary fixtures")
        .isolated_test_environment(true)
        .byte_capacity(ByteCapacityPolicy::default())
        .route(
            Endpoint::new(HttpMethod::Post, "/digest", Access::Public, 200).contract(
                Contract::default()
                    .operation("digest", "Bounded byte digest")
                    .request_bytes(ByteStreamContract::new(1024, 64, 256))
                    .response_bytes(ByteStreamContract::new(32, 32, 32)),
            ),
            digest,
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/broken", Access::Public, 200)
                .contract(Contract::default().response_bytes(ByteStreamContract::new(8, 4, 8))),
            || async { ByteDownload::stream(Body::new(BrokenBody(false)), 8, 4) },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/download", Access::Public, 200).contract(
                Contract::default().response_bytes(ByteStreamContract::new(64 * 1024, 4096, 8192)),
            ),
            || async { ByteDownload::stream(Body::new(Chunks(16)), 64 * 1024, 4096) },
        )
}

struct Chunks(u8);
impl hyper::body::Body for Chunks {
    type Data = Bytes;
    type Error = std::convert::Infallible;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        if self.0 == 0 {
            return std::task::Poll::Ready(None);
        }
        self.0 -= 1;
        std::task::Poll::Ready(Some(Ok(hyper::body::Frame::data(Bytes::from(vec![
            0xa5;
            4096
        ])))))
    }
}

struct BrokenBody(bool);
impl hyper::body::Body for BrokenBody {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        if self.0 {
            std::task::Poll::Ready(Some(Err(std::io::Error::other("private producer data"))))
        } else {
            self.0 = true;
            std::task::Poll::Ready(Some(Ok(hyper::body::Frame::data(Bytes::from_static(
                b"ab",
            )))))
        }
    }
}

fn options(local: bool) -> RunOptions {
    RunOptions {
        local,
        allow_write: true,
        include_smoke: false,
        timeout_ms: 2000,
        ..Default::default()
    }
}

#[tokio::test]
async fn binary_fixtures_validate_native_known_and_chunked_bodies_and_digest() {
    for local in [false, true] {
        let data = [0, 255, 1, 128, 2, 127];
        let expected = Sha256::digest(data).to_vec();
        let expected_hash = format!("{:x}", Sha256::digest(&expected));
        let checks = ResponseChecks::new()
            .bytes(expected)
            .byte_length(32)
            .sha256(expected_hash);
        let known = ByteBody::new(vec![data[..2].to_vec(), data[2..].to_vec()]);
        let unknown = known.clone().unknown_length().delay_ms(5);
        let report = run_suite(
            app,
            TestSuite::new()
                .case(
                    TestFixture::new(
                        "known",
                        RequestSpec::new("POST", "/digest").byte_body(known),
                        200,
                    )
                    .checks(checks.clone()),
                )
                .case(
                    TestFixture::new(
                        "unknown",
                        RequestSpec::new("POST", "/digest").byte_body(unknown),
                        200,
                    )
                    .checks(checks),
                ),
            options(local),
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, 0, "{report:?}");
        assert!(report
            .cases
            .iter()
            .all(|case| case.result == CaseResult::Passed));
        assert_eq!(report.runtime_errors, 0);
    }
}

#[tokio::test]
async fn response_collection_releases_managed_frames_before_polling_more() {
    let expected = vec![0xa5; 64 * 1024];
    for local in [false, true] {
        let case = TestFixture::new("download", RequestSpec::new("GET", "/download"), 200).checks(
            ResponseChecks::new()
                .byte_length(64 * 1024)
                .sha256(format!("{:x}", Sha256::digest(&expected))),
        );
        let report = run_suite(app, TestSuite::new().case(case), options(local))
            .await
            .unwrap();
        assert_eq!(report.exit_code, 0, "{report:?}");
        assert_eq!(report.cases[0].result, CaseResult::Passed);
    }
}

#[tokio::test]
async fn wrong_byte_assertions_and_stream_errors_never_become_success() {
    for local in [false, true] {
        let case = TestFixture::new(
            "wrong",
            RequestSpec::new("POST", "/digest")
                .byte_body(ByteBody::new(vec![b"private-byte-fixture".to_vec()])),
            200,
        )
        .checks(
            ResponseChecks::new()
                .bytes(vec![0])
                .byte_length(1)
                .sha256("0".repeat(64)),
        );
        let report = run_suite(app, TestSuite::new().case(case), options(local))
            .await
            .unwrap();
        assert_ne!(report.exit_code, 0);
        assert_eq!(report.cases[0].result, CaseResult::Failed);
        assert_eq!(report.cases[0].failures.len(), 3);
        let encoded = serde_json::to_string(&report).unwrap();
        assert!(!encoded.contains("private-byte-fixture"));

        let report = run_suite(
            app,
            TestSuite::new().case(TestFixture::new(
                "partial",
                RequestSpec::new("GET", "/broken"),
                200,
            )),
            options(local),
        )
        .await
        .unwrap();
        assert_ne!(report.exit_code, 0);
        assert_eq!(report.runtime_errors, 1);
        assert!(!serde_json::to_string(&report)
            .unwrap()
            .contains("private producer data"));
    }
}

#[tokio::test]
async fn native_slow_upload_keeps_case_deadline_and_write_gate() {
    let request = RequestSpec::new("POST", "/digest").byte_body(
        ByteBody::new(vec![vec![1], vec![2]])
            .unknown_length()
            .delay_ms(1000),
    );
    let suite = TestSuite::new().case(TestFixture::new("slow", request, 200));
    let report = run_suite(
        app,
        suite.clone(),
        RunOptions {
            timeout_ms: 50,
            ..options(true)
        },
    )
    .await
    .unwrap();
    assert_ne!(report.exit_code, 0);
    assert_eq!(report.runtime_errors, 1);
    let report = run_suite(
        app,
        suite,
        RunOptions {
            allow_write: false,
            ..options(true)
        },
    )
    .await
    .unwrap();
    assert_ne!(report.exit_code, 0);
    assert_eq!(report.cases[0].error_code, Some("write_not_enabled"));
}

#[test]
fn malformed_binary_inputs_fail_before_dispatch() {
    let request =
        RequestSpec::new("POST", "/digest").byte_body(ByteBody::new(vec![vec![0; 64 * 1024 + 1]]));
    assert!(request.validate().is_err());
    let request = RequestSpec::new("POST", "/digest")
        .byte_body(ByteBody::new(vec![vec![0]]))
        .json_body(serde_json::json!({"value":1}));
    assert!(request.validate().is_err());
    let invalid = ResponseChecks::new().sha256("secret-is-not-a-digest");
    let error = apikit_rs_cli::validation::PreparedChecks::new(&invalid, None).unwrap_err();
    assert!(!error.contains("secret-is-not-a-digest"));
}
