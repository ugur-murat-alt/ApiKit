#![forbid(unsafe_code)]
//! Transport-independent resource graph, registry and lifecycle.

mod resource;
pub use resource::*;

mod tasks;
pub use tasks::*;
pub use tokio_util::sync::CancellationToken;
