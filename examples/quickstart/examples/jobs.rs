//! Rebuild a resource-backed summary through immediate, delayed and periodic jobs.
//! CLI commands only submit work when `jobs test` is explicitly requested.
use apikit::{
    core::{metrics::Metrics, Registry, Resource, ResourceError, ResourceKey},
    jobs::{Job, JobConfig, JobContext, JobFailure, JobPolicy, JobState, Jobs},
    Api, RunningApi,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{error::Error, sync::Arc, time::Duration};
use tokio::sync::RwLock;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RebuildInput {
    values: Vec<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Summary {
    count: usize,
    total: i64,
}

const REBUILD: Job<RebuildInput, Summary> = Job::new("rebuild-summary");
const SUMMARIES: ResourceKey<RwLock<Option<Summary>>> = ResourceKey::new("summaries");

struct SummaryResource;

#[async_trait]
impl Resource for SummaryResource {
    type Handle = RwLock<Option<Summary>>;

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        // Every CLI invocation owns a fresh, disposable store.
        Ok(RwLock::new(None))
    }

    async fn stop(&self, store: Arc<Self::Handle>) -> Result<(), ResourceError> {
        *store.write().await = None;
        Ok(())
    }

    async fn health(&self, store: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        let _guard = store.read().await;
        Ok(Some(()))
    }
}

async fn rebuild(context: JobContext, input: RebuildInput) -> Result<Summary, JobFailure> {
    if input.values.is_empty() || input.values.len() > 1024 {
        return Err(JobFailure::Permanent);
    }
    let total = input
        .values
        .iter()
        .try_fold(0_i64, |total, value| total.checked_add(*value))
        .ok_or(JobFailure::Permanent)?;
    let summary = Summary {
        count: input.values.len(),
        total,
    };
    let store = SUMMARIES
        .require(context.resources())
        .map_err(|_| JobFailure::Permanent)?;
    context
        .operation()
        .run(async {
            *store.write().await = Some(summary.clone());
        })
        .await
        .map_err(|_| JobFailure::Permanent)?;
    Ok(summary)
}

fn factory() -> Api {
    let jobs = Jobs::new(JobConfig {
        workers: 2,
        queue_capacity: 8,
        history_capacity: 16,
        max_payload_bytes: 4096,
        max_result_bytes: 1024,
    })
    .register(
        REBUILD,
        JobPolicy {
            max_concurrency: 1,
            timeout_ms: 2000,
            attempt_timeout_ms: 1000,
            ..JobPolicy::default()
        },
        rebuild,
    );
    Api::new("Background summary jobs")
        .resource_key(&SUMMARIES, SummaryResource)
        .isolated_test_environment(true)
        .metrics(Metrics::new(16).expect("finite metrics catalog"))
        .jobs(jobs)
}

async fn exercise(running: &RunningApi) -> Result<Value, Box<dyn Error>> {
    let jobs = running.jobs().ok_or("jobs are not installed")?;
    let immediate = jobs.submit(
        REBUILD,
        RebuildInput {
            values: vec![2, 3, 5],
        },
    )?;
    let immediate_state = immediate.wait(Duration::from_secs(3)).await?;
    let immediate_result = immediate.result()?.ok_or("immediate result missing")?;
    if immediate_state.state != JobState::Succeeded || immediate_result.total != 10 {
        return Err("immediate summary assertion failed".into());
    }

    let delayed = jobs.submit_after(
        REBUILD,
        RebuildInput {
            values: vec![7, 11],
        },
        Duration::from_millis(25),
    )?;
    let delayed_state = delayed.wait(Duration::from_secs(3)).await?;
    let delayed_result = delayed.result()?.ok_or("delayed result missing")?;
    if delayed_state.state != JobState::Succeeded || delayed_result.total != 18 {
        return Err("delayed summary assertion failed".into());
    }

    let periodic = jobs.schedule(
        REBUILD,
        RebuildInput {
            values: vec![13, 17],
        },
        Duration::from_millis(25),
    )?;
    let observed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let snapshot = periodic.status()?;
            if snapshot.runs >= 2 {
                return Ok::<_, apikit::jobs::JobError>(snapshot);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await??;
    let periodic_result = periodic.result()?.ok_or("periodic result missing")?;
    if periodic_result
        != (Summary {
            count: 2,
            total: 30,
        })
    {
        return Err("periodic summary assertion failed".into());
    }
    periodic.cancel()?;
    let cancelled = periodic.wait(Duration::from_secs(3)).await?;
    if cancelled.state != JobState::Cancelled {
        return Err("periodic cancellation assertion failed".into());
    }
    Ok(json!({
        "immediate": immediate_result,
        "delayed": delayed_result,
        "periodic_latest": periodic_result,
        "periodic_completed_runs": observed.runs,
        "periodic_final_state": cancelled.state,
    }))
}

async fn demo() -> u8 {
    let running = match factory().build().await {
        Ok(running) => running,
        Err(error) => {
            eprintln!("job example startup failed: {error}");
            return 3;
        }
    };
    let result = exercise(&running).await;
    // Inspect cleanup even if a domain assertion or wait failed.
    let cleanup = running.shutdown().await;
    match (result, cleanup) {
        (Ok(result), Ok(())) => {
            println!("{result}");
            0
        }
        (result, cleanup) => {
            eprintln!("job example failed: result={result:?}, cleanup={cleanup:?}");
            3
        }
    }
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let code = if std::env::args().nth(1).as_deref() == Some("demo") {
        demo().await
    } else {
        apikit_cli::run_with_factory(factory, apikit_cli::TestSuite::new()).await
    };
    std::process::ExitCode::from(code)
}
