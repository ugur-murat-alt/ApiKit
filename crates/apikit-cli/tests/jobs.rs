#![cfg(feature = "jobs")]

use apikit::{
    jobs::{Job, JobConfig, JobContext, JobFailure, JobPolicy, Jobs},
    prelude::*,
};
use apikit_cli::{run_from, run_with_factory_from, TestSuite};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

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

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        self.0.stopped.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
struct Input {
    value: u32,
}

#[derive(Deserialize, Serialize)]
struct Output {
    doubled: u32,
    secret: String,
}

fn app(counts: &Arc<Counts>, isolated: bool) -> Api {
    let job_counts = counts.clone();
    let pending_counts = counts.clone();
    Api::new("Job CLI regression")
        .isolated_test_environment(isolated)
        .resource(ResourceSpec::new("owned", OwnedResource(counts.clone())))
        .jobs(
            Jobs::new(JobConfig::default())
                .register(
                    Job::<Input, Output>::new("double"),
                    JobPolicy::default(),
                    move |_context: JobContext, input: Input| {
                        let counts = job_counts.clone();
                        async move {
                            counts.executed.fetch_add(1, Ordering::SeqCst);
                            if input.value == 0 {
                                return Err(JobFailure::Permanent);
                            }
                            Ok(Output {
                                doubled: input.value * 2,
                                secret: "JOB_OUTPUT_MUST_NOT_BE_REPORTED".into(),
                            })
                        }
                    },
                )
                .register(
                    Job::<Input, Output>::new("pending"),
                    JobPolicy::default(),
                    move |_context: JobContext, _input: Input| {
                        let counts = pending_counts.clone();
                        async move {
                            counts.executed.fetch_add(1, Ordering::SeqCst);
                            std::future::pending::<Result<Output, JobFailure>>().await
                        }
                    },
                ),
        )
}

struct InputFile(PathBuf);

impl InputFile {
    fn new(contents: &str) -> Self {
        let path = std::env::temp_dir().join(format!("apikit-job-{}.json", uuid::Uuid::new_v4()));
        std::fs::write(&path, contents).unwrap();
        Self(path)
    }

    fn arguments(&self, name: &str) -> Vec<String> {
        vec![
            "app".into(),
            "jobs".into(),
            "test".into(),
            name.into(),
            "--input".into(),
            self.0.to_str().unwrap().into(),
            "--json".into(),
        ]
    }
}

impl Drop for InputFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[tokio::test]
async fn job_inventory_and_unavailable_status_never_start_resources() {
    let counts = Arc::new(Counts::default());
    for command in [
        vec!["app", "jobs", "list", "--json"],
        vec!["app", "discover", "--json"],
    ] {
        assert_eq!(
            run_with_factory_from(|| app(&counts, false), TestSuite::new(), command).await,
            0
        );
    }
    assert_eq!(
        run_with_factory_from(
            || app(&counts, false),
            TestSuite::new(),
            ["app", "jobs", "status", "--json"],
        )
        .await,
        2
    );
    assert_eq!(counts.started.load(Ordering::SeqCst), 0);
    assert_eq!(counts.executed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn every_job_test_requires_factory_isolation_and_write_acknowledgement() {
    let counts = Arc::new(Counts::default());
    let input = InputFile::new(r#"{"value":3}"#);
    assert_eq!(
        run_with_factory_from(
            || app(&counts, true),
            TestSuite::new(),
            input.arguments("double"),
        )
        .await,
        2
    );
    let mut arguments = input.arguments("double");
    arguments.push("--allow-write".into());
    assert_eq!(
        run_with_factory_from(
            || app(&counts, false),
            TestSuite::new(),
            arguments.clone(),
        )
        .await,
        2
    );
    assert_eq!(run_from(app(&counts, true), arguments).await, 2);
    assert_eq!(counts.started.load(Ordering::SeqCst), 0);
    assert_eq!(counts.executed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn real_job_result_assertions_run_and_cleanup_even_when_the_assertion_fails() {
    let counts = Arc::new(Counts::default());
    let input = InputFile::new(r#"{"value":3}"#);
    for (expected, exit) in [("/doubled=6", 0), ("/doubled=9", 1)] {
        let mut arguments = input.arguments("double");
        arguments.extend([
            "--allow-write".into(),
            "--assert-json".into(),
            expected.into(),
        ]);
        assert_eq!(
            run_with_factory_from(|| app(&counts, true), TestSuite::new(), arguments).await,
            exit
        );
    }
    assert_eq!(counts.started.load(Ordering::SeqCst), 2);
    assert_eq!(counts.executed.load(Ordering::SeqCst), 2);
    assert_eq!(counts.stopped.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn expected_failure_executes_the_registered_handler_and_preserves_cleanup() {
    let counts = Arc::new(Counts::default());
    let input = InputFile::new(r#"{"value":0}"#);
    let mut arguments = input.arguments("double");
    arguments.extend([
        "--allow-write".into(),
        "--expect-state".into(),
        "failed".into(),
    ]);
    assert_eq!(
        run_with_factory_from(|| app(&counts, true), TestSuite::new(), arguments).await,
        0
    );
    assert_eq!(counts.executed.load(Ordering::SeqCst), 1);
    assert_eq!(counts.stopped.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn observation_timeout_cancels_the_job_and_still_stops_resources() {
    let counts = Arc::new(Counts::default());
    let input = InputFile::new(r#"{"value":3}"#);
    let mut arguments = input.arguments("pending");
    arguments.extend([
        "--allow-write".into(),
        "--timeout-ms".into(),
        "10".into(),
    ]);
    assert_eq!(
        run_with_factory_from(|| app(&counts, true), TestSuite::new(), arguments).await,
        3
    );
    assert_eq!(counts.started.load(Ordering::SeqCst), 1);
    assert_eq!(counts.stopped.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn invalid_inputs_never_execute_handlers_and_typed_rejection_still_cleans_up() {
    let counts = Arc::new(Counts::default());
    let input = InputFile::new(r#"{"value":3}"#);
    let malformed = InputFile::new("this is not JSON");
    let mut cases = vec![input.arguments("absent"), malformed.arguments("double")];
    let mut assertions = input.arguments("double");
    assertions.extend(["--assert-json".into(), "/result=NOT_JSON".into()]);
    cases.push(assertions);
    for mut arguments in cases {
        arguments.push("--allow-write".into());
        assert_eq!(
            run_with_factory_from(|| app(&counts, true), TestSuite::new(), arguments).await,
            2
        );
    }
    assert_eq!(counts.started.load(Ordering::SeqCst), 0);
    assert_eq!(counts.executed.load(Ordering::SeqCst), 0);
    let wrong_type = InputFile::new(r#"{"value":"not a number"}"#);
    let mut arguments = wrong_type.arguments("double");
    arguments.push("--allow-write".into());
    assert_eq!(
        run_with_factory_from(|| app(&counts, true), TestSuite::new(), arguments).await,
        2
    );
    assert_eq!(counts.started.load(Ordering::SeqCst), 1);
    assert_eq!(counts.stopped.load(Ordering::SeqCst), 1);
    assert_eq!(counts.executed.load(Ordering::SeqCst), 0);
}
