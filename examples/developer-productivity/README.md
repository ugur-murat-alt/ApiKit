# Bounded consumer productivity references

This unpublished, isolated workspace compares APIKit consumers with direct
Axum/SQLx consumers. It adds no default APIKit features or production services.
The predeclared [comparison manifest](comparison.json) is the accounting and
acceptance boundary. The objective is less recurring **consumer** infrastructure;
the amount of framework implementation code is not a score.

| Profile | Shared acceptance | Source target |
|---|---|---|
| Minimal JSON | Public status endpoint, GET/HEAD and fresh instances | Report absolute counts; 20% reduction is not applicable because there is little recurring infrastructure |
| SQLite CRUD | Same DTOs, domain rules and parameterized queries; create/read/update/delete/keyset list; body/page/data/concurrency/deadline limits, safe errors and cleanup | Applicable 20% primary / 40% advanced arithmetic, with explicit scope and parity limits |
| Enterprise | Existing independent [orders/inventory](../orders-inventory/README.md) workspace and its existing counting rules | Report independently; retain its known capability gaps and historical results |

The SQL fixture has no listener and takes no connection string. Every instance
owns a fresh, single-connection in-memory SQLite database. Only the acceptance
binary can exercise its intentionally public routes, and that binary requires
`--allow-write`. Schema creation is explicit fixture setup, not a proposed
production startup migration policy. An application adopting these patterns
must still declare its real authentication, tenant and object authorization.

## Build and run the same acceptance brief

Use Rust 1.95.0 or newer from the repository root:

```sh
cargo build --locked --manifest-path examples/developer-productivity/Cargo.toml \
  --target-dir target --bin productivity-acceptance
target/debug/productivity-acceptance --allow-write
```

Both implementations must pass the same real in-process HTTP requests. The
suite verifies exact CRUD state and pagination results, conflict behavior,
invalid names/IDs/query values/JSON/media type, known-length and streamed body
limits, failed-update preservation, data capacity, bounded responses and
cleanup. It fills both concurrency slots with request bodies that explicitly
signal their first poll, verifies immediate rejection of another request,
and verifies that the deadlines release those slots. No arbitrary sleeps,
external target or service restart is used. Tests consume complete responses.

Failure reports retain profile and variant outcomes. Cleanup runs even when a
business assertion fails; cleanup failures cannot become a successful result.
An absent write acknowledgement exits 2 before starting a database. A failed
acceptance exits 1. Successful execution is scoped technical-quality evidence,
not production readiness or a timing benchmark.

The domain crate contains identical business validation, SQL and DTOs for both
apps. Native SQLx remains accessible. APIKit's implementation uses the same
`AppState::require` typed lookup and `routes_with_policy!` registration available
to other applications. The direct Axum implementation uses normal native
routers, middleware, semaphores, timeouts and SQLx pools; it does not depend on
APIKit and does not duplicate its general resource or task state machines.

## Reproduce source and command observations

Build the current quickstart once, then run the measurement script:

```sh
cargo build --locked -p quickstart
python3 scripts/measure-developer-productivity.py \
  --acceptance-binary target/debug/productivity-acceptance \
  --cli-binary target/debug/quickstart --allow-write --repetitions 5 \
  --output examples/developer-productivity/measurements/local-run.json
```

The output path must be new so failed or earlier attempts cannot be silently
overwritten. A source-only run omits both binary arguments. Check existing
source accounting without replacing the historical report:

```sh
python3 scripts/measure-developer-productivity.py \
  --check examples/developer-productivity/measurements/local-run.json
```

Source accounting records physical lines, nonblank/noncomment lines, paths and
SHA-256 hashes. Every consumer Rust source must have a declared classification.
Routing, policies, resource setup, error mapping, deadlines and shutdown stay in
the infrastructure numerator. Authored Cargo configuration, module wiring and
shared operational limits remain visible in the combined burden. Shared domain
and verification/measurement code are reported separately. No configuration,
macro invocation or manual glue vanishes because a library performs the work.
Generated output, lockfiles and dependencies are excluded symmetrically.

The script also calls the existing enterprise counter without rewriting its
historical artifacts. Its classification and whole-product limitations are
preserved. An average across the three profiles is not an acceptance criterion.
Negative reductions and failing thresholds remain visible.

Optional CLI trials record complete JSON, exit status, errors, command wall time,
binary hash and stdout bytes for full/focused discovery, guide discovery,
static check and `products.missing`. Commands run in alternating round order.
The minimum five observed attempts are all retained; they are already-built,
service-free command observations, not randomized independent agent tasks.
The simple test's invocation-to-complete-report time can inform the separate
warm local feedback target of less than one second. It excludes compilation.

## Limits that must remain visible

APIKit additionally supplies canonical OpenAPI, static inventory, general
resource ownership and correlated errors. Those capabilities are not reproduced
in the small direct Axum fixture. The raw fixture buffers bounded JSON responses
before releasing admission; the full streaming ownership contract is outside
this comparison. No deployment transport, credentials, tenant isolation,
transactional multi-statement rollback or remote-service failure claim is made.
Timeout of a mutation never establishes that its effects rolled back.

Source arithmetic and common acceptance are separate evidence. Neither proves
whole-product equivalence. A reduction above 20% in one applicable profile would
not establish the threshold for every profile. All primary/advanced goals from
[PRODUCT-TARGETS](../../docs/PRODUCT-TARGETS.md) remain unchanged.

Development time, model input/output/cache/reasoning tokens, tool calls,
correction cycles, manual configuration operations and billed cost require
independent matched tasks with full telemetry. They remain **unmeasured** in
this portfolio. Serialized discovery bytes are not token counts; short commands
are not measured tool-call savings; acceptance duration is not development time.

## Post-PR-38 follow-up and task experiments

The current consumer uses the existing operation-error HTTP bridge and the same
global request limits without repeating an identical endpoint body cap.
Domain SQL, validation, cleanup and the direct-Axum comparator are unchanged.
The new [source report](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/developer-productivity/measurements/consumer-cost-adr0033.json) retains the
original classification and reports authored configuration alongside runtime
source. Previous measurement files are historical and are not overwritten.

The [independent experiment protocol](experiments/README.md) supplies new SQLite
and enterprise maintenance tasks, frozen acceptance and the recorder used for
actual human/agent trials. The command observations above remain separate.
Controller integrity tests are not development trials, and this increment does
not invent unavailable model usage or task savings. Decisions and compatibility
boundaries are recorded in [ADR 0033](../../docs/adr/0033-consumer-cost-and-productivity-experiments.md).
