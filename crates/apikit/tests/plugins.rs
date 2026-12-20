#![cfg(feature = "plugins")]

use apikit_rs::{
    axum::{
        body::Body,
        http::{HeaderMap, Request, StatusCode},
    },
    core::{OperationContext, Registry, Resource, ResourceError, ResourceKey, ResourceSpec},
    plugins::{
        Plugin, PluginCapability, PluginDependency, PluginError, PluginManifest, PluginRegistrar,
        MAX_PLUGINS,
    },
    Access, Api, AuthenticationError, Authenticator, Endpoint, HttpMethod, PrincipalContext,
    SecurityScheme,
};
use async_trait::async_trait;
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tower::ServiceExt;

#[derive(Clone)]
struct Starts(Arc<AtomicUsize>);

#[async_trait]
impl Resource for Starts {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        Ok(())
    }
}

struct Declaration {
    manifest: PluginManifest,
    calls: Arc<AtomicUsize>,
}

impl Plugin for Declaration {
    fn manifest(&self) -> PluginManifest {
        self.manifest.clone()
    }

    fn register(self, _: &mut PluginRegistrar) -> Result<(), PluginError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn declare(api: Api, manifest: PluginManifest, calls: &Arc<AtomicUsize>) -> Api {
    api.plugin(Declaration {
        manifest,
        calls: calls.clone(),
    })
}

fn manifest(id: &str, version: &str) -> PluginManifest {
    PluginManifest::new(id, version, "^1.0.0-beta").capability(PluginCapability::Resource)
}

#[tokio::test]
async fn invalid_metadata_never_calls_registration_or_starts_host_resources() {
    let cases = [
        (manifest("", "1.0.0"), "AK_PLUGIN_IDENTITY"),
        (manifest("secret://private", "1.0.0"), "AK_PLUGIN_IDENTITY"),
        (
            manifest("test", "credentials-not-a-version"),
            "AK_PLUGIN_VERSION",
        ),
        (
            PluginManifest::new("test", "1.0.0", "^9"),
            "AK_PLUGIN_VERSION",
        ),
        (
            PluginManifest::new("test", "1.0.0", ""),
            "AK_PLUGIN_VERSION",
        ),
        (
            manifest("test", "1.0.0").interface_version(2),
            "AK_PLUGIN_INTERFACE",
        ),
        (
            manifest("test", "1.0.0").requires_feature("not-a-feature"),
            "AK_PLUGIN_FEATURE",
        ),
        (
            manifest("test", "1.0.0").capability(PluginCapability::Resource),
            "AK_PLUGIN_CAPABILITY",
        ),
        (
            manifest("test", "1.0.0").dependency(PluginDependency::new("missing", "^1")),
            "AK_PLUGIN_DEPENDENCY",
        ),
        (
            manifest("test", "1.0.0").dependency(PluginDependency::new("test", "^1")),
            "AK_PLUGIN_DEPENDENCY",
        ),
    ];
    for (manifest, expected) in cases {
        let starts = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let api = declare(
            Api::new("invalid").resource(ResourceSpec::new("host", Starts(starts.clone()))),
            manifest,
            &calls,
        );
        let error = api.check().unwrap_err();
        assert_eq!(error.diagnostics()[0].code, expected);
        assert!(!error.to_string().contains("credentials-not-a-version"));
        assert!(!error.to_string().contains("secret://private"));
        assert!(api.inventory().is_err());
        assert!(api.build().await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn dependency_versions_and_required_capabilities_use_the_declared_provider() {
    for (version, requirement, expected) in [
        ("1.2.3", "^1.0", None),
        ("2.0.0", "^1.0", Some("AK_PLUGIN_DEPENDENCY")),
        ("1.3.0-beta.1", "^1.2", Some("AK_PLUGIN_DEPENDENCY")),
        ("1.3.0-beta.1", "^1.3.0-beta.1", None),
        ("1.2.3", "not-a-requirement", Some("AK_PLUGIN_DEPENDENCY")),
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let api = declare(
            Api::new("dependencies"),
            manifest("provider", version),
            &calls,
        );
        let api = declare(
            api,
            manifest("consumer", "1.0.0").dependency(
                PluginDependency::new("provider", requirement)
                    .capability(PluginCapability::Resource),
            ),
            &calls,
        );
        if let Some(expected) = expected {
            assert_eq!(api.check().unwrap_err().diagnostics()[0].code, expected);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        } else {
            api.check().unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            let inventory = api.inventory().unwrap();
            assert_eq!(inventory["plugin_interface_version"], 1);
            assert_eq!(inventory["plugins"][0]["id"], "provider");
            assert_eq!(inventory["plugins"][1]["dependencies"][0]["id"], "provider");
            assert_eq!(inventory["plugins"], api.plugin_inventory());
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let api = declare(
        Api::new("capabilities"),
        manifest("provider", "1.0.0"),
        &calls,
    );
    let api = declare(
        api,
        manifest("consumer", "1.0.0").dependency(
            PluginDependency::new("provider", "^1").capability(PluginCapability::Authentication),
        ),
        &calls,
    );
    assert_eq!(
        api.check().unwrap_err().diagnostics()[0].code,
        "AK_PLUGIN_CAPABILITY"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn duplicate_forward_and_cyclic_registrations_cannot_be_repaired_silently() {
    let calls = Arc::new(AtomicUsize::new(0));
    let api = declare(Api::new("duplicate"), manifest("same", "1.0.0"), &calls);
    let api = declare(api, manifest("same", "2.0.0"), &calls);
    assert_eq!(
        api.check().unwrap_err().diagnostics()[0].code,
        "AK_PLUGIN_DUPLICATE"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let calls = Arc::new(AtomicUsize::new(0));
    let api = declare(
        Api::new("cycle"),
        manifest("a", "1.0.0").dependency(PluginDependency::new("b", "^1")),
        &calls,
    );
    let api = declare(
        api,
        manifest("b", "1.0.0").dependency(PluginDependency::new("a", "^1")),
        &calls,
    );
    assert_eq!(
        api.check().unwrap_err().diagnostics()[0].code,
        "AK_PLUGIN_DEPENDENCY"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn metadata_capacities_reject_before_the_excess_callback() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut api = Api::new("bounded");
    for index in 0..MAX_PLUGINS {
        api = declare(api, manifest(&format!("plugin-{index}"), "1.0.0"), &calls);
    }
    api.check().unwrap();
    let api = declare(api, manifest("excess", "1.0.0"), &calls);
    assert_eq!(
        api.check().unwrap_err().diagnostics()[0].code,
        "AK_PLUGIN_CAPACITY"
    );
    assert_eq!(calls.load(Ordering::SeqCst), MAX_PLUGINS);
}

struct BrokenRegistration {
    starts: Arc<AtomicUsize>,
    ignored_capability_error: bool,
}

impl Plugin for BrokenRegistration {
    fn manifest(&self) -> PluginManifest {
        let manifest = PluginManifest::new("broken", "1.0.0", "^1.0.0-beta");
        if self.ignored_capability_error {
            manifest
        } else {
            manifest.capability(PluginCapability::Resource)
        }
    }

    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError> {
        let result = registration.resource(ResourceSpec::new("partial", Starts(self.starts)));
        if self.ignored_capability_error {
            assert_eq!(result, Err(PluginError::Capability));
            Ok(())
        } else {
            result?;
            Err(PluginError::Registration)
        }
    }
}

#[tokio::test]
async fn failed_and_ignored_registration_results_prevent_all_resource_io() {
    for ignored_capability_error in [false, true] {
        let starts = Arc::new(AtomicUsize::new(0));
        let api = Api::new("failed")
            .resource(ResourceSpec::new("host", Starts(starts.clone())))
            .plugin(BrokenRegistration {
                starts: starts.clone(),
                ignored_capability_error,
            });
        let expected = if ignored_capability_error {
            "AK_PLUGIN_CAPABILITY"
        } else {
            "AK_PLUGIN_REGISTRATION"
        };
        assert_eq!(api.check().unwrap_err().diagnostics()[0].code, expected);
        assert_eq!(api.plugin_inventory(), json!([]));
        assert!(api.build().await.is_err());
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }
}

struct TypedDependency(Arc<AtomicUsize>);

impl Plugin for TypedDependency {
    fn manifest(&self) -> PluginManifest {
        manifest("typed", "1.0.0")
    }

    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError> {
        // The host registers (), while this declaration requires u64.
        let wrong_type = ResourceKey::<u64>::new("host");
        registration
            .resource(ResourceSpec::new("dependent", Starts(self.0)).depends_on_key(&wrong_type))
    }
}

#[tokio::test]
async fn plugin_resources_reuse_existing_typed_dependency_validation() {
    let starts = Arc::new(AtomicUsize::new(0));
    let api = Api::new("typed")
        .resource(ResourceSpec::new("host", Starts(starts.clone())))
        .plugin(TypedDependency(starts.clone()));
    assert!(api
        .check()
        .unwrap_err()
        .to_string()
        .contains("incompatible typed dependency"));
    assert!(api.build().await.is_err());
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

// Deterministic reject-only test verifier; no sample credential acceptance.
struct RejectCredentials;

#[async_trait]
impl Authenticator for RejectCredentials {
    async fn authenticate(
        &self,
        _: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        Err(AuthenticationError::InvalidCredentials)
    }

    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
}

struct AuthPlugin;

impl Plugin for AuthPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest::new("test.auth", "1.0.0", "^1.0.0-beta")
            .capability(PluginCapability::Authentication)
    }

    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError> {
        registration.authenticator(RejectCredentials)
    }
}

#[tokio::test]
async fn authentication_plugins_keep_fail_closed_dispatch_and_reject_replacement() {
    let calls = Arc::new(AtomicUsize::new(0));
    let handler_calls = calls.clone();
    let api = Api::new("auth").plugin(AuthPlugin).route(
        Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200),
        move || {
            handler_calls.fetch_add(1, Ordering::SeqCst);
            async { "private" }
        },
    );
    let app = api.build().await.unwrap();
    let response = app
        .router()
        .oneshot(
            Request::builder()
                .uri("/private")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    drop(response);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    app.shutdown().await.unwrap();

    let api = Api::new("existing")
        .authenticator(RejectCredentials)
        .plugin(AuthPlugin);
    assert_eq!(
        api.check().unwrap_err().diagnostics()[0].code,
        "AK_PLUGIN_DUPLICATE"
    );
}

#[test]
fn capability_metadata_does_not_install_authentication_or_grant_access() {
    let calls = Arc::new(AtomicUsize::new(0));
    let api = declare(
        Api::new("no-auth"),
        manifest("claimed", "1.0.0").capability(PluginCapability::Authentication),
        &calls,
    )
    .route(
        Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200),
        || async { "private" },
    );
    assert_eq!(
        api.check().unwrap_err().diagnostics()[0].code,
        "AK_AUTH_PROVIDER"
    );
}
