# Reconstructed Outbox results after workspace disconnection

**Publication is incomplete. Historical causality and definitive total-regression closure remain unresolved.**

This new document reconstructs previously observed results from the retained conversation record after the execution workspace went offline. It is **not** the original 129,717-byte combined summary or a byte-exact recovery. No raw trial file, PostgreSQL archive, build log or original summary was retrieved by this recovery. No measurement, test, local exec retry, hashing or archive verification was run during reconstruction. The companion [outbox-recovery.json](outbox-recovery.json) explicitly records this status and the precision of the transcribed numbers.

## Source identities

The measured final product was commit `302cfb063aa7a09c63cb8f5f836a00b42d31b2e4`, Git tree `328571dc8e2e9f3e9e8a6c97cac58f1794ec53f9`, product-source SHA-256 `9e13a90855cc4f40a7fa53f2f89e9cbc31b977ae6b54ec91a7f759fde709a4c8`. The previous main was `88d72022b2ab9764522ee0535f8651936162c27e`; the historical source was `ee4dee40d00299459775b8f365f397d57842059f`. These identities are copied from the last observed provenance, not newly checked against inaccessible local binaries.

The former local file was `evidence/outbox-gap-all-campaigns.json`. Its previously reported SHA-256 was `23038b7ae7386ffd07ad020c8ccb0cf6a4c5825ddad4d913e26b892b4990b967`. That is a historical reference to the original file, **not** the digest of this reconstruction and not a claim that its bytes are now available.

## A/A first: two complete fixed campaigns

Each campaign used four lanes and 12 balanced pairs per lane, with 10 warmup operations per process. Effects are medians of paired-trial percentage changes in probe client wall time per completed operation. Intervals are the previously computed 95% paired-trial percentile bootstrap (10,000 resamples, seed 1729). Negative values mean less wall time. The campaigns are separate; no A/A subtraction or cross-campaign pooling is performed.

| Lane | 100 operations + 10 warmup [95% CI] | 1,000 operations + 10 warmup [95% CI] |
|---|---:|---:|
| Same previous-main binary A/A | +4.771754% [-8.263429, +18.470877] | +2.457690% [+0.097697, +6.873526] |
| Historical source → PR #38 | +1.711044% [-15.935302, +8.243739] | +1.750425% [-3.857257, +7.394204] |
| PR #38 → CTE-only | +0.392824% [-9.050574, +27.057671] | -0.969065% [-3.728119, +1.355307] |
| PR #38 → final candidate | -2.430745% [-20.544371, +5.509027] | -1.979826% [-4.982902, -1.028454] |

**The long identical-binary A/A interval excludes zero.** Its producer and claim intervals also exclude zero. This material control limitation prevents the final candidate's negative total interval from establishing definitive causal closure. The initial 100-operation blocks were too short to resolve the effect reliably; one whole four-lane campaign at 1,000 operations was authorized in response. Both campaigns were retained, and no further campaign was selected to obtain a favorable outcome.

The last observed completion was **192 successful processes, 105,600 validated measured operations and 1,920 warmup operations**. Each lane used a fresh owned PostgreSQL 17.12 cluster. All eight clusters kept PostgreSQL data on workspace ext4, with fsync, synchronous_commit and full_page_writes enabled. Owned schemas were independently absent afterward, and every cluster stopped normally with SIGINT and exit 0. No measured process failed in these two campaigns, and no valid observation or outlier was discarded.

## Long-campaign phase observations

The following phase values retain the three-decimal precision of the last observed findings table. Phase wall time includes SQL, round trips and assertions; it is not PostgreSQL CPU attribution.

| Phase | Same-binary A/A | Historical repeat | CTE-only | Final candidate |
|---|---:|---:|---:|---:|
| producer_transaction_and_envelope | +3.940% [+0.521, +6.298] | +2.097% [-5.979, +7.156] | -5.025% [-7.371, -2.534] | -5.617% [-9.444, -3.173] |
| claim_and_envelope_assertion | +3.008% [+0.077, +6.032] | -0.032% [-2.418, +6.000] | +1.564% [-2.089, +4.546] | -0.955% [-3.743, +2.298] |
| local_receiver_receipt_transaction | +3.732% [-0.013, +6.712] | +4.749% [-2.955, +12.474] | +1.532% [-5.365, +6.227] | -2.700% [-5.857, -0.274] |
| settlement | +2.897% [-0.473, +8.210] | +1.494% [-4.296, +6.751] | +0.370% [-4.383, +2.562] | -0.504% [-5.488, -0.036] |
| status_readback_and_assertions | +3.169% [-1.200, +9.785] | -3.416% [-7.120, +10.174] | +1.015% [-4.867, +8.284] | -6.451% [-8.465, +2.096] |

The CTE-only producer result in the **1,000-operation campaign** is consistent with removing one client/server SQL round trip. Total CTE-only wall time remains unresolved. The full candidate also includes OperationContext changes; its total effect cannot be attributed solely to the CTE.

## Transactional mechanism and historical limits

The change combines the new-record insert and quota increment in a data-modifying CTE. The namespace `FOR UPDATE` lock and the subsequent separate duplicate lookup remain separate statements, preserving a fresh READ COMMITTED snapshot after a lock wait. `RETURNING namespace` communicates the inserted key to the quota update; exactly one affected quota row is required. Business, event and quota writes stay in the caller's transaction. Deduplication, capacity, transaction ownership, lease/fencing, absolute deadlines, cancellation, uncertain commits and durability were not relaxed.

The original historical **+6.191464% [0.921535, 13.742290]** result remains a separate observation from six pairs on PostgreSQL 16.4 in another environment. Relevant Outbox, SQL integration and OperationContext sources were unchanged across that historical pair, and even the unchanged direct SQL receiver phase slowed. The PostgreSQL 17.12 repeats do not retroactively identify the old host's specific cause. An environmental contribution remains plausible, not proven. Absolute cross-host times are not combined.

Probe CPU/RSS exclude the PostgreSQL server. Positive coarse CPU ticks were observed but are not a CPU percentage result. There is no direct-Axum, remote-dispatcher, crash-recovery, HA or production-capacity acceptance in this adapter lane. Primary and advanced product thresholds were not changed.

## Native validation and retained failures: last observed state

The separate final-source PostgreSQL 17.12 native suite passed **15 tests, zero failed, zero ignored**. Its source identity matched the final product before and after execution. New tests coordinated real lock waiters for predecessor commit, rollback, duplicate-at-capacity and capacity rejection of a different record. A quota-update failure trigger verified atomic business/event/quota rollback before a clean successful retry. Normal PostgreSQL shutdown and independent owned-schema cleanup were observed.

The original native attempt had **14 passes and one ENOSPC failure** during CREATE TABLE fixture setup in the existing retry-delay test; both new transactional tests passed. Its data and logs were preserved. An unchanged retry passed all 15 tests and remained a separate record. The final 302cfb source was subsequently tested again with the same 15-test result. No assertion or service limit was weakened to obtain a pass.

The exact command was:

```text
cargo test --locked -p apikit --features outbox-postgres,webhooks,jobs --test outbox_postgres -- --ignored --test-threads=2
```

Historical probe-build ENOSPC failure, the premature candidate build canceled for a source freeze, and the superseded ce/3fb checkpoint were also kept separately. The superseded checkpoint was not used in the final Outbox campaigns. This recovery supplies no replacement raw logs for those records.

## Archives existed and were verified before the outage; recovery is incomplete

Before the workspace went offline, each normally stopped lane's PostgreSQL data and retained probe copies were archived and every file byte checked before only those archived uncompressed copies were reclaimed. Failed, unclean or live data were not reclaimed by that procedure.

- Short campaign archives originally appeared at `evidence/outbox-gap/pairs/{historical,cte,candidate,aa}/retained-probes-and-postgres.tar.gz`. Hash-verified copies were relocated to `/tmp/apikit-outbox-short-archives/{lane}.tar.gz`, preserving the original paths as symlinks. Only stopped compressed archives moved; PostgreSQL data always stayed on ext4 during measurement. The relocation record was `evidence/outbox-gap/short-archive-storage-relocation.json`.
- Long campaign archives remained at `evidence/outbox-gap-long-1000/pairs/{historical,cte,candidate,aa}/retained-probes-and-postgres.tar.gz`.
- Clean native data archives were `evidence/checks/outbox-native-retry/retained-checkpoint.tar.gz` and `evidence/checks/outbox-native-final-scope/retained-checkpoint.tar.gz`.
- The superseded probe archive was `evidence/outbox-gap/builds/candidate-final/retained-checkpoint.tar.gz`. The failed native data directory was retained separately.

Those statements describe the **last verified local state**, not current availability. The execution workspace is now offline, and none of those raw files or archives has been recovered by these two documents. Publication of the complete raw Outbox record is therefore incomplete. The reconstructed numbers can communicate the observed outcome and its limitations, but cannot replace independent examination of the original trial arrays, logs and archive receipts.
