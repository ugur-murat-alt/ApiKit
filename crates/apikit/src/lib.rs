#![forbid(unsafe_code)]
//! Opinionated, explicit API infrastructure over Axum; no mandatory storage.

mod app;
mod error;
mod endpoint;
mod request;
mod validation;
mod policy;
mod pagination;
mod contract;
mod trace;
pub mod integrations;

pub use apikit_core as core;
pub use axum;
pub use app::*;
pub use endpoint::*;
pub use error::*;
pub use request::{Authorizer, RequestCancellation, RequestContext};
pub use validation::*;
pub use policy::{PolicyProfile, RequestLimits};
pub use pagination::*;
pub use contract::Contract;
pub use trace::{TraceCapture, TraceEvent};

pub mod prelude {
    pub use crate::{Access, Api, ApiError, ApiResult, AppState, Endpoint, HttpMethod, Smoke, Validate, ValidatedJson, ValidatedQuery, ValidatedPath, Contract, PolicyProfile, RequestLimits, RequestContext, RequestCancellation, Page, PageQuery};
    pub use crate::axum::{extract::{Path, State}, http::StatusCode, Json};
    pub use crate::core::{Registry, Resource, ResourceError, ResourceSpec};
}
