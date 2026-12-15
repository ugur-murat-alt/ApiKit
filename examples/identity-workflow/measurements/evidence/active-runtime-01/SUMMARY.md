# E1 real identity runtime — attempt 1

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../../../../docs/evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

Completed measurement; full E1 acceptance remains false. No automatic retry, source modification, new profiler or threshold change followed these observations.

Build revision `85ed6909705422286b8a18424e2763ec79aa316f`; final captured revision `cc6f7e686b942433a16b107690a99e020052b9e3`. Declared product/measurement/Cargo-configuration source hashes are identical. Build: 638.020 s (uncontrolled cache state). Runtime supervisor: 112.897 s.

Six paired trials / twelve app processes completed: 57,038 timed successful responses, zero failures. Another 18,073 successful warmup responses remain separate. Each arm used real Keycloak PKCE login and a new PostgreSQL schema. Timed work is CA/hostname-verified HTTPS GET /me; login and TLS setup are outside its timer.

App CPU/RSS excludes PostgreSQL, Keycloak, relay and clients. Latency includes the relay and actual database work. This is a shared-host closed-loop observation, not an isolated-host or production-capacity claim.

## Existing target evaluation

Paired effects are medians of trial-relative differences, with the unchanged 10,000-resample paired-bootstrap 95% intervals.

| Metric | Paired effect % | 95% interval % | Primary | Advanced |
|---|---:|---|---|---|
| throughput_loss_percent | 9.813707 | [0.093115, 15.205182] | inconclusive (limit 10%) | inconclusive (limit 3%) |
| p50_increase_percent | 6.541505 | [0.189783, 11.996545] | inconclusive (limit 10%) | inconclusive (limit 3%) |
| p99_increase_percent | 14.142962 | [-7.119529, 55.399890] | inconclusive (limit 15%) | inconclusive (limit 5%) |
| cpu_per_request_increase_percent | 11.685820 | [8.118971, 15.628314] | inconclusive (limit 15%) | missed (limit 5%) |
| peak_rss_increase_percent | 71.155648 | [69.598620, 72.640723] | missed (limit 20%) | missed (limit 10%) |
| allocation_count_per_request_increase_percent | unmeasured | unmeasured | unverified (limit 15%) | unverified (limit 5%) |

RSS misses both thresholds. Throughput, P50, P99 and primary CPU remain inconclusive; advanced CPU is missed. Allocations and whole-service CPU/RSS remain null/unverified. Browser verification and full E1 acceptance remain false in this measurement scope.

## Existing memory snapshots

Sampled-peak arm medians: Axum 10.804688 MiB; APIKit 18.453125 MiB; difference 7.648438 MiB. The separate table below uses arithmetic means of the already retained after-load smaps snapshots. Its class deltas add to 7.663411 MiB; it does not replace the original sampled-peak estimator.

| Mapping class | Mean APIKit minus Axum RSS, MiB |
|---|---:|
| allocator_heap | 2.238281 |
| anonymous | 0.370443 |
| file_executable | 3.650391 |
| file_other | 1.414714 |
| named_stack | -0.010417 |
| other_special | 0.000000 |

Executable file mappings include shared libraries. File-associated mappings can contain anonymous/COW pages. The explicit heap class does not cover all allocator arenas; anonymous mappings can include unnamed thread stacks. These mapping observations do not identify a Rust object, subsystem, allocation count or causal mechanism. Both before/after tables and kernel Anonymous counters remain in runtime/memory-breakdown.json.

## Integrity, cleanup and retained data

The original report is unchanged. All twelve apps and PostgreSQL exited normally; Keycloak returned 143 after expected SIGTERM. No forced termination, relay worker or socket remained. A separate receipt records removal of the temporarily retained private fixture and its credentials. The completed build cache was removed after its three preserved executable hashes were verified; executables remain outside this public bundle.

The release canonical OpenAPI snapshot check exited zero without credential configuration or snapshot changes; build/offline-contract.* records it. It is not a new SDK-consumer execution.

All 24 warmup/timed latency and process-sample sets, per-phase attempts/results, source snapshots, build logs, dependency/feature trees and checksum bindings are retained. For text-only publication, each original latencies-ns.json.gz is encoded in an adjacent .base64.json envelope. Strict base64 decoding of data_base64 reconstructs the exact original gzip bytes; verify decoded_sha256 and decoded_bytes before decompressing. Other files are byte-identical except the redacted private cleanup path. The manifest records original and public hashes for every file.
