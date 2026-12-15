# E2 native/APIKit byte cost observations

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../../evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

**Measurement complete; product performance acceptance remains open.** All 48
fresh-server scenarios completed, checking **24,576 operations with zero failures**.
Twelve separate DHAT runs form six N/2N allocation pairs. The raw report is
[results.json.gz](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/performance/results.json.gz) (original JSON bytes, gzip); the
[compact summary](summary.json) exposes the comparisons without duplicating raw
latency arrays. [raw-evidence.tar.gz](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/performance/raw-evidence.tar.gz) preserves
every command, server output, verified thread mask, DHAT JSON and accounting file.
Extract it and check [raw-SHA256SUMS](raw-SHA256SUMS) to verify every byte. No
executable or build cache is included.

## Protocol and identity

The protocol was declared before measurement in
[E2-BYTE-PROTOCOL](../../../../benchmarks/E2-BYTE-PROTOCOL.md). Three balanced-order
paired trials use four independent clients and 512 checked operations per
scenario, with eight warmups per connection. CPU affinity is applied before
exec and verified for every initial server thread. DHAT uses one client and
32/64 operations with four warmups, separate from timing.

- UTC interval: `2026-12-13T20:59:37.720460+00:00` to `2026-12-13T21:00:51.131079+00:00`.
- Product source: `1f449f295c09e7910ce30b9c411e5a8474ba29bfdf782ed6a09d822cc8dcc652`.
- Release executable: `ebc1754b4fb077cb5306b7589178d0bbd972bcc32fd3e87a3b297a6b9821f935`.
- Example source: `b11b281b7110ddf648c3d8fa22f6e483fd99e53eb6dd62bf3319e3bcbb24befc`.
- Independent runner: `de49c01f114457b06c4f399d435c9a2ad2c59e4de8e652fdcea39f7132e850e1`.
- Rust 1.100.1, release optimization, debug information stripped; native/APIKit
  are explicit configurations of the same executable. The 16-operation smoke
  run during concurrent compilation is excluded from every cost figure below.
- Both implement the same public deterministic generated download, upload
  SHA-256 and binary echo tasks, finite byte/slot budgets and lifetime. Native
  code does not call APIKit byte wrappers. Identity, arbitrary producer failure
  semantics and full metadata equivalence are separate acceptance scopes.

## Active throughput, tail latency and CPU

Values are medians of the three per-trial observations; P99 columns are medians
of per-trial P99s, not a pooled population P99. Throughput counts useful one-way
payload MiB; WebSocket echo also incurs the opposite-direction traffic.
CPU is only the server process, with a 100 Hz kernel clock. These short shared-
host runs have no reliable confidence interval and may be client/scheduling
limited. Small tick differences must not be presented as precise improvements.

| Task | Native MiB/s | APIKit MiB/s | Throughput change | P99 native / APIKit ms | First-byte/message P99 native / APIKit ms | CPU native / APIKit ns/payload byte |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Known download 64 KiB | 221.71 | 186.52 | -15.87% | 4.644 / 8.134 | 4.228 / 7.689 | 0.8941 / 1.1921 |
| Known download 1024 KiB | 1303.77 | 793.51 | -39.14% | 8.724 / 15.080 | 5.480 / 9.780 | 1.0803 / 1.5646 |
| Unknown download 64 KiB | 190.58 | 252.25 | +32.36% | 6.714 / 3.211 | 5.782 / 2.943 | 1.1921 / 1.4901 |
| Unknown download 1024 KiB | 734.11 | 188.74 | -74.29% | 19.896 / 59.122 | 9.796 / 12.119 | 1.1548 / 1.8254 |
| Chunked upload 64 KiB | 183.54 | 186.17 | +1.43% | 5.898 / 4.563 | 5.894 / 4.556 | 2.6822 / 2.9802 |
| Chunked upload 1024 KiB | 567.17 | 298.74 | -47.33% | 23.489 / 62.976 | 23.481 / 62.966 | 1.4901 / 1.5460 |
| Binary echo 4 KiB | 29.42 | 29.44 | +0.06% | 2.852 / 2.443 | 2.852 / 2.443 | 9.5367 / 9.5367 |
| Binary echo 64 KiB | 214.96 | 253.38 | +17.87% | 7.036 / 4.046 | 7.036 / 4.046 | 1.1921 / 1.4901 |

The observed 1 MiB unknown-length download is a material open cost gap:
APIKit throughput is 74.29% lower and server CPU/byte 58.06% higher than this
native task comparator. Known-length 1 MiB throughput is 39.14% lower. The
1 MiB upload has 47.33% lower throughput despite only 3.75% more measured CPU,
so CPU alone does not explain the end-to-end gap. This run does not establish
a root cause, deployment capacity or a universal ranking. Profiling and a
controlled independent-runner campaign remain required; targets were not lowered.

## Native heap allocation

Each value is the validated DHAT slope `(2N total - N total) / N`. It includes
per-operation native/framework allocations while subtracting fixed startup and
four-warmup costs. Instrumented latency is not used as performance evidence.

| Task | Native blocks/op | APIKit blocks/op | Count change | Native bytes/op | APIKit bytes/op |
| --- | ---: | ---: | ---: | ---: | ---: |
| Unknown download 64 KiB | 26.0000 | 51.0938 | +96.51% | 133476.00 | 140468.50 |
| Chunked upload 64 KiB | 29.1562 | 57.0000 | +95.50% | 68946.00 | 76649.31 |
| Binary echo 4 KiB | 4.0000 | 3.0000 | -25.00% | 8288.00 | 8240.00 |

HTTP allocation count is approximately doubled in this profile. This is an
open efficiency issue, not a performance acceptance pass. Allocation **bytes**
and count are separate: known bounds and compact ownership prevent retained
large backing allocations, but do not imply a lower allocation count. The binary
echo slope is smaller than native here; it does not prove zero-copy or a general
WebSocket allocation advantage. Peak and exit-live DHAT totals remain in raw JSON.

## RSS and post-load resources

RSS is sampled every 25 ms; kernel high-water values and each before/after/post
snapshot are also retained. Post-load is a short 250 ms observation after client
connections close, not long-soak or leak-freedom evidence.

| Task | Native peak MiB | APIKit peak MiB | Peak change | APIKit post-load median MiB |
| --- | ---: | ---: | ---: | ---: |
| Known download 64 KiB | 4.500 | 4.965 | +10.33% | 4.914 |
| Known download 1024 KiB | 4.613 | 5.141 | +11.43% | 4.957 |
| Unknown download 64 KiB | 4.543 | 4.930 | +8.51% | 4.910 |
| Unknown download 1024 KiB | 4.719 | 5.113 | +8.36% | 4.949 |
| Chunked upload 64 KiB | 5.031 | 5.672 | +12.73% | 4.906 |
| Chunked upload 1024 KiB | 6.445 | 6.777 | +5.15% | 4.891 |
| Binary echo 4 KiB | 4.234 | 4.777 | +12.82% | 4.777 |
| Binary echo 64 KiB | 4.977 | 5.750 | +15.54% | 5.000 |

Observed post-load `(kernel threads, descriptors)` states: `[(3, 10)]`.
Logical HTTP and connection byte reservations are not hard RSS limits; the
allocator may retain previously allocated pages. Feature-disabled versus
enabled-unused costs are separately recorded in [feature-idle](../feature-idle/README.md).

## Reproduce

```sh
cargo build --locked --release -p quickstart --features byte-streams --example byte_streams_bench
python3 benchmarks/run_byte_streams.py --binary target/release/examples/byte_streams_bench \
  --out target/e2-byte-costs --trials 3 --requests 512 --concurrency 4 \
  --valgrind /path/to/valgrind --allocation-count 32
```

Use an empty output directory, native Python `websockets` 16, `taskset` and a
working DHAT installation. The recorded run uses Debian Valgrind 3.24.0 and
explicit native debug-symbol search paths; actual commands are archived.
Keep the same compiler/profile settings for comparisons. Never overwrite a
failed report, use a stale executable after a failed build, or treat these
shared-host observations as PRODUCT-TARGETS or production acceptance.
