#![forbid(unsafe_code)]
//! Opinionated, explicit API infrastructure over Axum; no mandatory storage.

mod app;
mod contract;
mod endpoint;
mod error;
#[cfg(feature = "macros")]
mod model;
pub mod integrations;
mod pagination;
mod policy;
mod request;
mod trace;
mod validation;

pub use apikit_core as core;
pub use app::*;
pub use axum;
pub use contract::{problem_schema, Contract, ResponseContract, SecurityScheme};
#[cfg(feature = "macros")]
pub use {apikit_macros::{endpoint, routes, ApiModel}, model::*, schemars};
#[cfg(feature = "macros")]
pub use schemars::JsonSchema;
pub use endpoint::*;
pub use error::*;
pub use pagination::*;
pub use policy::{PolicyProfile, RequestLimits};
pub use request::{Authorizer, RequestCancellation, RequestContext};
pub use trace::{TraceCapture, TraceEvent};
pub use validation::*;

pub mod prelude {
    #[cfg(feature = "macros")]
    pub use apikit_macros::endpoint;
    #[cfg(feature = "macros")]
    pub use crate::{routes, ApiModel, JsonSchema};
    pub use crate::axum::{
        extract::{Path, State},
        http::StatusCode,
        Json,
    };
    pub use crate::core::{Registry, Resource, ResourceError, ResourceSpec};
    pub use crate::{
        Access, Api, ApiError, ApiResult, AppState, Contract, Endpoint, HttpMethod, Page,
        PageQuery, PolicyProfile, RequestCancellation, RequestContext, RequestLimits, SecurityScheme, Smoke,
        Validate, ValidatedJson, ValidatedPath, ValidatedQuery,
    };
}
