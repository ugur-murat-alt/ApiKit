//! Redis/Valkey atomic coordination over the existing RedisCache socket owner.
//!
//! Use a fixed application-owned namespace, a dedicated ACL boundary and a
//! noeviction deployment. Persistence/failover settings are an application
//! decision: lost state can allow repeats and this adapter cannot promise that a
//! Redis acknowledgement is durable with the application's committed side effect.
use super::{
    cache::{CacheError, CacheStore, CacheValue, ScopedKey},
    coordination::{
        ttl_millis, CompareExchange, CoordinationConfig, CoordinationStore, EntryExpiry,
    },
    redis::RedisCache,
};
use crate::core::{Registry, Resource, ResourceError, ResourceKey, ResourceSpec};
use async_trait::async_trait;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::Semaphore;

// Native per-key TTL is authoritative. A sorted-set admission index bounds live
// keys; expired index members are removed atomically using Redis server time.
// A failed CAS changes neither the value nor its expiration. No script retry or
// background connection exists. RedisCache owns command deadline/cancellation.
const COORDINATE: &str = r#"
local operation = ARGV[3]
local configured = redis.call('GET', KEYS[3])
if configured and configured ~= ARGV[1] then return {-3, false} end
if not configured then
    if operation ~= 'initialize' or redis.call('EXISTS', KEYS[1]) ~= 0 then
        return {-4, false}
    end
    redis.call('SET', KEYS[3], ARGV[1])
end
if operation == 'initialize' then return {1, false} end
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
-- Native expiry is strict: a value is still live at its deadline millisecond.
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', '(' .. now)
local current = redis.call('GET', KEYS[2])
local indexed = redis.call('ZSCORE', KEYS[1], KEYS[2])
if (current and not indexed) or (not current and indexed) then
    return {-4, false}
end
if operation == 'get' then
    if current then return {1, current} else return {0, false} end
end
if operation == 'cas' then
    if ARGV[4] == '0' then
        if current then return {0, current} end
    elseif not current or current ~= ARGV[5] then
        return {0, current or false}
    end
end
if operation == 'delete' or ARGV[6] == '0' then
    redis.call('DEL', KEYS[2])
    redis.call('ZREM', KEYS[1], KEYS[2])
    return {1, false}
end
if not current and ARGV[8] == 'keep' then return {-3, false} end
if not current and redis.call('ZCARD', KEYS[1]) >= tonumber(ARGV[2]) then
    return {-2, false}
end
if ARGV[8] == 'keep' then
    redis.call('SET', KEYS[2], ARGV[7], 'KEEPTTL')
elseif ARGV[8] == 'persistent' then
    redis.call('SET', KEYS[2], ARGV[7])
    redis.call('ZADD', KEYS[1], '+inf', KEYS[2])
else
    redis.call('SET', KEYS[2], ARGV[7], 'PX', ARGV[9])
    redis.call('ZADD', KEYS[1], now + tonumber(ARGV[9]), KEYS[2])
end
return {1, false}
"#;

/// Use `into_spec` to bind the native Redis dependency, or register after
/// RedisCacheResource with an explicit `.depends_on(redis_resource)`.
/// Shutdown closes this wrapper but intentionally retains claims and quotas.
pub struct RedisCoordinationResource {
    redis_resource: String,
    namespace: String,
    config: CoordinationConfig,
    noeviction_acknowledged: bool,
}

impl RedisCoordinationResource {
    pub fn new(
        redis_resource: impl Into<String>,
        namespace: impl Into<String>,
        config: CoordinationConfig,
    ) -> Self {
        Self {
            redis_resource: redis_resource.into(),
            namespace: namespace.into(),
            config,
            noeviction_acknowledged: false,
        }
    }

    /// Deployment attestation, not automatic Redis reconfiguration. Configure
    /// maxmemory-policy=noeviction, reserve the namespace, and choose persistence
    /// and failover behavior for the application's loss/reconciliation policy.
    pub fn acknowledge_noeviction(mut self) -> Self {
        self.noeviction_acknowledged = true;
        self
    }

    /// Build the ordinary graph resource with the native Redis dependency
    /// declared once. The dependency's handle type is checked before startup.
    /// This does not acknowledge deployment policy, resolve credentials, open
    /// sockets, or own a second lifecycle. Customization remains on ResourceSpec.
    pub fn into_spec(self, key: &ResourceKey<RedisCoordinationStore>) -> ResourceSpec {
        let redis = ResourceKey::<RedisCache>::named(self.redis_resource.clone());
        key.spec(self).depends_on_key(&redis)
    }
}

pub struct RedisCoordinationStore {
    backend: Arc<RedisCache>,
    prefix: String,
    signature: String,
    config: CoordinationConfig,
    admission: Semaphore,
    closed: AtomicBool,
}

impl RedisCoordinationStore {
    fn new(
        backend: Arc<RedisCache>,
        namespace: &str,
        config: CoordinationConfig,
    ) -> Result<Self, CacheError> {
        config.validate()?;
        if namespace.is_empty()
            || namespace.len() > 64
            || !namespace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(CacheError::InvalidConfig);
        }
        // Pin shared bounds. Replicas with inconsistent key/size/TTL settings
        // cannot silently widen the namespace's capacity or interpretation.
        let signature = format!(
            "v1:{}:{}:{}:{}",
            config.max_keys,
            config.max_key_bytes,
            config.max_value_bytes,
            ttl_millis(config.default_ttl),
        );
        Ok(Self {
            backend,
            prefix: format!("apikit:coord:v1:{{{namespace}}}"),
            signature,
            admission: Semaphore::new(config.max_inflight),
            config,
            closed: AtomicBool::new(false),
        })
    }

    async fn execute(
        &self,
        operation: &str,
        key: &ScopedKey,
        expected: Option<CacheValue>,
        replacement: Option<CacheValue>,
        expiry: EntryExpiry,
    ) -> Result<(i64, Option<CacheValue>), CacheError> {
        self.config.check(key, replacement.as_ref(), expiry)?;
        if expected
            .as_ref()
            .is_some_and(|v| v.len() > self.config.max_value_bytes)
        {
            return Err(CacheError::Oversized);
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(CacheError::Closed);
        }
        let _permit = self
            .admission
            .try_acquire()
            .map_err(|_| CacheError::Capacity)?;
        let (expiration, ttl_ms) = match expiry {
            EntryExpiry::Persistent => ("persistent", 0),
            EntryExpiry::Keep => ("keep", 0),
            EntryExpiry::After(ttl) => ("after", ttl_millis(ttl)),
        };
        let mut cmd = redis::cmd("EVAL");
        cmd.arg(COORDINATE)
            .arg(3)
            .arg(format!("{}:index", self.prefix))
            .arg(format!("{}:value:{}", self.prefix, key.as_str()))
            .arg(format!("{}:config", self.prefix))
            .arg(&self.signature)
            .arg(self.config.max_keys)
            .arg(operation)
            .arg(if expected.is_some() { "1" } else { "0" })
            .arg(expected.as_deref().unwrap_or_default())
            .arg(if replacement.is_some() { "1" } else { "0" })
            .arg(replacement.as_deref().unwrap_or_default())
            .arg(expiration)
            .arg(ttl_ms);
        let (status, value): (i64, Option<Vec<u8>>) = self.backend.command(cmd).await?;
        if value
            .as_ref()
            .is_some_and(|v| v.len() > self.config.max_value_bytes)
        {
            return Err(CacheError::Oversized);
        }
        match status {
            -2 => Err(CacheError::Capacity),
            -3 => Err(CacheError::InvalidConfig),
            -4 => Err(CacheError::Unavailable),
            0 | 1 => Ok((status, value.map(Arc::from))),
            _ => Err(CacheError::Unavailable),
        }
    }
}

#[async_trait]
impl CacheStore for RedisCoordinationStore {
    fn ttl(&self) -> Duration {
        self.config.default_ttl
    }

    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        self.execute("get", key, None, None, EntryExpiry::Keep)
            .await
            .map(|(_, value)| value)
    }

    async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
        self.execute(
            "put",
            key,
            None,
            Some(value),
            EntryExpiry::After(self.ttl()),
        )
        .await
        .map(|_| ())
    }

    async fn invalidate(&self, key: &ScopedKey) -> Result<(), CacheError> {
        self.execute("delete", key, None, None, EntryExpiry::Keep)
            .await
            .map(|_| ())
    }
}

#[async_trait]
impl CoordinationStore for RedisCoordinationStore {
    async fn compare_exchange(
        &self,
        key: &ScopedKey,
        expected: Option<CacheValue>,
        replacement: Option<CacheValue>,
        expiry: EntryExpiry,
    ) -> Result<CompareExchange, CacheError> {
        match self
            .execute("cas", key, expected, replacement, expiry)
            .await?
        {
            (1, _) => Ok(CompareExchange::Applied),
            (_, current) => Ok(CompareExchange::Conflict(current)),
        }
    }
}

#[async_trait]
impl Resource for RedisCoordinationResource {
    type Handle = RedisCoordinationStore;

    async fn start(&self, dependencies: &Registry) -> Result<Self::Handle, ResourceError> {
        if !self.noeviction_acknowledged {
            return Err(ResourceError);
        }
        let backend = dependencies
            .get::<RedisCache>(&self.redis_resource)
            .ok_or(ResourceError)?;
        let handle = RedisCoordinationStore::new(backend, &self.namespace, self.config.clone())
            .map_err(|_| ResourceError)?;
        // Only startup may initialize a fresh namespace. Normal operations fail
        // closed if the marker disappears after a Redis reset/recovery, instead
        // of treating lost pending claims as permission to execute again.
        let probe = ScopedKey::public("coordination", "startup").map_err(|_| ResourceError)?;
        handle
            .execute("initialize", &probe, None, None, EntryExpiry::Keep)
            .await
            .map_err(|_| ResourceError)?;
        Ok(handle)
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        handle.closed.store(true, Ordering::Release);
        handle.admission.close();
        // Resource graph closes the underlying RedisCache only after this stop.
        // No records are removed and no ambiguous command is replayed.
        Ok(())
    }

    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        if handle.closed.load(Ordering::Acquire) {
            return Err(ResourceError);
        }
        let mut cmd = redis::cmd("GET");
        cmd.arg(format!("{}:config", handle.prefix));
        let value: Option<String> = handle
            .backend
            .command(cmd)
            .await
            .map_err(|_| ResourceError)?;
        if value.as_deref() == Some(handle.signature.as_str()) {
            Ok(Some(()))
        } else {
            Err(ResourceError)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::{ResourceGraph, ResourceSpec},
        integrations::redis::{RedisCacheConfig, RedisCacheResource},
    };

    fn value(bytes: &'static [u8]) -> CacheValue {
        Arc::from(bytes)
    }

    #[tokio::test]
    #[ignore = "requires explicitly provisioned isolated Redis or Valkey service"]
    async fn redis_service_coordination_atomic_claim_capacity_and_expiry() {
        let namespace = uuid::Uuid::new_v4().simple().to_string();
        let config = CoordinationConfig {
            max_keys: 2,
            ..Default::default()
        };
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new(
            "redis",
            RedisCacheResource::from_env("APIKIT_TEST_REDIS_URL", RedisCacheConfig::default())
                .allow_unencrypted_test_connection(),
        ));
        for name in ["a", "b"] {
            graph.add(
                RedisCoordinationResource::new("redis", &namespace, config.clone())
                    .acknowledge_noeviction()
                    .into_spec(&ResourceKey::new(name)),
            );
        }
        let running = graph.start().await.unwrap();
        let registry = running.registry();
        let a = registry.get::<RedisCoordinationStore>("a").unwrap();
        let b = registry.get::<RedisCoordinationStore>("b").unwrap();

        // Check the admission cutoff without racing a one-millisecond deadline.
        // This test deliberately keeps its native value persistent: it tests
        // the index boundary, not native TTL passage. TIME is frozen inside the
        // same EVAL; no production clock override or retry is introduced.
        let boundary_key = ScopedKey::public("coordination", "expiry-boundary").unwrap();
        let at_boundary = format!(
            r#"
local clock = redis.call('TIME')
local cutoff = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
redis.call('SET', KEYS[2], ARGV[5])
redis.call('ZADD', KEYS[1], cutoff, KEYS[2])
local function coordinate()
{COORDINATE}
end
local result = coordinate()
redis.call('DEL', KEYS[2])
redis.call('ZREM', KEYS[1], KEYS[2])
return result
"#
        );
        let mut boundary = redis::cmd("EVAL");
        boundary
            .arg(at_boundary)
            .arg(3)
            .arg(format!("{}:index", a.prefix))
            .arg(format!("{}:value:{}", a.prefix, boundary_key.as_str()))
            .arg(format!("{}:config", a.prefix))
            .arg(&a.signature)
            .arg(a.config.max_keys)
            .arg("get")
            .arg("0")
            .arg("still-live")
            .arg("0")
            .arg("")
            .arg("keep")
            .arg(0);
        let result: (i64, Option<Vec<u8>>) = a.backend.command(boundary).await.unwrap();
        assert_eq!(result, (1, Some(b"still-live".to_vec())));
        assert!(a.get(&boundary_key).await.unwrap().is_none());

        let key = ScopedKey::principal("idem", "tenant-a", "user", "same").unwrap();
        let foreign = ScopedKey::principal("idem", "tenant-b", "user", "same").unwrap();
        let extra = ScopedKey::principal("idem", "tenant-c", "user", "same").unwrap();
        let (first, duplicate) = tokio::join!(
            a.compare_exchange(&key, None, Some(value(b"pending")), EntryExpiry::Persistent),
            b.compare_exchange(&key, None, Some(value(b"pending")), EntryExpiry::Persistent),
        );
        let outcomes = [first.unwrap(), duplicate.unwrap()];
        assert_eq!(
            outcomes
                .iter()
                .filter(|r| matches!(r, CompareExchange::Applied))
                .count(),
            1
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|r| matches!(r, CompareExchange::Conflict(Some(_))))
                .count(),
            1
        );
        b.compare_exchange(
            &foreign,
            None,
            Some(value(b"foreign")),
            EntryExpiry::Persistent,
        )
        .await
        .unwrap();
        assert!(matches!(
            a.compare_exchange(&extra, None, Some(value(b"extra")), EntryExpiry::Persistent)
                .await,
            Err(CacheError::Capacity)
        ));
        assert_eq!(a.get(&key).await.unwrap().unwrap().as_ref(), b"pending");
        assert!(matches!(
            b.compare_exchange(&key, Some(value(b"wrong")), None, EntryExpiry::Persistent)
                .await
                .unwrap(),
            CompareExchange::Conflict(Some(_))
        ));
        a.compare_exchange(
            &key,
            Some(value(b"pending")),
            Some(value(b"complete")),
            EntryExpiry::After(Duration::from_millis(70)),
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(35)).await;
        b.compare_exchange(
            &key,
            Some(value(b"complete")),
            Some(value(b"complete-2")),
            EntryExpiry::Keep,
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(a.get(&key).await.unwrap().is_none());
        assert_eq!(a.get(&foreign).await.unwrap().unwrap().as_ref(), b"foreign");
        a.compare_exchange(
            &extra,
            None,
            Some(value(b"admitted")),
            EntryExpiry::Persistent,
        )
        .await
        .unwrap();

        let backend = registry.get::<RedisCache>("redis").unwrap();
        let mismatched = RedisCoordinationStore::new(
            backend.clone(),
            &namespace,
            CoordinationConfig {
                max_keys: 3,
                ..config.clone()
            },
        )
        .unwrap();
        assert!(matches!(
            mismatched.get(&key).await,
            Err(CacheError::InvalidConfig)
        ));
        assert!(
            RedisCoordinationResource::new("redis", &namespace, config.clone())
                .start(&registry)
                .await
                .is_err()
        );
        // Delete only this disposable test's own marker, never flush the server.
        let marker = format!("{}:config", a.prefix);
        let mut remove_marker = redis::cmd("DEL");
        remove_marker.arg(&marker);
        assert_eq!(backend.command::<u64>(remove_marker).await.unwrap(), 1);
        assert!(matches!(
            a.get(&foreign).await,
            Err(CacheError::Unavailable)
        ));
        assert!(matches!(
            b.compare_exchange(
                &key,
                None,
                Some(value(b"must-not-run")),
                EntryExpiry::Persistent
            )
            .await,
            Err(CacheError::Unavailable)
        ));
        // Existing live admission state also forbids silently bootstrapping a
        // mismatched/lost marker through a new wrapper's startup.
        assert!(RedisCoordinationResource::new("redis", &namespace, config)
            .acknowledge_noeviction()
            .start(&registry)
            .await
            .is_err());
        let mut restore_marker = redis::cmd("SET");
        restore_marker.arg(&marker).arg(&a.signature);
        backend.command::<()>(restore_marker).await.unwrap();
        assert_eq!(a.get(&foreign).await.unwrap().unwrap().as_ref(), b"foreign");

        // A missing persistent value with a surviving live admission member is
        // partial state loss, never an expired/missing claim to reacquire. Delete
        // only this test's UUID-prefixed value and restore its exact bytes below.
        let persistent_value = format!("{}:value:{}", a.prefix, foreign.as_str());
        let mut remove_value = redis::cmd("DEL");
        remove_value.arg(&persistent_value);
        assert_eq!(backend.command::<u64>(remove_value).await.unwrap(), 1);
        assert!(matches!(
            a.get(&foreign).await,
            Err(CacheError::Unavailable)
        ));
        assert!(matches!(
            b.compare_exchange(
                &foreign,
                None,
                Some(value(b"must-not-reclaim")),
                EntryExpiry::Persistent
            )
            .await,
            Err(CacheError::Unavailable)
        ));
        let mut read_value = redis::cmd("GET");
        read_value.arg(&persistent_value);
        assert!(backend
            .command::<Option<Vec<u8>>>(read_value)
            .await
            .unwrap()
            .is_none());
        let mut restore_value = redis::cmd("SET");
        restore_value
            .arg(&persistent_value)
            .arg(b"foreign".as_slice());
        backend.command::<()>(restore_value).await.unwrap();
        assert_eq!(a.get(&foreign).await.unwrap().unwrap().as_ref(), b"foreign");
        a.invalidate(&foreign).await.unwrap();
        a.invalidate(&extra).await.unwrap();
        assert!(running.shutdown().await.is_empty());
        assert!(matches!(a.get(&key).await, Err(CacheError::Closed)));
    }

    #[cfg(feature = "rate-limit")]
    #[tokio::test]
    #[ignore = "requires explicitly provisioned isolated Redis or Valkey service"]
    async fn redis_service_rate_quota_is_shared_across_independent_handles() {
        use crate::{
            integrations::OperationBudget,
            rate_limit::{RateDecision, RateLimiter, RatePolicy},
        };
        let namespace = uuid::Uuid::new_v4().simple().to_string();
        let mut graph = ResourceGraph::default();
        // Separate native connection owners model independent replica handles.
        for name in ["redis-a", "redis-b"] {
            graph.add(ResourceSpec::new(
                name,
                RedisCacheResource::from_env("APIKIT_TEST_REDIS_URL", RedisCacheConfig::default())
                    .allow_unencrypted_test_connection(),
            ));
        }
        for (name, dependency) in [("a", "redis-a"), ("b", "redis-b")] {
            graph.add(
                ResourceSpec::new(
                    name,
                    RedisCoordinationResource::new(
                        dependency,
                        &namespace,
                        CoordinationConfig::default(),
                    )
                    .acknowledge_noeviction(),
                )
                .depends_on(dependency),
            );
        }
        let running = graph.start().await.unwrap();
        let registry = running.registry();
        let a = RateLimiter::new(
            registry.get::<RedisCoordinationStore>("a").unwrap(),
            RatePolicy::new(1, Duration::from_secs(30)).unwrap(),
            8,
        )
        .unwrap();
        let b = RateLimiter::new(
            registry.get::<RedisCoordinationStore>("b").unwrap(),
            a.policy(),
            8,
        )
        .unwrap();
        let key = ScopedKey::public("quota", "global").unwrap();
        let budget = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
        let (first, second) = tokio::join!(a.check(&key, &budget), b.check(&key, &budget));
        let outcomes = [first.unwrap(), second.unwrap()];
        assert_eq!(
            outcomes
                .iter()
                .filter(|r| matches!(r, RateDecision::Allowed { .. }))
                .count(),
            1
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|r| matches!(r, RateDecision::Limited { .. }))
                .count(),
            1
        );
        registry
            .get::<RedisCoordinationStore>("a")
            .unwrap()
            .invalidate(&key)
            .await
            .unwrap();
        assert!(running.shutdown().await.is_empty());
    }

    #[cfg(feature = "idempotency")]
    struct LostCompletionAcknowledgement(Arc<RedisCoordinationStore>);

    #[cfg(feature = "idempotency")]
    #[async_trait]
    impl CacheStore for LostCompletionAcknowledgement {
        fn ttl(&self) -> Duration {
            self.0.ttl()
        }
        async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
            self.0.get(key).await
        }
        async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
            self.0.put(key, value).await
        }
        async fn invalidate(&self, key: &ScopedKey) -> Result<(), CacheError> {
            self.0.invalidate(key).await
        }
    }

    #[cfg(feature = "idempotency")]
    #[async_trait]
    impl CoordinationStore for LostCompletionAcknowledgement {
        async fn compare_exchange(
            &self,
            key: &ScopedKey,
            expected: Option<CacheValue>,
            replacement: Option<CacheValue>,
            expiry: EntryExpiry,
        ) -> Result<CompareExchange, CacheError> {
            let completion = expected.is_some();
            let result = self
                .0
                .compare_exchange(key, expected, replacement, expiry)
                .await?;
            if completion && matches!(result, CompareExchange::Applied) {
                // Model a reply lost after this isolated backend accepted CAS.
                return Err(CacheError::Unavailable);
            }
            Ok(result)
        }
    }

    #[cfg(feature = "idempotency")]
    #[tokio::test]
    #[ignore = "requires explicitly provisioned isolated Redis or Valkey service"]
    async fn redis_service_idempotency_replay_uncertainty_and_tenant_isolation() {
        use crate::{
            axum::http::{HeaderMap, Method, StatusCode, Uri},
            idempotency::{ClaimOutcome, Idempotency, IdempotencyError, IdempotencyPolicy},
            integrations::OperationBudget,
            RequestCancellation,
        };
        use std::{sync::atomic::AtomicUsize, time::Instant};
        let namespace = uuid::Uuid::new_v4().simple().to_string();
        let mut graph = ResourceGraph::default();
        for name in ["redis-a", "redis-b"] {
            graph.add(ResourceSpec::new(
                name,
                RedisCacheResource::from_env("APIKIT_TEST_REDIS_URL", RedisCacheConfig::default())
                    .allow_unencrypted_test_connection(),
            ));
        }
        for (name, dependency) in [("a", "redis-a"), ("b", "redis-b")] {
            graph.add(
                ResourceSpec::new(
                    name,
                    RedisCoordinationResource::new(
                        dependency,
                        &namespace,
                        CoordinationConfig {
                            default_ttl: Duration::from_millis(30),
                            ..Default::default()
                        },
                    )
                    .acknowledge_noeviction(),
                )
                .depends_on(dependency),
            );
        }
        let running = graph.start().await.unwrap();
        let registry = running.registry();
        let first_store = registry.get::<RedisCoordinationStore>("a").unwrap();
        let second_store = registry.get::<RedisCoordinationStore>("b").unwrap();
        let policy = IdempotencyPolicy {
            processing_timeout: Duration::from_millis(100),
            replay_ttl: Duration::from_secs(30),
            ..Default::default()
        };
        let first = Idempotency::new(first_store.clone(), policy.clone()).unwrap();
        let second = Idempotency::new(second_store.clone(), policy.clone()).unwrap();
        let budget = OperationBudget::standalone(Duration::from_secs(10)).unwrap();
        let fingerprint = first
            .fingerprint(
                &Method::POST,
                &Uri::from_static("/orders"),
                &HeaderMap::new(),
                b"request",
            )
            .unwrap();
        let key = ScopedKey::principal("orders", "tenant-a", "user", "client-key").unwrap();
        let foreign = ScopedKey::principal("orders", "tenant-b", "user", "client-key").unwrap();
        let (one, two) = tokio::join!(
            first.begin(&key, fingerprint.clone(), &budget),
            second.begin(&key, fingerprint.clone(), &budget),
        );
        let mut owner = None;
        let mut blocked = 0;
        for outcome in [one.unwrap(), two.unwrap()] {
            match outcome {
                ClaimOutcome::Claimed(claim) => assert!(owner.replace(claim).is_none()),
                ClaimOutcome::InProgress | ClaimOutcome::OutcomeUnknown => blocked += 1,
                _ => panic!("unexpected replay before completion"),
            }
        }
        assert_eq!(blocked, 1);
        let effects = AtomicUsize::new(0);
        effects.fetch_add(1, Ordering::SeqCst);
        let response = first
            .capture_response(StatusCode::CREATED, &HeaderMap::new(), b"created")
            .unwrap();
        first
            .complete(owner.unwrap(), response.clone(), &budget)
            .await
            .unwrap();
        match second
            .begin(&key, fingerprint.clone(), &budget)
            .await
            .unwrap()
        {
            ClaimOutcome::Replay(replay) => assert_eq!(replay.body(), b"created"),
            other => panic!("expected durable replay, got {other:?}"),
        }
        assert_eq!(effects.load(Ordering::SeqCst), 1);
        assert!(matches!(
            second
                .begin(&foreign, fingerprint.clone(), &budget)
                .await
                .unwrap(),
            ClaimOutcome::Claimed(_)
        ));

        let uncertain_key =
            ScopedKey::principal("orders", "tenant-a", "user", "uncertain").unwrap();
        let claim = match first
            .begin(&uncertain_key, fingerprint.clone(), &budget)
            .await
            .unwrap()
        {
            ClaimOutcome::Claimed(claim) => claim,
            other => panic!("expected new pending operation, got {other:?}"),
        };
        effects.fetch_add(1, Ordering::SeqCst);
        let cancelled = RequestCancellation::new();
        cancelled.cancel();
        let completion_budget =
            OperationBudget::new(Instant::now() + Duration::from_secs(5), cancelled);
        assert!(matches!(
            first
                .complete(claim, response.clone(), &completion_budget)
                .await,
            Err(IdempotencyError::Budget(_))
        ));
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(matches!(
            second
                .begin(&uncertain_key, fingerprint.clone(), &budget)
                .await
                .unwrap(),
            ClaimOutcome::OutcomeUnknown
        ));
        assert!(second_store.get(&uncertain_key).await.unwrap().is_some());
        assert!(matches!(
            first
                .begin(&foreign, fingerprint.clone(), &budget)
                .await
                .unwrap(),
            ClaimOutcome::OutcomeUnknown
        ));
        assert_eq!(effects.load(Ordering::SeqCst), 2);

        let lost_ack = Idempotency::new(
            Arc::new(LostCompletionAcknowledgement(first_store.clone())),
            policy,
        )
        .unwrap();
        let ack_key = ScopedKey::principal("orders", "tenant-a", "user", "lost-ack").unwrap();
        let claim = match lost_ack
            .begin(&ack_key, fingerprint.clone(), &budget)
            .await
            .unwrap()
        {
            ClaimOutcome::Claimed(claim) => claim,
            other => panic!("expected new operation, got {other:?}"),
        };
        effects.fetch_add(1, Ordering::SeqCst);
        assert!(matches!(
            lost_ack.complete(claim, response, &budget).await,
            Err(IdempotencyError::Cache(CacheError::Unavailable))
        ));
        assert!(matches!(
            second.begin(&ack_key, fingerprint, &budget).await.unwrap(),
            ClaimOutcome::Replay(_)
        ));
        assert_eq!(effects.load(Ordering::SeqCst), 3);
        for key in [&key, &foreign, &uncertain_key, &ack_key] {
            first_store.invalidate(key).await.unwrap();
        }
        assert!(running.shutdown().await.is_empty());
    }
}
