//! Combine facade discovery with the existing runner's actual case inventory.
use crate::{runner, Cli, RunnerError, TestSuite};
use apikit::Api;
use clap::{CommandFactory, ValueEnum};
use serde_json::{json, Value};

/// Projection is presentation only. The caller validates the complete facade
/// inventory and fixture suite before selecting any of these sections.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum Section {
    Endpoints,
    Operations,
    Resources,
    Features,
    Policies,
    Schemas,
    Tests,
    Runtime,
    Jobs,
    Events,
    Webhooks,
    Outbox,
    Plugins,
    Cli,
    Guides,
}

impl Section {
    fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Endpoints => &["endpoints", "grpc"],
            Self::Operations => &["operations"],
            Self::Resources => &["resources", "resource_start_order"],
            Self::Features => &["features"],
            Self::Policies => &["policies"],
            // Preserve the document root for every indexed schema and $ref.
            Self::Schemas => &["schemas", "openapi"],
            Self::Tests => &["tests"],
            Self::Runtime => &["runtime_configuration"],
            Self::Jobs => &["jobs"],
            Self::Events => &["events"],
            Self::Webhooks => &["webhooks"],
            Self::Outbox => &["outbox"],
            Self::Plugins => &["plugins", "plugin_interface_version"],
            Self::Cli => &["cli"],
            Self::Guides => &["guides"],
        }
    }
}

pub(crate) fn select(mut document: Value, sections: &[Section]) -> Value {
    if sections.is_empty() {
        return document;
    }
    let fields: std::collections::BTreeSet<_> = sections
        .iter()
        .flat_map(|section| section.fields().iter().copied())
        .chain(["api", "inventory_version", "executed"])
        .collect();
    // `extend` receives and returns the facade's JSON object. Keep this
    // defensive path total without creating an alternate validation result.
    if let Some(object) = document.as_object_mut() {
        object.retain(|key, _| fields.contains(key.as_str()));
        object.insert(
            "selection".into(),
            json!({
                "sections": Section::value_variants().iter()
                    .filter(|section| sections.contains(section))
                    .map(|section| section.to_possible_value().expect("visible section").get_name().to_owned())
                    .collect::<Vec<_>>(),
                "complete_inventory": false,
                "validation": "full_application_and_fixtures",
            }),
        );
    }
    document
}

pub(crate) fn extend(
    mut document: Value,
    api: &Api,
    suite: TestSuite,
    factory: bool,
    _services: &crate::RunnerServices,
) -> Result<Value, RunnerError> {
    let registered = suite
        .cases
        .iter()
        .map(|case| case.id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let inventory = runner::inventory(api, suite, true)?;
    #[cfg(feature = "grpc")]
    let inventory = {
        crate::grpc::validate_inventory(api, &inventory, _services)?;
        crate::grpc::complete_inventory(api, inventory, _services, true)?
    };
    if inventory.invalid_response_checks().is_some() {
        return Err(RunnerError::usage("invalid fixture response checks"));
    }
    let endpoints = runner::catalog(api);
    let mut tests = inventory
        .cases
        .iter()
        .map(|case| {
            let write_required = std::iter::once(&case.request)
                .chain(case.setup.iter().map(|step| &step.request))
                .chain(case.teardown.iter().map(|step| &step.request))
                .any(|request| !runner::request_read_only(&endpoints, request));
            #[cfg(any(feature = "websocket", feature = "sse"))]
            let exchange = _services.exchanges.get(&case.id);
            #[cfg(any(feature = "websocket", feature = "sse"))]
            let write_required =
                write_required || exchange.is_some_and(crate::RealtimeExchange::requires_write);
            let entry = json!({
                "id": case.id, "method": case.request.method,
                // Never disclose query values, concrete identifiers, body/header
                // values, skip text, credentials or assertion payloads.
                "path": runner::find_endpoint(&endpoints, &case.request.method, &case.request.path)
                    .map(|endpoint| endpoint.path.as_str()).unwrap_or("<unmatched>"),
                "expected": case.expected, "disabled": case.skip.is_some(),
                "negative": !(200..300).contains(&case.expected) && case.expected != 101,
                "declared_success": runner::find_endpoint(&endpoints, &case.request.method, &case.request.path)
                    .is_some_and(|endpoint| endpoint.success == case.expected),
                "source": if registered.contains(&case.id) { "fixture" } else { "smoke" },
                "depends_on": case.depends_on,
                "setup_steps": case.setup.len(), "teardown_steps": case.teardown.len(),
                "write_required": write_required,
                "assertions": {
                    "json": case.checks.json.len(), "headers": case.checks.headers.len(),
                    "explicit_schema": case.checks.schema.is_some(),
                },
            });
            #[cfg(any(feature = "websocket", feature = "sse"))]
            let entry = {
                let mut entry = entry;
                entry["exchange_registered"] = json!(exchange.is_some());
                entry
            };
            #[cfg(feature = "grpc")]
            let entry = {
                let mut entry = entry;
                if let Some(exchange) = _services.grpc_exchanges.get(&case.id) {
                    let report = exchange.pending_report();
                    entry["transport"] = json!("grpc");
                    entry["negative"] = json!(report.expected_code != 0);
                    entry["grpc"] = json!(report);
                }
                entry
            };
            entry
        })
        .collect::<Vec<_>>();
    tests.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    document["tests"] = json!({
        "fixture_version": inventory.fixture_version,
        "dependency_map_complete": inventory.dependency_map_complete,
        "isolation": if factory { "per_case" } else { "shared" },
        "isolation_attested": api.is_isolated_test(),
        "write_opt_in_required": true,
        "total": tests.len(), "cases": tests,
        "executed": false,
    });
    document["cli"] = json!({
        "report_version": crate::REPORT_VERSION,
        "commands": Cli::command().get_subcommands().map(|command| json!({
            "name": command.get_name(), "description": command.get_about().map(ToString::to_string),
        })).collect::<Vec<_>>(),
        "features": [
            {"name": "plugins", "compiled": cfg!(feature = "plugins")},
            {"name": "jobs", "compiled": cfg!(feature = "jobs")},
            {"name": "outbox", "compiled": cfg!(feature = "outbox")},
            {"name": "outbox-postgres", "compiled": cfg!(feature = "outbox-postgres")},
            {"name": "migrate-mysql", "compiled": cfg!(feature = "migrate-mysql")},
            {"name": "migrate-postgres", "compiled": cfg!(feature = "migrate-postgres")},
            {"name": "migrate-sqlite", "compiled": cfg!(feature = "migrate-sqlite")},
            {"name": "files", "compiled": cfg!(feature = "files")},
            {"name": "uploads", "compiled": cfg!(feature = "uploads")},
            {"name": "operations", "compiled": cfg!(feature = "operations")},
            {"name": "live", "compiled": cfg!(feature = "live")},
            {"name": "websocket", "compiled": cfg!(feature = "websocket")},
            {"name": "byte-streams", "compiled": cfg!(feature = "byte-streams")},
            {"name": "sse", "compiled": cfg!(feature = "sse")},
            {"name": "grpc", "compiled": cfg!(feature = "grpc")},
        ],
        "guide": "docs/AGENT-GUIDE.md",
        "discovery_sections": Section::value_variants().iter()
            .map(|section| section.to_possible_value().expect("visible section").get_name().to_owned())
            .collect::<Vec<_>>(),
    });
    document["guides"] = guides();
    Ok(document)
}

/// Public-documentation pointers are source-relative, not executable recipes or
/// a claim that compiled optional modules have been installed by the app.
fn guides() -> Value {
    json!([
        {"capability": "application", "guide": "docs/AGENT-GUIDE.md", "related_facade_features": [], "related_cli_features": []},
        {"capability": "resources_and_tasks", "guide": "docs/CORE-LIFECYCLE.md", "related_facade_features": [], "related_cli_features": []},
        {"capability": "composition", "guide": "docs/COMPOSITION.md", "related_facade_features": [], "related_cli_features": []},
        {"capability": "configuration_and_resilience", "guide": "docs/CONFIGURATION-RESILIENCE.md", "related_facade_features": [], "related_cli_features": []},
        {"capability": "typed_endpoints", "guide": "docs/ENDPOINT-MACROS.md", "related_facade_features": ["macros"], "related_cli_features": []},
        {"capability": "contracts_and_sdk", "guide": "docs/CONTRACT-TOOLING.md", "related_facade_features": [], "related_cli_features": []},
        {"capability": "typed_headers", "guide": "docs/AGENT-GUIDE.md", "related_facade_features": [], "related_cli_features": []},
        {"capability": "pagination", "guide": "docs/PAGINATION.md", "related_facade_features": [], "related_cli_features": []},
        {"capability": "errors_and_extractors", "guide": "docs/V0.2-GUIDE.md", "related_facade_features": [], "related_cli_features": []},
        {"capability": "error_formats", "guide": "docs/ERRORS.md", "related_facade_features": [], "related_cli_features": []},
        {"capability": "validation", "guide": "docs/CONTRACTS.md", "related_facade_features": ["schema-validation"], "related_cli_features": []},
        {"capability": "authentication", "guide": "docs/AUTHENTICATION.md", "related_facade_features": ["auth-api-key", "auth-jwt", "auth-oidc", "auth-oidc-client"], "related_cli_features": []},
        {"capability": "sql_and_data_cache", "guide": "docs/DATA-CACHE.md", "related_facade_features": ["postgres", "sqlite", "mysql", "sql-migrate", "cache-memory", "cache-redis", "cache-layered"], "related_cli_features": ["migrate-postgres", "migrate-sqlite", "migrate-mysql"]},
        {"capability": "sql_fixtures", "guide": "docs/SQL-FIXTURES.md", "related_facade_features": ["postgres", "sqlite"], "related_cli_features": []},
        {"capability": "traffic", "guide": "docs/TRAFFIC.md", "related_facade_features": ["rate-limit", "idempotency", "http-cache"], "related_cli_features": []},
        {"capability": "observability_audit_outbound", "guide": "docs/OBSERVABILITY-OUTBOUND.md", "related_facade_features": ["prometheus", "opentelemetry", "http-client"], "related_cli_features": []},
        {"capability": "files", "guide": "docs/FILES.md", "related_facade_features": ["files"], "related_cli_features": ["files"]},
        {"capability": "resumable_uploads", "guide": "docs/UPLOADS.md", "related_facade_features": ["uploads"], "related_cli_features": ["uploads"]},
        {"capability": "typed_operations", "guide": "docs/OPERATIONS.md", "related_facade_features": ["operations", "websocket"], "related_cli_features": ["operations", "websocket"]},
        {"capability": "live_streams", "guide": "docs/LIVE.md", "related_facade_features": ["live", "websocket"], "related_cli_features": ["live", "websocket"]},
        {"capability": "realtime", "guide": "docs/REALTIME.md", "related_facade_features": ["websocket", "sse"], "related_cli_features": ["websocket", "sse"]},
        {"capability": "byte-streams", "guide": "docs/E2-BYTE-TOOLING.md", "related_facade_features": ["byte-streams", "websocket"], "related_cli_features": ["byte-streams", "websocket"]},
        {"capability": "grpc", "guide": "docs/GRPC.md", "related_facade_features": ["grpc"], "related_cli_features": ["grpc"]},
        {"capability": "jobs", "guide": "docs/JOBS.md", "related_facade_features": ["jobs"], "related_cli_features": ["jobs"]},
        {"capability": "events_and_webhooks", "guide": "docs/EVENTS-WEBHOOKS.md", "related_facade_features": ["events", "webhooks"], "related_cli_features": []},
        {"capability": "outbox", "guide": "docs/OUTBOX.md", "related_facade_features": ["outbox", "outbox-postgres"], "related_cli_features": ["outbox", "outbox-postgres"]},
        {"capability": "object_storage", "guide": "docs/OBJECT-STORAGE.md", "related_facade_features": ["object-storage", "object-storage-s3"], "related_cli_features": []},
        {"capability": "plugins", "guide": "docs/PLUGINS.md", "related_facade_features": ["plugins"], "related_cli_features": ["plugins"]},
    ])
}

pub(crate) fn human(document: &Value) -> String {
    format!(
        "{} — static inventory v{}\n{} endpoints, {} operations, {} resources, {} schemas, {} test cases\n{} plugins, events configured: {}, {} webhook declarations\nCompiled features: {}\nTests: {}, isolation attested: {} (no tests executed)\nUse discover --json for complete contracts; check --json before execution.\nGuide: docs/AGENT-GUIDE.md",
        document["api"]["name"].as_str().unwrap_or("API"),
        document["inventory_version"],
        document["endpoints"].as_array().map_or(0, Vec::len),
        document["operations"].as_array().map_or(0, Vec::len),
        document["resources"].as_array().map_or(0, Vec::len),
        document["schemas"].as_array().map_or(0, Vec::len),
        document["tests"]["total"],
        document["plugins"].as_array().map_or(0, Vec::len),
        !document["events"].is_null(),
        document["webhooks"].as_array().map_or(0, Vec::len),
        document["features"].as_array().into_iter().flatten()
            .filter(|feature| feature["compiled"] == true)
            .filter_map(|feature| feature["name"].as_str()).collect::<Vec<_>>().join(", "),
        document["tests"]["isolation"].as_str().unwrap_or("shared"),
        document["tests"]["isolation_attested"],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FixtureStep, HeaderSource, RequestSpec, TestFixture};
    use apikit::{Access, Contract, Endpoint, HttpMethod};

    fn example() -> Value {
        let api = Api::new("Focused inventory").route(
            Endpoint::new(HttpMethod::Get, "/items/{id}", Access::Public, 200).contract(
                Contract::default().response_json(json!({
                    "type": "object", "properties": {"id": {"type": "integer"}}
                })),
            ),
            || async { "ok" },
        );
        extend(
            api.inventory().unwrap(),
            &api,
            TestSuite::new().case(
                TestFixture::new("item.read", RequestSpec::new("GET", "/items/7"), 200)
                    .assert_json("/id", json!(7)),
            ),
            true,
            &crate::RunnerServices::default(),
        )
        .unwrap()
    }

    #[test]
    fn focused_inventory_preserves_schema_root_and_explicit_scope() {
        let complete = example();
        assert_eq!(select(complete.clone(), &[]), complete);
        assert!(complete.get("selection").is_none());
        let selected = select(
            complete.clone(),
            &[Section::Tests, Section::Endpoints, Section::Tests],
        );
        assert_eq!(selected["tests"], complete["tests"]);
        assert_eq!(selected["endpoints"], complete["endpoints"]);
        assert_eq!(selected["api"], complete["api"]);
        assert_eq!(selected["inventory_version"], 1);
        assert_eq!(selected["executed"], false);
        assert_eq!(
            selected["selection"]["sections"],
            json!(["endpoints", "tests"])
        );
        assert_eq!(selected["selection"]["complete_inventory"], false);
        assert!(selected.get("resources").is_none());
        assert!(selected.get("openapi").is_none());
        let schemas = select(complete.clone(), &[Section::Schemas]);
        assert_eq!(schemas["openapi"], complete["openapi"]);
        for schema in schemas["schemas"].as_array().unwrap() {
            assert_eq!(
                schemas["openapi"].pointer(schema["location"].as_str().unwrap()),
                Some(&schema["schema"])
            );
        }
        let resources = select(complete.clone(), &[Section::Resources]);
        assert_eq!(
            resources["resource_start_order"],
            complete["resource_start_order"]
        );
        let plugins = select(complete.clone(), &[Section::Plugins]);
        assert_eq!(plugins["plugins"], complete["plugins"]);
        assert_eq!(
            plugins.get("plugin_interface_version"),
            complete.get("plugin_interface_version")
        );
    }

    #[test]
    fn guide_catalogue_uses_real_features_and_existing_public_documents() {
        let document = example();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        for guide in document["guides"].as_array().unwrap() {
            assert!(root.join(guide["guide"].as_str().unwrap()).is_file());
            for (key, inventory) in [
                ("related_facade_features", &document["features"]),
                ("related_cli_features", &document["cli"]["features"]),
            ] {
                for feature in guide[key].as_array().unwrap() {
                    assert!(
                        inventory
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|entry| entry["name"] == *feature),
                        "unknown feature {feature} in {}",
                        guide["capability"]
                    );
                }
            }
        }
    }

    #[test]
    fn discovery_uses_runner_cases_and_omits_request_and_assertion_secrets() {
        let api = Api::new("Inventory").route(
            Endpoint::new(HttpMethod::Get, "/items/{id}", Access::Public, 200)
                .contract(Contract::default().response_json(json!({"type": "object"}))),
            || async { "ok" },
        );
        let secret = "INVENTORY_PRIVATE_TOKEN";
        let mut request = RequestSpec::new("GET", format!("/items/secret-id?token={secret}"));
        request.headers.insert(
            "authorization".into(),
            HeaderSource::Env { env: secret.into() },
        );
        let mut case = TestFixture::new("items.one", request, 200);
        case.checks.json.insert("/secret".into(), json!(secret));
        case.teardown.push(FixtureStep::new(
            RequestSpec::new("DELETE", "/items/secret-id"),
            204,
        ));
        let document = extend(
            api.inventory().unwrap(),
            &api,
            TestSuite::new().case(case),
            true,
            &crate::RunnerServices::default(),
        )
        .unwrap();
        let text = document.to_string();
        assert!(!text.contains(secret));
        assert!(!text.contains("secret-id"));
        let case = &document["tests"]["cases"][0];
        assert_eq!(case["id"], "items.one");
        assert_eq!(case["path"], "/items/{id}");
        assert_eq!(case["write_required"], true);
        assert_eq!(case["teardown_steps"], 1);
        assert_eq!(document["tests"]["isolation_attested"], false);
        assert_eq!(document["tests"]["executed"], false);
    }

    #[test]
    fn redirect_success_is_additive_to_legacy_negative_and_requires_write() {
        let api = Api::new("Protocol inventory").route(
            Endpoint::new(HttpMethod::Get, "/login", Access::Public, 303)
                .contract(Contract::default().redirect().protocol_transition()),
            || async { apikit::axum::response::Redirect::to("/complete") },
        );
        let suite = TestSuite::new().case(TestFixture::new(
            "login",
            RequestSpec::new("GET", "/login"),
            303,
        ));
        let document = extend(
            api.inventory().unwrap(),
            &api,
            suite,
            true,
            &crate::RunnerServices::default(),
        )
        .unwrap();
        let case = &document["tests"]["cases"][0];
        assert_eq!(case["negative"], true);
        assert_eq!(case["declared_success"], true);
        assert_eq!(case["write_required"], true);
    }

    #[test]
    fn cli_extension_retains_plugin_catalogue_and_reports_feature_compilation() {
        let api = Api::new("Plugin inventory");
        let mut inventory = api.inventory().unwrap();
        // The CLI extends the facade's authoritative catalogue instead of
        // discovering, loading or instantiating plugins a second time.
        let plugins = json!([{"id": "example.catalog", "version": "1.0.0"}]);
        inventory["plugins"] = plugins.clone();
        inventory["plugin_interface_version"] = json!(1);
        let document = extend(
            inventory,
            &api,
            TestSuite::new(),
            false,
            &crate::RunnerServices::default(),
        )
        .unwrap();
        assert_eq!(document["plugins"], plugins);
        assert_eq!(document["plugin_interface_version"], 1);
        assert_eq!(document["executed"], false);
        let feature = document["cli"]["features"]
            .as_array()
            .unwrap()
            .iter()
            .find(|feature| feature["name"] == "plugins")
            .unwrap();
        assert_eq!(feature["compiled"], cfg!(feature = "plugins"));
        assert!(human(&document).contains("1 plugins"));
    }
}
