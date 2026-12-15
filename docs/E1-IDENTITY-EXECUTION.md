# E1 identity reference: execution and remaining acceptance

## Consumer-efficiency follow-up — 2026-12-14

Base: main `048c72eb772340e30ffacb13a93f8cd639ad15c4`.
The optional native OIDC client now owns reusable provider protocol glue;
session SQL, local authority and refresh fencing remain application-owned.
The reference uses one combined authenticator, a verified request-parts context
and typed endpoint metadata. Startup contract checking borrows schemas, and
standard status-specific problem schemas share copy-on-write storage. The
intentional `ResponseContract.schema` field-type change and its migration are
recorded in [E1 API changes](E1-API-CHANGES.md).

### Consumer source

The [v2 source report](../examples/identity-workflow/measurements/source-consumer-efficiency.json)
counts the complete application bridge, shared session/authority infrastructure
and authored configuration. Historical v1 reports are unchanged.

| Scope | Integration baseline: APIKit / native | Current: APIKit / native | Current reduction |
| --- | ---: | ---: | ---: |
| Recurring infrastructure | 2,678 / 2,584 (-3.64%) | 2,026 / 2,659 | 23.81% |
| Including authored configuration | 2,770 / 2,677 (-3.47%) | 2,123 / 2,754 | 22.91% |
| Fixed historical native denominator, infrastructure | 2,584 native | 2,026 / 2,584 | **21.59%** |
| Fixed historical native denominator, combined | 2,677 native | 2,123 / 2,677 | **20.69%** |

The 20% source arithmetic target passes even without credit for the native
comparison interface's added lines. The 40% target is missed. This is 652 fewer
APIKit consumer infrastructure lines, not a claim about framework line count or
task duration. The existing SQLite/enterprise portfolio source-report check
also passes unchanged; its original comparability limits remain in force.

### Active deployment runtime

The existing `identity_build.py` and `identity_profile.py` run real
provider-created sessions, verified HTTPS and PostgreSQL for `GET /me`.
Each complete campaign has six paired trials, one-second warmups, three-second
timed windows, four connections, two client workers and two Tokio workers per
application. All use Rust/Cargo 1.100.1, release opt-level 3, debug level 1,
16 codegen units and no LTO/incremental override. No owned build ran alongside
timed requests. Intervals are the existing 10,000-resample paired-trial median
bootstrap; distinct revision campaigns are not a paired revision experiment.

| Campaign | Native / APIKit peak RSS medians (MiB) | Paired RSS overhead | 95% interval | Successful requests / failures |
| --- | ---: | ---: | ---: | ---: |
| Fresh integration-main baseline | 10.6465 / 18.1875 | 70.78% | 70.01–73.58% | 28,414 / 0 |
| Deployment before standard-schema sharing | 10.9180 / 14.4063 | 32.13% | 31.22–34.09% | 55,619 / 0 |
| Deployment with shared schemas | 10.9492 / 13.5469 | **23.93%** | **22.16–25.13%** | **60,789 / 0** |
| Default embedded CLI at `1e360d9` | 11.1094 / 16.3789 | **47.65%** | **46.08–48.51%** | **66,963 / 0** |

The **20% RSS limit remains missed**. Sampled peak RSS includes executable
mappings. After-load paired median mapping differences are about +2.111 MiB
executable files, +0.113 MiB other files, +0.012 MiB explicit heap, +0.477 MiB
other anonymous mappings and -0.102 MiB named stacks. Sharing removed almost
all of the earlier +1.059 MiB heap difference. These boundary snapshots do not
identify individual live Rust objects and cannot be summed as peak-RSS medians.

The final deployment's CPU/request increase is 7.95% (95% interval -1.98–14.82%),
meeting the 15% primary limit in this campaign. Throughput loss is 5.90%
(-1.52–14.42%), P50 change -3.72% (-6.72–15.01%) and P99 change 26.27%
(4.09–89.78%): those target verdicts remain inconclusive. Allocation counts,
whole-service cost and longer/independent-host load are unmeasured.

Deployment explicitly uses `--no-default-features`: actual compiler artifacts
and dependency trees omit CLI and `schema-validation`, while retaining macro,
OIDC-client, PostgreSQL, jobs, events and outbox support. E1 did not install a
runtime schema-validation policy before this split. Typed/domain validation,
static contract checks and response-header enforcement remain active. The
default embedded-CLI variant is a separate build/cost scope and also misses
the 20% RSS target. Its CPU/request increase is 5.54% (1.20–12.62%), meeting
the 15% limit in this campaign. Throughput loss is 0.21% (-8.15–10.48%) and
P99 increase 12.33% (-0.28–35.68%); those verdicts remain inconclusive. No
deployment result is assigned to the embedded variant.

All complete campaigns passed cleanup without forced application termination.
The first shared-schema attempt stopped before any trial because binary-copy
space was exhausted; its failed record is retained. Only completed compiler
caches were removed before retrying the same preserved binaries. Historical
runtime +71.16% and the earlier +32.13% result are not rewritten or discarded.
The new measurements bind an uncommitted candidate by per-file source hashes;
their recorded base HEAD must not be relabeled as the eventual PR commit.
The initial PR tree exactly matched these measurement inputs. Subsequent CI
repairs centralize existing `zeroize`/`async-trait` declarations and correct a
YAML command scalar; the original measurements are not relabeled as fresh runs
of those manifest changes. Configuration counts include the new shared entry.
All four deployment dependency/feature trees and both lockfiles remain
byte-identical after that inheritance change. The embedded campaign binds the
clean `1e360d9` source. Later test-only repairs start byte-identity fixtures'
unchanged 500 ms credential lifetime after application build and explicitly
cross the chosen HTTP deadline under a controlled clock in the SSE handoff
test. Production source and policies are unchanged; producer poll/drop,
capacity and outcome assertions remain in place.

Compact report SHA-256 receipts (full raw bundles are not added to Git):

- Main: `bab3962b7dd6c8887b57b9e0c08018f3afd86756b5f4a42339f37b1c380f641c`.
- First deployment: `77c90db42696507dec61463beb8a2a6d4ea219b102dd2e53221822af2bdb7261`.
- Shared-schema deployment: `8203f8af8c19efe3568d8a492152c9684fd4480dc23c87fbcf5bc42059c497d4`.
- Embedded CLI: `7d3af92fb9e81e23cea25be3f67501e06c310f8c32bef430164737125b34e89b`.
- Protocol acceptance: `15bcfa914296a91a110a7c38b2578705737b5e45b64ae31060053977df22ecd7`.

### Validation and remaining goals

Focused local authentication, context/CSRF/lifecycle, macro/compile-fail,
schema-sharing/isolation and contract-reference tests pass. The typed-route
conversion and final embedded binary preserve the existing 315,082-byte
canonical OpenAPI snapshot. Local protocol acceptance passes 42/42 cases,
21 per arm, including provider failure, application death, refresh fencing and
outbox recovery. Canonical CLI checks cover all 14 operations and real doctor;
cleanup passes. The protocol report correctly remains `incomplete` (exit 2),
because it does not establish browser cookie/redirect enforcement or SDK use.
Python acceptance/provenance tests, all five workspace lock checks and the
29 dependency-isolation graphs pass. Current-head CI service/browser/SDK/platform
results are tracked in [PR #47](https://github.com/ugur-murat-alt/ApiKit/pull/47);
earlier PR #43 results do not certify this revision. The local Chromium launch
is blocked by the host's
process/socket sandbox; browser acceptance must use the existing hosted lane.

The 30% task-time goal, 25% token/tool goals and 30% correction/configuration
goals remain **unverified**: there is no new qualifying independent task cohort
or complete model/effort/provider/tool telemetry. Source size, build duration
and functional-test duration do not substitute for those measurements. The
40% source goal and 20% active deployment RSS goal remain open, so this work
does not close E1 or claim production/release acceptance.

## Historical E1 implementation and integration evidence

The following PR #43 record retains its original scope, dates, measurements and
remaining-gate statements. Current follow-up results are separated above.

Workstream: existing PR #43, `feat/e1-identity-workflow`.
Starting head: `c947fa4094b58e4ee1238bb7c8a4d44fad4207ce`.
Actual main base: `b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`.
The original head's 87 successful CI checks do not certify these new changes.
The [frozen contract](E1-IDENTITY-ACCEPTANCE.md) remains authoritative.

## Implemented scope

Both implementations in [the reference workspace](../examples/identity-workflow/README.md)
provide all 14 identity operations. They share domain rules, migrations, a mature
OAuth/OIDC client, protected local session storage, authoritative membership and
the same real-service acceptance. APIKit uses its existing typed resource graph,
request operation, native PostgreSQL pool, event bus, outbox and task supervisor.
Direct Axum explicitly owns the equivalent connections, request admission,
database pool and bounded worker/retention tasks.

No identity server, ORM, dependency container, second lifecycle system or E2
transport model is introduced. The provider is actual Keycloak 26.8.2 with a
confidential client, Authorization Code/S256 PKCE and RS256 ID tokens. Its
official distribution SHA-256 is
`dd124787283918bc597628887168333465ee2a811a389e0003569e52be7e487f`.
Actual local tools are Rust/Cargo 1.100.1, PostgreSQL 17.12 and Java 21.0.13.1.
The declared product compiler floor remains Rust 1.95.0.

Concrete framework changes follow the consumer's needs:

- The canonical registry describes real bodyless 302/303 redirects, cookie
  security, session-bound CSRF, required response headers and private/no-store
  finalization, including rejection and deadline paths.
- Login and callback are explicit protocol transitions. Generic live scanning
  rejects them even when a caller opts into writes. The isolated provider driver
  performs the exchange instead.
- `AuthenticatedRequest` and `AuthenticatedContext<T>` extract existing verified
  request data without a second SQL lookup. A sealed optional payload cannot
  replace the principal, trace or operation owner. It is attached only after
  the verifier and declared policy succeed.
- `Api::authenticator_resource` binds the existing typed managed resource after
  startup and checks the actual scheme/capabilities before serving. Incorrect
  type/key or policy is diagnosed offline where possible; failed runtime binding
  awaits ordinary resource cleanup.
- Macro use of an authenticated extractor on a public route is a compile error.
  Explicit contracts can request the same offline validation. An arbitrary,
  unmarked Axum handler cannot be inspected statically and fails closed at
  extraction instead.

These changes have intentional unpublished Rust contract differences; see
[the migration/disposition record](E1-API-CHANGES.md). The historical SQLite and
enterprise source/productivity records retain their original meanings.

## Local execution record

All service attempts use real disposable PostgreSQL and Keycloak, exact CA and
hostname validation, the existing TLS relay owner and separate application
processes. They never replace verification with a synthetic principal. Application
and provider processes must share one command supervisor in this host because
separate command cells have separate loopback/process namespaces.

| Attempt | Observed result | Disposition |
| --- | --- | --- |
| Service preflight 3 | Real PostgreSQL commit/rollback/restart, HTTPS provider discovery/JWKS and fixture setup passed | Environment evidence only |
| Protocol 1 | Actual `doctor` failed through the strict TLS relay | Client-local Rustls configuration lacked HTTP/1.1 ALPN; fixed without reducing TLS validation |
| Protocol 2 | 4/42 cases passed; remaining run failed | The test client tried to deep-copy a lock-bearing CookieJar; changed to independent cookie-by-cookie copies. Retention setup now waits for actual periodic cleanup before testing the quota |
| Protocol 3 | 42/44 passed: both arms passed all 21 service cases | Generated Rust SDK consumer constructed an additional unconfigured default HTTP client and panicked; neither SDK gate was accepted |
| Protocol 4, source-identified functional build | **44/44 passed**, APIKit 22/22 and native Axum 22/22; both SDK consumers exercised ten operations on each arm | 194.378 s; cleanup passed, no remaining relay workers/sockets, no input drift. Deliberate incomplete exit 2 because a protocol client does not establish the browser lane |
| Protocol 5, maintained OIDC/PrivateJar graph | **44/44 passed**, APIKit 22/22 and native Axum 22/22, including both generated SDK consumers | 170.211 s; source and binary hashes match the new build gate, cleanup passed with zero remaining relay workers/sockets and no input drift. Protocol-only exit 2 remains deliberate |
| Hosted browser candidate `15315ae` | Browser launch blocked before service tests | The downloaded Chromium shell could not start with the required sandbox. The next candidate selects the runner's packaged Chrome and retains launch diagnostics; sandbox and host policy stay enabled |
| Hosted browser candidate `6f57c9d` | **36/44 passed** with actual Chrome 158.0.8127.88, PostgreSQL 18.7 and Keycloak 26.8.2 | The four callback-negative/replay cases failed on each arm. `page.route` did not intercept redirected request hops, leaving the negative input unchanged and replay witness absent. A login-scoped CDP request interceptor now requires both real hops; a new hosted run must verify the fix |
| Hosted browser candidate `9de8f73` | SDK preparation stopped at the strict canonical snapshot check; browser cases did not run | Removing the old dependency graph removed a transitive `serde_json/preserve_order` feature. The callback parameter array changed order without changing any parameter contract. The producer now explicitly sorts query-property parameters, preserving URI path order and schema-array order; regression tests run with and without the map feature |

The maintained graph subsequently passed the real hosted browser gate on
`cc6f7e686b942433a16b107690a99e020052b9e3`: **44/44 cases**, APIKit 22/22 and
native Axum 22/22, in **130.980 s**. Actual sandboxed Chrome 158.0.8127.88,
PostgreSQL 18.7 and Keycloak 26.8.2 ran both generated SDK consumers and all
callback-negative/replay cases. Cleanup passed with zero remaining relay
workers/sockets and no test-input drift. The
[complete downloaded artifact and provenance](https://github.com/ugur-murat-alt/ApiKit/tree/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/identity-workflow/measurements/evidence/ci-browser-cc6f)
retain the original report, eleven public input snapshots, strict contract check
and SDK generation manifests. GitHub tested synthetic PR checkout
`3a1fbdb5935c825a805a111a25aacebbcd6dd114`; its complete Git tree was verified
identical to the branch tree `444afa37e08df077128d138f8aec92b5696c20f9`.
The artifact ZIP SHA-256 is
`416797f7c9db11773b00e33198bf65480934f8f7dd5439d7d7f22b694d176a1c`.
The generated OpenAPI matches the committed canonical snapshot byte for byte.
The report asserts both browser startup and the complete browser identity
workflow. Its `full_e1_acceptance` remains false because the separate numeric
and productivity requirements below are not satisfied.

Failure reports are preserved. The third run retained binary hashes, test-input
hashes, original public test inputs and an empty end-of-run drift list. Its
observed `/proc` CPU/RSS/startup data is not a matched runtime benchmark.
The fourth build records framework and identity source hashes before/after the
real Cargo build, unchanged inputs and exact binary hashes in the
[local evidence directory](https://github.com/ugur-murat-alt/ApiKit/tree/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/identity-workflow/measurements/evidence/local).
Before the baseline commit, the staged whitespace check removed only redundant
final blank lines in four new manifests and the new session migration. The
before/after hashes are retained in `eof_normalization.json`; dependency and
SQL behavior are unchanged. A baseline rebuild and exact-head hosted acceptance
remain distinct from the immutable fourth-run report.
The SDK consumer now explicitly initializes every generated configuration field,
retaining one client with local TLS trust/provider selection. The pinned generated
SDK sources themselves are not patched.

### Maintained dependency transition

The first hosted dependency gate correctly rejected the `chrono` advisory in
the initial OAuth/OpenID/biscuit graph, Fernet's license under the existing
policy, and three duplicated workspace dependency declarations. The reference
now uses Huskarl 0.11.11, its native verifier 0.11.4 with RSA 0.10.0, and
Cookie 0.18.4 PrivateJar. Its explicit transport still permits only one real
send per code/refresh exchange, including library-level retry attempts.
The [session design](../examples/identity-workflow/session/README.md) records
the exact claim validation, credential format and stricter zero-leeway `iat`
behavior. Old Fernet records fail closed when consumed; there is no fallback
decoder or deletion of retained uncertain outcomes.

Real Cargo resolution, locked workspace check/build, formatting and Clippy
with warnings denied passed. The retained workspace test log contains **11
passing tests**: one canonical application contract, two domain tests and eight
session tests. The initial test-only signer-helper compile error is also
retained. Cargo-audit 0.23.0 reports no vulnerabilities or advisory warnings in
the 412-dependency lockfile; cargo-deny 0.22.3 passes the unchanged advisory,
license, dependency and source policy. Tool/archive hashes, the RustSec
database revision, commands and exact source/binary hashes are in the local
evidence directory. The earlier protocol/browser runs are historical evidence
for the earlier graph. Protocol attempt 5 independently passes all 44 real
provider and SDK cases on the maintained graph; its build binding and eleven
test-input snapshots are retained. Browser acceptance remains a separate gate.

The 21 common service cases exercise missing/invalid credentials, fixed redirect
targets, wrong state/nonce, challenge expiry/replay, cookies, exact-Origin CSRF,
tenant/object permissions, membership revocation, profile/outbox commit and forced
rollback, preferences/session restart persistence, owned/foreign/current/all
session revocation, expiry, concurrent refresh, actual provider session revocation,
provider outage/deadline, genuine upstream 200 held across logout or process death,
in-flight outbox receiver death/restart and bounded retention. The late-provider
test delays a real provider response; it does not invent one.

## Browser, SDK and platform boundaries

This host runs native PostgreSQL and Keycloak successfully. Podman is installed
but container startup is blocked by host socket/cgroup restrictions. Chromium
156.0.8078.79 with Playwright 1.62.0 cannot create its required Unix socket here;
the sandbox remains enabled and no local browser success is claimed. A protocol
client's cookie jar cannot prove browser SameSite or navigation behavior.

The identity CI workflow runs the actual Chromium-based Chrome flow on Ubuntu with a sandbox,
the pinned provider, PostgreSQL and both generated-client consumers. Its local
ephemeral certificate SPKI pin is scoped to this fixture; native HTTPS clients
still use explicit CA/hostname verification. Linux/Windows and stable/MSRV
compile, test and clippy jobs cover both references. Exact remote candidate
results must be recorded before declaring those gates passed. All four identity
compile/test/clippy combinations and the real browser/SDK job passed on
`cc6f7e6`; that identity workflow still failed its separate facade artifact
upload. The failed upload log and exact failing step remain in
[the retained CI attempt](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/identity-workflow/measurements/evidence/local/ci-facade-cc6f-attempt5.json).
Later candidates need their own complete workflow results; this record does not
transfer a previous head's green status.

Rust and TypeScript clients are generated from the registry with unmodified
OpenAPI Generator 7.20.0 output. Explicit 4XX/5XX error fallbacks on redirect
operations prevent the Rust generator from treating a bodyless 303 as a JSON
Problem success body; ordinary operations retain the previous default response.
Browser navigation and OIDC callback exchange remain browser responsibilities.
The v1 CLI still reports HTTP non-2xx with its original nonzero exit semantics;
declared success is separate metadata.

## Source, task and runtime measurements

[The reproducible source scope](../examples/identity-workflow/comparison.json)
counts session/provider/configuration infrastructure on **both** sides. Domain
business code, test/fixture code, generated clients and authored configuration
are separately identified. The existing repository counter is reused. The source
report does not assert functional or productivity acceptance. The current
[source report](../examples/identity-workflow/measurements/source-maintained-oidc.json) counts
2,678 APIKit versus 2,584 native infrastructure lines: **-3.64% reduction**
(APIKit is larger). Including authored configuration gives 2,770 versus 2,677,
or **-3.47%**. Both include the same 1,749 lines of authored shared infrastructure.
The applicable 20% and advanced 40% targets are **missed**. APIKit's additional
canonical tooling capabilities explain some extra work but do not change that
predeclared denominator or retroactively make the target inapplicable.
The earlier 2,475/2,381 report and its browser-harness revision remain in
`source.json` and `source-ci-browser.json`; the maintained dependency adapter
adds real shared authored work, which is counted on both sides.

The current breakdown is 1,749 shared lines plus 929 APIKit-specific versus
835 native-specific lines. With the native reference unchanged, the primary
target would require at least **611 actual APIKit-side lines** to disappear,
leaving at most 318 APIKit-specific lines. This is not a license to exclude the
provider/session adapter or move handwritten work into configuration. A static
follow-up review identified narrower serving-activation, typed route-contract
composition and context-authenticator adapter repetitions. They are remaining
design opportunities, not implemented APIs or measured reductions, and their
removal cannot be assumed to close this gap. Durable refresh ownership, claim
verification and bounded I/O remain required behavior on both sides.

The existing ADR 0033 experiment controller adds only the explicitly selected
`identity-preferences-summary-v1` task. It freezes an accepted 14-route source
baseline, public fixture artifacts and one consumer per clean run. The summary
route is absent in the baseline. Real checks provision fresh PostgreSQL/provider
state inside each trial and retain every attempt. The platform does not expose
an exact model version, effort or token/tool collector: these fields remain null
with reasons in the separate observational agent lane. That lane never qualifies
as the controlled productivity product target, regardless of successful tasks.
The initial observational cohort freezes local commit `0809dbd3`, whose exact
tree is public commit `a67dec8822c5781c8f0b103959c9ca0b30597946`; the original
commit object and transfer mapping are retained. That baseline predates the
dependency transition above, so its task times are not measurements of the
updated dependency graph's build/runtime cost.

[Observational cohort 01](../examples/identity-workflow/measurements/evidence/agent-cohort-01/README.md)
is complete: all six fresh sessions passed the frozen nine-check maintenance
task. Native Axum's median task-to-acceptance time is **269.611 s**, versus
**330.252 s** for APIKit; the median paired reduction is **-27.79%**. One APIKit
trial has a retained failed first required check and a passing second check.
This small cohort shows no time improvement and remains explicitly nonqualifying.
Tokens, tool/configuration counts, total correction work and cost remain null;
the complete required-check ledgers, source patches and raw output envelopes are
retained. No human trial or current-dependency build-cost result is inferred.

### Active release runtime

The existing benchmark owners now run the complete reference's authenticated
`GET /me` with a real provider-created opaque session, PostgreSQL and HTTPS.
[Runtime attempt 01](https://github.com/ugur-murat-alt/ApiKit/tree/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/identity-workflow/measurements/evidence/active-runtime-01)
retains the release build, all twelve trial results, all 24 warmup/timed raw
latency and process sample sets, source/binary hashes and cleanup evidence.
The locked release build completed in **638.020 s** with Rust/Cargo 1.100.1,
optimization level 3, debug level 1, 16 codegen units and no LTO/incremental
compilation. It is one shared-workspace build, not a controlled per-arm build
time comparison. The release binary's strict offline contract check also passed.

Six paired trials use fresh application processes and schemas, one-second
warmups, three measured seconds, four connections, two load workers and two
Tokio workers per application. All **12/12 trials passed** with **57,038 timed
successful responses and zero failures**. Every application shut down with
exit 0 without forced termination; provider/database and relay cleanup passed.
The measured input hashes were unchanged from build through final inspection.
The build records `85ed690`; subsequent `cc6f7e6` changed only workflow/evidence
outside the explicitly hashed product and measurement inputs.

| Metric | Median paired effect | 95% paired bootstrap interval | Primary limit | Observation |
| --- | ---: | ---: | ---: | --- |
| Throughput loss | 9.81% | 0.09% to 15.21% | <=10% | Inconclusive |
| P50 latency increase | 6.54% | 0.19% to 12.00% | <=10% | Inconclusive |
| P99 latency increase | 14.14% | -7.12% to 55.40% | <=15% | Inconclusive |
| CPU per successful request increase | 11.69% | 8.12% to 15.63% | <=15% | Inconclusive |
| Sampled peak RSS increase | **71.16%** | **69.60% to 72.64%** | **<=20%** | **Missed** |
| Allocation count per successful request | null | Unmeasured | <=15% | Unverified |

The median sampled peaks are **18.45 MiB for APIKit** and **10.80 MiB for Axum**,
an approximately 7.65 MiB difference. Percentages use the existing paired-trial
estimator, not the ratio of these arm medians. The same six boundary `smaps`
snapshots separate the mean post-load RSS difference into about **3.65 MiB of
executable file mappings**, **1.41 MiB of other file mappings**, **2.24 MiB of
explicit `[heap]` mappings**, **0.37 MiB of other anonymous mappings**, and a
small negative named-stack difference. These additive boundary means are not
the sampled peaks. File mappings include shared libraries and private/COW
pages; `[heap]` is not a complete allocator accounting. No new profiler run or
unproven causal attribution is implied by this classification.

This is a shared-host, closed-loop, short-duration application-process sample.
Latency includes the owned TLS relay and real database work, while measured
CPU/RSS cover only the application PID. Provider login, migrations and setup
are outside the timed path, and shared provider/database/OS caches are warm.
The wide intervals cannot establish the remaining primary performance limits.
Browser, all-endpoint runtime, independent-host load, allocations and per-arm
cold build cost are separate measurements. The original diagnostic report's
`private_fixture_retained: true` is preserved; a subsequent hash-bound cleanup
receipt records removal of its credentials and private service state.

### Disabled and enabled-unused facade scope

The [existing feature controls](../benchmarks/IDENTITY.md#facade-feature-isolation)
compare this candidate's minimal facade with E1's selected optional facade
features. The positive compiler control covers enumerated `cfg`-disabled
modules; idle/startup and ordinary `/json` trials observe the selected unused
features. They do not cover the example-owned Huskarl/PrivateJar/session stack
in an unused mode, or isolate E1 changes in unconditional framework code.
Both candidate variants include those unconditional changes. The active
identity measurement above remains separate from this narrower feature lane.

On `cc6f7e6` all four execution steps completed, but the upload path error means
the raw feature bundle was not available. Its textual job summary is retained
only as a failed attempt. The correction resolves existing sibling paths before
all other job steps; the 28 artifact patterns, failure handling, measurement
commands, thresholds and output scope are unchanged. A completed job and its
matching artifact are required to establish the corrected candidate's result.

## Remaining limitations

- E1 remains open: the applicable source target is missed, the observational
  task cohort shows no speed improvement and cannot qualify with unavailable
  model/token/tool telemetry, and measured active RSS misses its primary limit.
  CPU/throughput/latency intervals are inconclusive; allocations and whole-stack
  disabled/enabled-unused costs remain unverified. The real browser/SDK pass
  does not silently close these distinct requirements. The final candidate also
  needs its own complete CI and artifact result.
- The selected reference's provider signing keys are a validated startup
  snapshot; a new key ID requires controlled resource/application restart. This
  profile does not claim transparent JWKS rotation or multiple issuers.
- Refresh uses durable ownership and fencing. A confirmed `invalid_grant`
  revokes locally; any other uncertain exchange clears credentials, retains an
  uncertain state and requires login. No retry can prove atomic HTTP+SQL commit.
- Local logout/revocation does not imply global provider SSO logout. Existing
  realtime streams are outside this REST session acceptance.
- Outbox delivery remains at least once. A transactionally unique receiver
  receipt makes this fixture's effect idempotent; it is not exactly-once delivery
  for arbitrary external consumers or proof of host/HA failure recovery.
