# APIKit PRs #43–#45: local candidate evidence

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../../evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

Executed integration evidence against main `b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`. Raw receipts, failed attempts and input snapshots are preserved. `ORIGINAL_FILES.json` binds every copied file to its original SHA-256; all copies are byte-for-byte, without compression or redaction. Run `sha256sum -c SHA256SUMS` from this directory to verify the package.

## Results and limits

| Lane | Recorded outcome |
| --- | --- |
| Root workspace | Locked all-target/all-feature tests: **922 passed, 0 failed, 43 ignored**. Ignored tests are not adapter acceptance. Matching Clippy with `-D warnings` passed. |
| Source/tooling guards | Benchmark-harness, feature-isolation, identity-harness, source-accounting and source-integrity checks passed. The initial identity lock mismatch remains in `local/locks.json`; subsequent locked E1 validation passed. |
| E1 / actual Rust 1.95.0 | **11 unit tests passed**; application build, unchanged frozen OpenAPI and untouched generated Rust/TypeScript SDK builds passed. Real PostgreSQL/Keycloak protocol + SDK acceptance: **44/44**, APIKit 22/22 and Axum 22/22. Driver exit **2** and `incomplete` are intentional: **browser enforcement remains unverified**. Cleanup passed. |
| E2 | Check/discovery, in-process cases, loopback CLI and native HTTP/WebSocket client acceptance passed. Deployment TLS and online revocation are not claimed. |
| Native API attempt 01 | Native comparison completed with exit **100**, incompatible. The disposition parser rejected an unexpected output record; the failure, raw output and parser investigation remain intact. |
| Native API attempt 02 | Fresh actual-base comparison accepted **35 explicit unpublished-change dispositions**. Native exit remains **100** and `native_semver_compatible=false`; this is not a native compatibility pass. |

## Source binding

Runtime evidence is bound to `77d7adffae4bce2a1b8dccda66ac0982c54301b4`, tree `ef9cddfa38bdc9e799e5dcd351577452eb0a0d42`. E1 preserves its earlier dirty observation and the commit transition; its input hashes did not change. The **325-file** Rust/manifest/lock fingerprint is `e05077b4a2e506c935fd325e374e18419a3aecb8124d622c8862f1fbe792fa81`.

Native attempt 02 uses clean `1c76a245b37912d538cbcff4cb826adc5f2c93b6`, tree `fa54b2794a9a1ef8793541975b34366d2875957c`. See `SOURCE_BINDINGS.json` and the original receipts. `run-records/final-source-integrity.json` checks ancestry and unchanged historical evidence; it is not a runtime rerun.

Browser download was blocked by an explicit platform restriction. No bypass or sandbox weakening was attempted. No new matched runtime/productivity benchmark is claimed; existing E1, Q1 and E2 product-efficiency gaps remain open. Hosted CI is a separate acceptance lane. Public snapshots and observed paths remain as recorded; private fixture state is excluded. See `CREDENTIAL_REVIEW.json`.
