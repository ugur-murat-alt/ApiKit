# APIKit 0.2 core verification

Status: **pre-alpha; wider P0 acceptance remains open**. This report separates
executed checks, source coverage and pending/out-of-scope gates.

## Baseline evidence

The reviewed default-branch commit is
[`be21686bed25dd8f0789d61ac8820a19632c25b9`](https://github.com/ugur-murat-alt/ApiKit/commit/be21686bed25dd8f0789d61ac8820a19632c25b9).
The initial [CI run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48293480828)
failed workspace verification with `E0433` at `crates/apikit-cli/src/lib.rs:238`:
`axum::serve` is used without a direct `axum` dependency in the CLI manifest.
That run compiled apikit-core before reaching the CLI error. Other-crate code
and manifests are outside this workstream; the CLI blocker is not suppressed.

## Generated dependency lock

Cargo generated the complete workspace lockfile in
[bootstrap run 48309001662](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48309001662)
from branch commit `80c47bde4d526df331b41010093a33f62471ba0d`, including core's
test-only Tokio `test-util` feature. The artifact was downloaded and its ZIP
digest verified against GitHub's artifact metadata:

```text
artifact: 16286937288
SHA-256: 10fda8345a3915ea33e39195d8f171a301d17fa07daafcf79145e941ad87abd6
```

The resulting Cargo.lock is generated data, not a hand-written approximation.
It is committed, and build/test/run CI jobs use `--locked`. The temporary
bootstrap workflow is removed in the implementation commit. Toolchain remains
`stable`; selecting an MSRV/pinned toolchain is a separate roadmap gate.

## Core implementation validation

The first implementation commit `55bf7800371fde685a73520bfc300365716bc313`
was exercised by [CI run 48311356770](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48311356770):

| Gate | Observed result at that commit |
|---|---|
| Linux core tests + strict Clippy | 49 passed, 0 failed, 0 ignored; Clippy passed |
| Windows core tests + strict Clippy | 49 passed, 0 failed, 0 ignored; Clippy passed |
| PostgreSQL service smoke | 1 passed; other tests were filtered by this smoke job |
| Core formatting | Failed; CI-generated standard rustfmt output applied in follow-up |
| Linux workspace | Failed at the existing CLI `axum` E0433 blocker |

These results apply to that exact commit. Follow-up health-evidence regressions
and formatting are checked by the independent jobs on the
[current PR head](https://github.com/ugur-murat-alt/ApiKit/pull/1/checks).
The PR description records the final observed results; source declarations
alone are not passing-test claims.

Source regressions cover startup cancellation and undelivered results, completed
sibling rollback, real parallelism bounds, whole-startup/shutdown deadlines,
partial-start cleanup, panic and stop failures, dropped shutdown waits, dependency
degradation, recovery opt-in/gate/deadline/health verification, immutable handles,
preserved failure reasons and late-recovery terminal-state protection.

Supervisor regressions cover ownership, panic/failure accounting, capacity and
bounded completion records, child-token lifetime, explicit close/cancel,
opt-in sibling cancellation, deadline ties and scheduler delay, aborted waits,
overflow and absolute shutdown cutoff. Tests use paused Tokio time and explicit
notifications where timing matters.

Local work consisted of source review and targeted file/TOML/YAML consistency
checks. No local Cargo build/check/test/clippy loop was run: Rust tools are not
installed in this environment, and broad validation was assigned to GitHub CI.
No failed gate is converted to success with `continue-on-error`.

## Remaining gates and limits

- Workspace default/all-feature and CLI checks must be green before broader
  acceptance. The baseline CLI manifest error remains owned by its workstream.
- Real adapter/service verification, platform coverage and format/Clippy results
  must be read from the exact implementation CI run, not inferred from source.
- No stress/soak, performance, memory, crash-safety, MSRV or security-audit claim.
- Async cleanup requires a live Tokio runtime and cooperative adapters. Timeout
  is not proof that committed external effects were undone. Directly dropping
  RunningResources or an unpolled shutdown future still requires explicit cleanup.
- Recovery is explicit and in place; it does not start failed optional resources,
  replace handles, retry writes, poll, schedule backoff or restart tasks. Current
  recovery probes the whole graph, so unrelated slow probes can consume its budget.
- TaskSupervisor does not discover arbitrary spawned work or impose a hard process
  memory limit. The facade/CLI have not yet adopted the new core controls.
- TaskReport fields and public error variants expanded; default global lifecycle
  budgets and maximum supervisor capacity are intentional compatibility changes.
- Package publication, license/name decision and production deployment remain
  outside this change.
