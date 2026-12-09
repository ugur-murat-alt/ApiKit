#![forbid(unsafe_code)]
//! Opinionated, explicit API infrastructure over Axum; no mandatory storage.

mod app;
pub mod configuration;
mod contract;
mod endpoint;
mod error;
pub mod integrations;
mod pagination;
mod policy;
mod request;
pub mod resilience;
pub mod secrets;
mod trace;
mod validation;

pub use apikit_core as core;
pub use app::*;
pub use axum;
pub use contract::Contract;
pub use endpoint::*;
pub use error::*;
pub use pagination::*;
pub use policy::{PolicyProfile, RequestLimits};
pub use request::{Authorizer, RequestCancellation, RequestContext};
pub use trace::{TraceCapture, TraceEvent};
pub use validation::*;

pub mod prelude {
    pub use crate::axum::{
        extract::{Path, State},
        http::StatusCode,
        Json,
    };
    pub use crate::core::{Registry, Resource, ResourceError, ResourceSpec};
    pub use crate::{
        Access, Api, ApiError, ApiResult, AppState, Contract, Endpoint, HttpMethod, Page,
        PageQuery, PolicyProfile, RequestCancellation, RequestContext, RequestLimits, Smoke,
        Validate, ValidatedJson, ValidatedPath, ValidatedQuery,
    };
}
