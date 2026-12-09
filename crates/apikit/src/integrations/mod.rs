//! Opt-in driver adapters. No connection or cache exists unless registered.
#[cfg(feature = "http-client")]
pub mod http;
#[cfg(feature = "cache-memory")]
pub mod memory;
#[cfg(any(feature = "postgres", feature = "sqlite"))]
pub mod sql;
