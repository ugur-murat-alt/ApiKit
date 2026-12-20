# Why a 64 KiB upload costs more server CPU than matched Axum

Date: 2026-12-20. Question (docs/project-memory/13-acik-isler.md, priority 3):
the #52 rerun measured 64 KiB upload CPU per byte +7.99% (interval +3.04 to
+14.06%) for APIKit against the matched Axum fixture. Where does that CPU go,
and does a prototype that merges frame validation with capacity accounting
remove it?

Diagnostic only: loopback, one machine, observations rather than acceptance.
No product code changed. The ablation build is a temporary copy with
`tools/ablation.patch` applied; it removes safety checks and must never ship.

## Identity

- Source `a9559a6` (product binary) and `a9559a6` + `tools/ablation.patch`
  (diagnostic binary, switches read once from `APIKIT_ABLATE`, all off = 0).
- rustc 1.100.1, release profile, `cargo build --release --locked -p quickstart
  --example byte_streams_bench --features byte-streams`.
- Linux 7.0.0-48, x86_64, 16 logical CPUs; server pinned to CPUs 0-1 (separate
  physical cores), clients to CPUs 2-3, as in `benchmarks/run_byte_streams.py`.
- `perf` was not available (`perf_event_paranoid` = 4, no root), so hardware
  counters and sampled profiles are missing. Instruction counts come from
  callgrind (valgrind 3.26 extracted from the Ubuntu package, no install).

## Method

1. Official runner, unchanged: `run_byte_streams.py --borrowed-upload
   --trials 6 --requests 1024` (6 modes, balanced rotation, process CPU clock).
   Data: `data/runner-v3-borrowed-upload.json.gz`.
2. `tools/split.py` reuses the runner's server and client code and records,
   per completed request after warmup: process CPU (ns clock), user and system
   ticks, minor faults, voluntary and involuntary context switches. Four
   clients, fresh server per run, balanced rotation, 6-8 trials, 4,096-8,192
   requests per run. `tools/paired.py` gives per-trial paired differences.
3. `tools/cg.py` runs each mode under callgrind with N = 32 and 2N = 64
   uploads after 8 warmups on one connection; the difference divided by N is
   the marginal instruction count per request (`tools/cggroup.py`,
   `tools/cgcalls.py`). Under valgrind SHA-256 runs in software, so the SHA
   share of instructions is not representative of real hardware; the other
   counts are.
4. Ablations (`tools/ablation.patch`), each diagnostic, unsafe:
   - 1: skip per-frame operation checks in `UploadFrames::read_next` and the
     non-registering `BodyAuthority::interrupted` checks;
   - 2: `ByteUpload::next_chunk` without a per-chunk `OperationContext::run`;
   - 4: no `BodyAuthority` on the owned upload body;
   - 8: no `http_body_util::Limited` wrapper;
   - 16 / 32: `OperationContext::check` without the cancellation mutex / no-op;
   - 64: `RequestCancellation::is_cancelled` always false;
   - 128 / 256: `OperationWaiters` registers no deadline `Sleep` / does not poll
     the cancellation waiter; 512: `until_forced` never registers the shared
     forced-shutdown waiter.
   Mask 896 = all waiter registrations off; 1023 = everything off.

## Results

Runner (median of 6 trials, CPU ns per payload byte), 64 KiB:

| Mode | CPU ns/B | vs matched |
|-|-|-|
| plain Axum | 1.3499 | |
| matched Axum (owned) | 1.4199 | |
| APIKit owned (`ByteUpload`) | 1.5949 | +12.32% |
| matched Axum borrowed | 1.3868 | |
| APIKit borrowed (`route_upload`) | 1.5190 | +9.54% (paired median +8.85%, 95% interval +6.05 to +14.35%) |

At 1 MiB the same comparison gives +3.74% (owned) and +2.05% (borrowed;
paired +1.50%, interval +0.13 to +2.46%). The gap therefore exists today and is
larger than the #52 rerun median.

Per request (`split.py`, paired median and min..max of trial differences, µs):

| Payload | APIKit owned vs matched | APIKit borrowed vs matched borrowed |
|-|-|-|
| 1 KiB | +9.67 [+6.78..+12.19] (50.64 -> 61.14 µs) | +6.68 [+4.38..+10.34] |
| 64 KiB | +9.87 [+8.79..+10.93] (93.39 -> 103.29 µs) | +7.93 [+6.43..+9.80] |
| 1 MiB | +25.78 [+9.47..+60.57] | +15.68 [+2.04..+44.54] |
| 64 KiB, one client | +17.60 [+13.32..+24.59] | +12.03 [+9.20..+19.38] |
| 1-byte known download | +3.04 [-4.80..+7.48] | |

1. **The gap is a fixed cost per upload request, not a cost per byte.** A
   1 KiB upload already costs +9.67 µs, about the same as a 64 KiB upload.
   From 1 KiB to 1 MiB the owned gap grows by about 16 µs for 15 more 64 KiB
   chunks, about 1 µs per chunk (1 MiB intervals are wide).
2. **It is user-space CPU.** At 64 KiB user time is +10.38 µs, system time
   +0.6 µs; no minor faults; APIKit has slightly fewer context switches
   (2.86 vs 3.09 per request).
3. **Instruction counts are small.** Marginal instructions per 64 KiB request:
   matched 3,622,842 -> APIKit 3,646,810 (+23,968); borrowed 3,554,306 ->
   3,571,694 (+17,389). Without SHA-256 that is about 109 thousand -> 133
   thousand instructions. The extra instructions are request coordination
   (`apikit::request`/`app` +9,016), cancellation token (+4,348; every
   `is_cancelled` takes the token's mutex, 64 calls per request vs none),
   tokio `Notify` (+2,723), timers and clock (+1,584; 62 vs 30
   `clock_gettime`), byte-stream code (+6,365), headers (+2,265), partly
   offset by less hyper/axum/fixture code (-7,635).
4. **Frame validation and capacity accounting are not the main cost.** With
   per-frame checks, per-chunk waiters, body authority and `Limited` all
   removed (mask 127/15) the 64 KiB owned gap fell only from +10.13 to +7.91 µs
   (abl1), and in the second run from +7.62 (mask 896) to +5.76 µs (mask 1023,
   abl3). Single switches were within noise. A merged frame-validation and
   capacity prototype can therefore save at most about 2 µs of the ~10-12 µs.
5. **Waiter registration on the pending path costs about 3-4 µs.** Uploads
   are the requests that wait for body data, so every waiting operation
   future registers a cancellation waiter and a deadline `Sleep`, and the
   request also registers on the shared forced-shutdown token. Removing those
   registrations (mask 896) reduced the gap by 4.24 µs at 64 KiB (+11.86 ->
   +7.62, abl3), 3.41 µs at 1 KiB (abl4); borrowed 3.21 and 3.36 µs. The
   matched fixture uses one `timeout_at` and one boxed watch-based
   cancellation future per request. Fast requests (JSON, plaintext) never go
   pending and never register these waiters, which is consistent with APIKit
   being cheaper than matched Axum in the HTTP lane while uploads are not.
6. **About 4-6 µs remains with everything above removed** (64 KiB owned +5.76,
   1 KiB +6.54, borrowed +4.32/+3.64 µs). This is the managed request
   lifecycle (request/trace IDs in the context, operation context, tracing
   span, metrics, byte admission, response validation, managed body). The E2
   matched fixture writes correlation headers inline without middleware
   layers, so it carries less of this work than the HTTP-lane matched Axum
   fixture; the 1-byte known download (+3.04 µs, interval crossing zero) is
   weak support for this.
7. More waiting makes it worse: with one client each request parks and wakes
   more often and the owned gap rises to +17.60 µs, consistent with the cost
   being paid on each poll and registration of the pending path.

## What would reduce it (not implemented)

- Register one combined cancellation/deadline waiter per waiting request
  instead of one per nested operation future plus the shared forced waiter;
  expected upper bound about 3-4 µs per upload (about 4% at 64 KiB).
- Avoid repeated mutex-based `CancellationToken::is_cancelled` checks on every
  poll (for example check once per poll at the outermost owner).
- A merged frame/capacity path: at most about 2 µs at 64 KiB.
- Any change keeps cancellation, deadline, EOF, quota and retained-slice
  guarantees and their tests; none of the ablations above is a fix.

## Limitations

- No hardware counters or sampled profile: user time per instruction (IPC),
  cache misses and lock contention are inferred, not measured.
- Ablation effects of 1-2 µs are at the noise level (trial ranges about
  ±2-3 µs); only the combined masks are clearly separated.
- Callgrind serializes threads and slows the server, so it sees fewer
  pending/wake cycles than the real run; its call counts are a lower bound
  for the pending path.
- One machine, loopback, Python clients, two runtime threads.
