#![forbid(unsafe_code)]
//! Opinionated, explicit API infrastructure over Axum; no mandatory storage.

mod app;
pub mod auth;
pub mod configuration;
mod contract;
mod cors;
mod endpoint;
mod error;
pub mod integrations;
#[cfg(feature = "macros")]
mod model;
mod pagination;
mod policy;
mod request;
pub mod resilience;
pub mod secrets;
mod trace;
mod validation;

pub use apikit_core as core;
pub use app::*;
pub use auth::{
    AuthenticationError, Authenticator, PrincipalContext, PrincipalId, SubjectId, TenantId,
};
pub use axum;
pub use contract::{problem_schema, Contract, ResponseContract, SecurityScheme};
pub use cors::CorsPolicy;
pub use endpoint::*;
pub use error::*;
pub use pagination::*;
pub use policy::{PolicyProfile, RequestLimits};
pub use request::{Authorizer, RequestCancellation, RequestContext};
#[cfg(feature = "macros")]
pub use schemars::JsonSchema;
pub use trace::{TraceCapture, TraceEvent};
pub use validation::*;
#[cfg(feature = "macros")]
pub use {
    apikit_macros::{endpoint, routes, ApiModel},
    model::*,
    schemars,
};

pub mod prelude {
    pub use crate::axum::{
        extract::{Path, State},
        http::StatusCode,
        Json,
    };
    pub use crate::core::{Registry, Resource, ResourceError, ResourceSpec};
    #[cfg(feature = "macros")]
    pub use crate::{routes, ApiModel, JsonSchema};
    pub use crate::{
        Access, Api, ApiError, ApiResult, AppState, AuthenticationError, Authenticator, Contract,
        CorsPolicy, Endpoint, HttpMethod, Page, PageQuery, PolicyProfile, PrincipalContext,
        RequestCancellation, RequestContext, RequestLimits, SecurityScheme, Smoke, TenantId,
        Validate, ValidatedJson, ValidatedPath, ValidatedQuery,
    };
    #[cfg(feature = "macros")]
    pub use apikit_macros::endpoint;
}
