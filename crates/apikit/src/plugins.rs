//! Explicit, statically linked Rust plugins over the existing API builder.
//!
//! Registration only declares configuration. Resources own asynchronous work
//! through the existing Resource Lifecycle; application tasks use AppTasks.
//! Plugins are trusted Rust dependencies, not isolated or dynamically loaded code.

use crate::{
    core::{Resource, ResourceKey, ResourceSpec},
    Api, AppState, Authenticator, Authorizer, Endpoint, PolicyProfile, RoutePolicy,
};
use axum::handler::Handler;
use semver::{Version, VersionReq};
use serde::Serialize;
use std::collections::BTreeSet;
use thiserror::Error;

/// Static source-contract version. This is not a Rust ABI version.
pub const PLUGIN_INTERFACE_VERSION: u32 = 1;
pub const MAX_PLUGINS: usize = 128;
const MAX_DECLARATIONS: usize = 64;
const MAX_TEXT_BYTES: usize = 128;

/// An extension family, not a permission or proof of implementation/health.
/// Resource registration also requires Resource, including cache/secret adapters.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PluginCapability {
    Resource,
    Transport,
    Authentication,
    Authorization,
    Cache,
    Events,
    Jobs,
    Outbox,
    ObjectStorage,
    Policy,
    Observability,
    Secrets,
    Resilience,
    Webhooks,
}

impl PluginCapability {
    fn available(self) -> bool {
        (self != Self::Cache || cfg!(feature = "cache"))
            && (self != Self::Events || cfg!(feature = "events"))
            && (self != Self::Outbox || cfg!(feature = "outbox"))
            && (self != Self::ObjectStorage || cfg!(feature = "object-storage"))
            && (self != Self::Jobs || cfg!(feature = "jobs"))
            && (self != Self::Webhooks || cfg!(feature = "webhooks"))
    }
}

/// Public metadata only. Never put settings, credentials or tenant data here.
#[derive(Clone, Debug, Serialize)]
pub struct PluginDependency {
    id: String,
    version_requirement: String,
    capabilities: Vec<PluginCapability>,
}

impl PluginDependency {
    pub fn new(id: impl Into<String>, version_requirement: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            version_requirement: version_requirement.into(),
            capabilities: Vec::new(),
        }
    }

    pub fn capability(mut self, capability: PluginCapability) -> Self {
        self.capabilities.push(capability);
        self
    }
}

/// Immutable declaration checked before the registration callback is invoked.
/// Version requirements follow Cargo's semver crate, including prereleases.
#[derive(Clone, Debug, Serialize)]
pub struct PluginManifest {
    id: String,
    version: String,
    apikit: String,
    interface_version: u32,
    capabilities: Vec<PluginCapability>,
    dependencies: Vec<PluginDependency>,
    required_features: Vec<String>,
}

impl PluginManifest {
    pub fn new(
        id: impl Into<String>,
        version: impl Into<String>,
        apikit_requirement: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            version: version.into(),
            apikit: apikit_requirement.into(),
            interface_version: PLUGIN_INTERFACE_VERSION,
            capabilities: Vec::new(),
            dependencies: Vec::new(),
            required_features: Vec::new(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn capability(mut self, capability: PluginCapability) -> Self {
        self.capabilities.push(capability);
        self
    }

    pub fn dependency(mut self, dependency: PluginDependency) -> Self {
        self.dependencies.push(dependency);
        self
    }

    pub fn requires_feature(mut self, feature: impl Into<String>) -> Self {
        self.required_features.push(feature.into());
        self
    }

    pub fn interface_version(mut self, version: u32) -> Self {
        self.interface_version = version;
        self
    }

    pub(crate) fn validate(&self, installed: &[PluginDescription]) -> Result<(), PluginError> {
        if installed.len() >= MAX_PLUGINS
            || self.capabilities.len() > MAX_DECLARATIONS
            || self.dependencies.len() > MAX_DECLARATIONS
            || self.required_features.len() > MAX_DECLARATIONS
        {
            return Err(PluginError::Capacity);
        }
        if !identifier(&self.id) {
            return Err(PluginError::Identity);
        }
        if installed.iter().any(|entry| entry.manifest.id == self.id) {
            return Err(PluginError::Duplicate);
        }
        if self.interface_version != PLUGIN_INTERFACE_VERSION {
            return Err(PluginError::Interface);
        }
        parse_version(&self.version)?;
        let host = parse_version(env!("CARGO_PKG_VERSION"))?;
        if !parse_requirement(&self.apikit)?.matches(&host) {
            return Err(PluginError::Version);
        }
        let mut capabilities = BTreeSet::new();
        for capability in &self.capabilities {
            if !capabilities.insert(*capability) {
                return Err(PluginError::Capability);
            }
            if !capability.available() {
                return Err(PluginError::Feature);
            }
        }
        let features = crate::discovery::features();
        let mut required = BTreeSet::new();
        for feature in &self.required_features {
            if !identifier(feature)
                || !required.insert(feature)
                || !features.iter().any(|entry| {
                    entry["name"].as_str() == Some(feature.as_str())
                        && entry["compiled"].as_bool() == Some(true)
                })
            {
                return Err(PluginError::Feature);
            }
        }
        let mut dependencies = BTreeSet::new();
        for dependency in &self.dependencies {
            if !identifier(&dependency.id)
                || dependency.id == self.id
                || !dependencies.insert(&dependency.id)
                || dependency.capabilities.len() > MAX_DECLARATIONS
            {
                return Err(PluginError::Dependency);
            }
            let requirement = parse_requirement(&dependency.version_requirement)
                .map_err(|_| PluginError::Dependency)?;
            let provider = installed
                .iter()
                .find(|entry| entry.manifest.id == dependency.id)
                .ok_or(PluginError::Dependency)?;
            if !requirement.matches(&parse_version(&provider.manifest.version)?) {
                return Err(PluginError::Dependency);
            }
            let mut required_capabilities = BTreeSet::new();
            for capability in &dependency.capabilities {
                if !required_capabilities.insert(*capability)
                    || !provider.manifest.capabilities.contains(capability)
                {
                    return Err(PluginError::Capability);
                }
            }
        }
        Ok(())
    }
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_TEXT_BYTES
        && value.as_bytes()[0].is_ascii_lowercase()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_.".contains(&byte)
        })
}

fn parse_version(value: &str) -> Result<Version, PluginError> {
    if value.len() > MAX_TEXT_BYTES {
        return Err(PluginError::Version);
    }
    Version::parse(value).map_err(|_| PluginError::Version)
}

fn parse_requirement(value: &str) -> Result<VersionReq, PluginError> {
    if value.is_empty() || value.len() > MAX_TEXT_BYTES {
        return Err(PluginError::Version);
    }
    VersionReq::parse(value).map_err(|_| PluginError::Version)
}

/// Categorical errors deliberately cannot carry arbitrary plugin/driver text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
#[non_exhaustive]
pub enum PluginError {
    #[error("AK_PLUGIN_IDENTITY")]
    Identity,
    #[error("AK_PLUGIN_VERSION")]
    Version,
    #[error("AK_PLUGIN_INTERFACE")]
    Interface,
    #[error("AK_PLUGIN_DEPENDENCY")]
    Dependency,
    #[error("AK_PLUGIN_CAPABILITY")]
    Capability,
    #[error("AK_PLUGIN_FEATURE")]
    Feature,
    #[error("AK_PLUGIN_DUPLICATE")]
    Duplicate,
    #[error("AK_PLUGIN_REGISTRATION")]
    Registration,
    #[error("AK_PLUGIN_CAPACITY")]
    Capacity,
}

impl PluginError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Identity => "AK_PLUGIN_IDENTITY",
            Self::Version => "AK_PLUGIN_VERSION",
            Self::Interface => "AK_PLUGIN_INTERFACE",
            Self::Dependency => "AK_PLUGIN_DEPENDENCY",
            Self::Capability => "AK_PLUGIN_CAPABILITY",
            Self::Feature => "AK_PLUGIN_FEATURE",
            Self::Duplicate => "AK_PLUGIN_DUPLICATE",
            Self::Registration => "AK_PLUGIN_REGISTRATION",
            Self::Capacity => "AK_PLUGIN_CAPACITY",
        }
    }
}

/// A statically linked extension. Implementations must not perform I/O, resolve
/// secrets or spawn tasks in either method. Use Resource for lifecycle work.
/// Registration dependencies must already have been explicitly registered.
pub trait Plugin: Send + Sync + 'static {
    fn manifest(&self) -> PluginManifest;
    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError>;
}

/// Static provenance; runtime health remains in the original resource reports.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct PluginDescription {
    #[serde(flatten)]
    pub(crate) manifest: PluginManifest,
    pub(crate) resources: Vec<String>,
    pub(crate) endpoints: Vec<serde_json::Value>,
    pub(crate) policies: Vec<String>,
}

/// A restricted registration view that forwards to the existing typed builders.
/// It cannot replace the host Api or mutate its global budgets/access defaults.
/// A denied operation stays latched even if plugin code ignores its Result.
pub struct PluginRegistrar {
    api: Option<Api>,
    manifest: PluginManifest,
    error: Option<PluginError>,
}

impl PluginRegistrar {
    pub(crate) fn new(api: Api, manifest: PluginManifest) -> Self {
        Self {
            api: Some(api),
            manifest,
            error: None,
        }
    }

    pub(crate) fn finish(self) -> (Api, PluginManifest, Option<PluginError>) {
        (
            self.api.expect("registration retains its API"),
            self.manifest,
            self.error,
        )
    }

    fn reject(&mut self, error: PluginError) -> Result<(), PluginError> {
        Err(*self.error.get_or_insert(error))
    }

    fn require(&mut self, capability: PluginCapability) -> Result<(), PluginError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if !self.manifest.capabilities.contains(&capability) {
            return self.reject(PluginError::Capability);
        }
        Ok(())
    }

    fn update(
        &mut self,
        capability: PluginCapability,
        configure: impl FnOnce(Api) -> Api,
    ) -> Result<(), PluginError> {
        self.require(capability)?;
        let api = self.api.take().expect("registration retains its API");
        self.api = Some(configure(api));
        Ok(())
    }

    fn singleton(&mut self, capability: PluginCapability) -> Result<(), PluginError> {
        self.require(capability)?;
        if self
            .api
            .as_ref()
            .expect("registration retains its API")
            .plugin_slot_occupied(capability)
        {
            return self.reject(PluginError::Duplicate);
        }
        Ok(())
    }

    pub fn resource(&mut self, resource: ResourceSpec) -> Result<(), PluginError> {
        self.update(PluginCapability::Resource, |api| api.resource(resource))
    }

    pub fn resource_key<R: Resource>(
        &mut self,
        key: &ResourceKey<R::Handle>,
        resource: R,
    ) -> Result<(), PluginError> {
        self.resource(key.spec(resource))
    }

    pub fn route<H, T>(&mut self, endpoint: Endpoint, handler: H) -> Result<(), PluginError>
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.update(PluginCapability::Transport, |api| {
            api.route(endpoint, handler)
        })
    }

    pub fn route_with_policy<H, T>(
        &mut self,
        endpoint: Endpoint,
        policy: &RoutePolicy,
        handler: H,
    ) -> Result<(), PluginError>
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.update(PluginCapability::Transport, |api| {
            api.route_with_policy(endpoint, policy, handler)
        })
    }

    pub fn policy(
        &mut self,
        name: impl Into<String>,
        policy: PolicyProfile,
    ) -> Result<(), PluginError> {
        self.update(PluginCapability::Policy, |api| api.policy(name, policy))
    }

    pub fn authenticator(&mut self, authenticator: impl Authenticator) -> Result<(), PluginError> {
        self.singleton(PluginCapability::Authentication)?;
        self.update(PluginCapability::Authentication, |api| {
            api.authenticator(authenticator)
        })
    }

    pub fn authorizer(&mut self, authorizer: impl Authorizer) -> Result<(), PluginError> {
        self.singleton(PluginCapability::Authorization)?;
        self.update(PluginCapability::Authorization, |api| {
            api.authorizer(authorizer)
        })
    }

    pub fn metrics(&mut self, metrics: crate::metrics::Metrics) -> Result<(), PluginError> {
        self.singleton(PluginCapability::Observability)?;
        self.update(PluginCapability::Observability, |api| api.metrics(metrics))
    }

    /// Bind the single inert outbox definition. The host owns activation.
    #[cfg(feature = "outbox")]
    pub fn outbox(&mut self, outbox: crate::outbox::Outbox) -> Result<(), PluginError> {
        self.singleton(PluginCapability::Outbox)?;
        self.update(PluginCapability::Outbox, |api| api.outbox(outbox))
    }

    /// Register a managed storage resource without resolving credentials.
    /// Use resource(key.spec(adapter).depends_on_key(...)) for graph edges.
    #[cfg(feature = "object-storage")]
    pub fn object_storage<R>(
        &mut self,
        key: &ResourceKey<crate::object_storage::ObjectStorage>,
        resource: R,
    ) -> Result<(), PluginError>
    where
        R: Resource<Handle = crate::object_storage::ObjectStorage>,
    {
        self.require(PluginCapability::ObjectStorage)?;
        self.resource_key(key, resource)
    }

    #[cfg(feature = "jobs")]
    pub fn jobs(&mut self, jobs: crate::jobs::Jobs) -> Result<(), PluginError> {
        self.singleton(PluginCapability::Jobs)?;
        self.update(PluginCapability::Jobs, |api| api.jobs(jobs))
    }

    #[cfg(feature = "events")]
    pub fn events(&mut self, events: crate::events::LocalEventBus) -> Result<(), PluginError> {
        self.singleton(PluginCapability::Events)?;
        self.update(PluginCapability::Events, |api| api.events(events))
    }

    #[cfg(feature = "webhooks")]
    pub fn webhook(
        &mut self,
        contract: crate::webhooks::WebhookContract,
    ) -> Result<(), PluginError> {
        self.update(PluginCapability::Webhooks, |api| api.webhook(contract))
    }

    #[cfg(feature = "grpc")]
    pub fn grpc_service(&mut self, service: crate::grpc::GrpcService) -> Result<(), PluginError> {
        self.require(PluginCapability::Transport)?;
        if self
            .api
            .as_mut()
            .expect("registration retains its API")
            .register_grpc_service(service)
            .is_err()
        {
            return self.reject(PluginError::Registration);
        }
        Ok(())
    }

    #[cfg(feature = "websocket")]
    pub fn websocket_with_policy<I, O, F, Fut>(
        &mut self,
        endpoint: Endpoint,
        route_policy: &RoutePolicy,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Result<(), PluginError>
    where
        I: serde::de::DeserializeOwned + Send + 'static,
        O: serde::Serialize + Send + 'static,
        F: Fn(AppState, crate::realtime::WebSocketConnection<I, O>) -> Fut
            + Clone
            + Send
            + Sync
            + 'static,
        Fut: std::future::Future<Output = Result<(), crate::realtime::ConnectionError>>
            + Send
            + 'static,
    {
        self.update(PluginCapability::Transport, |api| {
            api.websocket_with_policy(endpoint, route_policy, policy, callback)
        })
    }

    #[cfg(feature = "sse")]
    pub fn sse_with_policy<O, F, Fut>(
        &mut self,
        endpoint: Endpoint,
        route_policy: &RoutePolicy,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Result<(), PluginError>
    where
        O: serde::Serialize + Send + 'static,
        F: Fn(AppState, crate::realtime::SseConnection<O>) -> Fut + Clone + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<(), crate::realtime::ConnectionError>>
            + Send
            + 'static,
    {
        self.update(PluginCapability::Transport, |api| {
            api.sse_with_policy(endpoint, route_policy, policy, callback)
        })
    }
}
