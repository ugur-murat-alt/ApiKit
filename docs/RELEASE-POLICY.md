# Public API, compatibility and release policy

The first public release is being prepared as **1.0.0-beta**. No APIKit
package was published under an earlier version; the old 0.x labels describe
unpublished development. The four release packages are publishable; examples
and fixtures remain excluded from publication. The existing MIT OR Apache-2.0
licensing is unchanged.

## Unpublished development policy (ADR 0035)

On 2026-12-13 the product owner confirmed that APIKit has no current package
users and authorized redesign of inadequate pre-alpha APIs and examples.
For the current unpublished source, backward compatibility is **not a product
requirement**: replacements/removals need no legacy shim, deprecation interval
or automatic version bump. This supersedes ADR 0018's preservation-first rule
for this stage. The supported Rust floor and licensing remain unchanged; the 2026-12-20
release decision below supersedes the publication-disabled direction. [ADR 0035](adr/0035-product-evolution-and-data-flows.md)
records the purpose and design constraints.

Each change still identifies affected Rust/macro/feature/wire/report/storage
contracts, explains its benefit, updates repository-owned consumers/templates,
and tests the new behavior and failures. Existing comparison jobs remain
enabled against real bases. A future intentional breaking change needs a
specific reviewed disposition and corresponding contract tests; blanket
suppression, fabricated baselines or version bumps that hide diffs are invalid.
The initial ADR integration changed no public Rust signature or wire format.
E1's subsequent cookie/redirect/context additions have a specific
[change record](E1-API-CHANGES.md), and the E2 exception below identifies its
byte/connection additions. Their original native comparisons remain separate
from the combined candidate's actual-base gate described below.
Historical report fields keep their original meanings; new
incompatible machine formats require a distinct version. Unknown persistent
business outcomes cannot be discarded as part of an API redesign.

Once a supported package or consumer contract is published, its declared
compatibility line and migration policy apply. The release decision below does
not authorize production deployment or a license change.

## Compatibility surfaces

| Surface | Contract and required review |
|---|---|
| Rust libraries | Public types, fields, constructors, traits, implementations, bounds, error variants, exports and native driver types exposed by `apikit-core`, `apikit` and the CLI library are consumer API. Removing an item, adding required trait methods/struct fields, narrowing accepted bounds or breaking exhaustive matches is reviewed as breaking. |
| Cargo features | Existing names, default sets and independent combinations are API. Optional adapters must not become unconditional. Enabling a new default or changing an exposed upstream major can break consumers even if internal source compiles. |
| Macros | Accepted syntax, generated names/paths/traits and behavior need explicit review and updated consumers when intentionally changed. Renamed-dependency and trybuild tests complement manual review; rustdoc-based SemVer checks do not prove procedural-macro compatibility. |
| HTTP/OpenAPI | The route registry remains the only contract source. Public path/method/status/media/schema/security/version behavior follows ADR 0015 and the pinned OpenAPI/SDK acceptance workflow. Authorization and tenant policy are part of behavior, not optional documentation. |
| gRPC/Protobuf | Optional native Tonic/Prost public types, canonical service/method names, protobuf field numbers/types, streaming signatures, access policy, message/deadline bounds and status/trailer behavior are consumer contracts. Native codegen and descriptor export complement real generated-client tests; existing OpenAPI tooling does not certify protobuf compatibility. |
| CLI and machine reports | Command/flag behavior, exit precedence and version-1 field meaning/types are stable within the compatibility line. Consumers must tolerate additive report fields; incompatible meanings/removals require a new report version and migration path. Empty/skipped/cleanup-failed runs must never become success. |
| Stored coordination evidence | Cache and idempotency key format, namespace, scope and persistence semantics need explicit migration analysis. A version bump does not authorize dropping pending/unknown business outcomes. |
| Operations | Deadline/cancellation, resource ownership, startup/shutdown, safe defaults and tested platforms are reviewed behavior. Performance improvements need the separate measured evidence; no zero-cost or production-readiness claim follows from CI success. |

The contract job also uses native [Buf 1.76.0](https://github.com/bufbuild/buf/releases/tag/v1.76.0)
with a committed SHA-256 pin for its Linux x86_64 executable. Its `FILE` breaking
rules compare the quickstart's generated registry descriptor against the exact
Git base's committed descriptor. For the first baseline without a committed
descriptor, native Buf compiles the complete historical proto directory and
records `baseline_kind: exact-base-proto-source`; missing imports fail. A
bidirectional comparison between the current generated registry and current
source-built descriptor verifies that this path represents the same schema
scope. Separate fixtures require unchanged/additive acceptance and rejection of
field renumbering, RPC streaming changes, empty and malformed inputs. Native
diagnostics, both descriptor hashes, base/candidate revisions and gate results
are retained. This covers the declared quickstart protobuf schema, not arbitrary
downstream schemas, authorization semantics, deployment TLS or every generated
language; their own acceptance remains required.

Native escape hatches remain native APIs. Their upstream types can expose an
upstream compatibility boundary; dependency updates must check consumer-facing
effects, not just successful workspace compilation. Internal/private items and
unstable test implementation details are not promised public API.

## Version decisions

APIKit follows [Cargo SemVer compatibility](https://doc.rust-lang.org/cargo/reference/semver.html).
The unpublished-development rule above applies until the first publication.
After publication, changes on the `1.0.0-beta` prerelease line require explicit
compatibility review and migration notes for incompatible contracts; prerelease
versions have distinct Cargo matching semantics and do not imply stability.
Once stable 1.0 is published, incompatible public changes require a major
version; compatible additions use a minor and compatible fixes use a patch.
Comparisons against the published beta must explicitly pin `1.0.0-beta`, rather
than relying on default registry version selection.

Security fixes may reject previously accepted invalid/unsafe input. Document the
affected behavior, rationale, migration and tests explicitly; do not silently
weaken a protection to retain that input. This increment's production live HTTP
rejection is such a narrowing. It does not remove a Rust public item or change
the CLI report version. Redis provider selection is also deferred to native TLS
use: applications compiling multiple/custom providers must explicitly install
their choice before resource startup. This removes an implicit global ring
selection; it is not a change to the compiled crypto algorithm set. Unrelated
behavioral breakage is not exempt from review.

SemVer tooling compares the PR to its exact base revision. For the first-release
rename only, the gate accepts baseline `aeeff65027d4d392e0458f4ae693c9e8b3483a05`
and the reviewed four-package mapping, applying the pinned rename-only patch to
a temporary copy of that base. It records the base, patch and file hashes and
runs the pinned native comparison with `--baseline-root`. Native exit 0 is
required. This is a name-mapped signature comparison, not a claim that the old
package names remain compatible. Later PRs with the renamed baseline use the
normal `--baseline-rev` comparison without the patch. A comparison against a
published beta must explicitly select `1.0.0-beta` as stated above.

A passing tool only
covers the compiled feature/target and supported Rust API analyses; it cannot
prove behavioral, macro, wire, persistence, object-policy or security
compatibility. Do not use a fabricated baseline, an empty check, or an automatic
version bump to bypass a failure. Explain any intentional incompatible result
in the PR and apply the release decision above.

## Historical E2 unpublished API disposition

The E2 change intentionally extends publicly constructible structs and one
exhaustive enum to declare real byte ownership and native CLI acceptance.
It uses the product owner's explicit authorization to redesign the current
unpublished APIs under ADR 0035. This is a source incompatibility, not a claim
of patch-level SemVer compatibility or permission to publish a package.

The actual-base comparison uses native `cargo-semver-checks 0.52.0`, Rust
`1.100.1`, all features and `--release-type patch` for `apikit-core`, `apikit`
and `apikit-cli`. Against base
`b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`, the native tool returns **100**:
`apikit-core` passes all 235 selected checks; `apikit` fails one rule and the
CLI fails two. Those rules report precisely these 19 public-path findings:

| Public item | Added member(s) | Public-path finding count |
|---|---|---:|
| `apikit::Contract`, also exported through `prelude` | `request_bytes`, `response_bytes` | 4 |
| `apikit::ConnectionContract` | `codec`, `framing`, `max_message_bytes`, `max_buffered_bytes`, `capacity` | 5 |
| `apikit::realtime::ConnectionPolicy` | `max_buffered_bytes` | 1 |
| `apikit_cli::RequestSpec`, also exported through `inputs` | `byte_body` | 2 |
| `apikit_cli::ResponseChecks`, also exported through `validation` | `bytes`, `byte_length`, `sha256` | 6 |
| `apikit_cli::RealtimeExchange` | `WebSocketBinary` variant | 1 |

Construct struct values using the existing constructors or default-update
syntax where available, or supply the new typed fields. Exhaustive exchange
matches must handle the binary variant when both features are enabled.
Repository-owned consumers and fixtures are updated. Byte contract tests,
real API-key/tenant/expiry tests, CLI HTTP/WS tests and native reference-client
acceptance verify the resulting behavior. CLI report v1 meanings and existing
JSON WebSocket, textual SSE and native gRPC contracts remain unchanged.

[`scripts/security/e2-api-disposition.json`](../scripts/security/e2-api-disposition.json)
contains the exact lint, public path, item and member set from the real native
run, including both exported aliases rather than deduplicating them away.
In the E2 source PR,
[`check-api-disposition.py`](../scripts/security/check-api-disposition.py)
ran the unchanged actual-base, all-feature, patch-level comparison and applied
that finite disposition. Its report keeps native status 100 and
`native_semver_compatible: false` in the retained report. The CI job accepts
only this explicit unpublished redesign at that source; it never relabels native
incompatibility as a compatible result.

The wrapper verifies all three crate comparisons completed, every selected
lint's native outcome, and the pinned tool's exact selected-rule set. Native
0.52.0 selects 235 rules and reports 44 default-unnecessary rules for this
patch comparison; their counts and the selected-name SHA-256 are fixed in the
manifest. No lint is newly disabled, warned or overridden. Current and base
Cargo manifests cannot inject `cargo-semver-checks` metadata overrides. A new
or missing finding, changed alias, changed selected-rule set, warning, missing
crate, malformed output, timeout or tool/build/witness error fails the gate.
On any different actual base, this exception does not apply and native
incompatibility fails. Synthetic failure-oriented parser tests validate these
rejections separately from the real native execution evidence.

CI retains native stdout, stderr and exit status plus the disposition,
base/head revisions, working-tree state and evidence hashes. A future change
to this finite manifest requires its own reviewed API decision and contract
tests. No blanket rule suppression, fake baseline, release-type relaxation,
automatic version bump, release, merge or license change is introduced.

## Integrated E1/E2 actual-base gate

The combined source uses one current gate,
[`check-integrated-api.py`](../scripts/security/check-integrated-api.py), and a
separate [integrated disposition](../scripts/security/integrated-api-disposition.json).
The source E1/E2 manifests, parsers, negative tests and native receipts remain
unchanged. Their old results do not certify this candidate. CI runs both
historical parser controls and the combined controls, then invokes the native
tool exactly once for the current checkout and actual PR base.

The reviewed combined scope is E1's 16 public-path additions plus E2's 19.
This inventory is an allowed change set, not a newly measured native verdict.
The manifest separately binds both original manifests by SHA-256. A real
`cargo-semver-checks 0.52.0` run with Rust 1.100.1, `--all-features`,
`--release-type patch` and all three library crates must match the complete
combined scope. Native exit 100 stays incompatible and can only receive
`accepted_intentional_unpublished_change`; a complete native zero is a distinct
`native_compatible` outcome without disposition. The unchanged unpublished
0.3.0 condition is still required for any intentional-change acceptance.

Verbose native public paths are cross-checked with their human-readable item,
source path and span. Both aliases remain separate. The gate then verifies the
entire crate/version/build/parse/verdict sequence and source multiplicities,
alongside all 235 selected lint names and outcomes, their pinned name hash and
44 default-unnecessary rules. Missing or extra members, aliases, source paths,
crate verdicts, selected rules, warning/error output, malformed/truncated
records, changed base, tool/compiler mismatch and timeout remain failures.
Current and actual-base Cargo manifests still cannot override the native lints.

Every invocation creates a new evidence directory containing raw stdout,
stderr, native exit, command/receipt, manifest and output hashes, exact Git
HEAD/tree, dirty-state/diff receipts and the separate gate result. Evidence is
not overwritten; process timeout/output limits retain incomplete outputs and
fail. A source or disposition change during execution also fails. The current
gate has no recorded-evidence mode: E1's old local-only, hash-pinned validation
mode remains solely for its historical receipt and is still forbidden in CI.

The identity matrix now explicitly selects `RUSTUP_TOOLCHAIN` for each platform
and compiler. The facade/browser jobs explicitly select 1.95.0 as their labels
already required. A common assertion checks the active Rustup toolchain and
the actual Rust/Cargo versions before subsequent commands. Prior jobs that
installed 1.95 but ran the repository's stable override remain historical
stable evidence; correcting the selection does not retroactively certify MSRV.

## Intentional 0.3.0 native SQL dependency boundary

The first dependency CI found RUSTSEC-2026-0459 in the bundled SQLite selected
by SQLx 0.8.6. No compatible published 0.8/0.30 fix exists. This candidate uses
SQLx 0.9.1 and explicitly requires patched `libsqlite3-sys 0.40` for the SQLite
feature, rather than suppressing the advisory or maintaining a driver fork.
SQLx is exposed as native types, so a 0.8-to-0.9 change is a consumer compatibility
boundary even when APIKit's own function/type names stay the same. The shared
unpublished version therefore advances to 0.3.0. No registry release or tag is
created. [MIGRATION-0.3](MIGRATION-0.3.md) lists the required consumer changes.

The public API gate still performs a patch-level signature comparison against
the PR base to identify additional/unintended surface changes; the version bump
must not turn that evidence into an empty successful check. The native SQLx
boundary is explicitly reviewed and recorded separately from what rustdoc
analysis can detect.

## MSRV and supported targets

The workspace's supported minimum Rust version is **1.95.0**, inherited by every
member through `rust-version.workspace`. The existing
`AtomicU64::try_update` calls require 1.95.0; selecting a lower version merely
from dependency metadata would be incorrect. See the
[standard-library API](https://doc.rust-lang.org/stable/core/sync/atomic/type.AtomicU64.html#method.try_update)
and [Cargo rust-version contract](https://doc.rust-lang.org/cargo/reference/rust-version.html).

CI checks the committed dependency graph on that toolchain on Linux and Windows
with a minimal facade (`--no-default-features`) and workspace
`--all-targets --all-features`. Stable CI retains runtime, service, feature,
macro/SDK and warning gates. This is a declared support floor, not a promise to
support every older compiler, target, arbitrary dependency resolution or
unreleased nightly. CI tooling may require a newer pinned compiler than the
library MSRV. See [SUPPLY-CHAIN](SUPPLY-CHAIN.md) for the exact gate commands and
current dependency policy.

Raising MSRV requires a dedicated explanation, manifest/docs/CI changes together
and actual verification on the new floor. For a published compatibility line,
it also requires the appropriate release/version decision, not an unannounced
patch-line change. A lock refresh must pass MSRV again. For a published library,
downstream resolver behavior also matters: a repository lockfile alone does not
constrain consumer resolution. Review minimum declared dependencies and public
dependency ranges before publication.

## Deprecation and removal

During current unpublished development, remove or replace an inadequate API
directly when justified, updating its callers and tests in the same change.
Do not retain duplicate APIs solely to satisfy a nonexistent consumer promise.
For a published public Rust API, retain the existing entry point where feasible
and add a documented replacement. Use `#[deprecated(since = "...", note = "...")]` only
with a real version and actionable migration; update examples/internal callers
so library-owned builds remain warning-free. Do not mark APIs deprecated merely
to satisfy a roadmap item. Do not add blanket lint allowances or retrofit
`non_exhaustive` onto existing exhaustive types as an unnoticed change.

Removal from a published compatibility line requires the appropriate breaking
version and migration documentation. The current owner-authorized unpublished
exception still requires explicit change records. HTTP route deprecation in a
deployed application is separate: preserve its existing major paths, deprecation
and Sunset behavior and the explicit ADR 0015 schedule; a Rust deprecation
attribute does not retire a live endpoint.

## Review and release gates

Every relevant change records why it is needed, consumer behavior, threat-model
impact and tests. Required source/lock/format, stable/default/all-feature,
MSRV, warnings, dependency and compatibility jobs must complete on the actual
candidate commit. Old source-PR success and correction artifacts are not current
candidate success. Failed, cancelled, skipped or unavailable checks remain visible.

Advisory exceptions must identify the advisory/package path, reachability
assessment, compensating controls, owner, expiry and removal condition. License
allowlists inventory acceptable dependency terms; they do not relicense APIKit
or establish every downstream distribution's legal compliance. Required notices
and upstream license texts remain a release obligation.

On 2026-12-20 the product owner approved the first public release on GitHub
(tag `v1.0.0-beta`) and crates.io at version `1.0.0-beta`, with the four package
names `apikit-rs`, `apikit-rs-core`, `apikit-rs-macros` and `apikit-rs-cli`.
The supported platforms are Linux and Windows as tested in CI; MSRV remains
Rust 1.95.0 and the license remains MIT OR Apache-2.0. This is a beta release,
not production acceptance. The release notes must disclose remaining limitations,
including R1–R8 and open experiments; advisory disposition and candidate-specific
checks remain visible. The owner also directed that open items 4 and 7 be
completed before publication. This preparation does not itself create tags or
packages. Incident handling and private disclosure are described in
[SECURITY](../SECURITY.md).

## Source candidate preparation (ADR 0031)

`scripts/release/prepare-source.py` prepares a **local unpublished source
archive** from a clean exact checkout. It uses Python 3.11+ and Git, accesses no
registry and never invokes `cargo publish`, creates a tag, signs an artifact or
changes `publish = false`. It is callable on demand; its fast integrity
regressions reuse the existing source-check CI job without adding another build
matrix or automatic release workflow.

Run after the reviewed source and verification record are committed:

```sh
revision=$(git rev-parse HEAD)
python3 scripts/release/prepare-source.py --revision "$revision" --output target/release-candidate/first
python3 scripts/release/prepare-source.py --revision "$revision" --output target/release-candidate/second
diff -r target/release-candidate/first target/release-candidate/second
(cd target/release-candidate/first && sha256sum --check SHA256SUMS)
```

Each output includes a `.tar.gz`, a versioned JSON inventory and `SHA256SUMS`.
The inventory binds the full commit and tree to source paths, executable modes,
byte lengths, SHA-256 digests, committed workspace metadata and lockfiles. The
tar metadata uses the commit timestamp, zero UID/GID and sorted paths; gzip
omits the current clock and local filename. Repeated builds under the same
Python/zlib implementation must be byte-identical. Record the actual Python,
zlib and Git versions with verification; cross-implementation compressed-byte
reproducibility is not promised by this source tool.

Dirty tracked/index state, nonignored untracked files, publication-enabled root
members, missing release inputs, submodules, out-of-tree symlinks and Git export
attributes that alter/omit committed blobs fail with a nonzero exit before
writing an archive. Consequently this existing unpublished-source tool does not
accept a publication-enabled beta candidate without a separately reviewed change;
it is not a substitute for Cargo package verification. Ignored local files are
never read into the package.
Existing different output evidence is refused rather than overwritten. Exit 0
means only `status: prepared`; `production_accepted` and
`publication_authorized` remain false. Artifact digests provide integrity
comparison, not publisher authenticity or a signature.

The source archive does **not** replace these remaining publication gates:

| Gate | Acceptance evidence still required |
|---|---|
| Cargo registry packages | Owner-approved names/version, resolvable versioned internal dependencies, reviewed package file lists/notices and successful native `cargo package` verification for every approved crate. Current path-only unpublished workspace wiring is not a publication claim. |
| Binaries and SDK distribution | Defined supported target/feature set, clean pinned builds, generated-client acceptance, artifact checksums and reviewed third-party notices for each distribution. |
| Reproducibility and provenance | Independent clean builds of each actual distribution artifact, recorded toolchains/environment and reviewed signing/attestation verification. Source-archive equality cannot certify binary equality. |
| Candidate verification | Required actual-commit stable/default/all-feature/feature-isolation, CLI/report, OpenAPI/SDK/protobuf, service, lifecycle, MSRV, advisory/license and real-base SemVer results. Skipped/unavailable/failed evidence blocks acceptance. |
| Operations and product targets | The P0–P3 matrix, deployment TLS/proxy/issuer/IAM/data-isolation/failure/recovery/soak evidence and applicable PRODUCT-TARGETS measurements; explicit remaining blocker disposition. |
| Release decision | Product-owner approval of the concrete candidate, migration/changelog, supported scope and publication/deployment action. Preparing an archive or a PR is not that approval. |

The approved beta still requires its actual candidate checks and the owner's
specified prerequisites. Neither the source tool nor its tests mark a roadmap
phase complete.
