# Where does the Outbox duration difference come from?

Date: 2026-12-20. Question (docs/project-memory/13-acik-isler.md, item 7): earlier
runs showed Outbox wall-time differences between APIKit versions (+6.19% after #38;
#50 +5.02% uncertain, later +6.51% and -0.12%, intervals crossing zero; the same
binary against itself -4.912%). Compare a version with itself (A/A) first, observe
application and PostgreSQL resources separately, verify business record, receiver
record and delivery state every round.

Diagnostic only: one busy machine, observations rather than acceptance. No product
code and no repository benchmark file was changed.

## Short answer

- **No difference between versions is shown.** All wall-time intervals (HEAD vs the
  #38 source, HEAD vs the pre-#38 source, #38 vs pre-#38) cross zero.
- **The noise floor exceeds every difference reported so far.** The same binary
  against itself: -4.68% median [-15.77, +5.35] over 16 pairs; single pairs range
  -27% to +29%. The A/A *CPU* interval even excludes zero (app CPU -5.57% [-15.72,
  -1.75]), so a zero-excluding interval of that size is not evidence by itself.
- **The database does the same work per item in all versions** (WAL bytes/records,
  fsyncs, commits, block writes). The only SQL change: HEAD runs one statement fewer
  per item (the Outbox insert + quota update CTE).
- The historical +6.19% (PostgreSQL 16.4, another host, six pairs) is neither
  reproduced nor explained; a true effect of <=5% would not have been visible here.

## Identity

- All variants: `cargo build --locked --release`, `CARGO_PROFILE_RELEASE_DEBUG=1`,
  `--no-default-features --features jobs,events,plugins,object-storage,webhooks,
  outbox-postgres` (the `benchmarks/build_probe.py` module-probe command), own
  `CARGO_TARGET_DIR`, from `git archive` copies (repo not checked out elsewhere).
  - `headA`, `headB`: one binary, HEAD `aeeff65` (product code identical to
    `a9559a6`: `git diff a9559a6 aeeff65 -- crates benchmarks` is empty), sha256
    `ed0cc524c144...`. Two labels = the A/A control.
  - `d88`: `88d7202` (PR #38 merge), sha256 `e7fd514041de...`.
  - `ee4`: `ee4dee4` (historical baseline of the +6.19% report) with `benchmarks/`
    taken from `88d7202` (`ee4dee4` has no `runtime_cost_probe`). Per
    docs/performance/q1-after-42/historical-outbox-v2.md the Outbox module, SQL
    integration and OperationContext are byte-identical across the two sources.
    sha256 `0f696ccfc64f...`. The probe source is unchanged between `88d7202` and
    HEAD. Full hashes: `data/binaries.sha256`; build logs `data/build-*.log`.
- rustc 1.100.1 (20ddd0171 2026-11-25); Linux 7.0.0-48; AMD Ryzen 7 5700G (8 cores,
  16 logical CPUs); 42 GB RAM; Docker 29.1.3.
- PostgreSQL 16.15 (image `postgres:16`), container `apikit-outbox-bench-0f8fbe71`,
  `127.0.0.1:55437`, named volume on ext4 NVMe, `fsync`, `synchronous_commit`,
  `full_page_writes` on, `pg_stat_statements` preloaded. Container and volume
  removed afterwards (verified). Earlier campaigns used native 16.4/17.12, so
  absolute times differ (here ~17-23 ms/item vs ~6 ms: Docker port forward, load).
- Machine **not quiet**: 1-min load before each run median 15.7, range 8.0-56.5;
  wall/item correlates with it (r = 0.66).

## Method

1. **Harness reuse.** Measured program: the repository's `runtime_cost_probe
   --scenario outbox-postgres` (producer transaction + envelope, claim, local
   receiver receipt transaction, fenced settlement, status readback; 1,000 measured
   + 10 warmup items). `benchmarks/run_outbox_probe.py` could not be used as is: it
   starts a native cluster (no native `initdb`/`postgres`; Docker was required) and
   samples no server CPU. `tools/ab_runner.py` replaces only the controller and keeps
   `balanced_order` and the estimator (median of paired percent changes, percentile
   bootstrap, 10,000 resamples, seed 1729; `analyze.py::effect` copies
   `run.paired_effect`).
2. **Design.** 16 rounds, each round all four labels once in balanced rotation/
   reversal order (each label in each position 4 times), loadavg before and after
   every run. 64 main runs of 1,010 items.
3. **Application**: `wait4` rusage of the probe (user/system CPU, RSS, faults).
   "Marginal" per-item figures subtract the per-label median of a second series
   (`calib`, 10+10 items, 8 rounds) from the whole-run total and divide by 1,000.
4. **PostgreSQL**: container cgroup v2 `cpu.stat` (user/system, all backends incl.
   exited) and `io.stat`; `pg_stat_wal`; `pg_stat_database`; `pg_stat_bgwriter`;
   per-run `pg_stat_statements` (reset before each run). Long-lived postgres
   processes read from `/proc`: <=5 ticks per run, so cgroup CPU is effectively
   backend CPU. No idle-container CPU baseline was taken (monitoring connection
   cost is in all variants equally).
5. **Consistency per run** (`analyze.py::check`): exit 0; the probe's own outcome
   check (1,010 business rows = 1,010 joined receiver receipts = 1,010 delivered =
   1,010 retained, 0 nonterminal/failed); schema absent per probe; **independent
   second method:** `pg_stat_statements` call counts of business insert, receipt
   insert, Outbox insert, claim and settlement each exactly 1,010; own query finds
   no `fixture_*` schema left; no client backend left at the after-snapshot.

## Results (16 paired rounds, candidate/reference - 1, median [95% bootstrap interval])

Consistency: **64 of 64 main runs pass every check**; 30 of 32 calibration runs
pass (two excluded: a probe I orphaned when stopping the main runner after round 15
overlapped them; its own run, round 16, finished normally and is not recorded).

`head` = per-round mean of `headA` and `headB`. Positive = candidate slower/more.

| Reference -> candidate | Wall/item | App CPU/item | PostgreSQL CPU/item | WAL bytes/item |
|-|-|-|-|-|
| headA -> headB (**A/A**) | -4.68 [-15.77, +5.35] | **-5.57 [-15.72, -1.75]** | -5.49 [-13.86, +0.65] | -0.08 [-3.56, +4.20] |
| head -> d88 (#38) | +9.57 [-9.18, +27.85] | +4.27 [-4.53, +28.67] | +2.57 [-10.00, +23.10] | +0.59 [-1.92, +5.03] |
| head -> ee4 (pre-#38) | +4.54 [-5.90, +9.76] | **+9.41 [+2.00, +13.83]** | +5.83 [-3.92, +8.07] | -0.33 [-1.77, +3.71] |
| d88 -> ee4 | +0.80 [-19.99, +10.00] | +5.31 [-15.48, +16.98] | +1.85 [-11.84, +16.94] | -0.79 [-4.45, +3.37] |
| ee4 -> d88 (historical direction) | -0.79 [-9.09, +25.66] | -4.56 [-13.64, +17.77] | -1.58 [-13.31, +14.09] | +0.71 [-3.08, +4.37] |

CPU columns are marginal per item (`data/summary.json`), except the last row (whole-run
totals, `data/extra-ee4-to-d88.json`). Single-label pairs (headA/headB vs d88/ee4)
are in `summary.json`: wall -1.4% to +7.0%, all intervals crossing zero. The other
zero-excluding intervals (system CPU vs ee4 +8.4% [+2.1,+14.2]; PostgreSQL sys CPU
+5.7% [+4.7,+9.2]) are not credited: the A/A control produced such intervals too,
and their direction (older source costs more) is opposite to a regression at HEAD.

Second method for the deciding wall figure (ratio of group medians): d88/head
+21.6%, ee4/head +1.8%, **but headA/headB (identical binary) +21.8%**. Ratio of
medians is pure noise here; the paired estimate is the only usable one and says: no
difference shown.

**Noise floor**: A/A wall median -4.68% [-15.77, +5.35]; per-pair effects -27.0% ...
+29.0% (`headA -> headB` `effects` in `summary.json`). With 16 pairs this setup
resolves roughly +/-10%, not 5-6%. Earlier A/A reports (-4.91%; +2.46% [0.10, 6.87])
fit the same picture.

## Where the time goes (per completed item, medians)

- Wall (probe): 17.4-21.2 ms for the two labels of the same binary. Phases of the
  total: producer 26%, claim 24%, local receiver transaction 22%, settlement 24%,
  status readback 3%; all move together.
- App process CPU ~1.5-1.7 ms; PostgreSQL container CPU ~3.4-3.7 ms. Together
  ~5.1-5.4 ms, about a quarter of wall time; the rest is waiting (4 synchronous WAL
  flushes per item, scheduling on a loaded host, TCP through Docker's port forward).
  Not decomposed further (no `perf`, no fsync latency).
- Database side, identical across versions within noise: 4.00 BEGIN/COMMIT pairs
  (5.04 transactions incl. internal), ~3.3 tuples inserted, ~3.04 updated, ~27 WAL
  records, ~3.2 KB WAL, 4.01 WAL syncs, ~36-37 KB container block writes. Statement
  execution (`pg_stat_statements`) is ~1.3-1.5 ms of the ~3.5 ms PostgreSQL CPU; the
  rest is protocol, parse/bind, commit and WAL work.
- HEAD: 11 statements/item vs 12 for `88d7202`/`ee4dee4` (insert + quota update are one
  data-modifying CTE): ~0.22 ms vs ~0.19 + ~0.06 ms; no detectable change in total.

## Is the historical difference real?

Not shown. A/A noise (+/-27% per pair, +/-10% interval at 16 pairs, a spurious
zero-excluding CPU interval) exceeds the reported +5-6.5%; no version pair has a
wall interval excluding zero; the database workload is the same. The old environment
(PostgreSQL 16.4, six pairs, unknown load) cannot be re-created. Record no cause, and
do not record it as disproved: an effect of <=5% would not have been seen.

## Limitations

- Busy shared host (load up to 56), no CPU pinning, no quiet window: effects below
  ~10% unresolvable. A pinned or quiet-window rerun is the next step; not done.
- 16 rounds (24 planned); I stopped at 16 to stay within the run's turn budget.
- Docker PostgreSQL 16.15 with a published port, not native 16.4/17.12.
  `pg_stat_statements`, cgroup and WAL polling add equal overhead to all variants.
- `ee4` is the `ee4dee4` source with the `88d7202` benchmark crate; the original
  baseline binary is not available.
- Database CPU = container cgroup (includes protocol and monitoring); no hardware
  counters (`perf` unavailable), no I/O latency, no per-backend split.
- One lane only (`outbox-postgres` probe): local receiver, no dispatcher, remote
  receiver or crash recovery; not direct-Axum or production acceptance.

## Reproduce

```sh
tools/build.sh <label>      # expects src/<label> = git archive tree (head=aeeff65, d88=88d7202, ee4=ee4dee4 + benchmarks/ of 88d7202)
docker run -d --name apikit-outbox-bench-XXXX -p 127.0.0.1:55437:5432 -e POSTGRES_PASSWORD=... \
  -v apikit-outbox-bench-XXXX-data:/var/lib/postgresql/data postgres:16 \
  -c shared_preload_libraries=pg_stat_statements -c pg_stat_statements.track=all \
  -c fsync=on -c synchronous_commit=on -c full_page_writes=on -c max_connections=20
python3 tools/ab_runner.py --container NAME --pw-file F --out main.jsonl \
  --variant headA=bin/head --variant headB=bin/head --variant d88=bin/d88 --variant ee4=bin/ee4 \
  --rounds 16 --ops 1000 --warmup 10 --series main        # needs psycopg 3
python3 tools/ab_runner.py ... --rounds 8 --ops 10 --warmup 10 --series calib --out calib.jsonl
python3 tools/analyze.py main.jsonl calib.jsonl > summary.json
docker rm -f -v NAME; docker volume rm NAME-data
```

`data/*.jsonl.gz`: raw per-run records (rusage, cgroup/WAL/statement deltas, probe JSON,
load before/after).
