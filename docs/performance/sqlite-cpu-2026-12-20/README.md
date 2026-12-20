# Why the active-adapter SQLite scenario costs more CPU and bytes than matched Axum

Date: 2026-12-20. Question (docs/project-memory/13-acik-isler.md, open item 4): in the CI active-adapter
SQLite scenario (`GET /sql`, #52 record) APIKit made fewer allocations than the matched Axum fixture
(61.96 -> 39.17 per request) but allocated more bytes (22,651 -> 23,449) and used more CPU (+2.41%,
throughput -2.22%). Why? Acceptance: same data/query/connection/transaction; separate query execution,
result decoding and response production; database time separately from application CPU.

Diagnostic only: loopback, one shared noisy machine. No product code changed; no ablation patch was built.
Partial result: the byte difference is explained in kind; the CPU difference is NOT explained by
instructions or allocations.

## Identity
- Source `aeeff65` (product code identical to `a9559a6`), `git clone --no-hardlinks` into scratch.
- Binaries from `benchmarks/build.py` (`--features auth-api-key,cache-memory,sqlite,schema-validation`,
  release, debug=1, no LTO), own `CARGO_TARGET_DIR`. raw = Axum fixture (sha256 9c9dd1b87e3b), head = APIKit
  fixture (0203f73470be); `data/build-*.json`.
- rustc 1.100.1, Linux 7.0.0-48, AMD Ryzen 7 5700G (16 logical CPUs). `perf` unavailable (paranoid=4):
  no hardware counters. valgrind 3.26 (extracted package).
- `/sql` = `SELECT 42` via `query_scalar::<i64>().fetch_one` on a one-connection in-memory SQLite pool,
  response `{"value":42}`. Both fixtures: pool max=min=1, no eviction, default statement cache, one acquire and one
  query per request, no transaction (the scenario has none), deadline + cancellation around acquire and query.
  Differences: APIKit managed layer; `Sqlite::in_memory()` also disables statement logging; APIKit uses
  `acquire_sqlite`/`OperationContext::run`, the fixture `timeout_at` + cancellation `select!`.
- Newest data: 2026-12-20 ~17:00 (Europe/Istanbul).

## Method
1. Timing: `tools/sqlcmp.py` imports the repository's `benchmarks/run.py` unchanged (Server, measure,
   balanced_order; 16 connections, 2 client workers, 2 s warmup, 5 s measurement as in CI), `/sql` only,
   alternating A/B/A/B with rotated order. Records /proc/loadavg before/after, process user/system ticks,
   per-thread CPU by thread name (tokio workers vs `sqlx-sqlite-worker`), context switches.
   `tools/paired.py`: paired per-trial differences (head - raw), median, 10,000-resample percentile
   bootstrap 95% interval of the median. Session 1 (`data/repro1.jsonl`, 12 pairs, load1 ~47 because another
   agent was compiling); session 2 (`data/repro2.jsonl`, 16 pairs, load1 ~12.5).
2. Allocations: repository `run.py allocations --active --profile-path /sql --requests 500` (DHAT, N and 2N,
   difference/N): `data/dhat-allocations.json.gz`; `tools/dhatstacks.py` -> `data/dhat-stacks.txt`. One N/2N
   pair: no interval.
3. Instructions: `tools/cgsql.py` (callgrind `--separate-threads=yes`, 100 warmup + N requests, N=300/600, one
   keep-alive client, harness Server/instrument_requests); `tools/cgparse.py` and `tools/cgstages.py` classify
   thread files (SQLite worker = contains `sqlite3_step`; tokio worker = `multi_thread::worker::run`).
   Raw files: `data/callgrind-*.tar.gz`.

## Results

### Does the gap exist today? (paired head - raw, `/sql`, median; 95% interval of the median)
| Metric | raw | head | difference | interval |
|-|-|-|-|-|
| S2 (load1 ~12.5, 16 pairs) CPU us/request | 99.66 | 112.46 | +8.28 (+7.6%) | -0.44 .. +13.07 |
| user us/request | 47.05 | 54.77 | +5.94 (+13.0%) | +1.55 .. +8.17 |
| system us/request | 53.83 | 57.12 | +2.54 (+4.4%) | -2.61 .. +5.89 |
| throughput req/s | 13,612 | 11,889 | -413 (-3.6%) | -2,823 .. +1,379 |
| S1 (load1 ~47, 12 pairs) CPU us/request | 125.24 | 126.21 | -2.39 (-1.9%) | -12.10 .. +4.30 |
| throughput req/s | 3,978 | 4,732 | +1,400 | -150 .. +2,298 |

Session 2 has the CI's sign and a similar size, but its total-CPU interval touches zero; user time alone is
separated from zero. Under heavy competing load (S1) no difference is shown. The gap probably exists (a few
percent up to ~8%) and is inside this machine's noise for total CPU (trial range about +/-20 us).

### Database time vs application CPU (S2, us/request, median)
| Thread group | raw | head | difference | interval |
|-|-|-|-|-|
| `sqlx-sqlite-worker` (query execution, user+sys) | 17.33 | 18.29 | +1.13 | +0.13 .. +2.07 |
| tokio workers (acquire, HTTP, JSON, response; user+sys) | 81.52 | 93.69 | +7.09 | -0.26 .. +11.63 |
| tokio workers user | 39.97 | 46.95 | +5.28 | +1.51 .. +7.49 |
| tokio workers system | 43.38 | 45.46 | +1.89 | -2.49 .. +5.02 |

About 17% of process CPU is the SQLite worker thread, 83% the request runtime (about half of it system time:
sockets, futex, epoll). About 85% of the extra APIKit CPU is on the tokio side, ~14% on the SQLite thread.
Splitting the tokio side into decode / JSON / response by time needs a sampling profiler (unavailable);
instruction counts below are the substitute.

### Instructions (callgrind, marginal Ir/request)
| Thread | raw | head | difference |
|-|-|-|-|
| SQLite worker (`sqlite3_step` self+callees: 289 in both) | 5,934 | 5,479 | -454 |
| tokio workers | 55,109 | 46,710 | -8,399 (-15%) |
| all threads | ~61,040 | ~52,190 | -8,850 (-14.5%) |
| malloc/free self (tokio side) | 2,083 | 2,713 | +630 |
| memcpy/memmove/memset self | 7,184 | 6,721 | -463 |

Executing `SELECT 42` is ~290 Ir; the SQLite worker's other ~5.2k Ir (sqlx-sqlite command handling, channels) is
equal within 8%. Result decoding lives in the tokio-side `fetch_one` future; `serde_json` costs ~2.3k Ir in both.
APIKit executes FEWER instructions per request than the Axum fixture. (Inclusive per-stage sums were dropped:
nested sums double count.) Callgrind serializes threads, so wakeup and contention costs are invisible to it.

### Allocations (DHAT, per request)
| | raw | head | CI figure raw -> head |
|-|-|-|-|
| allocations | 60.33 | 38.53 | 61.96 -> 39.17 |
| bytes | 22,511 | 23,161 (+650, +2.9%) | 22,651 -> 23,449 (+798) |

Both directions reproduce. Bytes are dominated by large blocks both variants share, so count and bytes move
independently:
| Block per request | raw | head |
|-|-|-|
| hyper read buffer (`BytesMut::reserve_inner`) | 7,864 | 7,799 |
| `Box::pin` of the axum `sql` handler future (inlines the sqlx fetch state machine) | 6,360 | 6,632 (+272) |
| boxed `apikit::request::manage` future | none | 1,857 (0.38x/request: N/2N noise) |
| Axum fixture's layer futures / extra boxes | 1,184 + 352 | 464 |
| `PoolConnection::return_to_pool` spawned task | 1,664 (1.00x) | 1,425 (0.86x) |
| BTreeMap leaf + small allocations | 632 + 624 | 541 + 534 |
Stacks are truncated at DHAT's 12 frames; blocks are fractional per request, so rows do not sum exactly to +650.

## Causes, ranked
1. More bytes despite fewer allocations: APIKit's boxed request futures are larger (high confidence for the
   direction, medium for the split). The 7.8 KiB read buffer and ~6.4 KiB boxed handler future exist in both;
   APIKit adds a ~1.9 KiB managed-request future and a 272 B larger handler future while dropping ~22 small
   allocations (Axum fixture's layers).
2. The CPU gap is not extra instruction work (high confidence): -14.5% instructions, SQLite thread equal,
   tokio side lower. Neither query, decoding nor JSON encoding costs more in APIKit.
3. The extra time is user-space time on the tokio side with fewer instructions: a higher cost per instruction
   or something callgrind cannot see (low-medium confidence, not proven). Candidates, not separated:
   - larger memory footprint per request (+650 B, +630 malloc Ir; 6-8 KiB blocks skip the tcache fast path);
   - scheduling: deadline/cancellation waiters change park/wake patterns across the two tokio workers and the
     SQLite thread. The SQLite thread costs +1.1 us (+0.58 user, +0.44 system) at equal Ir (5.9k vs 5.5k),
     which points to wakeup/cache placement rather than work. The upload study
     (docs/performance/upload-cpu-2026-12-20) found the same waiter pattern on pending paths; `/sql` awaits the
     worker thread twice (acquire, query);
   - system time (~half of CPU) is +2.5 us (interval spans 0): a futex/epoll count difference is possible;
     not counted (no strace/perf).
4. Noise: S1 shows nothing; CI +2.41% vs S2 +7.6% lie within each other's uncertainty. A true 2-8% effect
   cannot be separated with these trial counts.

## What would reduce it (not implemented, not measured)
- Make the managed-request and `sql` handler futures smaller or avoid boxing the whole handler on the
  per-request path (up to ~2 KiB of the +650 B net and the cache footprint).
- One combined cancellation/deadline waiter per request (as in the upload study) to cut parking/wake cycles
  around the two worker-thread round trips.
- Any change must keep cancellation, deadline and outcome guarantees and needs its own benchmark.

## Limitations
- Not measured: hardware counters, syscall/futex counts, a sampled profile, and the diagnostic ablation
  (waiter registration off) - no patch was made (turn budget). Cause 3 is inference. Next checks:
  `strace -c -f` per request on both servers; the upload-study ablation applied to `OperationContext::run`.
- Timing runs unpinned on a shared machine (another agent compiling); S1 load1 ~47, S2 ~12.5.
- CPU split by /proc ticks (10 ms) over 5 s runs; system time includes loopback networking of both sides.
- DHAT/callgrind: one N/2N pair, one keep-alive client, no interval; not the 16-connection load.
- CI hardware was not re-observed; transactions are not exercised by this scenario.
