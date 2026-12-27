//! Read-only, versioned discovery and safe diagnostics over existing contracts.
//! Compiled features are capabilities, not proof that an application installed them.
use crate::AppError;
use apikit_core::{LifecycleError, ProbeStatus, StopFailure};
use serde::Serialize;
use serde_json::{json, Value};

pub const INVENTORY_VERSION: u32 = 1;

/// A stable machine code and an actionable, non-sensitive explanation.
/// Backend error strings, connection settings and secret references are omitted.
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: &'static str,
    pub contract: &'static str,
    pub remediation: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
}

impl Diagnostic {
    pub const fn new(
        code: &'static str,
        message: &'static str,
        contract: &'static str,
        remediation: &'static str,
    ) -> Self {
        Self {
            code,
            message,
            contract,
            remediation,
            subject: None,
        }
    }

    /// Attach a registered route, resource name or fixture ID, never a request
    /// value, arbitrary driver error or connection string.
    pub fn subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if let Some(subject) = &self.subject {
            write!(f, " ({subject})")?;
        }
        write!(
            f,
            "\n  Fix: {}\n  Contract: {}",
            self.remediation, self.contract
        )
    }
}

impl AppError {
    /// Explain the existing validator's result without exposing its free-form
    /// payload. No parallel configuration validation or error enum is introduced.
    /// Compound failures retain both the initial and cleanup diagnostics.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        match self {
            Self::BuildCleanup { initial, cleanup }
            | Self::ShutdownCleanup { initial, cleanup } => {
                let mut result = initial.diagnostics();
                result.extend(cleanup.diagnostics());
                result
            }
            Self::Invalid(message) => vec![configuration_diagnostic(message, false)],
            // Unlike the message above, both parts are this crate's own words
            // about a registered name.
            Self::InvalidAt { subject, reason } => {
                vec![
                    configuration_diagnostic(reason, subject.starts_with("operation "))
                        .subject(format!("{subject}: {reason}")),
                ]
            }
            Self::Lifecycle(LifecycleError::InvalidGraph(message)) => {
                let (code, detail, fix) = if message.starts_with("duplicate resource:") {
                    ("AK_RESOURCE_DUPLICATE", "Resource names must be unique.", "Give each ResourceSpec a unique name and update its dependencies.")
                } else if message.contains(" depends on unknown ") {
                    ("AK_RESOURCE_DEPENDENCY", "A resource dependency is not registered.", "Register the named dependency before build, or correct depends_on; do not remove a required dependency to hide the failure.")
                } else if message == "dependency cycle" {
                    ("AK_RESOURCE_CYCLE", "Resource dependencies contain a cycle.", "Remove the dependency cycle; startup and reverse cleanup require a DAG.")
                } else {
                    ("AK_RESOURCE_GRAPH", "Resource graph configuration is invalid.", "Check unique nonempty names, 1..=64 parallelism, positive bounded timeouts, and explicit recovery budgets.")
                };
                vec![Diagnostic::new(code, detail, "docs/CORE-LIFECYCLE.md", fix)]
            }
            Self::Lifecycle(LifecycleError::Startup { name, rollback }) => {
                let mut result = vec![Diagnostic::new(
                    "AK_RESOURCE_START", "A required resource could not start.",
                    "docs/CORE-LIFECYCLE.md",
                    "Check the named resource's local configuration, credential provider and dependency availability, then rerun doctor.",
                ).subject(name.clone())];
                result.extend(resource_cleanup_diagnostics(rollback));
                result
            }
            Self::Lifecycle(LifecycleError::StartupDeadline { rollback })
            | Self::Lifecycle(LifecycleError::StartupCancelled { rollback }) => {
                let mut result = vec![Diagnostic::new(
                    "AK_START_INTERRUPTED", "Resource startup was cancelled or exceeded its deadline.",
                    "docs/CORE-LIFECYCLE.md",
                    "Inspect dependency availability and bounded startup work; confirm rollback before retrying a disposable environment.",
                )];
                result.extend(resource_cleanup_diagnostics(rollback));
                result
            }
            Self::Lifecycle(LifecycleError::CoordinatorUnavailable) => vec![Diagnostic::new(
                "AK_LIFECYCLE_UNAVAILABLE", "The resource lifecycle coordinator is unavailable.",
                "docs/CORE-LIFECYCLE.md", "Keep the Tokio runtime alive through explicit startup and shutdown; inspect task failures.",
            )],
            Self::Io(_) => vec![Diagnostic::new(
                "AK_IO", "An application I/O operation failed.", "docs/CLI-RUNNER.md",
                "Check local filesystem permissions and listener availability. Use redacted application logs for backend details.",
            )],
            Self::Shutdown(failures) if !failures.is_empty() => {
                resource_cleanup_diagnostics(failures).collect()
            }
            Self::Shutdown(_) | Self::DrainTimeout { .. } | Self::TaskShutdown(_) => {
                vec![cleanup_diagnostic()]
            }
        }
    }
}

/// `message` may come from an application, so it selects the diagnostic and is
/// never part of it. `operation` tells that it is about a typed operation.
fn configuration_diagnostic(message: &str, operation: bool) -> Diagnostic {
    if let Some(code) = message.strip_prefix("plugins: ") {
        return plugin_diagnostic(code);
    }
    let (code, detail, contract, fix) = if message.contains("byte stream")
        || message.contains("byte contract")
        || message.contains("HTTP byte")
        || message.contains("byte capacity")
        || message.contains("upload/download working windows")
        || message.starts_with("protected byte")
    {
        ("AK_BYTE_STREAM_CONTRACT", "The byte stream contract or its composition is invalid.", "docs/E2-BYTE-STREAMS.md", "Enable byte-streams, configure byte capacity and finite byte/chunk/buffer bounds, and declare opaque request/response contracts. Keep JSON schemas on JSON representations; remove incompatible body aggregation, HTTP caching or idempotency from this stream route.")
    } else if message.starts_with("invalid outbox")
        || message.starts_with("outbox storage")
        || message.starts_with("outbox resource")
    {
        ("AK_OUTBOX_CONFIGURATION", "The outbox registration, storage binding or bounded dispatch policy is invalid.", "docs/OUTBOX.md", "Register the typed storage resource and unique named destinations; check batch/worker limits and lease, delivery and storage budgets. Apply schema migrations explicitly before dispatch.")
    } else if message.starts_with("invalid event") || message.starts_with("event consumers") {
        ("AK_EVENT_CONFIGURATION", "The event bus contract or consumer startup is invalid.", "docs/EVENTS-WEBHOOKS.md", "Check event type/version declarations, unique handler names, bounded policies and a fresh bus per application instance.")
    } else if message == "event workers exceed application task capacity" {
        ("AK_EVENT_TASK_CAPACITY", "Event consumers exceed the shared application task capacity.", "docs/EVENTS-WEBHOOKS.md", "Reduce event consumer concurrency or raise LifecycleConfig.max_background_tasks explicitly; health polling uses one slot in the same supervisor.")
    } else if message == "combined background workers exceed application task capacity" {
        ("AK_BACKGROUND_TASK_CAPACITY", "Installed background workers exceed the shared application task capacity.", "docs/CORE-LIFECYCLE.md", "Sum job workers, event consumers, outbox workers and the health polling slot; reduce their concurrency or raise LifecycleConfig.max_background_tasks explicitly, retaining capacity for dynamic gRPC work.")
    } else if message.starts_with("invalid webhook") || message.starts_with("duplicate webhook") {
        ("AK_WEBHOOK_CONTRACT", "A webhook declaration is invalid or duplicated.", "docs/EVENTS-WEBHOOKS.md", "Register each sender or verifier contract once, using a unique static name per direction and valid bounded policies.")
    } else if message == "invalid request resource limits"
        || message == "invalid application lifecycle limits"
        || message.starts_with("policy timeout")
        || message.starts_with("policy concurrency")
        || message.starts_with("endpoint timeout")
        || message.starts_with("endpoint concurrency")
        || message.starts_with("endpoint body")
    {
        ("AK_POLICY_LIMIT", "A configured budget is zero, out of range or wider than its parent.", "docs/V0.2-GUIDE.md", "Use positive bounded Config/LifecycleConfig values; policy and endpoint limits may only tighten their parent.")
    } else if message.starts_with("jobs:") {
        (
            "AK_JOB_CONFIG",
            "The job catalogue or its bounded execution policy is invalid.",
            "docs/JOBS.md",
            "Use unique typed job names, finite queue/worker/timeout limits and explicit repeatability for retry; reserve enough application task slots for workers and health polling.",
        )
    } else if message.starts_with("unknown policy:") {
        (
            "AK_POLICY_MISSING",
            "An endpoint names an unregistered policy.",
            "docs/V0.2-GUIDE.md",
            "Register the PolicyProfile with Api::policy or correct the endpoint's policy name.",
        )
    } else if message.starts_with("access mismatch for policy") {
        (
            "AK_POLICY_ACCESS",
            "Endpoint and named policy declare different access requirements.",
            "docs/AUTHENTICATION.md",
            "Make endpoint and profile access agree without weakening the required authorization.",
        )
    } else if message.starts_with("protected endpoint without authorizer")
        || message.starts_with("protected operations")
    {
        ("AK_AUTH_PROVIDER", "A protected endpoint has no verifier or authorizer.", "docs/AUTHENTICATION.md", "Install the intended Authenticator or compatible Authorizer; keep the protected Access declaration.")
    } else if message.starts_with("principal policy requires")
        || message.starts_with("resource policy requires")
        || message.contains("security scheme")
        || message.contains("security declaration")
    {
        ("AK_AUTH_CONTRACT", "Authentication metadata and the runtime policy are incompatible.", "docs/AUTHENTICATION.md", "Use a protected route with the matching verifier, and supply authoritative domain resource context for resource policies.")
    } else if message.starts_with("duplicate endpoint:")
        || message.starts_with("conflicting route shapes:")
        || message.starts_with("reserved route:")
        || message.starts_with("unsupported route path:")
    {
        ("AK_ROUTE_CONFLICT", "A route is invalid, duplicated, ambiguous or reserved.", "docs/ENDPOINT-MACROS.md", "Use unique method/path declarations with static or named-capture segments; /health/live and /health/ready are reserved.")
    } else if message.starts_with("smoke fixture") {
        ("AK_FIXTURE_ROUTE", "A smoke request does not select its declared endpoint.", "docs/CLI-RUNNER.md", "Use a concrete path that resolves to this endpoint and does not select a more specific route.")
    } else if message.contains("header contract") || message.contains("request header") {
        ("AK_HEADER_CONTRACT", "A typed request-header declaration is invalid.", "docs/CONTRACT-TOOLING.md", "Register headers on an existing route using unique allowed names and a bounded string-wire HeaderSpec; keep authentication in the verifier.")
    } else if message.contains("schema")
        || message.contains("contract")
        || message.contains("operation")
        || operation
        || message.contains("deprecation")
        || message.contains("version")
        || message.starts_with("expected success")
    {
        ("AK_CONTRACT_INVALID", "The registered API contract is invalid or unsupported.", "docs/CONTRACT-TOOLING.md", "Check unique operation IDs, status/media schemas, local schema references, path/query types and version/deprecation declarations.")
    } else {
        ("AK_CONFIG_INVALID", "Application configuration did not satisfy its static contract.", "docs/ARCHITECTURE.md", "Inspect the registered configuration and adapter check implementation; do not print secrets or disable the failing check.")
    };
    Diagnostic::new(code, detail, contract, fix)
}

fn plugin_diagnostic(code: &str) -> Diagnostic {
    let (code, message, remediation) = match code {
        "AK_PLUGIN_IDENTITY" => (
            "AK_PLUGIN_IDENTITY",
            "The plugin identity or declared metadata is invalid.",
            "Use a bounded public plugin identifier and static metadata; keep credentials and runtime configuration out of the manifest.",
        ),
        "AK_PLUGIN_VERSION" => (
            "AK_PLUGIN_VERSION",
            "The plugin version or APIKit compatibility requirement is invalid or incompatible.",
            "Declare a valid plugin version and an APIKit requirement matching the compiled host; do not bypass the compatibility check.",
        ),
        "AK_PLUGIN_INTERFACE" => (
            "AK_PLUGIN_INTERFACE",
            "The plugin interface version is incompatible with this host.",
            "Rebuild the plugin against the supported static Plugin interface and declare its matching interface version.",
        ),
        "AK_PLUGIN_DEPENDENCY" => (
            "AK_PLUGIN_DEPENDENCY",
            "A required plugin is absent, incompatible or not registered first.",
            "Register dependencies explicitly before their consumers with compatible versions; remove cycles instead of weakening requirements.",
        ),
        "AK_PLUGIN_CAPABILITY" => (
            "AK_PLUGIN_CAPABILITY",
            "A plugin contribution does not match its declared capabilities.",
            "Declare each capability actually used by plugin registration and use its typed registrar method.",
        ),
        "AK_PLUGIN_FEATURE" => (
            "AK_PLUGIN_FEATURE",
            "A plugin requires a Cargo feature that is not compiled into the host.",
            "Enable the explicitly required optional feature in the application, or omit that plugin; compilation does not activate a plugin automatically.",
        ),
        "AK_PLUGIN_DUPLICATE" => (
            "AK_PLUGIN_DUPLICATE",
            "A plugin identity or singleton application mechanism is already registered.",
            "Register each plugin identity once and preserve the existing authenticator, authorizer, metrics, jobs, outbox or event bus; coordinate singleton configuration explicitly in the host.",
        ),
        "AK_PLUGIN_CAPACITY" => (
            "AK_PLUGIN_CAPACITY",
            "The plugin catalogue or a manifest exceeds its bounded capacity.",
            "Reduce the number or size of plugin declarations and dependencies; keep registration metadata finite.",
        ),
        _ => (
            "AK_PLUGIN_REGISTRATION",
            "Static plugin registration failed.",
            "Inspect the plugin's typed registration and existing resource, policy and route contracts; keep registration free of I/O and detached tasks.",
        ),
    };
    Diagnostic::new(code, message, "docs/PLUGINS.md", remediation)
}

pub fn cleanup_diagnostic() -> Diagnostic {
    Diagnostic::new(
        "AK_CLEANUP_FAILED", "Application cleanup failed or exceeded its deadline.",
        "docs/CORE-LIFECYCLE.md",
        "Inspect owned tasks and resource stop operations; confirm disposable resource cleanup before rerunning. Do not treat timed-out writes as rolled back.",
    )
}

fn resource_cleanup_diagnostics(failures: &[StopFailure]) -> impl Iterator<Item = Diagnostic> + '_ {
    failures
        .iter()
        .map(|failure| cleanup_diagnostic().subject(failure.name.clone()))
}

/// A successful startup alone is not a successful health probe.
pub fn health_diagnostic(status: ProbeStatus) -> Option<Diagnostic> {
    let (code, message, fix) = match status {
        ProbeStatus::Healthy => return None,
        ProbeStatus::Unprobed => ("AK_HEALTH_UNPROBED", "The resource has no current positive health observation.", "Implement Resource::health for this adapter and rerun doctor; startup evidence alone is incomplete."),
        ProbeStatus::TimedOut => ("AK_HEALTH_TIMEOUT", "The resource health probe exceeded its deadline.", "Check the dependency and bounded health operation; keep a finite health_timeout."),
        ProbeStatus::DependencyUnavailable => ("AK_HEALTH_DEPENDENCY", "A resource dependency is unavailable.", "Inspect the dependency's diagnostic first; rerun doctor after it has recovered."),
        ProbeStatus::StartupFailed => ("AK_HEALTH_STARTUP", "This resource failed during startup.", "Check the resource configuration and dependency availability; optional startup failure is not healthy."),
        ProbeStatus::Unhealthy => ("AK_HEALTH_UNHEALTHY", "The resource reported unhealthy.", "Inspect redacted adapter logs and dependency state; repair the dependency before rerunning doctor."),
    };
    Some(Diagnostic::new(
        code,
        message,
        "docs/CORE-LIFECYCLE.md",
        fix,
    ))
}

/// A configured credential that `Authenticator::check_credentials` refused.
pub fn credential_diagnostic(defect: &crate::auth::CredentialDefect) -> Diagnostic {
    let (code, message, fix) = if defect.unavailable {
        (
            "AK_CREDENTIAL_UNAVAILABLE",
            "A configured credential cannot be read, so it is unchecked.",
            "Provide the secret in this environment, then rerun doctor.",
        )
    } else {
        ("AK_CREDENTIAL_UNUSABLE", "No request can succeed with a configured credential.", "Correct the value behind the credential in its secret provider, then rerun doctor. The code is not the cause.")
    };
    Diagnostic::new(code, message, "docs/AUTHENTICATION.md", fix).subject(defect.to_string())
}

/// Complete Cargo feature names, checked against the manifest by a regression.
/// `compiled` reflects Cargo feature unification in the current application.
pub fn features() -> Vec<Value> {
    macro_rules! describe {
        ($($name:literal),+ $(,)?) => {
            vec![$(json!({"name": $name, "compiled": cfg!(feature = $name)})),+]
        };
    }
    describe!(
        "auth-api-key",
        "auth-jwt",
        "auth-oidc",
        "auth-oidc-client",
        "byte-streams",
        "cache",
        "cache-layered",
        "cache-memory",
        "cache-redis",
        "default",
        "events",
        "files",
        "grpc",
        "http-cache",
        "http-client",
        "idempotency",
        "jobs",
        "macros",
        "mysql",
        "object-storage",
        "object-storage-s3",
        "opentelemetry",
        "operations",
        "live",
        "outbox",
        "outbox-postgres",
        "plugins",
        "postgres",
        "prometheus",
        "rate-limit",
        "schema-validation",
        "sql-migrate",
        "sqlite",
        "traffic",
        "sse",
        "uploads",
        "websocket",
        "websocket-compression",
        "webhooks",
    )
}

/// Schemas are indexed by their JSON Pointer in this exact OpenAPI document.
/// References retain that document as their root; no second schema registry is built.
pub(crate) fn schemas(document: &Value) -> Vec<Value> {
    fn token(value: &str) -> String {
        value.replace('~', "~0").replace('/', "~1")
    }
    let mut result = Vec::new();
    if let Some(components) = document
        .pointer("/components/schemas")
        .and_then(Value::as_object)
    {
        for (name, schema) in components {
            result.push(json!({"location": format!("/components/schemas/{}", token(name)), "kind": "component", "schema": schema}));
        }
    }
    if let Some(paths) = document.get("paths").and_then(Value::as_object) {
        for (path, methods) in paths {
            if let Some(methods) = methods.as_object() {
                for (method, operation) in methods {
                    let base = format!("/paths/{}/{method}", token(path));
                    if let Some(parameters) = operation.get("parameters").and_then(Value::as_array)
                    {
                        for (index, parameter) in parameters.iter().enumerate() {
                            if let Some(schema) = parameter.get("schema") {
                                result.push(json!({"location": format!("{base}/parameters/{index}/schema"), "kind": parameter["in"], "schema": schema}));
                            }
                        }
                    }
                    if let Some(content) = operation
                        .pointer("/requestBody/content")
                        .and_then(Value::as_object)
                    {
                        for (media, value) in content {
                            if let Some(schema) = value.get("schema") {
                                result.push(json!({"location": format!("{base}/requestBody/content/{}/schema", token(media)), "kind": "request_body", "schema": schema}));
                            }
                        }
                    }
                    if let Some(responses) = operation.get("responses").and_then(Value::as_object) {
                        for (status, response) in responses {
                            if let Some(headers) =
                                response.get("headers").and_then(Value::as_object)
                            {
                                for (name, value) in headers {
                                    if let Some(schema) = value.get("schema") {
                                        result.push(json!({"location": format!("{base}/responses/{status}/headers/{}/schema", token(name)), "kind": "response_header", "schema": schema}));
                                    }
                                }
                            }
                            if let Some(content) =
                                response.get("content").and_then(Value::as_object)
                            {
                                for (media, value) in content {
                                    if let Some(schema) = value.get("schema") {
                                        result.push(json!({"location": format!("{base}/responses/{status}/content/{}/schema", token(media)), "kind": "response_body", "schema": schema}));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    result.sort_by(|a, b| a["location"].as_str().cmp(&b["location"].as_str()));
    result
}
