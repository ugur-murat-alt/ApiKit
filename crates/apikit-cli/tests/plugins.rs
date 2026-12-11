#![cfg(feature = "plugins")]

use apikit::{
    plugins::{
        Plugin, PluginCapability, PluginDependency, PluginError, PluginManifest, PluginRegistrar,
    },
    prelude::*,
};
use apikit_cli::run_from;
use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[derive(Default)]
struct Counts {
    registrations: AtomicUsize,
    starts: AtomicUsize,
    probes: AtomicUsize,
    stops: AtomicUsize,
}

#[derive(Clone, Copy)]
enum Outcome {
    Healthy,
    Unprobed,
    Unhealthy,
    StartupFailed,
    CleanupFailed,
}

struct OwnedResource {
    counts: Arc<Counts>,
    outcome: Outcome,
}

#[async_trait]
impl Resource for OwnedResource {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.counts.starts.fetch_add(1, Ordering::SeqCst);
        if matches!(self.outcome, Outcome::StartupFailed) {
            Err(ResourceError)
        } else {
            Ok(())
        }
    }

    async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
        self.counts.probes.fetch_add(1, Ordering::SeqCst);
        match self.outcome {
            Outcome::Unprobed => Ok(None),
            Outcome::Unhealthy => Err(ResourceError),
            _ => Ok(Some(())),
        }
    }

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        self.counts.stops.fetch_add(1, Ordering::SeqCst);
        if matches!(self.outcome, Outcome::CleanupFailed) {
            Err(ResourceError)
        } else {
            Ok(())
        }
    }
}

struct OwnedPlugin {
    manifest: PluginManifest,
    counts: Arc<Counts>,
    outcome: Outcome,
}

impl Plugin for OwnedPlugin {
    fn manifest(&self) -> PluginManifest {
        self.manifest.clone()
    }

    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError> {
        self.counts.registrations.fetch_add(1, Ordering::SeqCst);
        registration.resource(ResourceSpec::new(
            "plugin-resource",
            OwnedResource {
                counts: self.counts,
                outcome: self.outcome,
            },
        ))
    }
}

fn manifest() -> PluginManifest {
    PluginManifest::new("test.lifecycle", "1.0.0", "^0.3.0")
        .capability(PluginCapability::Resource)
}

fn app(counts: &Arc<Counts>, outcome: Outcome) -> Api {
    Api::new("Plugin CLI ownership").plugin(OwnedPlugin {
        manifest: manifest(),
        counts: counts.clone(),
        outcome,
    })
}

#[tokio::test]
async fn discovery_and_check_never_start_or_probe_plugin_resources() {
    let counts = Arc::new(Counts::default());
    for command in ["discover", "check"] {
        assert_eq!(
            run_from(
                app(&counts, Outcome::Healthy),
                ["app", command, "--json"],
            )
            .await,
            0
        );
    }
    assert_eq!(counts.registrations.load(Ordering::SeqCst), 2);
    assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
    assert_eq!(counts.probes.load(Ordering::SeqCst), 0);
    assert_eq!(counts.stops.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn invalid_plugins_reject_every_inspection_command_before_host_resource_io() {
    let incompatible = [
        (
            manifest().dependency(PluginDependency::new("test.missing", "^1.0.0")),
            "AK_PLUGIN_DEPENDENCY",
        ),
        (
            PluginManifest::new("test.lifecycle", "1.0.0", ">=99.0.0")
                .capability(PluginCapability::Resource),
            "AK_PLUGIN_VERSION",
        ),
        (manifest().interface_version(99), "AK_PLUGIN_INTERFACE"),
    ];
    for (manifest, diagnostic) in incompatible {
        let counts = Arc::new(Counts::default());
        for command in ["discover", "check", "doctor"] {
            let api = Api::new("Invalid plugin")
                .resource(ResourceSpec::new(
                    "host-resource",
                    OwnedResource {
                        counts: counts.clone(),
                        outcome: Outcome::Healthy,
                    },
                ))
                .plugin(OwnedPlugin {
                    manifest: manifest.clone(),
                    counts: counts.clone(),
                    outcome: Outcome::Healthy,
                });
            assert_eq!(api.check().unwrap_err().diagnostics()[0].code, diagnostic);
            assert_eq!(run_from(api, ["app", command, "--json"]).await, 1);
        }
        assert_eq!(counts.registrations.load(Ordering::SeqCst), 0);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
        assert_eq!(counts.probes.load(Ordering::SeqCst), 0);
        assert_eq!(counts.stops.load(Ordering::SeqCst), 0);
    }
}

struct IgnoredDenial(Arc<Counts>);

impl Plugin for IgnoredDenial {
    fn manifest(&self) -> PluginManifest {
        PluginManifest::new("test.ignored-denial", "1.0.0", "^0.3.0")
    }

    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError> {
        let _ = registration.resource(ResourceSpec::new(
            "denied-resource",
            OwnedResource {
                counts: self.0,
                outcome: Outcome::Healthy,
            },
        ));
        Ok(())
    }
}

#[tokio::test]
async fn ignored_registration_denial_cannot_make_cli_check_or_doctor_succeed() {
    let counts = Arc::new(Counts::default());
    for command in ["check", "doctor"] {
        let api = Api::new("Ignored denial").plugin(IgnoredDenial(counts.clone()));
        assert_eq!(
            api.check().unwrap_err().diagnostics()[0].code,
            "AK_PLUGIN_CAPABILITY"
        );
        assert_eq!(run_from(api, ["app", command, "--json"]).await, 1);
    }
    assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn doctor_preserves_resource_health_and_cleanup_exit_semantics() {
    for (outcome, exit) in [
        (Outcome::Healthy, 0),
        (Outcome::Unprobed, 2),
        (Outcome::Unhealthy, 1),
        (Outcome::StartupFailed, 3),
        (Outcome::CleanupFailed, 3),
    ] {
        let counts = Arc::new(Counts::default());
        assert_eq!(
            run_from(app(&counts, outcome), ["app", "doctor", "--json"]).await,
            exit
        );
        assert_eq!(counts.registrations.load(Ordering::SeqCst), 1);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
        let started = usize::from(!matches!(outcome, Outcome::StartupFailed));
        assert_eq!(counts.probes.load(Ordering::SeqCst), started);
        assert_eq!(counts.stops.load(Ordering::SeqCst), started);
    }
}
