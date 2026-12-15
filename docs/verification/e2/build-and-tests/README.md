# E2 native build and test evidence

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../../evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

These are observed local Linux results from the E2 working tree. They are not
claims about a later commit or hosted CI. [gates.json](gates.json) records the
commands, compiler versions, exit status and precise scope; the raw logs are
retained and covered by [SHA256SUMS](SHA256SUMS).

The environment used real Git 2.56.1, Rust/Cargo 1.100.1 and the declared
Rust/Cargo 1.95.0 MSRV on `x86_64-unknown-linux-gnu`. Native Cargo downloaded and
resolved the dependencies. No lockfile graph was edited by hand.

## Observed gates

| Gate | Local result | Evidence |
|---|---|---|
| Initial workspace Rustfmt | Passed | [initial-rustfmt.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/initial-rustfmt.log), empty successful output |
| Root, orders-inventory, developer-productivity and benchmark locks | All four `cargo update --workspace --locked` commands passed | `final-*-lock.log` |
| Optional dependency isolation | 27 real normal/build Cargo graphs passed | [final-feature-isolation.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/final-feature-isolation.log) |
| Default workspace, all targets | 466 passed, 0 failed, 1 explicitly ignored across 106 test binaries | [final-default-tests-retry.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/final-default-tests-retry.log) |
| All-feature workspace, all targets | 888 passed, 0 failed, 43 explicitly ignored across 117 test binaries | [final-all-features-tests.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/final-all-features-tests.log) |
| Workspace/all targets/all features Clippy | Passed with `-D warnings` | [final-all-features-clippy.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/final-all-features-clippy.log) |
| Format and Clippy repeat after source freeze | Both passed; Clippy still checks every target/feature with `-D warnings` | [frozen-rustfmt.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/frozen-rustfmt.log), [frozen-all-features-clippy.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/frozen-all-features-clippy.log) |
| Frozen-source authorized reference and native-client build | Passed; the complete live/in-process acceptance then passed | [reference-build-frozen.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/reference-build-frozen.log), [reference evidence](../reference-client/README.md) |
| MSRV standalone HTTP byte facade and CLI | Both native all-target `check` commands passed | `final-msrv-byte-streams.log`, `final-msrv-cli-byte.log` |
| MSRV byte/WebSocket/API-key composition | Native all-target `check` passed | [final-msrv-byte-websocket.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/final-msrv-byte-websocket.log) |
| MSRV repeat after the final empty-body ownership correction | All three E2 checks passed again | `frozen-msrv-*.log` |
| Benchmark harness regression suite | 84 Python tests passed | [benchmark-source-tests.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/benchmark-source-tests.log) |

The explicitly ignored default-suite test is
`sustained_load_drops_every_body_and_returns_all_capacity_before_resource_stop`.
Its existing dedicated lifecycle-soak CI job remains enabled. Ignored tests are
not counted as passed. The all-feature suite additionally retains explicit
service/rotation/recovery ignores, 43 in total; their exact names and reasons
are retained in `gates.json`. Native external-service acceptance is separate
from these local suites.

The framework received private lifecycle corrections during this working
session. The retained logs describe the source tested at each stage. The
`frozen-*` repeat logs and rebuilt reference follow the final empty-body lease
correction. Hosted CI repeats the checks against the submitted revision. An
MSRV `check` proves compilation, not execution of its tests.

## Initial failure and resolution

The latest inspected branch had already corrected the earlier formatting and
orders-inventory blocker. Its initial developer-productivity `--locked` check
still failed; [initial-developer-lock.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/initial-developer-lock.log) retains
that failure. Real `cargo update --workspace` removed an inapplicable
`apikit -> http-body-util` dependency edge from that feature-disabled workspace.
After adding the working CLI/reference dependencies, native Cargo regenerated
the affected root and orders-inventory dependency edges as well. All four
committed lockfiles then passed their locked checks.

The first broad default test attempt was interrupted with exit 130 while the
shared workspace was approaching its disk limit. Its partial output remains
in [final-default-tests.log](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests/final-default-tests.log). Only this task's inactive
Cargo caches were moved or removed, with their Cargo locks held. The complete
retry passed. Disk interruption is not a passing test result.

## Feature and platform boundaries

The new real graph checks exercise `byte-streams` alone and its explicit
`byte-streams,websocket` composition for both facade and CLI. The existing
benchmark forwarding validator requires every production feature, including
`byte-streams`, to have its actual forwarding entry.

Linux and Windows CI run standalone byte HTTP tests, authenticated binary
WebSocket tests, CLI fixtures, workspace default/all-feature tests and the real
reference/native-client acceptance. MSRV CI checks both platforms as well.
Windows was not available in this local environment and is not reported as
locally verified. No macOS support extension is claimed.

The native reference deliberately enables the consumer's native Axum/Hyper
HTTP/2 features. Standalone `apikit/byte-streams` does not silently enable
HTTP/2, WebSocket, authentication, compression or content encryption. Their
dependency and execution scopes remain explicit.
