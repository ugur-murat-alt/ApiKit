//! Explicit development migrations over the facade's native SQLx helpers.
//! Merely constructing an API, inspecting a plan, or querying status never applies SQL.

use apikit::secrets::{SecretProvider, SecretRef};
use clap::Args;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf};

/// Migration commands are intentionally separate from resource startup and test setup.
#[derive(Args, Debug)]
pub struct MigrationArgs {
    #[arg(long, default_value = "apikit.migrations.json")]
    pub config: PathBuf,
    #[arg(long)]
    pub target: String,
    /// Read the existing native ledger without creating it.
    #[arg(long, conflicts_with = "apply")]
    pub status: bool,
    /// Apply reviewed forward migrations to an explicitly allowed development/test target.
    #[arg(long, conflicts_with = "status")]
    pub apply: bool,
    #[arg(long, requires = "apply")]
    pub allow_write: bool,
    #[arg(long, requires = "apply")]
    pub confirm_target: Option<String>,
    #[arg(long, default_value_t = 60_000)]
    pub timeout_ms: u64,
    #[arg(long)]
    pub json: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MigrationConfig {
    migration_version: u32,
    targets: BTreeMap<String, MigrationTarget>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Driver {
    Sqlite,
    Postgres,
    Mysql,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Environment {
    Development,
    Test,
    Production,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MigrationTarget {
    driver: Driver,
    database: SecretRef,
    migrations: PathBuf,
    environment: Environment,
    #[serde(default)]
    authorized: bool,
    #[serde(default)]
    allow_write: bool,
}

#[derive(Debug)]
pub(crate) struct MigrationError {
    pub code: u8,
    pub reason: &'static str,
    pub message: &'static str,
}

impl MigrationError {
    fn usage(reason: &'static str, message: &'static str) -> Self {
        Self {
            code: 2,
            reason,
            message,
        }
    }
    #[cfg(any(
        feature = "migrate-sqlite",
        feature = "migrate-postgres",
        feature = "migrate-mysql"
    ))]
    fn runtime(reason: &'static str, message: &'static str) -> Self {
        Self {
            code: 3,
            reason,
            message,
        }
    }
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

fn authorize(args: &MigrationArgs, target: &MigrationTarget) -> Result<(), MigrationError> {
    if !identifier(&args.target) || !(1..=3_600_000).contains(&args.timeout_ms) {
        return Err(MigrationError::usage(
            "invalid_migration_arguments",
            "target or timeout is invalid",
        ));
    }
    if !target.authorized {
        return Err(MigrationError::usage(
            "migration_target_not_authorized",
            "the configured target must explicitly authorize CLI migration access",
        ));
    }
    if args.apply
        && (target.environment == Environment::Production
            || !target.allow_write
            || !args.allow_write
            || args.confirm_target.as_deref() != Some(args.target.as_str()))
    {
        return Err(MigrationError::usage("migration_write_blocked", "apply requires an authorized development/test target, allow_write in configuration, --allow-write and --confirm-target NAME; production apply is disabled"));
    }
    if args.status && args.apply
        || !args.apply && (args.allow_write || args.confirm_target.is_some())
    {
        return Err(MigrationError::usage(
            "invalid_migration_arguments",
            "write acknowledgements require --apply; status and apply are exclusive",
        ));
    }
    Ok(())
}

fn load(args: &MigrationArgs) -> Result<MigrationTarget, MigrationError> {
    let bytes = crate::inputs::read_bounded(&args.config).map_err(|_| {
        MigrationError::usage(
            "migration_config_unavailable",
            "could not read a bounded migration configuration",
        )
    })?;
    let mut config: MigrationConfig = serde_json::from_slice(&bytes).map_err(|_| {
        MigrationError::usage(
            "invalid_migration_config",
            "invalid migration configuration; use version 1, named targets and secret references",
        )
    })?;
    if config.migration_version != 1
        || config.targets.is_empty()
        || config.targets.len() > 32
        || config.targets.keys().any(|key| !identifier(key))
    {
        return Err(MigrationError::usage(
            "invalid_migration_config",
            "migration configuration must use version 1 and at most 32 valid named targets",
        ));
    }
    let target = config.targets.remove(&args.target).ok_or_else(|| {
        MigrationError::usage(
            "migration_target_missing",
            "select a target explicitly declared in the migration configuration",
        )
    })?;
    authorize(args, &target)?;
    Ok(target)
}

/// Emit one additive report-version-1 envelope and return the stable CLI exit code.
/// Provider/driver errors and SQL/connection strings are never rendered.
pub async fn run(args: MigrationArgs, provider: &dyn SecretProvider) -> u8 {
    let result = execute(&args, provider).await;
    let (code, report) = match result {
        Ok(report) => (0, report),
        Err(error) => (
            error.code,
            json!({
                "report_version": 1, "command": "migrate", "ok": false,
                "exit_code": error.code, "reason": error.reason, "error": error.message,
                "phase": "migration", "outcome": if args.apply && error.code == 3 { "unconfirmed" } else { "not_applied" }
            }),
        ),
    };
    if args.json {
        println!("{report}");
    } else if code == 0 {
        println!(
            "migrate {}: {} ({})",
            report["mode"].as_str().unwrap_or("plan"),
            report["target"].as_str().unwrap_or(""),
            report["outcome"].as_str().unwrap_or("")
        );
        if let Some(migrations) = report["migrations"].as_array() {
            for migration in migrations {
                println!(
                    "  {} {}",
                    migration["version"],
                    migration["state"].as_str().unwrap_or("planned")
                );
            }
        }
    } else {
        eprintln!(
            "migrate: {} ({})",
            report["error"].as_str().unwrap_or("failed"),
            report["reason"].as_str().unwrap_or("failed")
        );
    }
    code
}

pub(crate) async fn execute(
    args: &MigrationArgs,
    provider: &dyn SecretProvider,
) -> Result<Value, MigrationError> {
    let target = load(args)?;
    #[cfg(any(
        feature = "migrate-sqlite",
        feature = "migrate-postgres",
        feature = "migrate-mysql"
    ))]
    {
        native::execute(args, target, provider).await
    }
    #[cfg(not(any(
        feature = "migrate-sqlite",
        feature = "migrate-postgres",
        feature = "migrate-mysql"
    )))]
    {
        let _ = (provider, target.driver, target.database, target.migrations);
        Err(MigrationError::usage("migration_driver_disabled", "enable the application's apikit-cli migrate-sqlite, migrate-postgres or migrate-mysql feature"))
    }
}

#[cfg(any(
    feature = "migrate-sqlite",
    feature = "migrate-postgres",
    feature = "migrate-mysql"
))]
mod native {
    use super::*;
    use apikit::{
        integrations::{
            sql::{self, sqlx},
            OperationBudget,
        },
        secrets::resolve_secret,
    };
    use sqlx::{
        migrate::{AppliedMigration, Migrate, Migrator},
        ConnectOptions,
    };
    use std::{
        collections::BTreeSet,
        path::{Component, Path},
        time::Duration,
    };

    const MAX_MIGRATIONS: usize = 256;
    const MAX_SQL_BYTES: u64 = 4 * 1024 * 1024;
    const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

    fn source(args: &MigrationArgs, target: &MigrationTarget) -> Result<PathBuf, MigrationError> {
        if target.migrations.as_os_str().is_empty()
            || target
                .migrations
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(MigrationError::usage(
                "migration_source_invalid",
                "migration source must be a relative directory inside the configuration directory",
            ));
        }
        let base = args.config.parent().unwrap_or(Path::new("."));
        let mut path = base.to_path_buf();
        for component in target.migrations.components() {
            path.push(component);
            let metadata = std::fs::symlink_metadata(&path).map_err(|_| {
                MigrationError::usage(
                    "migration_source_unavailable",
                    "migration source directory is unavailable",
                )
            })?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err(MigrationError::usage(
                    "migration_source_invalid",
                    "migration source must contain regular directories and files only",
                ));
            }
        }
        let mut count = 0;
        let mut total = 0;
        for entry in std::fs::read_dir(&path).map_err(|_| {
            MigrationError::usage(
                "migration_source_unavailable",
                "migration source directory is unavailable",
            )
        })? {
            let entry = entry.map_err(|_| {
                MigrationError::usage(
                    "migration_source_unavailable",
                    "could not read a migration entry",
                )
            })?;
            count += 1;
            let metadata = std::fs::symlink_metadata(entry.path()).map_err(|_| {
                MigrationError::usage(
                    "migration_source_unavailable",
                    "could not inspect a migration entry",
                )
            })?;
            total += metadata.len();
            if count > MAX_MIGRATIONS
                || !metadata.is_file()
                || metadata.len() > MAX_SQL_BYTES
                || total > MAX_SOURCE_BYTES
            {
                return Err(MigrationError::usage(
                    "migration_source_limit",
                    "migration source exceeds file/count/size limits or includes a nonregular file",
                ));
            }
        }
        Ok(path)
    }

    fn report(
        args: &MigrationArgs,
        migrator: &Migrator,
        applied: Option<&[AppliedMigration]>,
    ) -> Result<Value, MigrationError> {
        let mut versions = BTreeSet::new();
        let mut migrations = Vec::new();
        let mut consistent = true;
        for migration in migrator
            .iter()
            .filter(|migration| !migration.migration_type.is_down_migration())
        {
            if !versions.insert(migration.version) || migration.version <= 0 {
                return Err(MigrationError::usage(
                    "invalid_migration_versions",
                    "forward migration versions must be positive and unique",
                ));
            }
            let state = match applied {
                None => "planned",
                Some(applied) => match applied
                    .iter()
                    .find(|applied| applied.version == migration.version)
                {
                    None => "pending",
                    Some(applied) if applied.checksum == migration.checksum => "applied",
                    Some(_) => {
                        consistent = false;
                        "checksum_mismatch"
                    }
                },
            };
            migrations.push(json!({"version": migration.version, "state": state}));
        }
        if migrations.is_empty() {
            return Err(MigrationError::usage(
                "empty_migration_source",
                "migration source contains no forward migrations",
            ));
        }
        if applied.is_some_and(|applied| {
            applied
                .iter()
                .any(|migration| !versions.contains(&migration.version))
        }) {
            consistent = false;
        }
        if !consistent {
            return Err(MigrationError { code: 1, reason: "migration_ledger_mismatch", message: "migration source and applied checksums/versions differ; inspect the ledger before continuing" });
        }
        Ok(
            json!({"report_version":1,"command":"migrate","ok":true,"exit_code":0,
            "target": args.target, "mode": if args.apply {"apply"} else if args.status {"status"} else {"plan"},
            "connected": applied.is_some(), "executed": args.apply,
            "outcome": if args.apply {"applied"} else if args.status {"observed"} else {"not_applied"},
            "migrations": migrations}),
        )
    }

    pub(super) async fn execute(
        args: &MigrationArgs,
        target: MigrationTarget,
        provider: &dyn SecretProvider,
    ) -> Result<Value, MigrationError> {
        match target.driver {
            #[cfg(feature = "migrate-sqlite")]
            Driver::Sqlite => {}
            #[cfg(feature = "migrate-postgres")]
            Driver::Postgres => {}
            #[cfg(feature = "migrate-mysql")]
            Driver::Mysql => {}
            #[allow(unreachable_patterns)]
            _ => {
                return Err(MigrationError::usage(
                    "migration_driver_disabled",
                    "enable the selected driver's apikit-cli migrate feature",
                ))
            }
        }
        let budget =
            OperationBudget::standalone(Duration::from_millis(args.timeout_ms)).map_err(|_| {
                MigrationError::usage("invalid_migration_deadline", "invalid migration deadline")
            })?;
        let directory = source(args, &target)?;
        let migrator = budget
            .run(Migrator::new(directory.as_path()))
            .await
            .map_err(|_| {
                MigrationError::runtime(
                    "migration_source_deadline",
                    "migration source deadline exceeded",
                )
            })?
            .map_err(|_| {
                MigrationError::usage(
                    "invalid_migration_source",
                    "could not resolve the native SQLx migration source",
                )
            })?;
        let plan = report(args, &migrator, None)?;
        if !args.status && !args.apply {
            return Ok(plan);
        }
        let database = resolve_secret(provider, &target.database, budget.operation_context())
            .await
            .map_err(|_| {
                MigrationError::runtime(
                    "migration_secret_unavailable",
                    "database credential could not be resolved within the operation budget",
                )
            })?;
        match target.driver {
            #[cfg(feature = "migrate-sqlite")]
            Driver::Sqlite => sqlite(args, database.expose(), &migrator, &budget).await,
            #[cfg(feature = "migrate-postgres")]
            Driver::Postgres => postgres(args, database.expose(), &migrator, &budget).await,
            #[cfg(feature = "migrate-mysql")]
            Driver::Mysql => mysql(args, database.expose(), &migrator, &budget).await,
            #[allow(unreachable_patterns)]
            _ => Err(MigrationError::usage(
                "migration_driver_disabled",
                "enable the selected driver's apikit-cli migrate feature",
            )),
        }
    }

    fn connection_error() -> MigrationError {
        MigrationError::runtime(
            "migration_connection_failed",
            "could not open the explicitly configured database within the operation budget",
        )
    }
    fn ledger_error() -> MigrationError {
        MigrationError::runtime("migration_ledger_unavailable", "could not read a bounded, clean migration ledger; no automatic repair or creation was attempted")
    }

    // The existing facade owns native migration locking/checksum/apply semantics.
    // Status only issues SELECTs and never calls ensure_migrations_table().
    macro_rules! migration_backend {
        ($name:ident, $pool:ty, $options:ty, $pool_options:ty, $configure:expr, $exists:expr, $apply:path) => {
            async fn $name(args: &MigrationArgs, database: &str, migrator: &Migrator, budget: &OperationBudget) -> Result<Value, MigrationError> {
                let options: $options = database.parse().map_err(|_| connection_error())?;
                let options = ($configure)(options, args.apply).disable_statement_logging();
                let pool: $pool = budget.run(<$pool_options>::new().max_connections(1).min_connections(0).acquire_timeout(Duration::from_secs(5)).connect_with(options)).await
                    .map_err(|_| connection_error())?.map_err(|_| connection_error())?;
                let result = async {
                    if args.apply {
                        $apply(&pool, migrator, sql::MigrationApproval::reviewed_target_and_migrations(), budget).await
                            .map_err(|_| MigrationError::runtime("migration_unconfirmed", "migration failed or was interrupted; inspect the native ledger before another attempt"))?;
                    }
                    let mut connection = budget.run(pool.acquire()).await.map_err(|_| ledger_error())?.map_err(|_| ledger_error())?;
                    let exists: i64 = budget.run(sqlx::query_scalar($exists).fetch_one(&mut *connection)).await.map_err(|_| ledger_error())?.map_err(|_| ledger_error())?;
                    if exists == 0 { return report(args, migrator, Some(&[])); }
                    let count: i64 = budget.run(sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations").fetch_one(&mut *connection)).await.map_err(|_| ledger_error())?.map_err(|_| ledger_error())?;
                    if !(0..=MAX_MIGRATIONS as i64).contains(&count) { return Err(ledger_error()); }
                    let dirty = budget.run(connection.dirty_version("_sqlx_migrations")).await.map_err(|_| ledger_error())?.map_err(|_| ledger_error())?;
                    if dirty.is_some() { return Err(ledger_error()); }
                    let applied = budget.run(connection.list_applied_migrations("_sqlx_migrations")).await.map_err(|_| ledger_error())?.map_err(|_| ledger_error())?;
                    report(args, migrator, Some(&applied))
                }.await;
                // Cleanup gets its own finite grace, including after operation expiry.
                if tokio::time::timeout(Duration::from_secs(5), pool.close()).await.is_err() {
                    return Err(MigrationError::runtime("migration_cleanup_failed", "database cleanup deadline exceeded; inspect the migration ledger"));
                }
                result
            }
        };
    }

    #[cfg(feature = "migrate-sqlite")]
    migration_backend!(
        sqlite,
        sqlx::SqlitePool,
        sqlx::sqlite::SqliteConnectOptions,
        sqlx::sqlite::SqlitePoolOptions,
        |options: sqlx::sqlite::SqliteConnectOptions, apply| options
            .create_if_missing(apply)
            .read_only(!apply),
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations'",
        sql::migrate_sqlite
    );
    #[cfg(feature = "migrate-postgres")]
    migration_backend!(postgres, sqlx::PgPool, sqlx::postgres::PgConnectOptions, sqlx::postgres::PgPoolOptions,
        |options: sqlx::postgres::PgConnectOptions, _| options.ssl_mode(sqlx::postgres::PgSslMode::VerifyFull),
        "SELECT CASE WHEN to_regclass('_sqlx_migrations') IS NULL THEN 0::bigint ELSE 1::bigint END", sql::migrate_postgres);
    #[cfg(feature = "migrate-mysql")]
    migration_backend!(mysql, sqlx::MySqlPool, sqlx::mysql::MySqlConnectOptions, sqlx::mysql::MySqlPoolOptions,
        |options: sqlx::mysql::MySqlConnectOptions, _| options.ssl_mode(sqlx::mysql::MySqlSslMode::VerifyIdentity),
        "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name = '_sqlx_migrations'", sql::migrate_mysql);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> MigrationArgs {
        MigrationArgs {
            config: "apikit.migrations.json".into(),
            target: "local".into(),
            status: false,
            apply: false,
            allow_write: false,
            confirm_target: None,
            timeout_ms: 1_000,
            json: true,
        }
    }
    fn target() -> MigrationTarget {
        MigrationTarget {
            driver: Driver::Sqlite,
            database: SecretRef::parse("env:DATABASE_URL").unwrap(),
            migrations: "migrations".into(),
            environment: Environment::Development,
            authorized: true,
            allow_write: true,
        }
    }
    #[test]
    fn production_and_missing_acknowledgements_never_authorize_apply() {
        let mut args = args();
        let mut target = target();
        assert!(authorize(&args, &target).is_ok());
        args.apply = true;
        assert_eq!(
            authorize(&args, &target).unwrap_err().reason,
            "migration_write_blocked"
        );
        args.allow_write = true;
        args.confirm_target = Some("different".into());
        assert!(authorize(&args, &target).is_err());
        args.confirm_target = Some("local".into());
        assert!(authorize(&args, &target).is_ok());
        target.environment = Environment::Production;
        assert!(authorize(&args, &target).is_err());
        args.apply = false;
        args.allow_write = false;
        args.confirm_target = None;
        args.status = true;
        assert!(authorize(&args, &target).is_ok());
        target.authorized = false;
        assert!(authorize(&args, &target).is_err());
    }

    #[test]
    fn plaintext_database_and_unknown_config_fields_are_rejected() {
        for target in [
            json!({"driver":"sqlite","database":"sqlite://production.db","migrations":"migrations","environment":"development","authorized":true}),
            json!({"driver":"sqlite","database":"env:DATABASE_URL","migrations":"migrations","environment":"development","authorized":true,"force":true}),
        ] {
            assert!(serde_json::from_value::<MigrationTarget>(target).is_err());
        }
    }

    #[cfg(feature = "migrate-sqlite")]
    mod sqlite {
        use super::*;
        use apikit::{
            integrations::sql::sqlx,
            secrets::{SecretError, SecretValue},
        };
        use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

        struct Provider {
            value: String,
            resolutions: AtomicUsize,
        }
        #[async_trait::async_trait]
        impl SecretProvider for Provider {
            async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
                self.resolutions.fetch_add(1, Ordering::Relaxed);
                SecretValue::new(self.value.clone())
            }
        }
        struct Project(PathBuf);
        impl Project {
            fn new() -> Self {
                static NEXT: AtomicU64 = AtomicU64::new(0);
                let path = std::env::temp_dir().join(format!(
                    "apikit-migration-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                std::fs::create_dir(&path).unwrap();
                std::fs::create_dir(path.join("migrations")).unwrap();
                std::fs::write(
                    path.join("migrations/1_create.sql"),
                    "CREATE TABLE records(id INTEGER PRIMARY KEY);\n",
                )
                .unwrap();
                std::fs::write(path.join("config.json"), serde_json::to_vec(&json!({
                    "migration_version":1,"targets":{"local":{"driver":"sqlite","database":"env:DATABASE_URL","migrations":"migrations","environment":"test","authorized":true,"allow_write":true}}
                })).unwrap()).unwrap();
                Self(path)
            }
            fn args(&self) -> MigrationArgs {
                MigrationArgs {
                    config: self.0.join("config.json"),
                    ..args()
                }
            }
            fn provider(&self) -> Provider {
                Provider {
                    value: format!(
                        "sqlite://{}",
                        self.0
                            .join("database.db")
                            .to_str()
                            .unwrap()
                            .replace('\\', "/")
                    ),
                    resolutions: AtomicUsize::new(0),
                }
            }
        }
        impl Drop for Project {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        #[tokio::test]
        async fn offline_plan_never_resolves_database_and_status_does_not_create_missing_file() {
            let project = Project::new();
            let provider = project.provider();
            let mut args = project.args();
            let plan = execute(&args, &provider).await.unwrap();
            assert_eq!(plan["connected"], false);
            assert_eq!(plan["executed"], false);
            assert_eq!(provider.resolutions.load(Ordering::Relaxed), 0);
            args.status = true;
            assert_eq!(
                execute(&args, &provider).await.unwrap_err().reason,
                "migration_connection_failed"
            );
            assert!(!project.0.join("database.db").exists());
        }

        #[tokio::test]
        async fn status_leaves_empty_database_without_ledger_and_apply_uses_native_checksums() {
            use sqlx::Connection;
            let project = Project::new();
            let provider = project.provider();
            let options = sqlx::sqlite::SqliteConnectOptions::new()
                .filename(project.0.join("database.db"))
                .create_if_missing(true);
            let connection = sqlx::SqliteConnection::connect_with(&options)
                .await
                .unwrap();
            connection.close().await.unwrap();
            let mut args = project.args();
            args.status = true;
            let status = execute(&args, &provider).await.unwrap();
            assert_eq!(status["migrations"][0]["state"], "pending");
            let mut connection = sqlx::SqliteConnection::connect_with(&options)
                .await
                .unwrap();
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = '_sqlx_migrations'",
            )
            .fetch_one(&mut connection)
            .await
            .unwrap();
            assert_eq!(count, 0);
            connection.close().await.unwrap();
            args.status = false;
            args.apply = true;
            args.allow_write = true;
            args.confirm_target = Some("local".into());
            for _ in 0..2 {
                let applied = execute(&args, &provider).await.unwrap();
                assert_eq!(applied["migrations"][0]["state"], "applied");
            }
            std::fs::write(
                project.0.join("migrations/1_create.sql"),
                "CREATE TABLE changed(id INTEGER PRIMARY KEY);\n",
            )
            .unwrap();
            args.apply = false;
            args.allow_write = false;
            args.confirm_target = None;
            args.status = true;
            assert_eq!(
                execute(&args, &provider).await.unwrap_err().reason,
                "migration_ledger_mismatch"
            );
        }

        #[tokio::test]
        async fn denied_apply_precedes_secret_resolution_and_invalid_source_stays_offline() {
            let project = Project::new();
            let provider = project.provider();
            let mut args = project.args();
            args.apply = true;
            assert_eq!(
                execute(&args, &provider).await.unwrap_err().reason,
                "migration_write_blocked"
            );
            assert_eq!(provider.resolutions.load(Ordering::Relaxed), 0);
            let config_bytes = std::fs::read(&args.config).unwrap();
            let mut config: Value = serde_json::from_slice(&config_bytes).unwrap();
            config["targets"]["local"]["migrations"] = json!("../outside");
            std::fs::write(&args.config, serde_json::to_vec(&config).unwrap()).unwrap();
            args.apply = false;
            assert_eq!(
                execute(&args, &provider).await.unwrap_err().reason,
                "migration_source_invalid"
            );
            assert_eq!(provider.resolutions.load(Ordering::Relaxed), 0);
            assert!(!project.0.join("database.db").exists());
        }
    }
}
