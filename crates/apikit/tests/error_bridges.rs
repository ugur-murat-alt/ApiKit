//! Consumer conversions preserve the existing operation and transaction owners.
use apikit_rs::{
    axum::{body::to_bytes, response::IntoResponse},
    core::{OperationContext, OperationError},
    ApiError, ApiResult,
};
use serde_json::Value;
use std::{
    future::pending,
    sync::atomic::{AtomicUsize, Ordering},
    task::Poll,
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

async fn problem(error: ApiError, status: u16, code: &str) -> Value {
    let response = error.into_response();
    assert_eq!(response.status().as_u16(), status);
    assert_eq!(
        response.headers()["content-type"],
        "application/problem+json"
    );
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["status"], status);
    assert_eq!(body["code"], code);
    assert!(!String::from_utf8_lossy(&bytes).contains("private-domain-detail"));
    body
}

#[tokio::test]
async fn operation_conversion_uses_managed_request_categories() {
    problem(OperationError::Cancelled.into(), 503, "request_cancelled").await;
    problem(
        OperationError::Deadline.into(),
        503,
        "request_deadline_exceeded",
    )
    .await;
}

#[tokio::test]
async fn expired_operation_question_mark_never_polls_application_work() {
    let calls = AtomicUsize::new(0);
    let operation = OperationContext::new(Instant::now(), CancellationToken::new());
    let result: ApiResult<()> = async {
        operation
            .run(async {
                calls.fetch_add(1, Ordering::SeqCst);
            })
            .await?;
        Ok(())
    }
    .await;
    problem(result.unwrap_err(), 503, "request_deadline_exceeded").await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

struct Dropped<'a>(&'a AtomicUsize);
impl Drop for Dropped<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn cancelled_application_work_is_dropped_once_without_retry() {
    let calls = AtomicUsize::new(0);
    let drops = AtomicUsize::new(0);
    let cancellation = CancellationToken::new();
    let operation = OperationContext::new(
        Instant::now() + Duration::from_secs(5),
        cancellation.clone(),
    );
    let mut request = Box::pin(async {
        operation
            .run(async {
                calls.fetch_add(1, Ordering::SeqCst);
                let _owned = Dropped(&drops);
                pending::<()>().await;
            })
            .await?;
        Ok::<(), ApiError>(())
    });
    assert!(matches!(futures_util::poll!(&mut request), Poll::Pending));
    cancellation.cancel();
    problem(request.await.unwrap_err(), 503, "request_cancelled").await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "sqlite")]
mod sql {
    use super::*;
    use apikit_rs::{
        core::{ResourceGraph, ResourceSpec},
        integrations::{
            sql::{sqlx, transaction_sqlite_typed, SqlError, Sqlite, TransactionError},
            OperationBudget, OperationError as AdapterError,
        },
        RequestCancellation,
    };
    use std::sync::Arc;

    // No Display, Debug, Error or Clone bound is needed by the application bridge.
    struct Rejected(&'static str);

    fn domain(error: Rejected) -> ApiError {
        assert_eq!(error.0, "private-domain-detail");
        ApiError::new(
            apikit_rs::axum::http::StatusCode::CONFLICT,
            "domain_rejected",
            "The domain rule rejected this operation.",
        )
    }

    fn budget() -> OperationBudget {
        OperationBudget::standalone(Duration::from_secs(5)).unwrap()
    }

    #[tokio::test]
    async fn sql_infrastructure_failures_never_call_domain_mapping() {
        let cases = [
            (SqlError::Driver, 503, "dependency_unavailable"),
            (
                SqlError::Budget(AdapterError::Deadline),
                504,
                "database_deadline",
            ),
            (
                SqlError::Budget(AdapterError::Cancelled),
                504,
                "database_deadline",
            ),
            (
                SqlError::RollbackUnconfirmed,
                503,
                "transaction_outcome_unknown",
            ),
            (
                SqlError::CommitOutcomeUnknown,
                503,
                "transaction_outcome_unknown",
            ),
        ];
        for (error, status, code) in cases {
            let mapped = TransactionError::<Rejected>::Sql(error)
                .into_api_error(|_| panic!("SQL failure must not invoke the domain policy"));
            problem(mapped, status, code).await;
        }
        #[cfg(feature = "sql-migrate")]
        problem(
            SqlError::MigrationUnconfirmed.into(),
            503,
            "migration_outcome_unknown",
        )
        .await;
    }

    #[tokio::test]
    async fn native_rollback_confirms_domain_mapping_and_preserves_pool_access() {
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
        let running = graph.start().await.unwrap();
        let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
        sqlx::query("CREATE TABLE entries (id INTEGER NOT NULL)")
            .execute(pool.as_ref())
            .await
            .unwrap();
        let mapped = transaction_sqlite_typed(&pool, &budget(), |connection| {
            Box::pin(async move {
                sqlx::query("INSERT INTO entries VALUES (1)")
                    .execute(connection)
                    .await
                    .unwrap();
                Err::<(), _>(Rejected("private-domain-detail"))
            })
        })
        .await
        .map_err(|error| error.into_api_error(domain))
        .unwrap_err();
        problem(mapped, 409, "domain_rejected").await;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM entries")
            .fetch_one(pool.as_ref())
            .await
            .unwrap();
        assert_eq!(count, 0);
        sqlx::query("INSERT INTO entries VALUES (2)")
            .execute(pool.as_ref())
            .await
            .unwrap();
        assert!(running.shutdown().await.is_empty());
        assert!(pool.is_closed());
    }

    #[tokio::test]
    async fn uncertain_native_rollback_keeps_reconciliation_category() {
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
        let running = graph.start().await.unwrap();
        let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
        let cancellation = RequestCancellation::new();
        let operation = OperationBudget::new(
            std::time::Instant::now() + Duration::from_secs(5),
            cancellation.clone(),
        );
        let mapped = transaction_sqlite_typed(&pool, &operation, move |_| {
            Box::pin(async move {
                cancellation.cancel();
                Err::<(), _>(Rejected("private-domain-detail"))
            })
        })
        .await
        .map_err(|error| {
            error.into_api_error(|_| panic!("uncertain rollback is not a domain rejection"))
        })
        .unwrap_err();
        problem(mapped, 503, "transaction_outcome_unknown").await;
        assert!(running.shutdown().await.is_empty());
        assert!(pool.is_closed());
    }

    #[tokio::test]
    async fn uncertain_native_commit_is_not_retried_or_mapped_as_domain_failure() {
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
        let running = graph.start().await.unwrap();
        let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
        sqlx::query("CREATE TABLE parent (id INTEGER PRIMARY KEY)")
            .execute(pool.as_ref())
            .await
            .unwrap();
        sqlx::query("CREATE TABLE child (parent_id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED)")
            .execute(pool.as_ref()).await.unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        let mapped = transaction_sqlite_typed(&pool, &budget(), move |connection| {
            Box::pin(async move {
                observed.fetch_add(1, Ordering::SeqCst);
                sqlx::query("INSERT INTO child VALUES (7)")
                    .execute(connection)
                    .await
                    .unwrap();
                Ok::<_, Rejected>(())
            })
        })
        .await
        .map_err(|error| {
            error.into_api_error(|_| panic!("uncertain commit is not a domain rejection"))
        })
        .unwrap_err();
        let body = problem(mapped, 503, "transaction_outcome_unknown").await;
        assert!(body["detail"].as_str().unwrap().contains("reconciliation"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(running.shutdown().await.is_empty());
        assert!(pool.is_closed());
    }
}
