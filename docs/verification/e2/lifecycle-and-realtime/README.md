# Final HTTP/realtime ownership acceptance

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../../evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

The combined final-source command in `acceptance.json` passed **46 tests in nine
integration binaries**, with zero failures and zero ignored. It includes the
last initially-empty/terminal native-body reservation fix, request-authority
escape, retained slices, real verifier/tenant expiry, schema non-collection,
cache/idempotency configuration rejection, native slow writer/disconnect,
forced native slow-reader drain, JSON WebSocket and textual SSE regressions.
Source file hashes are recorded with the command; the checkout was dirty.

`http-composition-tests.log` and `http-final-tests.log` retain earlier failed
attempts. They are not included in the pass count. In the first, a test helper
collected a four-byte unknown-length response with `to_bytes`, keeping its only
managed frame alive through EOF. The full four-byte window then blocked the
reservation preceding the next EOF poll until the original five-second deadline.
The retained-window test now uses a known-length response and explicit frame/
slice ownership; pending expiry is exercised against the same request's local
upload buffer. Separate full-window admission requires 503 for a busy tenant;
that expectation change was not the original timeout cause. The later schema
failure exposed the same retain-until-EOF collector pattern. Its final test
consumes incrementally, like the fixed CLI collector, with the original limits.
No prior failed result is relabelled.

`byte-release-build-final.log` records the real optimized example build after
the final source correction. Timings from the 16-operation smoke run are not
performance evidence. Native gRPC/default/all-feature coverage is recorded
separately in `../build-and-tests/` and final hosted CI.
