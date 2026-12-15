# Historical evidence access

The #47–#49 integration moves accumulated raw runs and large historical detail
exports out of the current source tree. Historical findings, failed attempts,
target verdicts and source identities are unchanged. Markdown reports, compact
summaries, current source counters, frozen comparison inputs and native API
parser fixtures remain in the repository.

This cleanup **does not shrink existing Git history**. It removes files from the
new source tree; no history rewrite is involved. Every original remains in
[main at `048c72e`](https://github.com/ugur-murat-alt/ApiKit/tree/048c72eb772340e30ffacb13a93f8cd639ad15c4).
Historical links to removed files use that full immutable commit.

## Archive and inventory

[historical-048c72e.json](historical-048c72e.json) contains one compact row per
archived file: original repository path, Git mode, byte size, SHA-256 and Git
blob ID. It also pins the complete original source commit and tree.

| Item | Value |
|---|---|
| Original commit | `048c72eb772340e30ffacb13a93f8cd639ad15c4` |
| Archived files | 605 |
| Original file bytes | 17,412,302 |
| Separate archive | `APIKit_Historical_Evidence_048c72e.tar.gz` |
| Archive bytes | 3,767,642 |
| Archive SHA-256 | `80e0bb3214d2c0babe22c6fd6684f0cf2f38305445573e7c44f99ab5029f6c0c` |

The archive contains the exact original bytes at their repository-relative
paths. Members are sorted, regular files with their original permission modes;
tar ownership/time fields and the gzip time are zero. A second encoding produced
the identical archive. Every member was checked against its Git blob and the
pre-cleanup working file before removal.

The separate tarball is convenient for transfer, but is not required for access:
the pinned public Git commit and the restore command below contain the same
original file bytes. No expiring download URL is needed. The archive covers raw
E1/E2 runs, #43–#45 local logs/input snapshots, recovered historical Outbox runs,
older verification ZIPs, and large Q1/runtime/developer report exports. It does
not turn old measurements into evidence about the new integrated product.

## Restore outside the repository

From a checkout containing the original commit:

```sh
python3 -B scripts/evidence/restore.py --output /absolute/new/historical-evidence
```

If the separately retained archive is available, the same helper can use it
without needing the original Git objects:

```sh
python3 -B scripts/evidence/restore.py \
  --archive /absolute/path/APIKit_Historical_Evidence_048c72e.tar.gz \
  --output /absolute/new/historical-evidence
```

The output directory must not exist and must be outside every Git worktree.
The helper rejects traversal, duplicates, non-regular modes, changed bytes and
existing destinations. It validates each size, SHA-256 and Git blob ID; Git
restoration also checks the original tree's path/mode/blob mapping. It preserves
file modes and exits nonzero on failure. Any partial output retains
`RESTORE_INCOMPLETE.json`; only complete restoration creates a successful
`RESTORE.json` and removes that marker. No file is restored into the source tree.

For a shallow checkout lacking the original commit, obtain that historical
commit through the repository's normal Git fetch before using the Git mode.
The archive mode and pinned browser links remain alternatives.

### Original package checksums

The helper restores **the 605 archived members**, not every file of each former
directory. Some original `SHA256SUMS` packages also include retained Markdown or
compact metadata. Those original checksum files are unchanged: most remain in
the checkout; the #43–#45 `local-candidate/SHA256SUMS` is itself an archived member.

Before running an old `sha256sum -c SHA256SUMS` command, reconstruct its **complete
original directory** in a separate external location, including the original
README and metadata from commit `048c72e`. The readonly Git command
`git archive 048c72eb772340e30ffacb13a93f8cd639ad15c4 -- <package-directory>` supplies
that full package; extract only into a new empty external directory with
overwrite disabled. Current Markdown may have updated navigation links, so
copying it into an old checksum package would not reproduce its original bytes.
The manifest/helper validation already checks every archived member independently.

## New evidence

Write new raw logs, profiler outputs, latency/sample arrays and evidence bundles
outside the checkout. Commit concise results, reproducible commands and checksum
indexes that identify the retained external files. Preserve executable fixtures
and current source-accounting inputs in the source tree. The source guard is:

```sh
python3 -B -m unittest discover -s scripts/evidence -p 'test_*.py' -v
```

That guard checks restore failure behavior and prevents the archived files from
being reintroduced. It is not a runtime benchmark or a new acceptance result.
