# ADR 0003: Embed CLI in app, fast in-process testing

Status: accepted; CLI runner extension implemented in source, CI verification required.

The application registers its real router and middleware through the existing API builder. In-process `oneshot` avoids socket/server setup. The standalone launcher builds the app, selects the exact Cargo-emitted executable only after a successful build, and validates machine reports against process exit status. Direct compiled-binary invocation remains the fastest repeated path. There is no dynamic Rust loading or introspection of another process.

Fixture registration belongs to `apikit-cli`: typed Rust registration and strict `fixture_version: 1` JSON files describe requests and response checks. `run_with_factory` creates a fresh application/resource lifecycle for each selected runnable case; setup/teardown use existing resource start/stop ownership. Legacy `run(Api)` stays compatible and explicitly reports shared resources. A factory must select disposable resources; neither a new app instance nor an isolation flag resets a production database.

Every unsafe-method request, including negative cases, requires the app's isolated-resource attestation and the CLI write flag. All runnable selected inputs/secrets/checks are preflighted before execution; skipped cases receive structural validation without credential resolution. Real authorization/extractors receive the requests; there is no test auth bypass or request-schema prevalidation that prevents a negative input from reaching middleware. Protected/missing/disabled/write-blocked fixtures remain visible and nonzero. HEAD-only and negative-only cases cannot silently replace positive GET coverage.

Response assertions cover status, headers, JSON pointers, duration and offline Draft 2020-12 schemas from existing public contracts or explicit fixtures. Local HTTP/1 mode owns one loopback connection, handler/body futures and bounded cleanup through Hyper; aborting only an Axum accept loop would leave its spawned connections unowned. External live targets and network trace capture remain unimplemented.

Reports remain additive `report_version: 1`; runtime errors take precedence over assertions, then skipped/empty coverage. Assertion evidence survives simultaneous teardown failure. Captured payloads are bounded; tests omit credentials and concrete request values. Environment-backed header/bearer references are the current CLI secret mechanism, not a new shared provider.

Changed-file selection only narrows with an explicit complete fixture dependency map; uncertainty expands to all cases. Launcher watch always runs the full suite, debounces source changes, serializes owned child work and discards superseded output. Compilation failure cannot publish a stale binary's success. Continuous machine output uses NDJSON pending/result events; one-shot watch returns one current report.

No core/runtime APIs are changed by this decision. Canonical route resolution, status/media-specific response schemas, cancellation-safe global lifecycle deadlines and a shared typed secret resolver are requested upstream contracts, documented with current limitations in [CLI-RUNNER.md](../CLI-RUNNER.md).
