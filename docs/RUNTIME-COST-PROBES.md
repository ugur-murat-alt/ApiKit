# Reproducing runtime cost probes

These probes compare a previous APIKit revision with the candidate using the
same executable harness. They are descriptive measurements, separate from the
matched direct-Axum acceptance lane in [PRODUCT-TARGETS](PRODUCT-TARGETS.md).
They do not establish maximum throughput or whole-product target acceptance.

## Prepare identical harnesses

Use two independent worktrees and record the baseline revision. The post-PR-34
baseline for the runtime-cost continuation is
`ee4dee40d00299459775b8f365f397d57842059f`.

Copy the candidate's `benchmarks` harness into the owned baseline worktree,
excluding `target`, generated results, binaries and Python caches. For gRPC,
also copy these candidate paths into the baseline:

- `examples/quickstart/examples/runtime_cost_grpc.rs`
- `examples/quickstart/Cargo.toml` and `examples/quickstart/build.rs`
- `examples/quickstart/src` and `examples/quickstart/proto`

Keep the baseline's product sources and recorded dependency pins. The module
workspace uses `benchmarks/Cargo.lock`; gRPC uses the repository `Cargo.lock`.
Do not resolve fresh dependency versions to make a comparison build. Any
required path-package reconciliation needs separate recorded evidence; active
registry pins must agree. A baseline that lacks the measured public APIs is
not an equivalent advanced-module comparison.

The runner requires equal `probe_source_sha256` values. The module digest
covers all `benchmarks/apikit/src/**/*.rs`, `benchmarks/common.rs` and
`benchmarks/apikit/Cargo.toml`. The gRPC digest covers the named probe, quickstart
manifest/build script, `src/**/*.rs` and all files below `proto`. Both use sorted
repository-relative paths, then NUL, file bytes and NUL. This preserves the hash
contract used by the original runtime-cost evidence helper.

## Build and retain metadata

Use the same Rust/Cargo toolchain and build environment for both revisions.
`build_probe.py --workspace` takes a **repository root**. Outputs must be new
or empty directories. Build sequentially when sharing `CARGO_TARGET_DIR`:

```bash
python3 benchmarks/build_probe.py --workspace ../ApiKit-baseline --kind module --out ../evidence/base-module
python3 benchmarks/build_probe.py --workspace . --kind module --out ../evidence/head-module
python3 benchmarks/build_probe.py --workspace ../ApiKit-baseline --kind grpc --out ../evidence/base-grpc
python3 benchmarks/build_probe.py --workspace . --kind grpc --out ../evidence/head-grpc
```

The builder scopes both final and intermediate artifact directories by absolute
repository path and probe kind beneath the selected cache root. It identifies
the executable through Cargo's JSON artifact record and checks its exact package,
manifest, source, features and debug=1 release profile. This prevents another
worktree's cached artifact from being labeled with the current product hash.
The Cargo metadata and complete artifact stream are retained with the build.

The module feature set is exactly
`jobs,events,plugins,object-storage,webhooks,outbox-postgres`; the gRPC example
uses `grpc`. Builds use `--locked`, release mode and an explicit debug=1
override. The fixed native preset rejects conflicting Rust flags, target,
optimization or LTO environment overrides. It copies `probe`,
`probe.stripped`, `Cargo.lock`, `build.log` and `build.json` into each output.

Metadata identifies actual product working-tree bytes, probe source, compiler,
Cargo, features, profile, explicit build environment, lockfile, binary hash and
binary sizes. Source additions/deletions, manifest/lock changes, environment
drift or toolchain changes during the build prevent successful metadata.
`build_seconds` is an observed cached build duration, not a controlled cold-build
result. No Cargo feature or dependency configuration is modified by this tool.

## Run completed-work comparisons

The module runner executes registry, router, task, job, event, resource/plugin
lifecycle, storage and webhook scenarios. Optional gRPC variants add unary and
server-streaming scenarios:

```bash
python3 benchmarks/run_module_probes.py \
  --variant base=../evidence/base-module/probe \
  --variant head=../evidence/head-module/probe \
  --grpc-variant base=../evidence/base-grpc/probe \
  --grpc-variant head=../evidence/head-grpc/probe \
  --trials 6 --out ../evidence/module-pairs
```

Every binary needs its sibling `build.json`. The runner preserves copies,
checks hashes and configuration equality, validates completed results and
retains stdout/stderr. Use at least six paired trials with balanced order;
do not replace pairs with ratios of unrelated medians. The reported wall/op
interval bootstraps paired trial effects, not individual correlated requests.
Partial or failed runs cannot become a successful comparison.

## Native PostgreSQL outbox

Install native PostgreSQL tools (`initdb`, `postgres`) and Python `psycopg` 3
with usable libpq, such as the `psycopg[binary]` distribution. In the task
environment this dependency was selected with `PYTHONPATH` pointing to
`toolchain/pgclient`.

```bash
python3 benchmarks/run_outbox_probe.py \
  --postgres-bin /absolute/postgresql/bin \
  --variant base=../evidence/base-module/probe \
  --variant head=../evidence/head-module/probe \
  --trials 6 --operations 100 --warmup 10 \
  --out ../evidence/outbox-pairs
```

The controller creates a new owned cluster under the empty output directory;
it never adopts an existing database. It starts PostgreSQL and probe children
within the same controller, with TCP loopback, SCRAM authentication and
`fsync`, `synchronous_commit`, `full_page_writes` enabled and queried. Each
invocation gets a new fixture schema. Actual business+outbox commit, claim/fence,
local durable receipt commit, settlement and readback must all complete.
Independent namespace checks and awaited server shutdown are required for
success. All limits are finite; failed probes are not retried. The default is
six balanced pairs, 100 measured operations and 10 warmup operations.

## Multipart allocation attribution

Run this separately from all ordinary timing. It requires native Valgrind
(`valgrind --tool=dhat`) on Linux and the same retained module binaries:

```bash
python3 benchmarks/profile_storage_allocations.py \
  --variant base=../evidence/base-module/probe \
  --variant head=../evidence/head-module/probe \
  --out ../evidence/storage-dhat
```

The fixed workload uses payloads of 5 MiB + 17 bytes and 10 MiB, two and four
measured complete upload/download/delete operations in separate processes,
and one identical warmup operation. Every full download and EOF, terminal
operation count and cleanup outcome must validate. The original five-second
operation deadline is retained; instrumentation failure remains a failure.
The runner retains the complete DHAT frame table, reconciles stack slopes to
the total allocation counts/bytes, and preserves negative individual stack
differences. One N/2N pair per variant is descriptive, without repeated
confidence or allocation target acceptance. Instrumented wall/CPU observations
are never substituted for ordinary release timing.

## Interpret and retain evidence

| Observation | Scope and limit |
| --- | --- |
| Module CPU and wall/op | Probe process, including result assertions and bookkeeping; current-thread, one in-flight operation. |
| gRPC CPU/RSS | Native client and server are in the same process. This is not isolated server cost. |
| Outbox wall/op | Includes native PostgreSQL work and loopback round trips. Probe CPU/RSS excludes PostgreSQL server CPU/RSS. |
| CPU ticks | Coarse process samples; a zero tick delta is unresolved, never zero cost. No CPU percentage gain is inferred from these module/outbox ticks. |
| Memory | Before/after RSS and process-lifetime VmHWM; not a sampled workload peak or allocation attribution. |
| Storage | Full-byte/EOF validated managed operations over a bounded sink/source; no S3/network/durability result. |
| Webhooks | Local signing, verification, typed decode and retained dedup state; no HTTP delivery result. |
| Outbox delivery | Real adapter transactions and a same-database durable receipt ledger; no dispatcher, remote delivery or crash-recovery result. |

Keep complete raw measurements externally: metadata, locks, logs, per-invocation
JSON, reports, latency/process samples and profiler data. Retain executable
identities and source/build inputs; keep executable copies separately where
practical. The published compact record and owner-held raw archive deliberately
omit reproducible native binaries and database data. Reports retain failures rather
than converting them into missing successful trials. Commit compact reports
and checksums as appropriate; **exclude `probe`, `probe.stripped`, other native
binaries, Cargo target directories and PostgreSQL `postgres/data` from Git or
compact documentation bundles**. The controller leaves its stopped cluster in
the output directory; remove only that explicitly owned directory when its
retention is no longer needed.
