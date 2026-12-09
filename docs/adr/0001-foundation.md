# ADR 0001: Build on mature Rust infrastructure

Status: accepted; implemented core/facade/CLI boundaries, with verification tracked per revision in VERIFICATION.md.

Use Axum/Tower/Hyper/Tokio/Serde. Build thin API facade and transport-independent core; optional adapters and separate CLI. Avoid a full-stack framework, custom HTTP engine, ORM, crypto or cache algorithm. Keep an Axum integration escape hatch as a future explicit audited boundary, not silent bypass. REST/JSON first. Tradeoff: dependency versions and upstream behavior matter; track semver compatibility and verify equivalent-performance benchmarks. Prefer explicit builder before procedural macros so the macro contract cannot diverge from runtime.
