# E1 / Q1 / E2 integration: PRs #43, #44 and #45

Date: 2026-12-14. Base main: `b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`.
Branch: `integration/pr-43-44-45`. This is a draft integration candidate;
neither source-PR CI nor this record declares product, deployment or release
acceptance. No source-PR measurement is replaced by an integration result.

## Frozen inputs and preserved history

| Input | Actual reviewed head | Source CI at review |
| --- | --- | --- |
| E1 #43 | `2b0192b7868f845affcc7d526ec6991998b5ee99` | 94/94 jobs, six workflows |
| Q1 #44 | `554a2c663d155253e0990a235818fbef0ff34472` | 87/87 jobs, five workflows |
| E2 #45 | `a32dcdc03161d1433c7f8d7c75d72b1b760351d6` | 93/93 jobs, five workflows |

The three file lists contain 699 unique changed paths, including 20 paths
changed by more than one source PR. Q1, E1 and E2 are integrated using merge
commits, retaining each exact source head as an ancestor. Main and the three
source branches remain unchanged. The 274 successful source jobs describe
three separate source trees; they do not certify the integrated tree.

Authoritative constraints: root `AGENTS.md`, `ROADMAP.md`,
`docs/PRODUCT-TARGETS.md`, `docs/ARCHITECTURE.md` and ADR 0032/0033/0035.
The [E1 acceptance](E1-IDENTITY-ACCEPTANCE.md),
[E1 execution](E1-IDENTITY-EXECUTION.md),
[Q1 v2 campaign](performance/q1-after-42/results-v2.md) and
[E2 evidence](verification/e2/README.md) retain their original source and
measurement boundaries.

## Integration decisions and regressions

- Keep Q1's installed CORS path and lazy optional worker state together with
  E1's resource-backed authenticator. The protected byte-route preflight must
  recognize the same validated typed authenticator binding as ordinary HTTP,
  gRPC and realtime; testing only the direct authenticator slot rejected valid
  E1/E2 composition before startup.
- Retain one request operation, absolute deadline, principal and cleanup owner.
  Authentication, authorization and session CSRF run before byte admission.
  E2's global/issuer-qualified tenant working windows and body ownership remain
  inside that owner. E1's required response headers, redirect rules and
  private/no-store finalization still apply to byte responses and failures.
- Preserve Q1's schema-future fast path for untyped requests, absent optional
  bodies, ordinary status-only responses and conditional GET/HEAD 304. A
  declared byte success is not an ordinary status-only response: it must still
  validate E2's managed producer and media metadata without collecting the
  stream as JSON. Response normalization remains before the fast-path decision.
- Keep one canonical Contract inventory for discovery, OpenAPI, CLI validation
  and SDK capability reporting. The CLI's early byte-response branch now
  retains E1's privacy and required-header checks. A bodyless redirect cannot
  also declare a byte response; an uploaded byte request may lead to a
  declared bodyless redirect. Generated streaming SDKs remain unsupported.
- Run one native actual-base SemVer comparison for the combined public API,
  with explicit E1/E2 dispositions, complete crate/rule/finding checks and
  retained negative tests. Native incompatibility remains an incompatibility;
  an accepted unpublished disposition is reported separately. Historical E1
  and E2 receipts are not relabelled as integrated native output.
- Generate the identity standalone lockfile with real Cargo resolution. Its
  new dependency edge to the already locked `sha2 0.10.9` follows the merged
  CLI graph; no dependency version, license or policy exception is introduced.

New integration regressions exercise the resource-bound cookie/CSRF byte path,
retained-body capacity and release after rejected headers, byte producer
validation with Q1 schema shortcuts, canonical byte/identity metadata, CLI
privacy/header/problem checks and incompatible redirect representations.
Existing E1/E2/Q1 tests and thresholds remain in place.

## Environment and validation boundary

The initial environment had Git but no Rust/Cargo or PostgreSQL installation.
Normal Git clone and HTTPS downloads worked despite the standalone DNS probe
failing. The real checkout and official Rust/Cargo 1.100.1 and 1.95.0 toolchains
were established before verification; rustfmt and Clippy are installed for both.
The service fixture uses native PostgreSQL and Keycloak, so Docker is not a
prerequisite for the declared E1 acceptance path.

The requested E1 head has a pre-existing MSRV evidence gap: its identity jobs
named `1.95.0` actually used the repository's `stable` override. The integration
workflow explicitly selects and verifies the compiler in each affected job.
Root workspace MSRV success does not substitute for the independent identity
workspace. Current integrated execution is recorded separately below.

Local checks, failures, source/binary identities and hosted results are kept
under `docs/verification/integration-prs-43-44-45/`. A failed attempt is retained;
an ignored service test is not counted as service acceptance. Local protocol
acceptance does not substitute for sandboxed-browser acceptance. Native API,
functional tests, source accounting and performance observations are separate
evidence lanes.

### Executed local integration checks

| Gate | Observed result |
| --- | --- |
| Workspace, all targets and all features | 922 passed, 0 failed, 43 explicitly ignored; 119 test binaries |
| Clippy, workspace/all targets/all features, `-D warnings` | Passed |
| Root rustfmt and independent identity workspace rustfmt | Passed |
| Root/benchmarks/orders/developer/identity locked resolution | Passed; the first identity mismatch and real Cargo correction are retained |
| Optional normal/build dependency isolation | 27 real Cargo graphs passed |
| Benchmark and measurement tools | 95 tests passed |
| E1 acceptance-driver unit tests | 15 passed |
| Source-release integrity harness | 10 passed |
| Historical E1/E2, integrated disposition and compiler-selection controls | 11 + 14 + 14 + 4 = 43 passed, including the observed cold-build output regression |
| Existing E1 and developer source accounting | Unchanged snapshots passed their original check commands |
| Independent E1 workspace on actual Rust/Cargo 1.95.0 | 11 passed, 0 failed, 0 ignored; normal application and fixture binaries built |
| E1 canonical OpenAPI and generated SDKs | Frozen snapshot unchanged; generated Rust and TypeScript files untouched; both consumers compiled and exercised against both applications |
| E1 real PostgreSQL/Keycloak protocol and SDK acceptance | APIKit 22/22 and Axum 22/22 passed; cleanup passed; driver exit 2 and `full_e1_acceptance=false` retained because browser enforcement is unverified locally |
| E2 real native acceptance | In-process, loopback, HTTP/1.1, HTTP/2 and binary WebSocket steps passed; online revocation and TLS deployment acceptance remain explicitly false |
| Fresh integrated native API comparison against actual main | Second native run accepted the exact 35 reviewed public-path findings; native exit 100 and `native_semver_compatible=false` retained |

The root workspace and E2 checks used actual stable Rust/Cargo 1.100.1;
the independent identity application, service fixture and generated Rust SDK
used actual Rust/Cargo 1.95.0. PostgreSQL 17.12 and Keycloak 26.8.2 ran through
the existing native isolated fixture, including TLS/SCRAM/OIDC/PKCE. The local
browser installation was blocked by an explicit download access denial; no
access or sandbox workaround was used. The existing hosted browser-services
job remains mandatory before claiming browser acceptance.

The [local candidate evidence](verification/integration-prs-43-44-45/local-candidate/README.md)
retains commands, failed attempts, raw output and source/binary hashes. The
initial test worktree was committed as `77d7adffae4bce2a1b8dccda66ac0982c54301b4`;
all 325 tracked Rust/manifest/lock inputs match that commit (file-set SHA256
`e05077b4a2e506c935fd325e374e18419a3aecb8124d622c8862f1fbe792fa81`).
The E1 before/after record retains its initially dirty HEAD observation and
proves the compilation/acceptance inputs did not change when that commit was
created. It does not retrospectively relabel the initial tree as clean.

The first real native comparison compiled the current clean source and returned
100, but the wrapper correctly failed closed on previously unhandled Cargo
`Checking <crate> v<version>` build-progress lines. Its failed receipt and raw
output remain intact. A narrow parser correction plus positive/negative
regressions was committed as `1c76a245b37912d538cbcff4cb826adc5f2c93b6`. A second
fresh native run on that unchanged clean HEAD/tree accepted the combined
disposition: 235 selected checks per crate, 44 default tool skips, exactly 35
public-path findings; apikit and apikit-cli each have 233 passing/2 failing
lints, and apikit-core has 235 passing/0 failing lints. The native major-change
verdict is not described as patch compatibility. Historical receipts and
parser-only rechecks are not substitutes for this second execution.

### Git transport and evidence identities

Ordinary Git push could not obtain terminal credentials. The authorized GitHub
connection transferred the verified trees and recreated only the new integration
commits, preserving the three source commit identities and ordered merge
parents. Its commit interface supplies new author/committer metadata, so the
local validation commit IDs and remote integration commit IDs differ. Every
remote tree was required to equal its local tree; each remote commit was then
read back to verify that tree and its ordered parents. The
[commit mapping and exact local payloads](verification/integration-prs-43-44-45/transfer-provenance/commit-map.json)
record this boundary without changing any original receipt or the sealed
`local-candidate/SHA256SUMS` package. The mapping/documentation itself is an
additional evidence-only commit whose remote tree is also verified. The final
remote HEAD is recorded in the PR and tested by hosted CI.

Hosted platform, browser and performance results must be linked to the final
PR head and their actual checkout identities. The existing PR workflows expand
to 100 expected jobs across six workflows; this is a coverage expectation,
not a claim that those jobs have already executed. Candidate performance
artifacts are separate from all source campaigns. The normal hosted workflow
does not run the large-transfer byte benchmark, so its success cannot close
E2's throughput/allocation target.

The [source input record](verification/integration-prs-43-44-45/source-inputs.json)
contains the exact shared paths and Git-blob preservation results. Its test-name
comparison is explicitly static and is not a substitute for execution.

## Product targets remain open

| Workstream | Retained source observation | Unclosed acceptance |
| --- | --- | --- |
| E1 | Infrastructure 2,678 / 2,584: -3.64% reduction; active sampled peak RSS +71.16% | >=20% source reduction, qualified productivity evidence, <=20% RSS, runtime uncertainty and allocations |
| Q1 | Public RSS +30.374–35.926%; lazy/unused and schema changes have their own v2 evidence | <=20% RSS, enabled-unused and allocation costs, historical Outbox +6.19% causality; advanced targets remain separate |
| E2 | Known/unknown 1 MiB download and chunked upload cost gaps; download allocations 26 to 51.09375 and upload 29.15625 to 57 blocks/op at 64 KiB | Large-transfer throughput/CPU/allocation efficiency and remaining deployment acceptance |

The E1 source's 44 real browser/service/SDK scenarios and E2's native
HTTP/1.1, HTTP/2 and WebSocket cases are required regression coverage, not proof
that the source-cost or runtime targets passed. Q1's performance and measurement
integrity gates stay active. No compression, payload encryption, online stream
revocation, new feature or unrelated optimization is included in this work.
