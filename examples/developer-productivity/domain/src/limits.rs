//! Shared authored infrastructure settings, counted for each implementation.
pub const REQUEST_BYTES: usize = 1024;
pub const RESPONSE_BYTES: usize = 32 * 1024;
pub const CONCURRENCY: usize = 2;
pub const TIMEOUT_MS: u64 = 250;
