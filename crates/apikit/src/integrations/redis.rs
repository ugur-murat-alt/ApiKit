//! Redis and Valkey (standalone RESP-compatible servers), using redis-rs.
use super::cache::{CacheError, CacheStore, CacheValue, ScopedKey};
use crate::core::{RecoveryOutcome, Registry, Resource, ResourceError};
use async_trait::async_trait;
use redis::{aio::MultiplexedConnection, AsyncConnectionConfig, Cmd, FromRedisValue};
use std::{
    sync::{atomic::{AtomicBool, Ordering}, Arc},
    time::Duration,
};
use tokio::sync::Mutex;

#[derive(Clone, Debug)]
pub struct RedisCacheConfig {
    pub connections: usize,
    pub connect_timeout: Duration,
    pub command_timeout: Duration,
    pub ttl: Duration,
    pub max_key_bytes: usize,
    pub max_value_bytes: usize,
}

impl Default for RedisCacheConfig {
    fn default() -> Self {
        Self {
            connections: 4,
            connect_timeout: Duration::from_secs(3),
            command_timeout: Duration::from_secs(1),
            ttl: Duration::from_secs(60),
            max_key_bytes: 512,
            max_value_bytes: 256 * 1024,
        }
    }
}

impl RedisCacheConfig {
    fn validate(&self) -> Result<(), ResourceError> {
        if !(1..=64).contains(&self.connections)
            || self.connect_timeout.is_zero()
            || self.command_timeout.is_zero()
            || self.ttl.as_millis() == 0
            || self.ttl > Duration::from_secs(365 * 24 * 3600)
            || self.max_key_bytes == 0
            || self.max_value_bytes == 0
        {
            return Err(ResourceError);
        }
        Ok(())
    }
}

pub struct RedisCacheResource {
    env: String,
    config: RedisCacheConfig,
    allow_plain_test: bool,
}

impl RedisCacheResource {
    pub fn from_env(name: impl Into<String>, config: RedisCacheConfig) -> Self {
        Self { env: name.into(), config, allow_plain_test: false }
    }

    /// Isolated development/test services only.
    pub fn allow_unencrypted_test_connection(mut self) -> Self {
        self.allow_plain_test = true;
        self
    }

    fn client(&self) -> Result<redis::Client, ResourceError> {
        let url = std::env::var(&self.env).map_err(|_| ResourceError)?;
        // Reject insecure TLS URL fragments even if another crate enables them.
        if url.contains('#') || !(url.starts_with("rediss://") || self.allow_plain_test && url.starts_with("redis://")) {
            return Err(ResourceError);
        }
        // A single compiled rustls provider can initialize itself. Respect an
        // application-installed provider instead of overwriting global state.
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        redis::Client::open(url).map_err(|_| ResourceError)
    }

    async fn connect(&self, client: &redis::Client) -> Result<MultiplexedConnection, ResourceError> {
        let config = AsyncConnectionConfig::new()
            .set_connection_timeout(self.config.connect_timeout)
            .set_response_timeout(self.config.command_timeout);
        tokio::time::timeout(self.config.connect_timeout, client.get_multiplexed_async_connection_with_config(&config))
            .await
            .map_err(|_| ResourceError)?
            .map_err(|_| ResourceError)
    }
}

pub struct RedisCache {
    config: RedisCacheConfig,
    slots: Vec<Mutex<Option<MultiplexedConnection>>>,
    closed: AtomicBool,
}

impl RedisCache {
    fn check_key(&self, key: &ScopedKey) -> Result<(), CacheError> {
        if key.as_str().len() > self.config.max_key_bytes {
            return Err(CacheError::Oversized);
        }
        Ok(())
    }

    async fn command<T: FromRedisValue>(&self, cmd: Cmd) -> Result<T, CacheError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CacheError::Closed);
        }
        let mut busy = false;
        for slot in &self.slots {
            let Ok(mut guard) = slot.try_lock() else {
                busy = true;
                continue;
            };
            if self.closed.load(Ordering::Acquire) {
                return Err(CacheError::Closed);
            }
            let Some(mut connection) = guard.take() else {
                continue;
            };
            // No cloned connection escapes the slot. Cancellation/error drops
            // the connection instead of accumulating unobserved in-flight work.
            let result = tokio::time::timeout(self.config.command_timeout, cmd.query_async(&mut connection)).await;
            match result {
                Ok(Ok(value)) => {
                    *guard = Some(connection);
                    return Ok(value);
                }
                _ => return Err(CacheError::Unavailable),
            }
        }
        Err(if busy { CacheError::Capacity } else { CacheError::Unavailable })
    }
}

#[async_trait]
impl CacheStore for RedisCache {
    fn ttl(&self) -> Duration {
        self.config.ttl
    }

    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        self.check_key(key)?;
        let mut cmd = redis::cmd("GET");
        cmd.arg(key.as_str());
        let value: Option<Vec<u8>> = self.command(cmd).await?;
        match value {
            Some(value) if value.len() > self.config.max_value_bytes => Err(CacheError::Oversized),
            Some(value) => Ok(Some(Arc::from(value))),
            None => Ok(None),
        }
    }

    async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
        self.check_key(key)?;
        if value.len() > self.config.max_value_bytes {
            return Err(CacheError::Oversized);
        }
        let mut cmd = redis::cmd("SET");
        cmd.arg(key.as_str()).arg(value.as_ref()).arg("PX").arg(self.config.ttl.as_millis() as u64);
        self.command::<()>(cmd).await
    }

    async fn invalidate(&self, key: &ScopedKey) -> Result<(), CacheError> {
        self.check_key(key)?;
        let mut cmd = redis::cmd("DEL");
        cmd.arg(key.as_str());
        self.command::<u64>(cmd).await.map(|_| ())
    }
}

#[async_trait]
impl Resource for RedisCacheResource {
    type Handle = RedisCache;

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        self.config.validate()?;
        let client = self.client()?;
        let mut slots = Vec::with_capacity(self.config.connections);
        for _ in 0..self.config.connections {
            slots.push(Mutex::new(Some(self.connect(&client).await?)));
        }
        Ok(RedisCache { config: self.config.clone(), slots, closed: AtomicBool::new(false) })
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        handle.closed.store(true, Ordering::Release);
        for slot in &handle.slots {
            slot.lock().await.take();
        }
        Ok(())
    }

    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        if handle.closed.load(Ordering::Acquire) {
            return Err(ResourceError);
        }
        // Probe every slot; missing capacity is not reported as fully healthy.
        for slot in &handle.slots {
            let mut guard = slot.lock().await;
            let mut connection = guard.take().ok_or(ResourceError)?;
            let result = tokio::time::timeout(self.config.command_timeout, redis::cmd("PING").query_async::<String>(&mut connection)).await;
            match result {
                Ok(Ok(value)) if value == "PONG" => *guard = Some(connection),
                _ => return Err(ResourceError),
            }
        }
        Ok(Some(()))
    }

    async fn recover(&self, handle: Arc<Self::Handle>) -> Result<RecoveryOutcome, ResourceError> {
        if handle.closed.load(Ordering::Acquire) {
            return Err(ResourceError);
        }
        let client = self.client()?;
        for slot in &handle.slots {
            let mut guard = slot.lock().await;
            // Replace every slot once, including sockets that failed after a probe.
            guard.take();
            *guard = Some(self.connect(&client).await?);
        }
        Ok(RecoveryOutcome::Recovered)
    }
}
