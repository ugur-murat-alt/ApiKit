//! Opt-in driver adapters. No connection or cache exists unless registered.
#[cfg(any(feature = "postgres", feature = "sqlite"))]
pub mod sql;
#[cfg(feature = "cache-memory")]
pub mod memory;
#[cfg(feature = "http-client")]
pub mod http;
