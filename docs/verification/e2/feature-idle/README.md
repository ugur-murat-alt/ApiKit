# E2 disabled and enabled-unused feature observations

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../../evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

Two real release binaries were built from the same product source, then
observed in three paired trials each with no request load during a three-second
idle interval. All six observations completed, validated a full `/json`
response after the idle interval and shut down their owned server. This is
descriptive feature-cost evidence, not a throughput benchmark or proof of
literal zero runtime cost.

The raw [idle.json](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/feature-idle/idle.json) contains every process sample, mapping RSS/PSS
breakdown, thread/fd observation, attempt status, executable hash, original
build provenance and paired result. [summary.json](summary.json) preserves the
raw trial values together with the medians below.

## Observed values

| Measurement | Feature disabled | `byte-streams` enabled, unused |
|---|---:|---:|
| Normal/build dependency packages | 82 | 82 |
| Executable with declared debug information | 30,984,472 bytes | 31,643,392 bytes |
| Stripped executable | 2,744,112 bytes | 2,813,696 bytes |
| Median process start to listener readiness | 5.061 ms | 6.003 ms |
| Median in-application startup | 1.505 ms | 0.847 ms |
| Median startup RSS | 3,538,944 bytes | 3,596,288 bytes |
| Median sampled idle peak RSS | 3,543,040 bytes | 3,596,288 bytes |
| Idle CPU ticks, each of three trials | 0, 0, 0 | 0, 0, 0 |
| Peak kernel threads, every trial | 3 | 3 |
| Peak file descriptors, every trial | 10 | 10 |

The stripped executable grew by 69,584 bytes, approximately 2.54%. The
difference between the two median sampled idle peaks is 53,248 bytes (52 KiB).
Those are whole-program observations; they are not allocations attributable
to a particular Rust object or active stream.

Startup observations were noisy: the paired process-start changes were
approximately +0.12%, -65.55% and +68.40%. The existing harness deliberately
does not calculate a confidence interval for only three trials. Its paired
median percent effects are distinct statistics from a ratio of the two
separate variant medians above. No startup improvement, regression threshold
or general production performance conclusion follows from this small sample.

The kernel CPU accounting frequency was 100 Hz. Zero observed idle ticks
does not establish literal zero CPU. Kernel thread and descriptor counts do
not count Tokio tasks, identify timer ownership or prove disabled-module
absence. Accordingly the raw report keeps
`disabled_runtime_acceptance: "unverified"`; its comparison is specifically
`enabled_unused_features`, with direct-Axum target acceptance
`not_applicable`. Source/cfg and real dependency-isolation checks remain
separate evidence in [build-and-tests](../build-and-tests/README.md).

## Matching and execution conditions

Both binaries used actual Rust/Cargo 1.100.1, native `x86_64-unknown-linux-gnu`,
release optimization level 3, `debug=1`, no target-CPU override and no LTO
override. Their common product source SHA-256 is
`1f449f295c09e7910ce30b9c411e5a8474ba29bfdf782ed6a09d822cc8dcc652`.
Each build used a fresh feature-scoped intermediate directory. The builder
checked the Cargo JSON artifact's package, features and profile, then
preserved the identified executable and its hash. The original metadata,
dependency trees, feature trees, locked graph and build output are retained
under [disabled-build](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/feature-idle/disabled-build/build.json) and
[byte-build](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/feature-idle/byte-build/build.json).

The fixture had two Tokio workers, no registered resources, no active native
adapter and metrics disabled. Sampling was every 0.25 seconds. The runner
rotated the two variants' order across trials. This task's Cargo builds and
test processes had completed before timing started, and the active-byte
throughput/allocation measurements were scheduled after this idle run. The
host is still shared; these are not isolated-machine results.

The then-current Git HEAD was
`225f1c6c70c892e710e4d3bef80ecc4bd883c720` with a dirty E2 working tree.
Build metadata contains the complete input file hashes, so the observations
are tied to that source rather than being presented as a later commit's CI.
Recorded build durations are not used as cold-build performance claims.

## Reproduction

Use fresh output directories with the existing build and measurement tools:

```sh
python3 benchmarks/build.py --workspace benchmarks --out target/e2-idle-disabled
python3 benchmarks/build.py --workspace benchmarks --out target/e2-idle-byte \
  --features byte-streams
python3 benchmarks/profile_feature_idle.py \
  --variant disabled=target/e2-idle-disabled/server \
  --variant byte-enabled-unused=target/e2-idle-byte/server \
  --out target/e2-feature-idle --trials 3 --idle-seconds 3 --sample-seconds 0.25
```

These tools reject nonmatching binary provenance and preserve failures. The
bounded native process sampler uses Linux `/proc`; the platform's runtime
tests and Windows CI are separate from this Linux-only measurement harness.

[SHA256SUMS](SHA256SUMS) covers the retained raw/build/summary evidence. No
compiler cache or executable is committed in this documentation directory.
