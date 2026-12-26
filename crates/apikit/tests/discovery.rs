use apikit_rs::{core::*, discovery, prelude::*, AppError};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

struct NeverStarted(Arc<AtomicUsize>);
#[async_trait]
impl Resource for NeverStarted {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(ResourceError)
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        Ok(())
    }
}

#[test]
fn discovery_is_static_and_resolves_the_same_inherited_limits() {
    let starts = Arc::new(AtomicUsize::new(0));
    let api = Api::new("Discovery")
        .resource(
            ResourceSpec::new("b", NeverStarted(starts.clone()))
                .depends_on("a")
                .optional(),
        )
        .resource(ResourceSpec::new("a", NeverStarted(starts.clone())))
        .policy(
            "small",
            PolicyProfile::new(Access::Public, Duration::from_secs(2), 4),
        )
        .route_with_limits(
            Endpoint::new(HttpMethod::Get, "/items/{id}", Access::Public, 200)
                .policy("small")
                .contract(
                    Contract::default()
                        .path_parameter("id", json!({"type":"integer"}))
                        .response_json(
                            json!({"type":"object", "properties": {"id":{"type":"integer"}}}),
                        ),
                )
                .smoke(Smoke::new("/items/private-id")),
            RequestLimits::new().concurrency(2).max_body_bytes(128),
            || async { "ok" },
        );
    let first = api.inventory().unwrap();
    assert_eq!(first, api.inventory().unwrap());
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    assert_eq!(first["resource_start_order"], json!(["a", "b"]));
    assert_eq!(first["resources"][1]["dependencies"], json!(["a"]));
    assert_eq!(first["resources"][1]["required"], false);
    let policy = &first["policies"]["endpoints"][0];
    assert_eq!(policy["timeout_ms"], 2000);
    assert_eq!(policy["max_body_bytes"], 128);
    assert_eq!(
        policy["capacity"],
        json!({
            "global":128, "profile":4, "endpoint":2, "admission":"all_applicable_scopes",
        })
    );
    assert!(!first.to_string().contains("private-id"));
    assert_eq!(first["executed"], false);
    for schema in first["schemas"].as_array().unwrap() {
        assert_eq!(
            first["openapi"].pointer(schema["location"].as_str().unwrap()),
            Some(&schema["schema"])
        );
    }
}

#[test]
fn compiled_feature_inventory_tracks_every_manifest_feature() {
    let manifest = include_str!("../Cargo.toml").replace("\r\n", "\n");
    let section = manifest
        .split("[features]\n")
        .nth(1)
        .unwrap()
        .split("\n[")
        .next()
        .unwrap();
    let expected = section
        .lines()
        .filter_map(|line| line.split_once('=').map(|(key, _)| key.trim()))
        .collect::<BTreeSet<_>>();
    let inventory = discovery::features();
    let actual = inventory
        .iter()
        .map(|feature| feature["name"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(expected, actual);
    assert_eq!(
        inventory.iter().find(|f| f["name"] == "postgres").unwrap()["compiled"],
        cfg!(feature = "postgres")
    );
}

#[test]
fn diagnostics_are_actionable_and_do_not_echo_untrusted_error_text() {
    let secret = "private-credential-do-not-disclose";
    let error = AppError::Invalid(format!("unknown policy: {secret}"));
    let diagnostics = error.diagnostics();
    assert_eq!(diagnostics[0].code, "AK_POLICY_MISSING");
    let encoded = serde_json::to_string(&diagnostics).unwrap();
    assert!(!encoded.contains(secret));
    assert!(diagnostics[0].remediation.contains("Api::policy"));
    let protected = Api::new("Protected").route(
        Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200),
        || async { "ok" },
    );
    assert_eq!(
        protected.check().unwrap_err().diagnostics()[0].code,
        "AK_AUTH_PROVIDER"
    );
    let compound = AppError::BuildCleanup {
        initial: Box::new(error),
        cleanup: Box::new(AppError::Shutdown(vec![StopFailure {
            name: "database".into(),
            timed_out: true,
        }])),
    };
    let diagnostics = compound.diagnostics();
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(diagnostics[0].code, "AK_POLICY_MISSING");
    assert_eq!(diagnostics[1].code, "AK_CLEANUP_FAILED");
    assert_eq!(diagnostics[1].subject.as_deref(), Some("database"));
    assert!(!serde_json::to_string(&diagnostics)
        .unwrap()
        .contains(secret));
    let rollback = vec![
        StopFailure {
            name: "fixture-owner".into(),
            timed_out: true,
        },
        StopFailure {
            name: "database".into(),
            timed_out: false,
        },
    ];
    for initial in [
        LifecycleError::Startup {
            name: "application".into(),
            rollback: rollback.clone(),
        },
        LifecycleError::StartupDeadline {
            rollback: rollback.clone(),
        },
        LifecycleError::StartupCancelled {
            rollback: rollback.clone(),
        },
    ] {
        let diagnostics = AppError::Lifecycle(initial).diagnostics();
        assert_eq!(diagnostics.len(), 3);
        assert!(matches!(
            diagnostics[0].code,
            "AK_RESOURCE_START" | "AK_START_INTERRUPTED"
        ));
        for (diagnostic, failure) in diagnostics[1..].iter().zip(&rollback) {
            assert_eq!(diagnostic.code, "AK_CLEANUP_FAILED");
            assert_eq!(diagnostic.subject.as_deref(), Some(failure.name.as_str()));
        }
    }
    assert!(discovery::health_diagnostic(ProbeStatus::Healthy).is_none());
    assert_eq!(
        discovery::health_diagnostic(ProbeStatus::Unprobed)
            .unwrap()
            .code,
        "AK_HEALTH_UNPROBED"
    );
}

#[test]
fn inventory_rejects_invalid_configuration_without_running_resources() {
    let api = Api::new("Bad").route_with_limits(
        Endpoint::new(HttpMethod::Get, "/ok", Access::Public, 200),
        RequestLimits::new().concurrency(0),
        || async { "ok" },
    );
    let diagnostic = &api.inventory().unwrap_err().diagnostics()[0];
    assert_eq!(diagnostic.code, "AK_POLICY_LIMIT");
    let subject = diagnostic.subject.as_deref().unwrap();
    assert!(subject.starts_with("GET /ok: endpoint concurrency"));
    let graph = ResourceGraph::default();
    assert_eq!(
        serde_json::to_value(graph.inventory()).unwrap(),
        Value::Array(vec![])
    );
}

#[cfg(feature = "operations")]
#[test]
fn an_invalid_operation_is_named_with_its_reason() {
    use apikit_rs::operations::{Operation, Operations};
    let diagnostic = |operation: Operation| {
        Api::new("Bad")
            .operations(Operations::new().add(operation, |_, ()| async { Ok(()) }))
            .check()
            .unwrap_err()
            .diagnostics()
            .remove(0)
    };
    let found = diagnostic(Operation::new("reports.run", Access::Public).concurrency(0));
    assert_eq!(found.code, "AK_POLICY_LIMIT");
    let subject = found.subject.unwrap();
    assert!(subject.starts_with("operation reports.run: endpoint concurrency"));
    let found = diagnostic(Operation::new("reports.run", Access::Authenticated));
    assert_eq!(found.code, "AK_AUTH_PROVIDER");
    assert!(found.subject.unwrap().contains("reports.run"));
}

#[cfg(feature = "object-storage-s3")]
#[test]
fn object_storage_discovery_never_resolves_credentials_or_exposes_configuration() {
    use apikit_rs::{
        object_storage::{
            s3::{S3Config, S3Credentials, S3Resource},
            ObjectStorage, StoragePolicy,
        },
        secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    };

    struct NeverResolve(Arc<AtomicUsize>);
    #[async_trait]
    impl SecretProvider for NeverResolve {
        async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(SecretError::Unavailable)
        }
    }

    let resolutions = Arc::new(AtomicUsize::new(0));
    let key = ResourceKey::<ObjectStorage>::new("files");
    let api = Api::new("Storage discovery").resource_key(
        &key,
        S3Resource::new(
            S3Config::new("private-discovery-bucket", "private-region")
                .with_endpoint("https://private-storage.example"),
            S3Credentials::new(
                SecretRef::parse("env:PRIVATE_ACCESS_KEY").unwrap(),
                SecretRef::parse("env:PRIVATE_SECRET_KEY").unwrap(),
            ),
            Arc::new(NeverResolve(resolutions.clone())),
            StoragePolicy {
                namespace: "private-namespace".into(),
                ..StoragePolicy::default()
            },
        ),
    );
    let inventory = api.inventory().unwrap();
    let encoded = inventory.to_string();
    assert_eq!(resolutions.load(Ordering::SeqCst), 0);
    assert_eq!(inventory["executed"], false);
    assert_eq!(inventory["resources"][0]["name"], "files");
    assert!(inventory["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|feature| feature["name"] == "object-storage-s3" && feature["compiled"] == true));
    for private in [
        "private-discovery-bucket",
        "private-region",
        "private-storage.example",
        "private-namespace",
        "PRIVATE_ACCESS_KEY",
        "PRIVATE_SECRET_KEY",
    ] {
        assert!(!encoded.contains(private));
    }
}

#[test]
fn plugin_diagnostics_preserve_codes_without_reflecting_registration_payloads() {
    for code in [
        "AK_PLUGIN_IDENTITY",
        "AK_PLUGIN_VERSION",
        "AK_PLUGIN_INTERFACE",
        "AK_PLUGIN_DEPENDENCY",
        "AK_PLUGIN_CAPABILITY",
        "AK_PLUGIN_FEATURE",
        "AK_PLUGIN_DUPLICATE",
        "AK_PLUGIN_REGISTRATION",
        "AK_PLUGIN_CAPACITY",
    ] {
        let diagnostics = AppError::Invalid(format!("plugins: {code}")).diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, code);
        assert_eq!(diagnostics[0].contract, "docs/PLUGINS.md");
        assert!(!diagnostics[0].remediation.is_empty());
    }
    let private = "plugin-provider-private-credential";
    let diagnostics = AppError::Invalid(format!("plugins: {private}")).diagnostics();
    assert_eq!(diagnostics[0].code, "AK_PLUGIN_REGISTRATION");
    assert!(!serde_json::to_string(&diagnostics)
        .unwrap()
        .contains(private));
}

#[test]
fn empty_plugin_catalogue_is_available_without_optional_feature_activation() {
    // CLI inspection must also compile when another dependency enables plugins
    // on the facade but the CLI's forwarding feature itself is disabled.
    assert_eq!(Api::new("No plugins").plugin_inventory(), json!([]));
}
