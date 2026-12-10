//! Opt-in driver adapters. No connection or cache exists unless registered.
#[cfg(feature = "http-client")]
pub mod http;
#[cfg(feature = "cache-memory")]
pub mod memory;
#[cfg(any(feature = "postgres", feature = "sqlite", feature = "mysql"))]
pub mod sql;
#[cfg(feature = "postgres")]
pub mod fixtures;

#[cfg(any(
    feature = "postgres",
    feature = "sqlite",
    feature = "mysql",
    feature = "cache"
))]
mod budget;
#[cfg(any(
    feature = "postgres",
    feature = "sqlite",
    feature = "mysql",
    feature = "cache"
))]
pub use budget::{OperationBudget, OperationError};

#[cfg(feature = "cache")]
pub mod cache;
#[cfg(feature = "cache-layered")]
pub mod layered;
#[cfg(feature = "cache-redis")]
pub mod redis;

#[cfg(feature = "traffic")]
pub mod coordination;
#[cfg(all(feature = "traffic", feature = "cache-memory"))]
pub mod memory_coordination;
#[cfg(all(feature = "traffic", feature = "cache-redis"))]
pub mod redis_coordination;
