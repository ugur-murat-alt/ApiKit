#![forbid(unsafe_code)]
//! Opinionated, explicit API infrastructure over Axum; no mandatory storage.

extern crate self as apikit_rs;

mod app;
pub mod auth;
#[cfg(any(feature = "operations", feature = "websocket", feature = "sse"))]
mod buffer;
#[cfg(feature = "byte-streams")]
pub mod byte_streams;
mod client;
mod composition;
pub mod configuration;
mod contract;
mod cors;
pub mod discovery;
mod endpoint;
mod error;
#[cfg(any(feature = "files", feature = "http-cache"))]
mod etag;
#[cfg(feature = "events")]
pub mod events;
#[cfg(feature = "files")]
pub mod files;
#[cfg(feature = "grpc")]
pub mod grpc;
mod headers;
mod host;
#[cfg(feature = "http-cache")]
pub mod http_cache;
#[cfg(feature = "idempotency")]
pub mod idempotency;
mod idle;
pub mod integrations;
#[cfg(feature = "jobs")]
pub mod jobs;
#[cfg(feature = "live")]
pub mod live;
#[cfg(feature = "macros")]
mod model;
#[cfg(feature = "object-storage")]
pub mod object_storage;
#[cfg(feature = "operations")]
pub mod operations;
#[cfg(feature = "outbox")]
pub mod outbox;
mod pagination;
#[cfg(feature = "plugins")]
pub mod plugins;
mod policy;
#[cfg(feature = "rate-limit")]
pub mod rate_limit;
#[cfg(any(feature = "websocket", feature = "sse"))]
pub mod realtime;
mod request;
pub mod resilience;
#[cfg(feature = "schema-validation")]
mod schema_validation;
pub mod secrets;
mod server;
pub mod telemetry;
mod trace;
#[cfg(feature = "traffic")]
pub mod traffic;
#[cfg(feature = "uploads")]
pub mod uploads;
mod validation;
#[cfg(feature = "webhooks")]
pub mod webhooks;

pub use apikit_core as core;
pub use apikit_core::trace_context::TraceContext;
pub use apikit_core::{audit, metrics, trace_context};
pub use app::*;
/// For the traits of this crate with `async` functions, such as [`Authenticator`] and
/// [`Resource`](core::Resource): `#[async_trait] impl Resource for ..`.
pub use async_trait::async_trait;
pub use auth::{
    AuthenticatedContext, AuthenticatedRequest, AuthenticationError, Authenticator,
    PrincipalContext, PrincipalId, SubjectId, TenantId, VerifiedAuthentication,
};
pub use axum;
pub use client::TrustedProxies;
#[cfg(feature = "cache")]
pub use composition::CacheAsideConfig;
pub use composition::Infrastructure;
pub use contract::{
    problem_schema, ApiVersion, ByteStreamContract, Contract, Deprecation, ResponseContract,
    SecurityScheme,
};
pub use cors::CorsPolicy;
pub use endpoint::*;
pub use error::*;
pub use headers::{
    HeaderContract, HeaderRejection, HeaderSpec, HeaderValueError, OptionalRequestHeader,
    RequestHeader,
};
pub use host::AllowedHosts;
pub use idle::{ApiMakeService, ApiService};
pub use pagination::*;
pub use policy::{PolicyProfile, RequestLimits, RoutePolicy};
pub use request::{Authorizer, FromScope, RequestCancellation, RequestContext};
#[cfg(feature = "schema-validation")]
pub use schema_validation::SchemaValidation;
#[cfg(feature = "macros")]
pub use schemars::JsonSchema;
pub use server::{ApiConnection, ApiListener};
pub use trace::{extract_trace_context, inject_trace_context, TraceCapture, TraceEvent};
pub use validation::*;
#[cfg(feature = "macros")]
pub use {
    apikit_macros::{endpoint, routes, routes_with_policy, ApiModel},
    model::*,
    schemars,
};

pub mod prelude {
    pub use crate::axum::{
        extract::{Path, State},
        http::StatusCode,
        Json,
    };
    pub use crate::core::{Registry, Resource, ResourceError, ResourceKey, ResourceSpec};
    #[cfg(feature = "jobs")]
    pub use crate::jobs::{Job, JobConfig, JobContext, JobFailure, JobPolicy, Jobs};
    #[cfg(feature = "schema-validation")]
    pub use crate::SchemaValidation;
    pub use crate::{
        async_trait, Access, Api, ApiError, ApiResult, ApiVersion, AppState, AuthenticatedContext,
        AuthenticatedRequest, AuthenticationError, Authenticator, Contract, CorsPolicy,
        CursorCodec, CursorPage, CursorQuery, CursorRequest, CursorToken, Deprecation, Endpoint,
        FilterSet, FromScope, HeaderSpec, HeaderValueError, HttpMethod, Infrastructure,
        OptionalRequestHeader, Page, PageQuery, PolicyProfile, PrincipalContext,
        RequestCancellation, RequestContext, RequestHeader, RequestLimits, RoutePolicy,
        SecurityScheme, Smoke, SortDirection, SortTerm, StableSort, TenantId, TypedFilter,
        Validate, ValidatedJson, ValidatedPath, ValidatedQuery, VerifiedAuthentication,
    };
    #[cfg(feature = "macros")]
    pub use crate::{routes, routes_with_policy, ApiModel, JsonSchema};
    #[cfg(feature = "macros")]
    pub use apikit_macros::endpoint;
}
