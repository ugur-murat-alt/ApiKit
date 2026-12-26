# Production acceptance after PR #38

The current [#39–#41 integration](INTEGRATION-PRS-39-40-41.md) retains this
matrix and its unresolved deployment evidence. [ADR 0035](adr/0035-product-evolution-and-data-flows.md)
allows deliberate unpublished API/example redesign; it does not waive
identity, persistence, resource or release acceptance. New byte/compression/
payload-protection work remains planned and must extend the relevant rows when
implemented. Candidate execution is recorded in [VERIFICATION](../VERIFICATION.md).

Status: **not accepted for production**. The product owner approved preparation
of the first public `1.0.0-beta`, subject to the specified prerequisites; this is
not production acceptance. This follow-up starts from
`88d72022b2ab9764522ee0535f8651936162c27e`, the merged PR #38 main.
The original PR #34/ADR 0031 evidence remains historical and is not relabelled.
The supported Rust floor is 1.95.0, and every existing quality gate remains required. See [ADR 0031](adr/0031-production-readiness.md)
and [ADR 0034](adr/0034-production-acceptance-recovery.md) for the decisions and
[VERIFICATION](../VERIFICATION.md) for executed candidate
commands, failures, platforms and limits. A test named below is a coverage
pointer, not a statement that it passed on the release candidate.

## What acceptance means

The [PR #35 / #36 / #37 integration record](INTEGRATION-PRS-35-36-37.md)
adds a fresh combined-candidate execution ledger, complete product-target
classification and separately measured runtime evidence. The existing phase
criteria below remain open; local native-service success does not replace
Windows, hosted/Docker execution, production identity/IAM/networking, long
deployment soak or product-owner release authorization.

### Current bounded acceptance increment (ADR 0034)

The [2026-12-13 candidate ledger](verification/production-2026-12-13.json)
records the actual commands, result scopes, preserved failures and source
identities. The new executable coverage uses the existing application,
Resource Lifecycle, TaskSupervisor, SQLx/OpenDAL and native protocol clients.

| Scope | Added executable evidence | What remains separate |
| --- | --- | --- |
| CLI compatibility | Deterministic production report/version classifiers; expired-budget pre-spawn and completion regressions; existing native deadline/output-cap tests; three real oasdiff cases plus four exact CLI failure cases | A transient hosted failure's precise I/O cause was not measured. Production command budgets and failure exits are unchanged. |
| Identity and secrets | `run-identity-rotation-tests.py`: real HTTPS discovery/JWKS overlap/retirement, same-token entitlement revocation, provider outage/recovery, API-key rotation, native certificate negatives and owned cleanup | Application-provided private-CA source; deployment issuer, default public DNS, open-stream revocation and existing pool credential replacement remain unaccepted. |
| Durable process recovery | Three new `outbox_postgres` cases kill actual application/worker processes, inspect committed business/outbox/inbox/effect state and restart a worker with fenced reconciliation; existing PostgreSQL immediate-stop/WAL recovery remains | Request dispatch occurs through the real router inside the child. This does not prove host/power loss, HA or an external receiver's semantics. |
| Orphan multipart state | Native S3 process death, independent provider listing, empty reopened local journal versus retained orphan, exact-key provider abort and committed sentinel preservation; multipart-only lifecycle rule readback | A configured one-day rule is not evidence that age-based automatic cleanup ran. Native abort, in-process journal cleanup and provider lifecycle are different contracts. |
| TLS streams and shutdown | Opted-in WS/SSE and generated gRPC suites use a native verified TLS relay; abrupt proxy loss, readmission, real slow readers and resource-stop order; native WS backpressure retains its terminal context reason | The loopback TLS bridge does not establish native Tonic TLS/mTLS configuration or production ingress behavior. |
| Sustained network load | Existing transport runner adds fixed arrivals from a separate process, 600–3600-second duration, finite in-flight work, full-body checks, post-load idle sampling/reclamation and graceful cleanup | Shared host and finite public REST profile; RSS is observed, not a hard or comparative memory limit. Production-duration independent-host soak remains open. |

Ignored acceptance definitions are explicitly invoked in the existing CI jobs;
their presence or their ignored status in a broad suite is never a passing run.
The lifecycle job's larger overall budget accommodates the new 600-second
network phase and compilation; request limits and the original soak are retained.

Keep four different decisions visible:

1. **Implemented capability:** the feature inventory describes a bounded public
   contract. It may intentionally exclude persistence, process isolation or a
   particular transport.
2. **Candidate verification:** tests and compatibility tools actually ran on
   the selected source, lockfiles, compiler, features and operating system.
   A parent PR, unexecuted source, skipped test or correction artifact is not a
   successful candidate result.
3. **Deployment acceptance:** the selected ingress, identity provider, native
   services, permissions, capacity, persistence and recovery procedures passed
   isolated representative tests. A loopback fixture is not this deployment.
4. **Release authorization:** the product owner explicitly approves the scope,
   name/version, evidence, migration, remaining risks and publication. A source
   archive, manifest version, Git tag or green workflow cannot give this approval.

For each required gate retain the exact revision/tree, command, tool version,
platform/features, fixture configuration without secrets, start/end time,
exit status, passed/failed/ignored counts and raw failure/cleanup evidence.
Allowed outcomes are passed, failed, blocked/unverified and not applicable
with a justified scope. Missing, cancelled, ignored, stale or inconclusive
evidence cannot be promoted to passed. A narrower release profile must be
explicitly approved; it does not complete the broader roadmap phase.

## P0 — foundation and verification

Every open P0 roadmap criterion is assessed below. All parent criteria and the
P0 exit gate remain **partial/open**.

| Roadmap criterion | Existing or added executable evidence | Remaining acceptance condition |
| --- | --- | --- |
| Verification and release baseline | Locked format/source, default/all-feature, independent feature, Linux/Windows, CLI, audit/deny, MSRV and actual-base SemVer workflows | Complete the required matrix on the selected candidate; preserve original failures; owner decisions and product target evidence remain separate. |
| Resource lifecycle | Core lifecycle and `automatic_recovery`; facade `core_runtime_integration`, `application_lifecycle`, `lifecycle_soak` | Prove ownership through startup failure/cancellation, reverse cleanup and bounded recovery under representative repeated failure; failed-start handle replacement and process-crash recovery are not implemented guarantees. |
| Request lifecycle | `request_lifecycle`, `response_streams`, `schema_stream_lifecycle`, real peer-disconnect regressions | Every supported transport must release permits and cooperative work on completion/error/drop/deadline; expand wire-disconnect coverage and deployment slow-client tests. Response-byte quotas and CPU/blocking isolation remain open. |
| API builder/policy | `runtime`, `policy_budgets`, `request_headers`, `discovery` | Preserve restrictive inheritance, explicit access and failure before resource I/O; audit application native-router escape hatches. Richer policy tiers remain planned. |
| Configuration/secrets | Core `configuration_secrets`; native adapter/CLI tests; owned HTTPS secret rotation and provider outage/recovery | Validate selected deployment providers and configuration rollback without exposing secrets; additional providers, existing pool credential replacement, application schemas and hot reload are not supplied. |
| Task supervisor | Core supervisor tests; facade `background_composition`, `background_jobs`, resource-stop ordering | Bound admission and retained outcomes; drain/abort accepted work before resources stop; test application-owned blocking work separately. Arbitrary detached task discovery/restart and process-memory limits are not promised. |
| Resource budget | `policy_budgets`, `response_streams`, `outbound_http`, storage byte/operation tests | Verify declared task/request/connection/buffer budgets under sustained contention. Logical permits and weights must not be described as CPU or RSS limits. Driver auto-sizing and response/CPU quotas remain open. |
| Health manager | Core `automatic_recovery`; facade health and outage tests | Distinguish startup history, current health, unprobed and exhausted recovery; validate native service recovery. Public whole-graph probe deadlines and distributed/adaptive scheduling remain open. |
| Macros | `macro_contracts`, `macro_ui`, renamed-dependency consumer | Run supported syntax/compile-fail consumers on the candidate. Unsupported extractors/wrappers remain documented builder paths; rustdoc SemVer does not certify macro behavior. |
| OpenAPI | `contract_lifecycle`, `contract_references`, schema suites; committed snapshot and real oasdiff/SDK workflow | No snapshot drift or unexplained breaking delta; generated clients compile and exchange real responses. Broader binary/stream/parameter/auth/schema coverage remains open. |
| CLI/test runner | `runner`, `runtime_contracts`, `report_compatibility`, `daily_runner`, protocol suites and existing Python smoke scripts | Preserve report v1 meanings and nonzero exits for empty/skipped/failed/cleanup-failed runs; validate all claimed transports and fixture cleanup. Compiler-derived selection and general transactional fixture rollback remain open. |

## P1 — integrations and production behavior

All open P1 criteria remain **partial/open**. The previously checked pagination
and contract-compatibility implementation slices stay checked only for their
existing bounded scope; they do not close P1.

| Roadmap criterion | Evidence and invariant | Remaining acceptance condition |
| --- | --- | --- |
| Resilience policy | Core `resilience`; facade `data_resilience`, `resilience_configuration`, `outbound_http` | Finite attempts and one deadline; only explicitly repeatable effects retry. Prove circuit/bulkhead recovery against real outages; distributed budgets/degraded policy and operational soak remain open. |
| SQLx adapters | `data_adapters`, `sql_fixtures`, `sql_ergonomics`, `outbox_postgres`; orders reference | Verify every claimed driver, real certificate/hostname checks, bounded acquisition/transactions, rollback and pool recovery. Local PostgreSQL evidence does not certify MySQL, production TLS, failover or server-side statement cancellation. |
| Authentication/authorization | API-key/JWT/OIDC suites, `authentication_runtime`, `integration_identity_traffic`, orders reference; owned real HTTPS issuer/JWKS rotation, same-token entitlement revocation and handler-denial checks | Keep identity verified, object/tenant checks authoritative and cache/replay/HEAD reauthorization intact. Deployment issuer/permissions/TLS, default public-DNS source and ongoing open-stream entitlement policy remain separate. |
| HTTP client | `outbound_http`: partial-body failure, slot release and same-address service restart | Verify configured TLS/DNS/proxy/egress behavior and bounded response lifetime. Managed HTTP/1 deliberately has no pooling/HTTP2; raw native client policy stays application-owned. |
| Observability | Core metrics/trace/audit suites; facade `observability_runtime`, `data_observability`, `trace_propagation` | Validate finite labels, accurate outcomes, redaction and actual exporter shutdown. CPU/RAM and overhead acceptance belong to the performance workstream. |
| Cache modules | Cache unit/adapter suites, `http_cache`, identity/traffic tests, Redis/Valkey reference | Tenant/private scope, capacity, invalidation and outage behavior must remain intact. Production persistence, eviction/ACL policy, cross-process coherence and proxy completeness remain open. |
| Rate limiting | `rate_limits`, `traffic_runtime`, native coordination/reference tests | Saturation/outage fails closed, denied credentials consume intended ingress quota, scope never comes from headers. Distributed durability, sliding fairness and proxy/IP policy remain open. |
| Idempotency | `idempotency`, `integration_identity_traffic`, concurrent reference acceptance | One business effect under duplicates, reauthorization on replay, persistent pending/unknown outcomes and explicit fenced reconciliation. A timeout is not rollback; durable failover and crash/restart reconciliation need real evidence. |
| Standard data helper slice (existing completed slice) | `pagination`, reference cursor/filter/order tests | Preserve bounded, tenant/scope/version/order-aware behavior. Domain predicates, collation and snapshot isolation remain application-owned. |
| Contract compatibility slice (existing completed slice) | Actual-base oasdiff plus unchanged/additive/breaking fixtures | Run on current source; broader semantic/schema coverage and release approval remain separate. |
| Audit trail | Core `audit`, `identity_audit_bridge`; reference transactional audit | Require durable receipt/transaction evidence where advertised, scoped access and retention. Buffered acceptance is not persistence; adapter storage/integrity guarantees remain external. |
| Test harness | Existing isolated fixture runner and PostgreSQL schema ownership tests | Prove setup/main/teardown and failure cleanup; zero silently skipped required tests. Additional backend fixture scopes, general business rollback and generated fault/property cases remain open. |
| SDK generation | Existing pinned generator, real Rust/TypeScript compilation and owned API acceptance | Verify the actual candidate and declared consumer/schema matrix; additional languages, registry packaging and broad OpenAPI 3.1 coverage remain open. |

## P2 — optional advanced modules

All eight P2 criteria remain **partial/open**. Default-disabled dependencies,
static discovery and single ownership through Resource Lifecycle/TaskSupervisor
must remain intact in every supported feature combination.

| Roadmap criterion | Evidence and invariant | Remaining acceptance condition |
| --- | --- | --- |
| WebSocket/SSE | `realtime`, `realtime_resources`, `realtime_fairness`; real CLI exchange; opted-in native TLS relay slow-reader/disconnect/re-admission/shutdown cases | Separate handshake/session budgets, verified tenant, bounded queues, retained terminal reasons, expiry and owned shutdown. The application ends the connections of a caller (`connection_revocation`), in one process. Production TLS/proxy/HTTP2/load and SDK/schema coverage of typed callbacks remain open. |
| gRPC | Quickstart generated-client/composition suites, CLI native status/payload checks and descriptor drift; pinned native Buf FILE check against exact base, bidirectional source/generated equivalence and six real gate fixtures | All four RPC forms retain deadline/cancellation/capacity/auth semantics. Initial historical baseline is built from complete base proto sources until a committed descriptor exists. Wire compatibility is separate from runtime authorization, production TLS/mTLS/proxy/load and additional clients, which remain open. |
| Background jobs | Bounded worker/queue/schedule/retry/cancellation suites and actual CLI jobs | This backend is volatile. Do not claim restart delivery, transactional durability or distributed scheduling; durable backend and production stress/soak remain open. |
| Event bus/webhooks | Core/facade event suites, signed webhook loopback and composition acceptance | Distinguish queue admission, handler completion and receiver acknowledgement. Local queue/dedup state is volatile; native brokers, persisted delivery and production TLS/interoperability/soak remain open. |
| Transactional outbox | Real PostgreSQL atomicity/claims/fencing tests, immediate database stop/restart with WAL recovery; killed application/worker processes, durable receiver inbox reconciliation and parked unknown state | Business data and row commit together; stale owners cannot settle; lost settlement remains unknown. The owned single-node process restart does not prove host/power loss or HA/failover. Validate deployment retry/retention and the actual receiver. Conditional at-least-once is not exactly-once. |
| Object storage | Real owned S3 suite/file API; post-dispatch receipt/cleanup cancellation; process-death orphan listing, exact-key abort, committed-object preservation and lifecycle-rule readback | Invalid/lost write acknowledgement stays unknown; no automatic write retry. Automatic age-based provider cleanup, production TLS/IAM and provider interoperability remain open. S3 presigned PUT remains unsupported. |
| Plugin interface | `plugins`, `plugin_workers`, external plugin consumer/CLI | Registration fails before I/O for incompatible/duplicate composition; resources and workers keep their existing owner. Static code is trusted application code; no sandbox/hot replacement/ABI claim. Ecosystem/deployment acceptance remains open. |
| Advanced tooling | Existing generated-project, discovery/watch/bench and SDK tests | Preserve actual generated projects and conservative selection/report semantics. JUnit and quantified developer-loop/runtime results remain separate workstreams. |

## P3 — stable release

| Roadmap criterion | Concrete preparation | Remaining acceptance condition |
| --- | --- | --- |
| Release maturity | Existing API/MSRV policy; unpublished deterministic source-candidate preparation with integrity regressions; changelog/migration amendments | Actual Cargo registry package rehearsal, package-name/version decisions, complete consumer docs/notes, native artifacts/SDKs, independent reproducible builds, signing/provenance and explicit owner authorization. A source tarball meets only its stated source-integrity scope. |
| Security maturity | Existing threat model, disclosure instructions, fresh advisory/deny policy and candidate tests | Complete candidate/platform execution, review new advisories, verify private reporting access and actual deployment identity/TLS/secret/ACL policy. No policy text constitutes certification. |
| Stress/soak/dependency failure and resource evidence | Original 20–3600-second lifecycle soak; new 600–3600-second independent-process fixed-arrival REST load, full-body checks and post-idle FD/thread accounting; TLS stream and native service failures | Long-duration representative deployment soak on independent hosts; extend driver/task and allocator accounting and reproduce deployment dependency recovery. CPU/RAM/binary-size/performance target acceptance remains in its dedicated workstream. |
| Public APIs/failure states/feature isolation | Existing real-base SemVer, report compatibility, OpenAPI/SDK/native descriptor tests and independent feature graphs; uncertain-write classification fix | No unexplained signature/wire/storage/behavioral break, hidden optional dependency or unowned failure path; complete native consumer and platform matrix and disposition every blocker. |

## Release blockers and required evidence

These priorities concern release risk, not the P0–P3 phase numbering. None can
be closed by changing a checkbox, increasing a timeout until a test happens to
pass, suppressing an advisory, or treating an ignored test as success.

| ID / priority | Blocker | Exit evidence / responsibility |
| --- | --- | --- |
| R1 — critical | Current candidate still requires every supported platform/feature/security/contract gate | ADR 0034 removes the semantic CLI test's clock race and tightens exact errors while preserving real deadline gates. Require exact candidate run records, including Windows and generated consumers; older PR #38 success remains historical. Local results and hosted CI stay separately scoped. |
| R2 — critical | Production identity, tenant/object permissions and deployment transport are not accepted | The owned HTTPS rotation/revocation/secret and encrypted WS/SSE/gRPC fixtures add scoped evidence. Deployment-owned ingress/issuer/native-service validation, trusted proxy/origin reachability, actual object ACLs, provider interoperability and ongoing stream entitlement policy remain required. |
| R3 — critical | External-effect and crash recovery boundaries still need operational acceptance | New application/worker process death, authoritative inbox reconciliation and durable unknown handling complement the existing database crash test. Native S3 orphan observation, exact-key cleanup and lifecycle readback are separate. Host/power loss, HA/failover, production receiver reconciliation and automatic age-based provider cleanup remain open. |
| R4 — high | Sustained resource and overload behavior is not production-proven | The repeatable 600-second independent-process/fixed-arrival profile asserts complete responses and post-idle FD/thread reclamation; separate TLS stream tests cover drops/backpressure/stop order. Require representative independent-host/deployment-duration overload and recovery, internal driver/task accounting and the separately owned performance evidence. |
| R5 — high | Contract evolution includes more than Rust signatures/current snapshots | Retain actual-base Rust/OpenAPI/protobuf, versioned report meanings, generated Rust/TypeScript/native gRPC and macro/feature/platform checks. ADR 0035 permits reviewed unpublished API breaks with updated consumers; it does not permit undisclosed wire/storage changes or erasing unknown outcomes. Published compatibility and durable-data migrations retain their own acceptance. |
| R6 — high | Distribution is not a verified reproducible signed release | Registry package/dependency resolution rehearsal without publishing, full licenses/notices, independently rebuilt artifacts and verified signing/provenance. Source archive reproducibility alone is insufficient. |
| R7 — high | Release/support decisions are not authorized | Product-owner approval of package names/version/profile, migration and residual risks; verified private disclosure channel and maintenance/support responsibility. |
| R8 — open product criteria | Remaining roadmap capabilities and numerical product targets | Preserve all explicitly listed exclusions and current missed/inconclusive/unverified measurements. A profile decision cannot silently remove work or close a phase. |

## Reconciliation and cleanup acceptance

For outbox, record committed business state and outbox state separately from
destination acknowledgement and persisted settlement. On lost settlement,
retain unknown outcome and allow only the existing fenced recovery/explicit
application reconciliation. A test double proves coordinator behavior only;
real PostgreSQL transactions prove their tested database behavior, not cluster
failover or receiver exactly-once effects.

`scripts/run-postgres-recovery-tests.py --allow-write --pg-bin <directory>`
owns a fresh loopback PostgreSQL cluster with `fsync`, `synchronous_commit` and
`full_page_writes` enabled. The transaction test commits business/outbox data,
hands control to an immediate server stop/restart, verifies a changed native
server-start timestamp, then verifies retained data, a higher lease fence and
stale-settlement rejection. The helper requires all 16 outbox and five SQL
fixture tests plus the existing outbox CLI acceptance, checks for remaining
fixture schemas, and stops/removes its cluster. Its POSIX process groups,
bounded TERM/KILL cleanup, optimized-Python refusal and failure-preserving
teardown have five separate regression tests. A successful forced cleanup does
not turn a failed graceful stop into success. Ordinary external-service mode
still states explicitly when only pool reconstruction was tested.

The three newly required cases additionally kill the application around
transaction commit and the actual supervised worker after receiver commit but
before acknowledgement. A separately started worker reconciles the receiver's
durable inbox and effect without duplication; stale fencing and a deliberately
parked unknown state remain asserted. Ordinary hosted PostgreSQL service mode
executes these cases, while the owned local-cluster runner separately proves
database-process stop/restart.

For storage, inspect actual object/multipart state after failure when the
fixture permits it. An invalid response after PUT dispatch, a lost multipart
completion response or cancellation can leave a committed object. An abort
attempt must not be presented as proof of rollback. In-process cleanup owns
its writer/buffer until completion or handoff; native bucket lifecycle remains
required for process death or a lost upload ID. Do not delete a possibly
committed application object merely to make cleanup counts green.

## Budget and evidence handling

Run focused local regressions first, build each selected feature graph once,
and reuse the existing service/CLI/contract harnesses. The new integrity tests
reuse an existing source job; no independent control plane or recurring load
service is added. Avoid repeated full CI runs for documentation-only edits.
An explicitly budget-skipped candidate must stay visibly unverified and cannot
be merged/released on the strength of older green runs.

Raw local evidence may be retained outside Git while a concise ledger, source
hashes, exact commands and limitations are committed. Preserve failures before
fixes and service cleanup failures. Never put real credentials, provider errors,
tenant data or private TLS keys in committed evidence. All provided fixtures
own loopback/temporary resources; no production mutation or package publication
is part of this work.
