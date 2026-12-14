# Exact-base public API comparison

## Current integrated E1/E2 gate

`check-integrated-api.py` is the one current CI entry point. It runs one fresh
native `cargo-semver-checks 0.52.0 -vv` comparison with Rust 1.100.1, the actual
PR base, all features and patch strictness for `apikit-core`, `apikit` and
`apikit-cli`. The separate `integrated-api-disposition.json` enumerates the
already-reviewed E1/E2 public paths and source multiplicities; its inventory
is not a claim that a native comparison has run.

```sh
python3 -B scripts/security/test-public-api.py
python3 -B scripts/security/test_api_disposition.py
python3 -B scripts/security/test_integrated_api.py
python3 -B scripts/security/test_rust_toolchain.py
python3 -B scripts/security/check-integrated-api.py \
  --baseline-rev "$BASE_SHA" \
  --evidence-dir "target/security/public-api-${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}"
```

The current wrapper combines the original validators: each verbose public alias
and complete selected-rule hash/count must agree with the full crate/version/
verdict and exact source-path/multiplicity checks. Extra, missing, malformed,
truncated or inconsistent evidence fails. The two original manifests are
SHA-256-bound and are not rewritten to make a combined result fit. Current and
base Cargo lint overrides stay forbidden. Native exit 100 remains incompatible
even when the explicit unpublished-change disposition is accepted.

The pinned [0.52.0 tool documentation](https://github.com/obi1kenobi/cargo-semver-checks/blob/v0.52.0/README.md#will-cargo-semver-checks-catch-every-semver-violation)
explicitly excludes field and function-parameter type changes from its coverage.
The consumer-efficiency follow-up's `ResponseContract.schema` change from
`Value` to `Arc<Value>` is an intentional breaking Rust API change
requiring the separate [E1 change record](../../docs/E1-API-CHANGES.md) and
[ADR 0035](../../docs/adr/0035-product-evolution-and-data-flows.md) decision.
A native zero result, including the existing `native_compatible` and
`native_semver_compatible` report fields, describes the selected native checks;
it does not make this known field-type change source compatible. No hypothetical
lint, finding or disposition is added. The actual-base, all-features, patch-level
comparison of all three crates remains required.

New directories retain stdout, stderr, exit status, native process receipt,
source HEAD/tree and dirty/diff identity, manifest/output hashes and gate.json.
Timeout or output overflow stops the owned native process, preserves failure
evidence and fails. Source changes during comparison fail. The current gate
offers no recorded-evidence shortcut and never executes a second comparison
through either historical wrapper.

`check-rust-toolchain.py --expected <stable|exact-version>` verifies explicit
`RUSTUP_TOOLCHAIN` selection, the active Rustup toolchain and actual compiler/
Cargo releases. Installing a compiler is insufficient when a repository
toolchain file overrides it. Identity matrix, facade and browser jobs assert
their actual compiler before running their existing commands.

## Historical E1 parser and native evidence

The original E1/E2 parsers and manifests remain unchanged so their source-PR
receipts and negative controls keep their meanings. The instructions below
describe only the historical E1 scope. They do not accept the combined source.

`check-public-api.py` runs the existing native `cargo-semver-checks 0.52.0`
comparison with `--all-features --release-type patch` for `apikit-core`,
`apikit` and `apikit-cli`. The caller supplies the actual PR base commit; CI
must bind it to `github.event.pull_request.base.sha`. Rust 1.100.1 remains the
tool-compatible compiler. No baseline substitution, release-type change or
lint suppression is performed.

```sh
python3 -B scripts/security/test-public-api.py
python3 -B scripts/security/check-public-api.py \
  --baseline-rev "$BASE_SHA" \
  --evidence-dir "target/security/public-api-${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}"
```

Use a new evidence directory for every invocation. Native mode records the
actual checked-out Git HEAD and dirty state, command, tool/compiler, duration,
native exit code, complete raw log hash and parsed verdict. The raw log and
receipt remain separate from `gate.json`. Upload the evidence directory even
when the comparison fails. Timeout, output overflow, tool/build errors,
unsupported formatting, missing crate/verdict, empty checks and inconsistent
counts cannot pass.

The original native comparison returned **100**, not zero: APIKit had two
breaking lint groups, while CLI and core passed their 235 checks. The explicit
[manifest](e1-api-dispositions.json) is derived from that retained native result
and references [E1-API-CHANGES](../../docs/E1-API-CHANGES.md). It binds the exact
base, three crate versions/counts, lint names, eight unique items, source paths
and duplicate multiplicities. The seven `Contract` fields and
`SecurityScheme:Cookie` each occur twice through the existing reexports. A new
lint, item, source path, missing/extra occurrence, crate result or base fails.
The exception applies only to the unchanged unpublished 0.3.0 workspace.

A complete native zero result remains `native_compatible` without applying
this disposition. The reviewed native 100 result is instead reported as
`accepted_intentional_unpublished_change`, with the native 100 retained. This
is an explicit unpublished-API decision, not a claim of compatibility. The
parser is deliberately pinned to the observed native formatter; format changes
require review and cannot silently turn incomplete output into success.

## Local validation of the retained native execution

The original 610.669-second comparison need not be rerun just to test its
disposition. Local `--validate-only` accepts only the exact raw-log/receipt
hash pair pinned in the manifest, and checks the strict command, base, compiler
and native exit. It states `native_rerun: false` and
`compiled_current_head: false`; it validates historical evidence rather than
compiling today's source.

```sh
python3 -B scripts/security/check-public-api.py \
  --baseline-rev b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163 \
  --validate-only \
  --raw-log examples/identity-workflow/measurements/evidence/local/e1_semver_attempt2.log \
  --receipt examples/identity-workflow/measurements/evidence/local/e1_semver_attempt2.json \
  --evidence-dir /absolute/new/local-validation-directory
```

Recorded mode is rejected when `CI` or `GITHUB_ACTIONS` is set. The CI path
always runs the native tool again. Parser controls use the real recorded output
plus explicitly synthetic negative/control variants; those controls are not
new native comparisons or product acceptance evidence.
