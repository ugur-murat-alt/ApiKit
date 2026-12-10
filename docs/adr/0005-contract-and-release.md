# ADR 0005: Contracts, verification and release

Status: accepted; explicit OpenAPI 3.1 inventory and CLI response-schema checks implemented; full generation/compatibility remains partial.

Route registration is the single source of truth. Add schema generator using mature tooling, macro diagnostics and compatibility checks, not duplicate manual docs. Use RFC 9457 problem details and standard HTTP semantics. CI tests static and dynamic contracts, fault behavior and benchmark regression. Publish no production-readiness claim without evidence. Working name APIKit; registry publication remains disabled. The existing main branch carries the owner-selected MIT OR Apache-2.0 license and package metadata; integration preserves that decision. ADR 0018 defines the Rust 1.95.0 MSRV, security/dependency gates and public API/SemVer policy. Candidate CI acceptance and package-name/publication decisions remain explicit. No guessed lockfile or fake test report.
