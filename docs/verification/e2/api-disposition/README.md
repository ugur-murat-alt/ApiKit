# E2 native API comparison evidence

**The native SemVer comparison failed with exit 100.**
`disposition.json` preserves `native_semver_compatible: false`. The separate
`accepted_unpublished_e2_redesign` disposition accepts only the exact 19
owner-authorized public-path additions listed in the
[reviewed manifest](../../../../scripts/security/e2-api-disposition.json).
It does not mean patch-level compatibility, publication approval or a blanket
exception for either failing lint. See
[RELEASE-POLICY](../../../RELEASE-POLICY.md#e2-unpublished-api-disposition).

## Native execution

The real `cargo-semver-checks 0.52.0` executable ran with Rust `1.100.1`:

```sh
cargo semver-checks --baseline-rev b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163 \
  --all-features --release-type patch --color never -vv \
  -p apikit-core -p apikit -p apikit-cli
```

| Crate | Selected rules | Passed | Failed rules | Native default-unnecessary rules |
|---|---:|---:|---:|---:|
| apikit-core | 235 | 235 | 0 | 44 |
| apikit | 235 | 234 | 1 | 44 |
| apikit-cli | 235 | 233 | 2 | 44 |

The failed rules are `constructible_struct_adds_field` and
`enum_variant_added`. Their 19 findings include separate exported aliases.
All three crate comparisons completed. The wrapper verifies the full selected
rule-name hash and counts; it does not add lint overrides or disable rules.
The 44 unnecessary rules are the pinned native tool's default selection for
this comparison, not new suppressions.

The wrapper was actually executed against that same base and returned zero
only after the completed native exit-100 result exactly matched the reviewed
set. Its command, native status, findings, counts and evidence hashes are
retained in [disposition.json](disposition.json).

## Provenance and scope

These files are byte-for-byte copies from the completed wrapper run at
`/workspace/scratch/32ffbd4ecf61/evidence/api-disposition/`:

- [native.stdout.log](native.stdout.log): native detailed findings.
- [native.stderr.log](native.stderr.log): native build/progress and all selected
  lint outcomes.
- [native.exit-code](native.exit-code): `100`.
- [disposition.json](disposition.json): the separate reviewed disposition.

The execution working directory was
`/workspace/scratch/32ffbd4ecf61/ApiKit`; its recorded HEAD was
`225f1c6c70c892e710e4d3bef80ecc4bd883c720` with
`dirty_worktree: true`. The tool compared the then-current E2 working tree to
the exact base above. This retained local evidence is not a claim that the
final commit's hosted CI had already run. CI repeats the real comparison on
the PR revision and actual PR base, retaining its own output.

`native.stderr.log` includes Cargo's actual generated rustdoc dependency
resolution. This comparison does not replace the separate `--locked` workspace,
feature, platform or MSRV acceptance gates. Absolute paths inside raw logs are
original provenance; they have not been rewritten.

## Parser regression tests

The following small test command was run separately when curating the evidence:

```sh
python3 scripts/security/test_api_disposition.py -v
```

[parser-tests.log](parser-tests.log) records **14 passing tests**;
[parser-tests.exit-code](parser-tests.exit-code) is `0`. These are synthetic,
failure-oriented tests of the classifier, not substitutes for the native
comparison. They cover new/missing findings and aliases, incorrect exit codes,
missing/inconsistent crate results, altered rule sets, lint overrides, warnings,
malformed or oversized output and attempts to reuse an exception on a new base.

[SHA256SUMS](SHA256SUMS) covers the six retained evidence files. The original
native stdout/stderr hashes also match `disposition.json`. No compiler cache,
executable or generated dependency tree is included here.
