# Startup code pages: where the 536 KiB own-executable RSS gap comes from

Date: 2026-12-20. Question (docs/project-memory/13-acik-isler.md, priority 2):
how much of the +536 KiB "own executable pages" gap between APIKit and the
matched Axum fixture (#52 report: 1,012 -> 1,548 KiB at listen, +536 KiB after
load) comes from feature code reached at startup?

Diagnostic only. This is not a peak-RSS acceptance run, a CPU timing or a
production capacity claim. No product code changed for it.

## Identity

- Source: `a9559a6` (clean product paths; see `provenance.json` for binary and
  lock SHA-256). `a9559a6` differs from `a24a6f7` only in the request deadline
  clock (`crates/apikit/src/request.rs`).
- rustc 1.100.1 (2026-11-25), LLVM 23.1.5, release profile `debug = 1`,
  built with `benchmarks/build.py`. Linux 7.0.0-48, x86_64, 4 KiB pages.
- Fixtures: `benchmarks/apikit` (managed) and `benchmarks/raw` (matched Axum).
  `min` = no optional features; `built` = `auth-api-key,cache-memory,sqlite,
  schema-validation` compiled, run without `--active` (modules compiled, not
  registered); `active` = same binary with `--active`.
- 6 trials per variant, one fresh process per trial, balanced rotation.
  1-minute load average 11.55-13.27 across all runs (recorded per run in
  `results.json.gz`); page residency, not timing, is measured.

## Method (`tools/measure.py`)

Each process gets three snapshots: `listen` (right after the `LISTEN` line),
`first` (after one complete `GET /json`) and `load` (after 100 warmup + 500
complete `GET /json` on one keepalive connection). A snapshot reads
`/proc/PID/smaps` for the mappings of `/proc/PID/exe` and `/proc/PID/pagemap`
for the present bit of each page; the present-page count must equal the smaps
`Rss` sum (the snapshot is retried while the process is still faulting pages
in). Every resident page is attributed to its ELF section and, proportionally
to symbol bytes, to the defining crate/module of the demangled symbol, and to
an origin class:

- `apikit-defined`: functions defined in `apikit` or `apikit_core`;
- `apikit-instantiated:<crate>`: generic code defined elsewhere (core drop glue,
  tokio, alloc, axum...) whose symbol names an `apikit` type;
- `fixture`: the benchmark binary's own code;
- `other:<crate>`: everything else.

After the `first` snapshot `/proc/PID/clear_refs` is written with `1`; the
`load` snapshot's `Referenced` therefore measures the code pages touched by the
request load alone (no new page faults happened during the load).

`tools/analyze.py` prints medians and differences; `tools/static.py` prints the
static `.text` size breakdown and the 64 KiB window residency. Full output:
`analysis.txt`; raw snapshots: `results.json.gz`.

## Results (medians, KiB)

| Variant pair | own exec RSS at listen | own exec RSS after load | static `.text` | code touched by the load |
|-|-|-|-|-|
| min: APIKit vs Axum | 1528 vs 1034 (+494) | 1592 vs 1056 (+536) | 1587.0 vs 1050.9 (+536.2) | 780 vs 638 (+142) |
| built: APIKit vs Axum | 2334 vs 2342 (-8) | 2736 vs 2510 (+226) | 9081.0 vs 8259.5 (+821.5) | 868 vs 788 (+80) |
| active: APIKit vs Axum | 6618 vs 6856 (-238) | 6670 vs 6856 (-186) | same binaries as built | 872 vs 788 (+84) |

1. **In the minimal fixture the gap is the size of `.text`, not the code that
   was used.** After load every 64 KiB window of the executable segment is
   fully resident (APIKit 26/26, Axum 17/17), so own exec RSS equals the whole
   `.text` (1592 KiB resident for 1587.0 KiB of `.text`). The +536 KiB RSS gap
   is the +536.2 KiB `.text` size gap. Whole-window residency is consistent
   with the kernel's fault-around/readahead mapping cached file pages in
   64 KiB blocks; the fault-around size itself was not read (debugfs needs
   root).
2. **Only +142 KiB of it is code the request path touches** in steady state
   (780 vs 638 KiB referenced during 600 requests). The other ~394 KiB is
   resident but not touched by the load: startup, shutdown and error paths, and
   code that only shares a 64 KiB window with used code.
3. **The minimal fixture contains no optional feature code**, so feature code
   explains none of the 536 KiB. By origin (resident after load):
   `apikit-defined` +176.2 KiB (`app` 53.7, `resource` 28.5, `contract` 27.9,
   `request` 25.3, `trace_context` 6.8, `error` 5.2, `cors` 5.1, `operation`
   4.9, `metrics` 3.7, ...); generic code instantiated with APIKit types: core
   153.5 (statically 111.2 KiB of it is `core::ptr::drop_glue` for 464 APIKit
   types), tokio 27.3, alloc 25.7, axum 19.4, hashbrown 11.9, futures_util 8.5;
   the matched fixture's own middleware is 22.8 KiB larger than APIKit's
   fixture code.
4. **With real modules the gap shrinks or reverses.** Compiled-but-unregistered
   modules: +226 KiB after load (the `.text` gap is +821.5 KiB but neither
   binary becomes fully resident). Active modules: APIKit 186 KiB *below* the
   matched Axum fixture. In both cases APIKit's touched code is +80/+84 KiB.
   The active-pair difference is dominated by third-party code
   (`jsonschema` 1554.5 vs 2012.8 KiB resident); why the fixtures differ there
   was not investigated.
5. **Compiling modules costs RSS even when they are not registered**, for both
   fixtures: APIKit `built` vs `min` +1144 KiB after load, Axum +1454 KiB.

## Consequences

- The +536 KiB is a property of a tiny binary whose whole code segment ends up
  resident; it scales with `.text` size, and these are clean file-backed pages
  that the kernel can reclaim and that identical processes share. It is not
  evidence of large startup-only work.
- Levers that act on this gap: less code (fewer drop-glue/generic
  instantiations over APIKit types, smaller `app`/`resource`/`contract`
  startup code) or better code locality (the earlier linker function-ordering
  trial, docs/project-memory/10-elenen-denemeler.md). The request-path lever is
  the +142 KiB touched set.
- Any change must keep cold error paths correct; none was made here.

## Limitations

- Startup-touched pages were not measured separately from fault-around
  neighbours: per-page access tracking needs root (`page_idle`) or perf
  (`perf_event_paranoid` = 4 on this host). The touched set is measured only
  for the load phase, per mapping.
- Crate/module attribution is a symbol-name heuristic: generic code is
  credited to its defining crate, `apikit-instantiated` relies on the type
  names in v0 symbols, and pages are split by symbol bytes.
- One machine, loopback, `/json` only, 6 trials. Listen snapshots race with
  the server's first `accept` path (own exec RSS at listen varied
  1528-1592 KiB for APIKit, 1016-1056 KiB for Axum).
