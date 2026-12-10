use crate::error::Problem;
use moka::future::Cache;
use orders_domain::DomainError;
use sqlx::{
    postgres::{PgConnectOptions, PgPoolOptions, PgSslMode},
    PgConnection, PgPool,
};
use std::{
    future::Future,
    pin::Pin,
    str::FromStr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::Semaphore;

pub const ROUTES: &[&str] = &[
    "/health/live",
    "/health/ready",
    "/v1/products",
    "/v1/products/{id}",
    "/v1/catalog/{id}",
    "/v1/orders",
    "/v1/orders/{id}",
    "/v1/inventory/{id}/adjust",
    "/v1/audit",
    "/v1/metrics",
    "unmatched",
];

pub struct Metrics {
    pub requests: Vec<AtomicU64>,
    pub failures: Vec<AtomicU64>,
    pub duration_us: Vec<AtomicU64>,
    pub active: AtomicU64,
}
impl Metrics {
    fn new() -> Self {
        let counters = || ROUTES.iter().map(|_| AtomicU64::new(0)).collect();
        Self {
            requests: counters(),
            failures: counters(),
            duration_us: counters(),
            active: AtomicU64::new(0),
        }
    }
    pub fn render(&self) -> String {
        let mut output = format!(
            "# TYPE orders_active_requests gauge\norders_active_requests {}\n",
            self.active.load(Ordering::Relaxed)
        );
        for (index, route) in ROUTES.iter().enumerate() {
            output.push_str(&format!(
                "orders_requests_total{{route=\"{route}\"}} {}\norders_failures_total{{route=\"{route}\"}} {}\norders_duration_microseconds_total{{route=\"{route}\"}} {}\n",
                self.requests[index].load(Ordering::Relaxed), self.failures[index].load(Ordering::Relaxed), self.duration_us[index].load(Ordering::Relaxed),
            ));
        }
        output
    }
}

pub struct State {
    pub pool: PgPool,
    pub schema: String,
    pub namespace: String,
    pub redis: redis::Client,
    pub redis_slots: Semaphore,
    pub requests: Arc<Semaphore>,
    pub catalog: Cache<String, Vec<u8>>,
    pub metrics: Metrics,
    pub rate_limit: u64,
    pub rate_window: u64,
}

impl State {
    pub async fn from_env() -> Result<Arc<Self>, Problem> {
        let database_url = required("ORDER_DATABASE_URL")?;
        let schema = std::env::var("ORDER_SCHEMA").unwrap_or_else(|_| "orders_reference".into());
        let namespace =
            std::env::var("ORDER_CACHE_NAMESPACE").unwrap_or_else(|_| "orders-reference-v1".into());
        if !identifier(&schema)
            || namespace.is_empty()
            || namespace.len() > 64
            || !namespace
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(Problem::invalid());
        }
        let redis_url = required("ORDER_REDIS_URL")?;
        let pg_url = url::Url::parse(&database_url).map_err(|_| Problem::invalid())?;
        let cache_url = url::Url::parse(&redis_url).map_err(|_| Problem::invalid())?;
        let local_test = match std::env::var("ORDER_ALLOW_TEST_DATABASE").as_deref() {
            Ok("1") => true,
            Ok("0") | Err(_) => false,
            _ => return Err(Problem::invalid()),
        };
        let plaintext_test = local_test && loopback_url(&pg_url) && loopback_url(&cache_url);
        if local_test && !plaintext_test {
            return Err(Problem::invalid());
        }
        if cache_url.fragment().is_some() {
            return Err(Problem::invalid());
        }
        if cache_url.scheme() != "rediss" && !(plaintext_test && cache_url.scheme() == "redis") {
            return Err(Problem::invalid());
        }
        let mut options =
            PgConnectOptions::from_str(&database_url).map_err(|_| Problem::invalid())?;
        if !plaintext_test {
            options = options.ssl_mode(PgSslMode::VerifyFull);
        }
        let redis = redis::Client::open(redis_url).map_err(Problem::from)?;
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .min_connections(0)
            .acquire_timeout(Duration::from_secs(2))
            .connect_with(options)
            .await?;
        let state = Arc::new(Self {
            pool,
            schema,
            namespace,
            redis,
            redis_slots: Semaphore::new(16),
            requests: Arc::new(Semaphore::new(64)),
            catalog: Cache::builder()
                .max_capacity(1024 * 1024)
                .weigher(|key: &String, value: &Vec<u8>| (key.len() + value.len()) as u32)
                .time_to_live(Duration::from_secs(2))
                .build(),
            metrics: Metrics::new(),
            rate_limit: bounded_env("ORDER_RATE_LIMIT", 120, 1, 10000)?,
            rate_window: bounded_env("ORDER_RATE_WINDOW_SECONDS", 60, 1, 3600)?,
        });
        // Startup observes both dependencies; migrations remain an explicit external command.
        state.ready().await?;
        Ok(state)
    }
    pub async fn ready(&self) -> Result<(), Problem> {
        tokio::time::timeout(Duration::from_secs(2), async {
            sqlx::query("SELECT 1").execute(&self.pool).await?;
            let table: Option<String> = sqlx::query_scalar("SELECT to_regclass($1)::text")
                .bind(format!("{}.products", self.schema))
                .fetch_one(&self.pool)
                .await?;
            if table.is_none() {
                return Err(Problem::unavailable());
            }
            let _slot = self
                .redis_slots
                .try_acquire()
                .map_err(|_| Problem::unavailable())?;
            let mut connection = self.redis.get_multiplexed_async_connection().await?;
            let _: String = redis::cmd("PING").query_async(&mut connection).await?;
            Ok(())
        })
        .await
        .map_err(|_| Problem::unavailable())?
    }
    pub async fn transaction<T, F>(&self, operation: F) -> Result<T, Problem>
    where
        T: Send,
        F: for<'c> FnOnce(
            &'c mut PgConnection,
        )
            -> Pin<Box<dyn Future<Output = Result<T, DomainError>> + Send + 'c>>,
    {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("SELECT set_config('search_path', $1, true)")
            .bind(format!("\"{}\",pg_catalog", self.schema))
            .execute(&mut *transaction)
            .await?;
        sqlx::query("SELECT set_config('statement_timeout', '4500ms', true), set_config('lock_timeout', '2000ms', true)").execute(&mut *transaction).await?;
        match operation(&mut transaction).await {
            Ok(value) => {
                transaction
                    .commit()
                    .await
                    .map_err(|_| Problem::uncertain())?;
                Ok(value)
            }
            Err(error) => {
                transaction
                    .rollback()
                    .await
                    .map_err(|_| Problem::uncertain())?;
                Err(error.into())
            }
        }
    }
}
fn required(name: &str) -> Result<String, Problem> {
    std::env::var(name).map_err(|_| Problem::unavailable())
}
fn bounded_env(name: &str, fallback: u64, min: u64, max: u64) -> Result<u64, Problem> {
    let value = std::env::var(name).map_or(Ok(fallback), |value| {
        value.parse::<u64>().map_err(|_| Problem::invalid())
    })?;
    if (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(Problem::invalid())
    }
}
fn identifier(value: &str) -> bool {
    (1..=48).contains(&value.len())
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn loopback_url(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        // Non-special postgres/redis schemes represent IPv4 literals as Domain.
        // Parse a literal only; an arbitrary DNS name must not gain this exception.
        Some(url::Host::Domain(host)) => {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::loopback_url;

    #[test]
    fn database_and_cache_urls_require_literal_loopback_or_localhost() {
        for (raw, expected) in [
            ("postgres://127.0.0.1/orders", true),
            ("redis://127.0.0.1/0", true),
            ("postgres://[::1]/orders", true),
            ("redis://[::1]/0", true),
            ("postgres://LOCALHOST/orders", true),
            ("redis://203.0.113.8/0", false),
            ("postgres://example.invalid/orders", false),
            ("redis://localhost.example.invalid/0", false),
        ] {
            assert_eq!(loopback_url(&url::Url::parse(raw).unwrap()), expected);
        }
    }
}
