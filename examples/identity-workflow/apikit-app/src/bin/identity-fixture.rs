#![forbid(unsafe_code)]
//! Explicit fixture migration utility shared by both observable acceptance arms.
//! Normal application build, doctor and discovery never call this binary.
use apikit::{integrations::sql::MigrationApproval, outbox::postgres::PostgresOutbox};
use identity_apikit::{
    fixture_operation,
    resources::{OUTBOX_CAPACITY, OUTBOX_NAMESPACE},
    settings::Settings,
};
use identity_session::Services;
use std::{process::ExitCode, sync::Arc};

#[tokio::main]
async fn main() -> ExitCode {
    if std::env::args().skip(1).collect::<Vec<_>>() != ["--allow-write"] {
        eprintln!(
            "Usage: identity-fixture --allow-write (isolated loopback configuration required)"
        );
        return ExitCode::from(2);
    }
    let result = async {
        let settings = Settings::load()?;
        settings.check_fixture()?;
        let config = settings.session_config().map_err(|_| "Invalid identity configuration")?;
        let pool = settings.native_pool().await?;
        let operation = fixture_operation();
        let migrated = operation.run(async {
            Services::migrate(&pool, &config).await.map_err(|_| "Identity migration failed")?;
            let store = PostgresOutbox::new(Arc::new(pool.clone()), OUTBOX_NAMESPACE, OUTBOX_CAPACITY)
                .map_err(|_| "Outbox configuration failed")?;
            store.install(&operation, MigrationApproval::reviewed_target_and_migrations())
                .await.map_err(|_| "Outbox migration failed")?;
            sqlx::query("CREATE TABLE IF NOT EXISTS identity_profile_receipts(event_id TEXT PRIMARY KEY,user_id TEXT NOT NULL,tenant_id TEXT NOT NULL)")
                .execute(&pool).await.map_err(|_| "Receipt migration failed")?;
            Ok::<_, &'static str>(())
        }).await.map_err(|_| "Fixture migration outcome is unconfirmed");
        pool.close().await;
        migrated??;
        Ok::<_, &'static str>(())
    }.await;
    match result {
        Ok(()) => {
            println!("{{\"fixture_migrated\":true,\"application_accepted\":false}}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(3)
        }
    }
}
