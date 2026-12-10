# Configuration, secrets and resilience

An opt-in increment (ADR 0008). Existing API construction and adapters remain valid; this is not a mandatory middleware, live reload system or universal retry layer.

## Typed startup configuration

Choose a profile explicitly. Use a JSON file such as:

```json
{
  "base": {
    "request_timeout_ms": 10000,
    "max_concurrent_requests": 64,
    "max_body_bytes": 1048576,
    "dependencies": {
      "catalog": {
        "max_in_flight": 16,
        "attempt_timeout_ms": 750,
        "retry": {"max_attempts": 3, "initial_backoff_ms": 50, "max_backoff_ms": 250},
        "circuit": {"failure_threshold": 4, "cooldown_ms": 5000}
      }
    },
    "secrets": {"catalog_token": "env:CATALOG_TOKEN"}
  },
  "dev": {"max_concurrent_requests": 32},
  "test": {"request_timeout_ms": 2000},
  "prod": {}
}
```

Precedence: selected profile defaults → base file → selected profile patch → allowlisted environment. Maps (dependencies/secrets) replace entirely; repeat intended entries in a higher layer or use an empty map to clear them. There is no deep merge. Dependency policy fields have explicit defaults; no dependency is registered by default. File limit is 256 KiB, each override 64 KiB. Unknown fields and malformed typed values fail; validate effective settings, not unselected profile ranges. File read is synchronous explicit startup work; do not invoke it on a latency-sensitive async request.

| Environment variable | Value |
|---|---|
| APIKIT_PROFILE | dev/test/prod, required only by load_from_environment |
| APIKIT_REQUEST_TIMEOUT_MS | positive integer milliseconds |
| APIKIT_MAX_CONCURRENT_REQUESTS | positive integer |
| APIKIT_MAX_BODY_BYTES | positive integer |
| APIKIT_DEPENDENCIES_JSON | complete JSON object of named policies |
| APIKIT_SECRET_REFS_JSON | complete JSON object of alias → reference, not secret values |

```rust
use apikit::{Api, Config};
use apikit::configuration::{ConfigurationManager, Profile};
use apikit::resilience::ResilienceResource;
use apikit::core::ResourceSpec;
use std::path::Path;

let settings = ConfigurationManager::load(Profile::Prod, Some(Path::new("apikit.json")))?;
let config = Config::try_from(&settings)?;
let resilience = ResilienceResource::new(settings.dependencies.clone())?;
let api = Api::new("Catalog")
    .config(config)
    .resource(ResourceSpec::new("resilience", resilience));
# Ok::<(), Box<dyn std::error::Error>>(())
```

For a real driver, register the driver separately and declare .depends_on("driver-name") on the resilience resource spec. Graph reverse cleanup then closes and drains the manager before driver stop while budgets remain. This ordering does not automatically cancel work outside the manager; own/join app tasks before driver shutdown.

## Dependency operations

```rust
use apikit::resilience::{AttemptError, OperationMode, ResilienceManager};
use apikit::{RequestCancellation, RequestContext};

async fn example(
    manager: &ResilienceManager,
    request: &RequestContext,
    cancel: &RequestCancellation,
) -> apikit::ApiResult<u32> {
    let ctx = request.operation_context(cancel);
    let value = manager.execute("catalog", &ctx, OperationMode::Repeatable, || async {
        // Replace with a genuinely repeatable operation. Map driver failures
        // to Transient or Permanent explicitly; do not log raw errors.
        Ok::<u32, AttemptError>(42)
    }).await?;
    Ok(value)
}
```

Use Once for work not proven repeatable. Configure max_attempts including the original attempt (1–8); default 1. Exponential capped equal jitter between ceil(cap/2) and cap; no new deadline on retry. A strictly shorter attempt timeout counts as dependency failure; a parent deadline is neutral. Bulkhead capacity covers entire logical operation including sleep; saturation fails immediately. Circuit transitions are per dependency and process, based on completed attempts. A probe is admitted on demand after cooldown, not automatically scheduled. A snapshot is local diagnostic state, not driver health; Open can remain visible after cooldown until an operation probes. No raw driver errors are included in framework errors.

Use core OperationContext::new(deadline, token) in supervisor tasks and other owned operations, or RequestContext::operation_context in request handlers. Manager close cancels cooperative work; close_and_drain must be bounded by the owner (ResourceGraph bounds stop). Do not detach work inside the operation factory; deadlines cannot preempt blocking/native non-yielding code or undo effects.

## Secret resolution

```rust
use apikit::secrets::{resolve_secret, EnvironmentSecretProvider, SecretRef};
use apikit::resilience::OperationContext;

async fn credential(ctx: &OperationContext) -> Result<(), apikit::secrets::SecretError> {
    let reference = SecretRef::parse("env:CATALOG_TOKEN")?;
    let value = resolve_secret(&EnvironmentSecretProvider, &reference, ctx).await?;
    // Pass value.expose() only to the intended driver. Do not log or serialize it.
    let _driver_input = value.expose();
    Ok(())
}
```

The provider must implement cooperative cancellation and safe error categories. Custom providers implement SecretProvider, receive logical provider/key identifiers, and must enforce their own namespace/authorization policy. Use SecretValue::new for the resolved value. Known exact plaintext strings can be masked via redact_secrets(input, &[&value]) in already-bounded diagnostics, but encoded/transformed/unknown values are not covered. Prefer static error codes and omit sensitive data altogether. Actual secrets do not belong in configuration JSON or source. The CLI now resolves credential and migration DSN references through this same provider contract (ADR 0014), with EnvironmentSecretProvider as the default and explicit RunnerServices injection for custom providers. Native SQL/Redis resource constructors retain their explicit env-backed resolution; a configured alias does not automatically wire a SecretProvider into a resource. Automatic native-resource provider adoption/rotation still needs driver-specific work. For already-owned operation work, OperationBudget::from_context(&ctx) reuses the provider/resilience context without renewing the deadline. RequestContext::run, OperationContext::run and OperationBudget::run now share completion checks. Use OperationMode::Once for SQL mutation plus cache invalidation; an invalidation failure cannot undo a committed write.

## Remaining work

No external provider, automatic key rotation, hot reload, shared/distributed circuit, rate quota, automatic degraded mode, automatic native driver capacity sizing or general app config schema is supplied. CI verification, operational soak/benchmarks and full P0/P1 exit gates remain separate.
