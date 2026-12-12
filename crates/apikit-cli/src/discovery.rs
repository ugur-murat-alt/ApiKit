//! Combine facade discovery with the existing runner's actual case inventory.
use crate::{runner, Cli, RunnerError, TestSuite};
use apikit::Api;
use clap::CommandFactory;
use serde_json::{json, Value};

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
    let endpoints = api.endpoints();
    let mut tests = inventory
        .cases
        .iter()
        .map(|case| {
            let write_required = std::iter::once(&case.request)
                .chain(case.setup.iter().map(|step| &step.request))
                .chain(case.teardown.iter().map(|step| &step.request))
                .any(|request| !matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS"));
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
            {"name": "websocket", "compiled": cfg!(feature = "websocket")},
            {"name": "sse", "compiled": cfg!(feature = "sse")},
            {"name": "grpc", "compiled": cfg!(feature = "grpc")},
        ],
        "guide": "docs/AGENT-GUIDE.md",
    });
    Ok(document)
}

pub(crate) fn human(document: &Value) -> String {
    format!(
        "{} — static inventory v{}\n{} endpoints, {} resources, {} schemas, {} test cases\n{} plugins, events configured: {}, {} webhook declarations\nCompiled features: {}\nTests: {}, isolation attested: {} (no tests executed)\nUse discover --json for complete contracts; check --json before execution.\nGuide: docs/AGENT-GUIDE.md",
        document["api"]["name"].as_str().unwrap_or("API"),
        document["inventory_version"],
        document["endpoints"].as_array().map_or(0, Vec::len),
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
