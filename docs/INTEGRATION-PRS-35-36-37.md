# Integration of PRs #35, #36 and #37

Status: integration candidate; **not accepted for production, publication or 1.0**.
The candidate retains every source PR as Git ancestry. Local execution, hosted
CI, product-target evidence and deployment/release acceptance are separate.

## Source and evidence identity

| Input | Exact revision | Role |
| --- | --- | --- |
| Current main / PR #34 | `ee4dee40d00299459775b8f365f397d57842059f` | Integration and compatibility baseline |
| PR #35 / ADR 0030 | `b103fa21ffc47c865c9603ac820be7d1863f38b3` | Consumer APIs, discovery, templates and productivity tools |
| PR #36 / ADR 0031 | `a906f591a79fb784db2ecca1842eacd31a7d7f9a` | Uncertain writes, recovery, contracts and source preparation |
| PR #37 / ADR 0029 | `303c27ebc2986545c0a7f829a3ab21cd7a2f5cd1` | Shared immutable state, request layers and allocation reduction |
| Initial combined merge | `58ea4b7` | Starting combined tree; subsequent integration corrections need their own evidence |

All three source heads used `[skip ci]`; their pull-request workflow queries
returned no runs. Their local ledgers are historical evidence for those source
trees, never a hosted success or proof for the combined candidate.
The later live source-PR snapshot again found the same exact heads, all three
still open/draft and unmerged, with zero pull-request workflow runs; it is
retained as `integration-evidence/source-pr-snapshot.json`.

After the combined validation, byte-for-byte comparison and SHA-256 checks
again confirmed the original Git blob identities of all eleven newly committed
measurement/evidence files under the source PRs' `measurements`, `verification`
and runtime-cost evidence directories (three from #35, one from #36, seven from
#37). The file-level hashes are retained in the
[target inventory](verification/integration-pr-35-36-37-targets.json).
Older reports remain in the ancestry and tree. New candidate reports use
separate paths and retain failures and raw inputs. PRODUCT-TARGETS gains only
#35's ADR 0030 measurement-scope explanation relative to main; its numeric
thresholds and target-set identity are unchanged.

### Observed integration correction

The first combined developer-source check against
`examples/developer-productivity/measurements/ergonomics-2026-12-12.json`
failed. PR #37 changed the shared `benchmarks/product_targets.py` evaluator,
and the retained #35 enterprise source subreport includes that evaluator's
SHA-256. The consumer source counts were unchanged, but the complete provenance
comparison correctly rejected a stale report. This failed attempt remains in
the integration ledger. The correction is to generate separate integration
productivity and enterprise source reports and point the current workflow
checks at those new paths; the historical reports are not rewritten and the
evaluator identity assertion is not removed.

Both initial broad Rust runs also failed the new integration regression's
`Cancelled == 1` observation: an intentionally denied 401 response had been
dropped without consuming its managed body, correctly recording a second
cancellation. The test now consumes that rejection and asserts
`authentication_required`; its exact one-cancellation/one-success expectations
remain. This is a test setup correction, with no production behavior or
assertion weakened. The failed all-feature and default executions remain
separate records; the corrected targeted test and both final broad runs passed.

## Integration invariants

- `AppState::require` resolves a `ResourceKey<T>` through the shared immutable
  state and returns the existing native `Arc<T>`. Sharing state must not create
  another registry, resource owner or worker scheduler.
- Shared `PrincipalContext` keeps verified claims, tenant/owner checks and
  expiration unchanged. Route-policy helpers retain typed headers, restrictive
  inheritance and per-endpoint capacity. Native Tower dispatch must use the
  service instance whose readiness was acquired.
- The managed response body keeps request permits, cancellation, deadlines and
  terminal observations through EOF, error or drop. State retained after
  shutdown must not reopen task admission or extend resource activity.
- Multipart optimization changes allocation capacity only. Byte admission
  credit, full input/EOF checking, receipt validation and cleanup ownership stay
  intact. Invalid small-PUT receipts and lost completion receipts remain
  `OutcomeUnknown`; abort is not evidence that a committed object rolled back.
  The integration regression drops a pending tail write after the first full
  part succeeds, checks retained cleanup credit, then verifies a single owned
  abort and zero retained capacity at shutdown.
- Source, OpenAPI, protobuf, SDK, persisted cache-key/outcome, macro and public
  Rust compatibility remain distinct checks. No version, license, MSRV,
  threshold or failure assertion is relaxed to make integration pass.

## Required quality gates

The combined workflow definitions expand to **87 jobs** for an applicable PR:
69 Rust CI, one contract/SDK, ten performance, three reference and four
security/compatibility jobs. The adapter matrix contains 51 feature selections.
The count includes separate Linux and Windows jobs; a local Linux result does
not complete the Windows obligations. Actual hosted scheduling and conclusions
must be read from the candidate head rather than inferred from this inventory.

| Gate family | Candidate execution required |
| --- | --- |
| Source | Locked root/benchmark/reference/productivity resolution; formatting; source-archive integrity controls; recovery-runner process/failure controls; developer measurement controls and reproducible source accounting; optional-dependency graphs |
| Workspace | Default and all-feature/all-target tests, minimal facade check, strict Clippy; core and facade independent scopes; explicit ignored lifecycle soak |
| Feature isolation | All 51 facade check configurations plus the conditional isolated auth, traffic, schema, macro, transport, storage, outbox and CLI tests; three independent CLI migration drivers |
| CLI/examples | Real discovery/check/doctor/runner smoke; jobs, events, signed webhook, gRPC and WebSocket/SSE exchanges; external static plugin; generated minimal/SQL/enterprise projects; paired minimal/SQLite productivity acceptance |
| Native services | PostgreSQL smoke/transactions/fixture cleanup/outbox and native process crash recovery; MySQL transaction; Redis and Valkey; real S3 storage/file API and multipart cleanup |
| Transport/recovery | Owned verified-TLS/proxy fixture, partial responses and same-address restart; resource/task/request cancellation and shutdown; explicit finite lifecycle soak |
| Contracts | Actual-base OpenAPI comparison and controls; committed snapshot drift; generated protobuf drift, actual-base Buf comparison, source/generated equivalence and six native controls; Rust/TypeScript SDK compilation and calls to the owned API |
| Reference | Both PostgreSQL/cache variants; unit/lint, common business acceptance, CLI/dev, actual-base contract and generated SDK checks; fresh consumer-source accounting |
| Performance | Measurement/controller integrity tests; paired baseline/current/direct-Axum HTTP, active adapters, seven enabled-unused feature comparisons; separate allocation/instruction runs; new module, gRPC, PostgreSQL and storage probes |
| Compatibility/supply chain | Actual Rust 1.95.0 minimal/full/reference/benchmark/productivity checks on supported platforms; native patch-policy SemVer against exact main using pinned tool/compiler; fresh audit of every committed lockfile; all three deny manifests and dependency/license inventories |
| Source preparation | Clean exact-commit archive, inventory and checksum checks in two independent output directories; no publication and no source-archive claim about binary or registry reproducibility |

The new benchmark controller tests are included automatically by the retained
`python3 -m unittest discover -s benchmarks -p 'test_*.py'` gate. The new source
integrity, process-ownership and developer measurement checks all remain in the
existing source job. The owned TLS/proxy fixture also remains in the Linux
verification job. The native process-recovery and advanced probe scripts require
additional explicit candidate execution beyond the hosted workflow matrix.
Missing tools, resources, platforms or CI budget produce a
blocked/unverified gate, never a pass.

### Combined local quality results

The candidate's local Linux gates used stable Rust 1.100.1 and actual MSRV
Rust 1.95.0. Records identify the starting merge revision, committed tree,
tracked worktree-diff hash, exact command, tool settings, result and log hash.
The [compact gate ledger](verification/integration-pr-35-36-37.json) indexes
these executions; the separately retained raw bundle keeps the corresponding
`integration-evidence/<gate>.json` and `.log` files. A build/test invocation
count, an individual Rust test count and a workflow-job count are different
units and are not added together.

| Quality scope | Candidate observation |
| --- | --- |
| Workspace all features/all targets | Final run: **813 passed, 0 failed, 30 ignored**; first run retained its single new-test setup failure |
| Workspace default/all targets | Final run: **439 passed, 0 failed, 1 ignored**; first run retained the same new-test setup failure |
| Independent crate and lint scopes | Core, facade default and facade all-feature tests passed; workspace/core/facade strict Clippy, stable minimal facade and static-plugin isolation passed |
| Feature isolation | **51 facade configurations plus three CLI migration drivers, 84 executable commands, all passed**; no all-feature success substituted for a missing isolated configuration |
| Explicit ignored suites | All **30 distinct ignored Rust test definitions executed**: 29 native-service definitions plus the finite lifecycle soak; 35 executions include five Valkey repeats |
| Lifecycle soak | **120.001 seconds, 3,712,007 completed requests, 16 workers**; body/permit/task cleanup assertions passed; this is a finite functional soak, not production capacity or long-duration acceptance |
| Measurement/source integrity controls | Benchmark/controller **58**, developer measurement **5**, source preparation **10** and PostgreSQL recovery-runner **4** Python controls passed; fresh candidate source checks passed |
| Enterprise reference source controls | Standalone Rust SDK formatting, Python compilation, **seven** contract-review Python tests and fixture JSON parsing passed as four separate recorded gates |
| MSRV | Actual Rust **1.95.0** minimal/full workspace, benchmark, enterprise reference and developer-productivity checks passed; final complete source check passed |
| Locked dependencies and supply chain | Root/benchmark/reference/productivity locked resolution passed; fresh audit of all **six committed Cargo.lock** files passed; all **three** deny manifests, dependency trees and license inventories passed |
| Formatting | Root, benchmark, enterprise and productivity formatting passed; final combined source format check passed |
| SemVer | Exact-main native all-feature patch-policy comparison passed for `apikit-core`, `apikit` and `apikit-cli`: **235 applicable and 44 inapplicable checks per crate**; all six rustdoc JSON artifacts retained |
| Hosted/platform gates | Hosted current-head CI and Windows remain unverified; local Linux passes do not close them |

The added multipart-tail regression passed in the final all-feature and isolated
object-storage coverage. Together with the typed-policy regression, it checks
the interaction between #35's developer API, #36's uncertainty/cleanup contract
and #37's sharing/allocation changes. Existing uncertainty, receipt, EOF,
cancellation, recovery and shutdown assertions remain in force.

## Product-target assessment rules

Target set: **`product-targets-2026-12-11-v1`**, evaluation schema 1. The complete
contract is [PRODUCT-TARGETS](PRODUCT-TARGETS.md). The statuses used below map to
the requested four classes: **met / karşılandı**, **missed / karşılanmadı**,
**inconclusive / belirsiz**, and **unverified / doğrulanmadı**.

For maximum overhead, a valid paired 95% interval wholly at or below the limit
supports met; wholly above it supports missed; overlap is inconclusive. Use the
corresponding lower-bound rule for reductions. Missing repetitions, unequal
behavior or stale candidate identity is unverified. A declared inapplicable
minimal-source comparison is an exclusion with absolute counts, not a passed
target. The primary and advanced levels are separate, as are direct-Axum
overhead and prior-APIKit regression measurements.

The tables below summarize the complete machine-readable
[target inventory](verification/integration-pr-35-36-37-targets.json), including
every numerical primary/advanced target, qualitative experience objective,
comparison lane, portfolio profile, mandatory quality rule and module-specific
measurement boundary. Applicability is explicit and separate from the four
statuses. Source-PR numerical observations are not copied into candidate results.

The inventory contains **106 objective rows: 61 met, 40 unverified, 3
inconclusive and 2 missed** within their stated scopes. This is a mixed
functional/reporting inventory, not a product score. Nested assessments retain
**two primary and two advanced source-arithmetic misses**, two unverified full
source profiles, and the separate nine-scenario runtime results below. Eight
supplementary reporting obligations are met for their declared local scope;
allocated-byte and live-allocation disclosure remains unverified across all
nine HTTP scenarios because only six were instrumented. No full-product or
production acceptance follows from the row count.

### Combined local CLI and contract evidence

The default quickstart executable preserved from the candidate build passed all
28 CLI lane gates (`accept-cli-*-v1`). This includes discovery, static
diagnostics, default/in-process/local fixtures, typed jobs, the external plugin,
all eight native gRPC cases, five WebSocket/SSE cases, three event cases and
actual signed webhook delivery. The owned TLS/proxy fixture passed 47 checks,
including trust/hostname/expiry rejection, backend/proxy restart and cleanup.

All 15 contract lane gates passed (`accept-contracts-*-v1`) with Temurin
Java 17.0.21.1 and Node 22.24.0: committed OpenAPI/protobuf drift, actual-main
OpenAPI compatibility and three native controls, exact-base Buf FILE comparison,
bidirectional current source/generated descriptor equivalence and six native
controls, both SDK generators, Rust/TypeScript compilation, and both generated
clients against the same owned quickstart API. Source/binary/tool hashes are
retained with the actual contracts. These are local Linux outcomes and remain
separate from the current-head hosted/Windows matrix and production ingress.

The unchanged generated-project acceptance script also passed on Linux
(`accept-generated-projects-v1`, 330.896 seconds). It compiled and exercised
minimal, SQL and enterprise projects, their one/two/four registered cases,
generated routes, registry contracts, migrations and refusal paths. Its real
watch selection, development restart, named live transport, bounded cleanup and
failed-build/stale-executable controls ran with their existing assertions.

The final coverage audit also executed the consumer manifests under each
workflow's exact feature selection. Seven separate executable artifacts cover
the external plugin with cache, realtime, events, webhook delivery, native gRPC,
jobs and PostgreSQL outbox. Twenty-four local gates passed, including the
unchanged protocol/CLI verifiers and descriptor export/drift checks; the outbox
entry is a feature-specific build, with its native PostgreSQL execution recorded
separately in the native-service results. All owned consumer processes stopped and all seven artifact
hashes were rechecked. This closes the possible build-time masking from using
all-feature example binaries for the earlier behavior checks.

The first narrow realtime fixture invocation failed credential resolution
because the scratch runner omitted the existing workflow step environment.
The runner now reads that existing realtime/gRPC fixture environment; the
single failed invocation was repeated successfully as
`consumer-feature-realtime-fixtures-workflow-env`. Its original failed record
remains. Passing builds were reused, and no product or credential-policy change
was needed. `consumer-feature-summary-v2.json` and
`consumer-feature-process-check.json` retain the scope and final ownership proof.

### Enterprise reference evidence and remaining Docker gate

The actual Rust 1.95.0 reference binary build, six workspace tests and unchanged
strict Clippy gate passed. The build retained two feature-selected
`CacheBackend` dead-code warnings from the path dependency; no lint policy was
relaxed. All nine enterprise contract/SDK gates passed with Java 17 and Node 22:
current/base OpenAPI, drift/controls, both generated languages and compilation.

The full reference workflow remains **blocked/unverified** locally because
Docker is unavailable. Its real outage function requires actual container IDs,
Compose project/service labels and native container stop/start; none was faked
or removed. A separately labelled native PostgreSQL 16.4/Redis run passed 31
existing scenario groups, including unchanged common business, tenant,
concurrency, atomic rollback, process restart, scoped quota, graceful SQL drain,
CLI development and generated Rust/TypeScript client assertions. CLI fixtures
passed 20/20 in-process and 20/20 loopback. PostgreSQL used verified CA/hostname
TLS (`sslmode=verify-full`); schema inventory was unchanged, both services
stopped and private fixture data was removed. The native server version differs
from hosted `postgres:17`, and this partial run explicitly records
`full_reference_gate_passed=false`.

The corresponding native Valkey run passed 29 existing scenario groups and the
same 20/20 in-process plus 20/20 loopback CLI fixtures. It also retained verified
PostgreSQL TLS, unchanged schema inventory, stopped services and removed private
fixture data. As in the hosted matrix, the extra generated-SDK/development
execution belongs to the Redis run. Both native runs remain partial evidence;
neither closes the missing Docker/hosted reference gate.

The first native Redis attempt failed before application acceptance because
the environment refused an unused Unix-domain socket. Its failure and clean
teardown remain recorded. The scratch fixture was corrected to disable that
unused socket while retaining the same owned loopback TCP listener,
`ssl=on`, SCRAM, CA verification and hostname verification. The second attempt's
success does not replace the failed first attempt or satisfy the Docker gate.

### Combined native service evidence

The combined candidate executed the existing native-service regression suites on
owned, authenticated, temporary loopback fixtures. These are **local Linux
results**, separate from hosted CI and from the Docker-owned enterprise reference
gate. All native gate records identify revision
`58ea4b7f6621df9ddf30b00cb56bccc39637cfde`, committed tree
`8d03fe40f24941f7e83eacc499f0c29fcc370487`, the tracked worktree diff hash,
exact command, log hash and exit status. Tooling was stable Rust 1.100.1; the
isolated S3 command retained its existing no-default-feature scope. PostgreSQL,
cache and MySQL test commands used the combined all-feature facade, as recorded
in their command ledgers; this does not replace independent feature-graph gates.

| Native scope | Candidate observation | Evidence gate / file |
| --- | --- | --- |
| PostgreSQL 16.4 independent smoke and transaction | **2 passed, 0 failed, 0 ignored**; pool/transaction lifecycle and typed rollback assertions executed | `native-services-postgres-smoke`, `native-services-postgres-transaction` |
| Redis 7.4.12 | **5 passed, 0 failed, 0 ignored**; real isolation/expiry/disconnect recovery, layered cache, atomic coordination, shared quota and idempotency/uncertainty/tenant assertions | `native-services-redis-cache` |
| Valkey 8.1.1 | The same **5 tests passed** independently against the second native engine | `native-services-valkey-cache` |
| MySQL Community Server 8.4.13 | **1 transaction test passed, 0 failed, 0 ignored**; existing commit/rollback/typed-body-error and closed-pool assertions retained | `native-mysql-authenticated-mysql-transaction` |
| PostgreSQL durable outbox and process recovery | **13 outbox tests passed**, including actual owned server immediate-stop/restart; PID and startup time changed; durability settings remained enabled | `native-postgres-recovery`, `pg-recovery/report.json` |
| PostgreSQL fixture isolation and cleanup | **5 SQL fixture tests passed**; native outbox CLI verification passed; **0 fixture schemas** remained | `pg-recovery/sql-fixtures.log`, `pg-recovery/outbox-cli.log`, `pg-recovery/report.json` |
| Garage 2.6 real S3 adapter | **3 native tests passed**, covering streaming/metadata/pagination/tenant/presigned download, input failure/cancellation/dropped-upload cleanup, zero-byte PUT and dropped-download capacity release | `native-garage-s3-full` |
| File-management API over Garage | **8 local API cases passed**, 0 failed/skipped; `check` and `discover` returned valid JSON successfully | `native-garage-s3-full.log` |
| Native S3 cleanup | **0 incomplete multipart uploads and 0 remaining objects** after the full fixture | Final JSON in `native-garage-s3-full.log` |

This represents **34 Rust service-test executions across 29 distinct ignored
Rust test definitions**. Five executions are the second-engine Valkey repeat.
The separately owned lifecycle-soak gate is excluded from these totals; it is
the remaining distinct ignored definition in the broad 30-ignored suite. Do not
add the broader suite's ignored cases to these counts as successful executions.

The PostgreSQL recovery fixture preserved `fsync=on`,
`synchronous_commit=on` and `full_page_writes=on`. The observed postmaster PID
changed from 830 to 888, with a new server startup time. Committed business and
outbox state, lease/fencing and cleanup assertions passed. This is an actual
local PostgreSQL server-process crash/recovery observation, not application or
outbox-worker process death, HA/failover, host/power loss or production recovery
acceptance. The server was PostgreSQL 16.4; the separately installed psql client
was 17.12. The enterprise reference's hosted PostgreSQL 17 image remains a distinct
scope.

All owned native PostgreSQL/cache/MySQL processes stopped gracefully, their
ports closed and temporary data directories were removed. The existing Garage
runner completed its service-stop and temporary-directory cleanup; a final
filesystem inventory found no remaining owned fixture directories. Redis and
Valkey each had **3 TTL/index keys before complete isolated-store disposal**;
zero-key application cleanup is not claimed. PostgreSQL's standalone fixture and
MySQL's final fixture had zero persistent application tables.

Two genuine MySQL setup failures remain non-green in the evidence:

1. `native-owned-services`: the server could not create a Unix-domain socket
   (`EPERM`); the Rust MySQL test never ran. The other PostgreSQL/Redis/Valkey
   suites in this attempt completed successfully.
2. `native-mysql-tcp-only`: native `socket=` correctly enabled TCP-only startup,
   but the CLI readiness client failed the `caching_sha2_password` secure
   transport/RSA requirement; the Rust MySQL test again never ran.

The final scratch fixture uses MySQL's native empty-socket option, a separate
read-only readiness account and the server-generated RSA public key pinned by
file path. It leaves the test account's first authentication to APIKit and
preserves the existing test URL's `ssl-mode=disabled`, transaction assertions
and default server authentication plugin. No socket shim, authentication bypass,
production source change or assertion relaxation was introduced. Both failed
attempts stopped their server and removed their temporary data. The final
successful MySQL attempt is recorded separately rather than rewriting those
failures.

`native-service-summary.json` retains the machine-readable totals and gate
identities. `native-fixture-provenance.json` records the precise scratch fixture
corrections, and `native_owned_services.final.py` retains the final fixture source
(SHA256 `7e63f1bd0e7fb3ce80efadc3e32349b98a44cedc36b18b00aea7e40ed76ca664`).
The unchanged repository PostgreSQL-recovery and object-storage runners provide
the other native fixtures. All files above are in the separately retained
`integration-evidence` bundle; they are not claims about earlier PR evidence.

These observations establish the stated native adapter/runtime regression
scope. Windows execution, hosted CI, provider IAM/S3 interoperability,
production ingress/TLS/mTLS/HTTP2, the Docker container-label and outage checks,
and deployment-level long-duration acceptance retain their separate outcomes.
No runtime throughput, CPU, RSS or production-capacity claim follows from these
functional service tests.

### Developer and agent productivity

| Objective | Primary | Advanced | Combined-candidate status | Required evidence |
| --- | ---: | ---: | --- | --- |
| Applicable recurring infrastructure source | Reduction >=20% | >=40% | Arithmetic missed for counted SQLite and enterprise source; full-profile product acceptance remains unverified | Fresh classified/hashes source report per applicable profile, equal acceptance; configuration/manual glue separately plus combined authored burden |
| End-to-end development time | Reduction >=30% | >=50% | Unverified | Multiple independent matched tasks through accepted completion, setup/debugging/verification included; machine waits separate |
| Agent tokens | Reduction >=25% | >=50% | Unverified | Matched model/version/context/budget and complete input/output usage; cache/reasoning/billed cost separately |
| Agent tool invocations | Reduction >=25% | >=50% | Unverified | Full actual invocations, including failed attempts, docs and verification, across matched tasks |
| Error-correction cycles | Reduction >=30% | >=50% | Unverified | Failed required check followed by correction, all attempts and success rates retained |
| Infrastructure configuration operations | Reduction >=30% | >=60% | Unverified | Distinct manual operations across matched accepted tasks; moving work into configuration is not removal |

The separate [combined candidate productivity report](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/developer-productivity/measurements/integration-pr-35-36-37.json)
retains all 26 successful command invocations. Both variants passed four minimal
and 161 SQLite acceptance cases; these are scoped behavior checks. The
[enterprise source report](../examples/orders-inventory/measurements/code-volume-pr-35-36-37.json)
retains its declared capability differences and `comparable=false`.

| Profile | APIKit / direct Axum infrastructure lines | Reduction / target arithmetic | Combined authored infrastructure | Product acceptance |
| --- | ---: | --- | ---: | --- |
| Minimal REST | 11 / 8 | -37.50%; predeclared percentage exclusion, not a passed target | 71 / 70; -1.43% | Not applicable to the source-reduction minimum; other targets remain separately assessed |
| SQLite CRUD | 134 / 161 | 16.77%; **both 20% and 40% arithmetic missed** | 194 / 223; 13.00% reduction | Unverified whole-profile product/agent acceptance; scoped common behavior passed |
| Enterprise | 1,193 / 1,440 | 17.15%; **below both arithmetic thresholds** | 1,213 / 1,466; 17.26% reduction | Unverified because complete capability scopes are unequal |

The retained evaluator's `product_verdict=unverified` is not re-labelled as a
full acceptance miss or success. Arithmetic failure is explicit and separate
from the missing equivalence/productivity evidence. New source accounting does
not measure development time, tokens, tool calls, correction cycles or
configuration tasks.

The applicable source arithmetic therefore has **two primary misses and two
advanced misses**, one for each applicable profile; these are the same two
profiles assessed at two levels, not four independent experiments. Minimal is
excluded from percentage acceptance. Inventory-row totals must not hide these
profile-level misses or count functional checks as numerical target acceptance.

### Runtime and resource efficiency

| Objective relative to equivalent direct Axum | Primary maximum | Advanced maximum | Combined-candidate status | Required evidence |
| --- | ---: | ---: | --- | --- |
| Completed successful throughput loss | 10% | 3% | Inconclusive: primary 6 met / 3 inconclusive; advanced 9 inconclusive | Per-scenario paired full-body rates and validity/errors; verify generator is not the bottleneck for capacity claims |
| P50 latency increase | 10% | 3% | Inconclusive: primary 4 met / 5 inconclusive; advanced 9 inconclusive | Paired complete-response distribution and interval |
| P99 latency increase | 15% | 5% | Inconclusive: primary 7 met / 2 inconclusive; advanced 2 met / 7 inconclusive | Paired complete-response distribution and interval |
| Server CPU per successful completed request | 15% | 5% | **Missed:** primary 2 met / 6 inconclusive / 1 missed; advanced 3 inconclusive / 6 missed | Server-only CPU and successful request counts; client/database CPU explicitly separate |
| Sampled peak server RSS increase | 20% | 10% | **Missed:** primary 4 met / 5 missed; advanced 9 missed | Comparable sampled workload RSS, plus idle/post-load observations |
| Allocations per successful completed request | 15% | 5% | Unverified | Repeated comparable separate instrumentation with intervals; one N/2N pair cannot establish acceptance |
| Disabled optional modules' runtime work | No measurable extra work | Same | Unverified | Feature/code-path isolation plus matched observations; enabled-unused and active modules reported separately |

This summary covers **nine declared local HTTP scenarios**, with no
whole-product or production acceptance. It does not average scenarios: one
miss remains a miss; otherwise an overlapping interval remains inconclusive.
The separate per-scenario primary/advanced results below are authoritative.

#### Completed public HTTP group

Fresh `performance-evidence/public/report.json` contains **135 observations**:
five scenarios, nine paired trials, and direct-Axum/current-main/combined-head
variants. Across all three variants it recorded **62,137,593 valid successful
responses and zero failures**. Each trial used a two-second warmup and five
seconds of measured work, concurrency 16, two server workers and two client
workers. These are current combined-candidate observations, separate from
PR #37's historical measurements. The exact report SHA-256, binary/source
identities, per-scenario values and intervals are retained in the
[target inventory](verification/integration-pr-35-36-37-targets.json).

Each table entry below gives **primary / advanced** status against direct Axum.
Allocation and disabled-optional-work remain unverified for every scenario.

| Public scenario | Throughput loss | P50 increase | P99 increase | CPU/request increase | Peak RSS increase |
| --- | --- | --- | --- | --- | --- |
| Plaintext | met / inconclusive | met / inconclusive | met / met | inconclusive / missed | **missed / missed** |
| JSON | met / inconclusive | met / inconclusive | met / inconclusive | inconclusive / missed | **missed / missed** |
| Echo | met / inconclusive | met / inconclusive | met / inconclusive | met / inconclusive | **missed / missed** |
| Resources, 0 registered | met / inconclusive | met / inconclusive | met / inconclusive | inconclusive / missed | **missed / missed** |
| Resources, 32 registered | met / inconclusive | inconclusive / inconclusive | met / met | inconclusive / missed | **missed / missed** |

The resource overhead cannot be hidden by the passing throughput/P99 results.
Percent changes below show paired medians with **95% bootstrap intervals**;
positive values mean greater cost than direct Axum.

| Public scenario | Server CPU/request increase | Sampled peak server RSS increase |
| --- | ---: | ---: |
| Plaintext | +16.66% [13.86%, 31.61%] | **+33.67% [30.96%, 38.51%]** |
| JSON | +21.33% [11.10%, 27.69%] | **+36.68% [32.66%, 39.37%]** |
| Echo | +8.98% [3.53%, 13.38%] | **+35.72% [32.35%, 37.73%]** |
| Resources, 0 registered | +19.87% [9.05%, 28.72%] | **+35.99% [33.50%, 39.15%]** |
| Resources, 32 registered | +17.88% [10.68%, 35.12%] | **+35.74% [31.66%, 39.90%]** |

The separate exact-main regression comparison supports a lower CPU/request
interval only for JSON (**-2.34%, [-10.002%, -0.016%]**) and zero-resource lookup
(**-5.84%, [-10.40%, -3.43%]**). Other CPU intervals and all five prior-main RSS
intervals include zero. These observations do not support a universal speedup
or a measured process-RSS reduction from the optimization. In particular,
missing the direct-Axum RSS target is distinct from proving a new RSS regression
against the preceding APIKit revision.

This group has **15 met / 5 inconclusive / 5 missed primary observations** and
**2 met / 14 inconclusive / 9 missed advanced observations** across its 25
measured scenario/metric pairs. They are per-scenario result classifications,
not a weighted product score. The separate configuration and module results
below retain their own scope; complete product runtime acceptance remains
unverified. The shared
loopback host, possibly client-limited closed-loop load and exploratory
intervals without multiple-comparison adjustment do not establish production
capacity, overload SLOs or deployment acceptance.

#### Completed active HTTP group

`performance-evidence/active/report.json` adds **108 observations** over four
scenarios, nine paired trials and the same three variants. It recorded
**36,765,034 valid successful responses and zero failures** across those
variants, with the same trial duration/warmup/concurrency settings. The two
completed ordinary HTTP groups therefore contain 243 observations and
98,902,627 successful responses; enabled-unused and instrumented measurements
are separate. Per-scenario results remain **primary / advanced**:

| Active scenario | Throughput loss | P50 increase | P99 increase | CPU/request increase | Peak RSS increase |
| --- | --- | --- | --- | --- | --- |
| Authentication | inconclusive / inconclusive | inconclusive / inconclusive | met / inconclusive | **missed / missed** | met / missed |
| Cache | inconclusive / inconclusive | inconclusive / inconclusive | met / inconclusive | inconclusive / missed | met / missed |
| SQL | inconclusive / inconclusive | inconclusive / inconclusive | inconclusive / inconclusive | inconclusive / inconclusive | met / missed |
| Schema | met / inconclusive | inconclusive / inconclusive | inconclusive / inconclusive | met / inconclusive | met / missed |

| Active scenario | Server CPU/request increase versus direct Axum | Sampled peak server RSS increase versus direct Axum |
| --- | ---: | ---: |
| Authentication | **+21.60% [16.07%, 36.26%]** | +12.59% [10.90%, 14.74%] |
| Cache | +20.23% [11.91%, 28.78%] | +11.38% [10.37%, 12.64%] |
| SQL | +9.67% [-5.14%, 25.33%] | +12.10% [11.11%, 13.13%] |
| Schema | +4.72% [-13.70%, 12.65%] | +11.94% [11.27%, 13.64%] |

Authentication CPU/request **misses the 15% primary limit** despite improving
against prior main: the separate exact-main change is **-12.13%
[-20.14%, -6.29%]**. Other active CPU intervals and all four active prior-main
RSS intervals include zero. Active RSS meets the 20% primary limit but misses
the 10% advanced limit in every scenario; this does not cancel the five public
RSS primary misses.

Across all **45 measured HTTP scenario/metric pairs**, primary results are
**23 met / 16 inconclusive / 6 missed**; advanced results are
**2 met / 28 inconclusive / 15 missed**. At each level another **18 allocation
or disabled-work scenario/metric pairs remain unverified**. These counts are
an inventory of separate verdicts, not an acceptance score. The combined
candidate has concrete missed runtime targets as well as inconclusive and
unmeasured ones.

#### Ordinary supplementary measurements

All ordinary HTTP groups completed **371 observations, 160,950,058 valid
successful responses and zero failures** across their variants. Besides the
243 direct-Axum/base/head observations above, the metrics comparison and seven
enabled-unused feature comparisons each contain eight pairs (16 observations).
They compare APIKit configurations; the direct-Axum primary/advanced thresholds
do not apply to those configuration ratios, and no zero-work claim follows.

The full enabled-unused feature set incurred **+22.80% CPU/request
[13.11%, 34.42%]** and **+99.25% sampled peak RSS [95.44%, 105.59%]** versus the
default configuration. Enabled-unused gRPC RSS was **+17.31%
[14.61%, 19.42%]**, and schema-validation RSS **+5.31% [2.06%, 9.14%]**.
Other individual optional-feature CPU/RSS intervals included zero. The separate
metrics-enabled JSON observation was **+1.45% CPU/request [-1.06%, 6.02%]** and
**0.00% RSS [-1.24%, 0.86%]**; overlap with zero is measurement uncertainty,
not proof of literally zero cost. All seven configuration reports remain
individually indexed in the target inventory.

The separate module/native-gRPC lane completed **192 successful probe runs**:
16 scenarios, six pairs against exact prior main. Only router cloning
(**-3.57% wall/op, [-15.41%, -0.58%]**) and events
(**-14.10%, [-16.95%, -8.82%]**) had intervals wholly below zero; the other
14 intervals included zero. In particular, gRPC server streaming's
**-14.78% [-19.37%, 7.15%]** is not an established speedup.

The owned PostgreSQL outbox lane completed **12 successful runs**, six pairs,
and exposed a **local wall/op regression of +6.19% [0.92%, 13.74%] against
prior main**. This is a separate regression observation, not a direct-Axum
target verdict. PostgreSQL 16.4 retained `fsync`, `synchronous_commit` and
`full_page_writes`; independent schema cleanup passed and shutdown used SIGINT
with exit 0 and no forced stop. The stopped benchmark cluster was deliberately
retained; deletion of its data directory is not claimed.

These probes include assertion/bookkeeping work. gRPC CPU/memory includes both
native client and server in one process. Outbox CPU/RSS excludes the database
server; wall/op includes SQL execution and loopback round trips. Module/outbox
memory is before/after RSS and lifetime VmHWM, not a sampled workload peak;
coarse or zero CPU ticks cannot establish a CPU percentage or zero cost.
Storage uses a bounded deterministic adapter, not S3/durability, and webhook
probes exclude receiver HTTP delivery. The outbox benchmark exercises a local
durable receipt ledger, not dispatcher, remote receiver or crash recovery.
The earlier native functional recovery and S3 suites retain their distinct
asserted scope. Profiler-derived allocation/instruction conclusions are
evaluated separately and do not retroactively turn these lanes into product
or production acceptance.

P95, errors/timeouts, load-generator and server CPU, allocated bytes, live/peak
allocations, startup, binary size, dependency/build cost and idle memory are
mandatory supplementary disclosures, not targets with invented thresholds.
Prior-APIKit and module probes retain their own measurement scopes. Same-process
gRPC client/server CPU is not server-only CPU/request; deterministic storage is
not native S3 performance; outbox process samples exclude PostgreSQL CPU.
Dedicated hosts, independent/open-loop load, representative transport/services
and long soak are required before production performance is accepted.

### Separate profiler results and final measurement identity

The [new canonical runtime evidence](performance/integration-pr-35-36-37/README.md)
contains the completed ordinary, module/native and instrumented results. Public
DHAT ran six N/2N pairs (12 processes), active DHAT twelve pairs (24 processes)
and storage DHAT four pairs (eight processes). Public and active Callgrind each
ran three pairs. All these execution gates passed. Each variant/workload still
has only one independent N/2N pair: instrumented timing is separate from ordinary
timing, and **allocation target acceptance remains unverified** without repeated
independent confidence intervals.

| HTTP profile | Direct Axum allocations/request | Prior main | Combined candidate | Candidate allocated bytes/request |
| --- | ---: | ---: | ---: | ---: |
| Resources, 0 registered | 46.000 | 52.000 | 39.000 | 16,970.000 |
| Resources, 32 registered | 46.000 | 52.000 | 39.000 | 16,970.000 |
| Authentication | 53.000 | 65.006 | 44.000 | 16,972.360 |
| Memory cache | 46.080 | 50.080 | 37.080 | 17,963.400 |
| SQLite | 61.600 | 66.014 | 51.948 | 29,444.816 |
| Schema validation | 95.030 | 81.024 | 68.008 | 19,801.928 |

These six scenarios also retain allocated bytes and peak/exit live bytes/blocks
at N and 2N; plaintext, JSON and echo have no DHAT observations. Live measurements
cover the whole instrumented process, including warmup and shutdown; they are
not request-local peak allocations or automatic proof of a leak. Callgrind only
covers resources-with-zero-registration and schema: prior main to candidate
instructions/request were **45,327.370 to 38,426.392** and **76,383.992 to
66,098.672**, respectively. No all-workload instruction conclusion follows.

For the deterministic multipart storage adapter, allocated bytes/completed
operation changed from **10,489,012 to 5,245,644 (-49.99%)** at 5 MiB + 17 bytes,
and **15,731,868 to 10,488,507 (-33.33%)** at 10 MiB. Allocation counts changed
from **61 to 53 (-13.11%)** at both payloads. Full bytes/EOF and owned cleanup
were validated; these single-pair descriptive results establish neither a
repeated allocation target nor native S3/production performance.

The public resource profile retains a 4,552-byte allocation in
`RequestService::call` and a 464-byte boxed managed response body per request.
These profiler stacks are concrete investigation leads. They do not show that
any particular Rust object causes the process-RSS miss; startup/pre/post memory
mappings can combine stacks and allocator arenas. Any reduction must preserve
Tower readiness, admission/body ownership, cancellation and cleanup.

The canonical summary has no missing/incomplete evidence or unresolved local
performance gate. Its provenance binds 17 retained binaries and the exact
previous-main product sources. After measurement, only the CLI observer Python
file, its new regression file and the performance workflow changed; the final
source binding preserves the original product manifest and records that delta.
All 30 copied harness inputs and all measured runtime/binary inputs are unchanged.
This binding does not invent a final committed HEAD or hosted run.

### Retained and corrected performance CLI control

The original `perf-cli-controls` attempt remains **failed** in the ledger:
this host does not expose the expected `/proc/.../task/.../children` file, so
its observer could not establish the minimum two owned PIDs. The test-only
PPid observer now reads process ancestry from `/proc/*/stat` and fails closed
on malformed or inaccessible records, while permitting ordinary disappearance
races. Its seven positive/negative regressions passed in
`source-bench-process-observation` (0.766 s).

The real `perf-cli-controls-proc-stat` retry passed (5.142 s), validating the
same 135-observation public report and unchanged plan, stale-output, five-second
deadline/exit=3/reason, minimum-descendant and cleanup assertions. It observed
six owned descendants and passed the no-live-descendant check. The main
acceptance body is byte-identical; 301 runtime/source/binary inputs were checked
unchanged. This is a separate successful correction, never a rewrite of the
original failure or a change to runtime behavior or benchmark thresholds.

### CLI and agent experience

| Objective | Acceptance condition | Combined-candidate status |
| --- | --- | --- |
| Fast endpoint result | <1 second invocation-to-complete report for already-built warm service-free case; cleanup included; cold/service paths separate | Met in all five observed candidate trials: median 11.0025 ms, range 10.5286–14.0827 ms |
| Project and endpoint creation | One documented command per operation, actual emitted projects compile and execute | Met for all three generated project profiles and real generated endpoint/contract acceptance on Linux |
| OpenAPI | Automatic export from the single authoritative route/schema registry, drift/compatibility checked | Met in the quickstart registry/actual-base/negative-control scope |
| SDK | One documented command per supported language; generated client compiles and calls actual API | Met for supported Rust/TypeScript quickstart consumers; broader schema/reference scope remains separate |
| Discoverability | Machine-readable actual endpoint/resource/policy/feature/schema/test inventory; focused projection declares incompleteness | Met in default/protocol/plugin discovery and full/focused negative-control scope |
| Diagnostics | Stable error code, relevant resource/contract and actionable supported fix; failed/skipped outcomes stay non-green | Met in verified CLI fixture/selection/job/contract failure cases; no global coverage claim |
| Documentation | Executable CI-verified examples, supported combinations and migration notes | Unverified |
| Test selection | Proven-complete affected selection or conservative broader fallback | Met in unchanged generated-project watch/selection/fallback acceptance on Linux |
| Agent workflow | Representative tasks finished through public docs/discovery/diagnostics without whole-library scanning, actual model/tool evidence retained | Unverified |

Focused discovery emitted 7,523 rather than 28,934 bytes (74.00% less). This
measures serialized output size, not model tokens or agent tool-call savings.
CLI timings were observed on the shared local validation host; they are not
task-development time, cold starts or production capacity measurements.

### Comparison lanes and reference portfolio

Runtime, developer productivity, agent productivity, product capability and
technical quality are five separate assessment lanes. A passing capability
fixture does not prove a numerical runtime/productivity target. Comparisons
against higher-level alternatives require named pinned versions and a declared
capability matrix; no blanket parity has been measured for this candidate.

| Required portfolio profile | Candidate acceptance scope / remaining work | Overall profile status |
| --- | --- | --- |
| Minimal REST | Existing paired basic routes/validation/errors; absolute source counts where percentage is inapplicable | Unverified |
| SQL CRUD | Disposable SQLite paired domain/negative acceptance; native SQL/migrations/transactions/pagination coverage separately | Unverified |
| Multi-tenant enterprise | Orders/inventory with declared common behavior, real PostgreSQL/Redis/Valkey, authorization/cache/idempotency/audit/tooling | Unverified |
| Financial API | Matched bounded execution, transactional/concurrency/idempotency/latency portfolio still required | Unverified |
| Realtime | WebSocket/SSE ownership, message/backpressure/cleanup capability tests; matched reference/productivity/load portfolio required | Unverified |
| Distributed services | Native gRPC and event/webhook composition; matched consumer baseline and sustained native transport/receiver scope required | Unverified |
| Background processing | Jobs/outbox/storage ownership and failure tests; matched durable semantics and consumer/runtime portfolio required | Unverified |

Background jobs remain volatile; event queue admission, handler completion and
receiver acknowledgement are distinct. Outbox comparison must include atomic
business/event SQL, durable lease/fence/outcome and receiver acknowledgement.
Plugin comparisons include downstream manifests/wiring/tests and separate
disabled, enabled-unused and active states. Existing HTTP or enterprise results
cannot supply missing numeric evidence for any of these modules.

### Mandatory quality and reporting objectives

| Objective | Combined-candidate status / acceptance basis |
| --- | --- |
| Correctness and security | Met within the local functional, negative, native, audit and policy gates above; production deployment and hosted/platform acceptance remain unverified |
| Explicit access/tenant policy and secret redaction | Met within candidate protected-route, verified-identity, tenant, CLI disclosure and real reference assertions; application/provider policy remains deployment work |
| Resource/task ownership; bounded queues/connections/retries | Met within final broad and independent suites, native integration, generated clients and the finite 120-second soak; sustained production overload remains unverified |
| Deadlines/cancellation and uncertain effects | Met within response/body, task, stream, outbox, receipt/EOF, multipart-tail and native recovery assertions; timeout is never interpreted as rollback |
| Optional dependency isolation and native escape hatches | Met in 51 facade configurations, three CLI drivers, independent consumers and native-driver fixtures; disabled runtime-cost target remains separately unverified |
| Real integration services | Met within owned PostgreSQL, MySQL, Redis, Valkey and Garage fixtures with recorded cleanup; full Docker enterprise outage, PostgreSQL 17 reference and production providers remain unverified |
| Rust/public/macro/CLI/OpenAPI/protobuf/SDK compatibility | Met in native all-feature public-API patch-policy SemVer for all three crates, macro/CLI/OpenAPI/protobuf and supported Rust/TypeScript consumers against the actual baseline; hosted/platform execution remains separate |
| MSRV, lockfile, audit/license, format and lint | Local Linux scopes passed on actual 1.95.0 and stable; six lockfile audits and three manifest/license inventories passed; Windows remains unverified |
| Historical evidence preservation | Met: all eleven source-PR artifact files remain byte-identical and their blob/SHA-256 inventory is retained; source accounting uses separate candidate paths |
| Additive target-version and primary/advanced reporting | Met in candidate measurement/controller integrity controls; legacy fields and thresholds retain their original meaning, missing metrics stay unverified |
| Failed/skipped/incomplete cases never count as success | Met in the exercised runner/integrity controls and separate retained failure records; Docker and Windows gaps remain explicitly non-green |
| Production and release decision | Unverified and explicitly not authorized by this integration; no phase or 1.0 completion follows from green checks |

## Remaining production blockers and priority

The [production acceptance matrix](PRODUCTION-READINESS.md) remains authoritative
for all open P0–P3 criteria. The integration must report its actual candidate
execution results before any of the following can be reassessed:

1. Complete the remaining exact-candidate verification: hosted CI, Windows,
   and the Docker-owned enterprise outage lane. Missing CI budget remains a
   blocker; a local Linux result does not discharge these obligations.
2. Deployment-owned identity/secret rotation, tenant/object authorization,
   verified ingress/native-service TLS/proxy/IAM and provider interoperability.
3. Application/outbox-worker death, host/power loss and HA/failover; authoritative
   receiver reconciliation and bucket lifecycle for unknown/orphan uploads.
4. Representative independent long soak, overload/slow clients, failure/recovery
   and post-load quiescence/resource accounting.
5. Runtime RSS/CPU and applicable consumer-source targets, plus matched
   human/agent productivity evidence and the remaining reference portfolio.
6. Registry package rehearsal, licenses/notices, independent binary/SDK
   reproducibility, signing/provenance, support decisions and explicit owner
   release authorization. Deterministic unpublished source packaging alone
   does not close distribution acceptance.

The source reports identify small follow-ups inside the existing developer APIs.
SQLite's applicable consumer has 134 infrastructure lines against 161; with the
same scope and comparator it needs at least six fewer counted lines to reach
20%, or 38 to reach 40%. Enterprise has 1,193 against 1,440, corresponding to
41 or 329 lines. These are threshold distances, not predicted savings or code
deletion quotas. Count any new helper, configuration and manual glue in the
same source/combined-burden accounting, and retain the same accepted behavior.

For SQLite, first inspect the repeated typed-pool/operation-budget/error bridge
in its five handlers. For enterprise, `lib.rs` and `handlers.rs` contain 672 of
1,193 infrastructure lines (56.33%); this indicates where to inspect, not how
many lines are redundant. Manual route/contract metadata is a candidate for a
small improvement. The current endpoint macro does not support the reference's
custom `RequestData` extractor, so replacing every handler with
`routes_with_policy!` is not an available blanket solution. Explicit tenant,
deadline, uncertain-write and native ownership decisions stay with the
application. Matched human/agent trials must separately measure time, tokens,
tool calls, corrections and configuration operations; source savings and CLI
latency cannot supply those verdicts.

Runtime follow-ups should first investigate the measured public RSS and active
authentication CPU misses while retaining the explicit outbox wall/op regression
of **+6.19% [0.92%, 13.74%]**. The retained request-service/body allocation stacks
support a narrow ownership-preserving investigation; allocation-count reductions
already observed do not imply the remaining CPU/RSS costs are resolved. Measure
outbox transaction/receipt/cleanup phases against unchanged durability and
validation settings before selecting a fix. Native gRPC streaming's long local
latency warrants a controlled socket/flush investigation, but its current
interval crosses zero and the cause is not established.

## Final clean-commit delivery evidence

Source preparation runs after the final evidence commit so the archive contains
the exact committed documentation and reports. The delivery record retains the
full final revision/tree, two independent `prepare-source.py` output directories,
byte comparisons and verified SHA-256 for the source archive, inventory and
checksum file. The reproducible command is:

```sh
python3 scripts/release/prepare-source.py --revision <full-clean-HEAD> --output <new-output-directory>
```

The PR's final delivery section and the raw bundle's
`integration-evidence/source-package-verification.json` report the actual outcome
after that commit; the pre-publication gate ledger does not invent a result
before it runs. The source archive retains `production_accepted=false` and
`publication_authorized=false`. Native binary/SDK or registry reproducibility,
signing and release authorization remain separate requirements.

No new large product module, merge, package publication, license decision,
deployment or stable-version announcement is part of this integration.
