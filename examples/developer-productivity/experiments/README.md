# Independent maintenance-task experiments (ADR 0033)

This is a reproducible experiment protocol and coordinator. Controller unit
tests, compiling an evaluator, and verifying that an unsolved task fails are
integrity controls, not development-time or model-cost observations. Executed
cohorts need their own frozen plans, ledgers and reports; this protocol alone
is not such evidence.

The [task manifest](tasks.json) preserves the two original default maintenance
tasks and adds an explicitly selected identity task. Both implementations start
with the same already working application
profile and must implement new behavior. This avoids treating an existing
acceptance run as if an agent had just developed that application.

| Task | New behavior | Required common-profile acceptance |
|---|---|---|
| [SQLite conditional rename](sqlite-rename.md) | Atomic expected-name update, typed validation and safe conflicts | Original 161 SQLite cases, 20 task cases, competing updates, unchanged state on rejection and pool cleanup |
| [Enterprise availability](enterprise-availability.md) | Authoritative stock read under existing tenant/reader/admin grants | Positive/negative permissions, tenant scope, query/ID validation, no read-side writes, immediate stock freshness, existing shared domain suite and owned server/schema cleanup |
| [Identity preference summary](identity-preferences-summary.md), opt-in | Read the current user's persisted locale and notification preference through its existing verified local session | Existing real-provider authentication/CSRF/tenant checks, summary defaults/freshness/isolation, application restart, session/membership denial, private no-store responses, no read-side writes and owned service cleanup |

The default comparison is direct Axum versus APIKit. An optional before/after
APIKit comparison uses `--baseline-implementation apikit`; its lane is explicitly
different from the direct-Axum product target. Exact base and candidate commits,
trees, task assets, shared input hashes and controller hash are retained. A plan
rejects different shared domain, schema or existing common acceptance inputs.
Neither a different task nor a future modified brief can silently reuse a plan.

## Prepare an actual cohort

Use Python 3.11+, Git, the supported Rust toolchain and Linux `/proc` process
identity/ancestry observations. Other execution platforms for this coordinator
are not implemented. APIKit's own Windows
support and CI gates are unchanged. No new Python dependency is required.

1. Copy [actor.example.json](actor.example.json) outside the repository and fill
   it with actual model/version/effort, collector, hardware/environment, initial
   prompt digest, permissions, tool budget and allowed-document policy. Null
   placeholders are deliberately rejected. For humans use `kind: human`, replace
   model fields with the actual participant allocation/crossover protocol in
   `participant_protocol`, and retain matched environment/input/budget fields.
2. Predeclare at least three matched trials per task; five is the default. A plan
   alternates baseline/candidate order before execution. Use separate plans for
   human versus agent, model versions, cold versus warm conditions and different
   service/hardware configurations. Record service versions/images and whether
   provisioning happens before or inside the task in `environment`.
3. Freeze the exact candidate commit and create a new output directory:

```sh
python3 scripts/productivity_experiments.py plan \
  --baseline 88d72022b2ab9764522ee0535f8651936162c27e \
  --candidate "$CANDIDATE_SHA" --actor /absolute/path/actual-cohort.json \
  --condition cold --trials 5 --output /absolute/path/cohort
python3 scripts/productivity_experiments.py prepare \
  --plan /absolute/path/cohort/plan.json --id sqlite-rename-v1-01-baseline
```

`plan` resolves refs immediately to full commit IDs. Outputs inside any Git
working tree are rejected, including ignored `target/` directories: otherwise
Git could discover parent history despite no trial `.git`. `prepare` repeats
the ancestry check and uses `git archive`
to copy only committed files, without Git history or shared writable worktrees.
It removes the opposite consumer's source and previous source-count reports;
empty peer packages retain the original locked dependency graph but are never
called by the single-consumer evaluator. Selected app/domain sources remain
editable; framework, manifests, limits and acceptance inputs are frozen. The
tasks need no new dependencies. Consumer policy/resource edits still count as
configuration operations even when those edits are Rust code.

Each run has its own source, Cargo home and build target. Cold means initially
empty **run-owned Cargo/build caches**, not a claim that the OS, network proxy
or shared toolchain is cold. For a warm plan, run `prime --run RUN` before start;
its real build outcomes and duration are recorded outside task time. A failed
prime cannot establish a warm initial condition. Warm service provisioning must
be the same predeclared condition in both arms. Never reuse one arm's cache or
source as the other's initial state.

## Opt-in E1 maintenance task

The identity task is selected with `--task identity-preferences-summary-v1`.
Without `--task`, the original SQLite and enterprise task cohort is unchanged.
Repeated `--task` arguments select a predeclared subset; empty, duplicate and
unknown IDs are rejected. Each selected task still needs at least three matched
trials. Commit a working, accepted 14-endpoint identity baseline before creating
the plan; the new summary route must be absent in both starting consumers.

Use the same exact baseline commit for direct Axum and APIKit when comparing
the two consumers. The plan requires identical shared identity domain, session,
settings, fixture and acceptance sources, including the existing TLS owner.
Only the selected app and domain sources are editable. The fixture migration
utility remains frozen even though its source is inside the APIKit app.
The peer app's source and prior measurement reports are removed from each
archived trial. No private native service directory, archive or credential is
copied into a trial source tree.

Provide a JSON descriptor outside the repository with these public fields:

```json
{
  "source_revision": "<exact committed baseline SHA>",
  "fixture_binary": {
    "path": "/absolute/path/identity-fixture",
    "sha256": "<actual binary SHA-256>"
  },
  "postgres_bin": "/absolute/path/postgresql/bin",
  "postgres_share": "/absolute/path/postgresql/share",
  "keycloak_archive": {
    "path": "/absolute/path/keycloak-pinned-version.tar.gz",
    "sha256": "<actual pinned archive SHA-256>"
  }
}
```

Replace placeholders with observed values; this example is not runnable
evidence. `postgres_share` may be omitted when the native installation finds
its own share directory. Build `identity-fixture` from the named committed
revision before freezing the descriptor. It is the existing acceptance utility,
passed identically to both arms; it is not a new service or identity server.
The controller freezes its actual binary hash, exact source revision/tree,
the provider archive hash, PostgreSQL tool hashes and the optional share tree
hash. It rechecks these artifacts before and after required verification.
The controller retains this normalized manifest in the plan and each immutable
evaluator directory; changing the original descriptor cannot change a plan.
Source/binary correspondence is an operator attestation with retained hashes,
not a reproducible-build proof. Record the native library/JVM/toolchain versions,
PATH and library-search setup in the actor's environment descriptor too.

```sh
python3 scripts/productivity_experiments.py plan \
  --baseline "$ACCEPTED_IDENTITY_SHA" --candidate "$ACCEPTED_IDENTITY_SHA" \
  --task identity-preferences-summary-v1 \
  --identity-fixtures /absolute/path/identity-fixtures.json \
  --actor /absolute/path/actual-actor.json --condition warm --trials 3 \
  --output /absolute/path/identity-cohort
python3 scripts/productivity_experiments.py prepare \
  --plan /absolute/path/identity-cohort/plan.json \
  --id identity-preferences-summary-v1-01-baseline
```

For a warm cohort, prime each run independently before its timer. Shared
provider downloads, installed native tools and the unchanged migration binary
are predeclared public inputs. The evaluator creates fresh PostgreSQL, Keycloak,
TLS and temporary credentials **inside each required check**; this provisioning
time belongs to the trial in both arms. The environment must support the
existing native fixtures, including OpenSSL and the pinned provider's JVM.
No external service URL or credential is accepted by this task descriptor.
Missing services or changed artifacts fail; they never become a successful
skip. All services use the existing E1 owners and bounded shutdown, including
up to 60 seconds of cleanup allowance after controller termination.

The evaluator uses the existing real HTTPS protocol client and a real OIDC
Authorization Code + PKCE login. Its report explicitly states
`browser_verified: false` and `full_e1_acceptance: false`. This bounded
maintenance task reuses three existing security cases; it does not replace
the complete E1/browser/SDK/runtime suites. Its required checks run through the
normal controller command, without substituting a manual HTTP result:

```sh
python3 scripts/productivity_experiments.py check --run "$RUN" --allow-write
```

Completed run caches may be removed after their final report has been retained
to recover disk space. Source, evaluator, metadata, ledger, attempt output and
process evidence must remain intact; never reuse a previous run's cache as a
different run's undeclared initial condition.

### Observational agent sessions with unknown provider metadata

The existing `agent` kind still requires actual model, exact version, effort
and collector strings. Its gate and the human participant-protocol gate have
not been relaxed. When the platform exposes only a model-family label, use
the separate `observational_agent` kind. Supply the observed `model` label,
explicit `null` for each unavailable `model_version`, `effort` or `collector`,
and an `unavailable_reasons` object naming exactly those unknown fields. All
ordinary environment, hardware, permission, budget, initial-context digest and
independent-session requirements still apply. For example, an unexposed exact
model version is recorded as null with a reason; the family label is not
silently promoted to a version identifier.

This lane is always marked `observational_nonqualifying` with
`qualifying_productivity_evidence: false`. Real task-to-acceptance time and all
failed attempts may be described, but this lane cannot establish a product
productivity target. Missing token, cost, tool and configuration collectors
leave their metrics null. Do not submit a synthetic coverage event, treat
coordinator subprocesses as agent tool calls or estimate tokens from source.
The report's product target remains `unverified` even if every observed task
passes. Fresh sessions must receive only their own frozen source/brief and
declared documentation; the same isolation limitations described below apply.

## Independent worker and timer boundary

Start a fresh worker/model session for every run. Give it only that run's source
directory and the frozen task brief, plus the predeclared public documentation.
The coordinator should retain exclusive access to other runs, ledger and
evaluator artifacts. Mounting a worker's source in a separate container/VM or
using equivalent tool permissions is the operator's responsibility. Separate
copies and hashes prevent accidental source sharing; they are **not a security
sandbox**, proof of fresh model context, or a remote-agent orchestrator.

```sh
python3 scripts/productivity_experiments.py start --run "$RUN" --session fresh-session-001
```

`start` refuses pre-start source edits, dirty cold caches, an unprimed warm run
and reuse of a session ID anywhere in that plan. Start the timer **before the
worker receives the task**. Standard snapshot preparation is the matched
initial condition; dependency installation, documentation lookup, application
configuration, debugging and verification after start belong to elapsed task
time. Configure the worker's Cargo environment from `metadata.json`:
`CARGO_HOME=RUN/cache/cargo`, `CARGO_TARGET_DIR=RUN/cache/target`. The installed
toolchain may be shared and must be version-pinned equally. Do not expose
service credentials or provider secrets in prompts or collector metadata.

Required checks use the coordinator, which compiles the current source and
runs the frozen evaluator; arbitrary substitute commands are not accepted:

```sh
python3 scripts/productivity_experiments.py check --run "$RUN" --allow-write
```

All build/acceptance attempts retain exit status, timeout/output-limit failure,
complete bounded outputs and hashes. Processes are bounded by both the fixed
check limit and the remaining task budget; owned process groups are stopped on
timeout. The controller also tracks descendants by PID and start time, including
the native fixtures' separate process sessions, and stops observed survivors.
Enterprise termination first allows up to 60 seconds for bounded server/schema
cleanup; forced termination remains a failed attempt requiring cleanup review.
This observation is not an adversarial process sandbox: use an isolated worker
container/VM for tools that might escape the declared task ownership.
Retained output is capped at 16 MiB per stream. The polling threshold
can temporarily overshoot; the retained prefix and original observed byte count
are marked explicitly and such a command fails. Nonzero exits, malformed/empty
reports, missing/skipped cases, changed source during verification, cleanup
failure or a task-budget overrun cannot pass. Changing an evaluator/framework
file is an integrity error. A failed check followed by a changed application
or a recorded environment/service/configuration correction and another required
check counts as one correction cycle. An identical retry without either form
of corrective evidence does not. All required checks go through this coordinator.
If a failed check could not obtain its source fingerprint, that absence is not
an edit: the correction is unknown unless a recorded configuration operation
establishes it. Any unknown correction keeps the complete cycle total null.

For enterprise checks, provision the existing disposable PostgreSQL TLS and
Redis/Valkey fixture using the reference's documented tools. Pass credentials
only in the child environment. Each attempt creates an unpredictable owned
PostgreSQL schema and cache namespace, starts only its own loopback server and
uses the existing native `psql` setup and domain evaluator. The schema and
server are cleaned up on failure. **The disposable cache service remains owned
by the cohort operator and must be disposed with its containers/volumes after
the attempt/cohort.** Never point this protocol at shared or production
services. Missing services are a failed trial, not skipped acceptance. This
bounded task suite does not certify deployment failover, SDK or production
interoperability; those remain the existing independent product gates.

## Import real telemetry, not estimates

The worker/provider collector emits counter-only JSON events. Import each once:

```sh
python3 scripts/productivity_experiments.py event --run "$RUN" --input event.json
```

Every event has `kind`, a stable unique `id` and `evidence_sha256` for its actual
provider/collector record. Preserve those original records separately under
the experiment's access policy. The coordinator stores counters and their
digests; it does not copy raw prompts, tool arguments, credentials or transcripts.

| Kind | Fields in addition to kind/id/evidence_sha256 |
|---|---|
| `model_usage` | `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, `reasoning_tokens`, `billed_cost_usd`; unavailable values are null |
| `tool_call` | `tool`, `outcome`: success/failure/timeout/cancelled; include document searches, verification invocations and failed calls |
| `configuration` | `category`: dependency/service/environment/policy/resource/contract/build; one stable ID for each distinct manual operation |
| `machine_wait` | `start_offset_ns`, `end_offset_ns` relative to task start; only observed waits |
| `coverage` | Exact `model_calls`, `tool_calls`, `configuration_operations`, plus `tokens_complete`, `tools_complete`, `configuration_complete`, `wait_complete` booleans |

Import `coverage` last, after all worker/collector activity; it seals telemetry.
Its totals must agree with imported events for a metric to be complete. A
missing/incomplete seal leaves the respective metric null. Token fields are
never derived from characters, source lines or discovery bytes. Total tokens
are reported input plus output; cache/reasoning breakdowns may be subsets and
are not added again. An unavailable breakdown stays null even when provider
input/output totals are known. Tool calls come from the collector; the
coordinator's subprocess count is not substituted. Overlapping observed wait
intervals and required-check waits are unioned, not double-counted.

Completeness is a **collector attestation**, not a cryptographic guarantee that
no external work occurred. The same collector/permissions and independent
review are necessary in both arms. Hash chains detect accidental edits,
missing/reordered ledger entries and stale outputs; they cannot authenticate a
malicious author who rewrites all evidence. All controller access is serialized
with a per-run lock and event files are created exclusively.

## Finish and review every attempt

```sh
python3 scripts/productivity_experiments.py finish --run "$RUN" --outcome accepted
python3 scripts/productivity_experiments.py report \
  --plan /absolute/path/cohort/plan.json --output /absolute/path/cohort-report.json
```

`finish` also accepts failed/timeout/abandoned outcomes and returns nonzero for
them. Accepted requires a complete final passing check on the unchanged source;
telemetry completeness remains separate. Task-to-acceptance time ends at that
check, while total attempted elapsed time and observed verification/machine
wait are separately retained. A failed task has no time-to-success value.

`report` includes **every planned attempt**, including missing, unfinished,
failed and timed-out runs; it does not silently select successful runs. It
reports success counts, all successful metric values and medians separately per
task/arm. Descriptive paired reductions use only successful, complete matched
pairs with a positive denominator; zero/unknown denominators are not wins.
Report exit is nonzero if any planned trial is missing or not accepted. Reports
and plans refuse existing output paths. Primary/advanced target verdicts remain
`unverified` pending independent comparability and statistical review; a small
descriptive cohort is not automatic product acceptance.

## Current evidence gaps and verification

The original SQLite and enterprise protocol did not include completed
model/human runs. Any later cohort must retain its actual records separately;
neither this protocol nor a passing controller test supplies that evidence.
Actual provider usage, tool-event collector coverage, independent sessions,
task-to-success distributions, manual configuration counts, matched service
conditions and reviewed paired statistics must be assessed from those records.
The enterprise and identity tasks require real disposable service execution;
script presence is not that evidence. Full portfolio/production
acceptance and broader REST/realtime/gRPC/jobs/events/outbox/storage/plugin task
comparisons remain separate work.

Run the integrity controls without Rust or services:

```sh
python3 -B scripts/test_productivity_experiments.py
```

They use temporary Git repositories and explicitly `harness_control` actors.
Synthetic reports test rejection behavior and are never real task telemetry.
Exact candidate executions, including any evaluator negative control, belong
in the repository verification ledger, separately from productivity results.
