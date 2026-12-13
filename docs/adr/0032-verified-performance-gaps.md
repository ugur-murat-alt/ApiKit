# ADR 0032: Close measured runtime gaps after PR #38

Status: focused implementation; numerical acceptance is recorded separately in
[the evidence record](../performance/verified-gaps-pr38/README.md) and
[the target inventory](../verification/verified-gaps-pr38-targets.json).
Baseline: merged PR #38, `88d72022b2ab9764522ee0535f8651936162c27e`.

## Scope and evidence that triggered this change

This increment addresses the gaps in the combined PR #35–#37 measurements,
without changing the product targets, adding a module or treating general code
cleanup as a performance result. Historical evidence remains intact:

- Five public HTTP scenarios missed the primary RSS limit, with local overhead
  of 33.67–36.68% against the equivalent direct-Axum application.
- API-key authentication CPU/request was +21.60% locally (95% interval
  +16.07 to +36.26%), above the 15% primary limit. Hosted observations are a
  separate environment, not another paired local trial.
- All features enabled but not activated cost +22.80% CPU/request and +99.25%
  RSS relative to the minimal fixture in the previous local group.
- The PostgreSQL outbox operation was +6.19% slower than the post-PR-34
  baseline, with a +0.92 to +13.74% interval.
- The previous DHAT observations lacked independent repeated N/2N pairs;
  structural feature checks did not complete disabled-runtime evidence.

Initial profiles reproduce 39 allocations and 16,970 allocated bytes per
zero-resource request on PR #38. Its boxed coordinator future occupies 4,552
bytes in the default fixture and 38,984 bytes with all features enabled but
unused. These are heap allocation sizes, not resident memory per request.
Callgrind identifies allocator and readiness/waiter bookkeeping costs; it does
not measure ordinary-release CPU time.

An initial smaps snapshot attributes 897,024 of a 1,011,712-byte RSS difference
to executable file mappings. Symbol analysis identifies optional health worker
retention and repeated coordinator/build/cleanup code. These snapshots motivate
link and code-sharing changes; they are neither repeated target evidence nor
per-object attribution of anonymous memory. Exact source, binary identities and
unsuccessful exploratory revisions are retained in the evidence record.

## Decisions

### Complete immediately ready operations without registering waiters

`OperationContext::run` pins the supplied future once, checks the same absolute
deadline and cancellation token, and polls it once under Tokio's cooperative
budget. A ready result is checked again before delivery. A pending future is
the same pinned instance used in the existing biased cancellation/deadline
select; there is no second operation, token, task or renewed deadline.

The temporary first-poll result is scoped before the pending select. Keeping
`Poll<T>` alive across that later await would impose an unintended `T: Send`
requirement on the returned future. Consumer compile checks and permanent
regressions compare the old and new public future traits, including a Send
future that creates a non-Send result only when it completes. No new output
bound is permitted. The intermediate incompatible checkpoint and its successful
but incomplete CI coverage remain visible in the verification record.

The first-poll path does not grant a new cooperative budget. Exhausted-budget
tests require the operation to yield before polling user work. Tests also cover
cancellation during ready work, expiration at completion, cancellation after a
first pending poll, external wakeup, priority and a `!Unpin` address-sensitive
future. Dropping the enclosing operation still drops its owned future.

Identity validity reads the wall clock only when a credential has an expiry.
Expiring identities retain the same comparison, including rejection at equality.
API-key authentication uses that check and still resolves/verifies the secret
on every request. This introduces no credential cache or expiration shortcut.

### Bound the inactive state carried by the request coordinator

The outer Tower future directly owns `manage` rather than a redundant async
result wrapper. `poll_ready` and `call` retain the exact ready service instance.
Authentication, traffic admission/dispatch and schema-validation futures are
boxed as concrete futures only inside their existing configured branches.
This prevents large optional states from inflating every public request future.

The tradeoff is explicit: an active branch may allocate an additional small
box. Its allocation count, bytes and CPU must be measured independently; a
smaller inactive future does not imply that every active workload improves.
There is no public-route bypass of the managed lifecycle and no new erased
service, worker, registry or scheduler. Identity removal, verification, scoped
admission, headers, schema validation and origin execution keep their order.

For response bodies, cancellation and the absolute deadline are checked before
and after polling the producer. Timer/cancellation waiters are registered when
the producer is pending. A cancellation triggered inside its first pending
poll is rechecked and completed immediately. Pending bodies still receive
wakeup notifications even when the producer never wakes itself. Producer drop
precedes permit release, and completion metrics remain single-shot. The extra
forced-token handle and its memory are included in measurements.

### Link optional workers only when explicitly selected

Private `InstalledHealthPolling`, `InstalledJobs` and `InstalledEvents` values
retain the original configuration plus a typed function pointer. Their public
builder setters install the existing worker entry points. `Api::build` invokes
those entry points at the same stage, with the same application task owner,
registry, metrics and failure cleanup.

Policy validation, static inventories and finite worker-capacity checks remain
before resource I/O. Events transfer into `OwnedResources` only after successful
start; a failed second build with a shared bus must not close its original
owner. Plugin registration already uses these setters. Feature flags, public
signatures, automatic traits and the dependency graph are unchanged. No worker
is postponed past a previously guaranteed activation point.

404 and 405 use one concrete private handler factory while keeping distinct
errors and native Axum `Allow`/`HEAD` behavior. Awaited shutdown and `Drop` spawn
one concrete cleanup-worker type; an optional result sender preserves both
typed awaited failures and logging after a waiter drops. Resource/task cleanup
ownership and shutdown order are unchanged. These small shared paths address
observed code duplication, not an assumed zero-cost abstraction.

The all-feature benchmark also links its dormant active-fixture configuration
behind a runtime flag. That historical fixture is retained unchanged. Its
binary/RSS difference cannot all be attributed to framework-only workers.

### Remove one PostgreSQL producer round trip without weakening serialization

Retain the namespace quota row lock and then the separate duplicate lookup.
Under READ COMMITTED, a transaction that waited for that lock needs the new
statement snapshot to see a predecessor's commit. Combining lock acquisition
and duplicate lookup into one statement would break that guarantee.

For a new event, one data-modifying CTE performs the existing insert and the
quota increment, using INSERT RETURNING namespace to connect the quota update.
The executor requires exactly one affected quota row; it does not return an
event record to the caller. Both operations remain
inside the caller's business transaction. Admission checks, namespace lock,
deduplication, capacity limits, fencing, retry and uncertain commit semantics
stay unchanged. The CTE removes one client/server round trip; it does not make
delivery exactly once or change the durability configuration.

Native PostgreSQL tests coordinate real lock waiters and cover predecessor
commit, rollback and duplicate-at-capacity cases. A quota-update trigger failure
must roll back business data, event and quota together before a clean retry.
The tests assert persisted state and do not relax the original service suite.

The historical +6.19% aggregate regression is not automatically attributed to
this query. The historical outbox/SQL operation sources were unchanged between
the relevant revisions, and even the unchanged direct SQL receiver phase
slowed. Fresh historical, previous-main, CTE-only and full-candidate comparisons
plus an A/A control separate reproducibility from the causal effect of removing
the producer round trip. Environment influence remains an inference unless the
controlled evidence identifies it; the original regression stays visible.

## Measurement and retention contract

Use separate lanes for direct-Axum overhead, prior APIKit change, enabled-unused
features and the native PostgreSQL operation. No direct-Axum outbox equivalent
is invented. Build both HTTP references and candidate from fixed source trees,
identical fixture sources, locked dependencies and the same release profile.
Bind uncommitted sources by per-file hashes, not just HEAD.

The HTTP builder isolates both Cargo target and intermediate directories by
absolute source workspace, fixture package and canonical feature selection.
Compiler JSON must identify the expected package, manifest, source, binary,
features and release profile, and successful build completion. Validate the
copied executable hash before writing successful provenance. Failed builds
retain their own logs and cannot supply a stale previously built executable.

Ordinary timings require complete response/negative/capacity parity and at
least six independent balanced paired trials with 95% intervals. Failed and
partial attempts retain observations and stay invalid; replacements use new
output directories. No fast subset or portfolio average hides a missed result.
Profiler runs and compilation are separate from ordinary timing.

Repeated DHAT runs retain independent N and 2N processes, bounded warmup and
complete-response validation for all nine HTTP scenarios. Report marginal
allocation counts and bytes; keep each process's peak and exit-live quantities
as process quantities rather than subtracting peaks. Source stacks explain
mechanisms but do not substitute for repeated intervals.

Disabled-module evidence uses an isolated source copy. Compile-error sentinels
in explicitly gated module files must be excluded from a no-feature build and
must fail the positive all-feature control. The before/after disabled binaries
must be identical at the same build path. The declared sentinel inventory is
finite; conditional items in shared modules are not silently covered. Fresh
process startup/idle CPU, RSS/PSS, threads and descriptors complement this
structural result. Zero sampled ticks do not prove literal zero CPU work.

Public/API-key HTTP parity, existing lifecycle/streaming/identity/feature suites
and the real PostgreSQL regressions remain required. No unsafe code, dependency,
license change, CI waiver, MSRV change or public API exception is introduced.

## Observed results and publication status at measured source 302cfb0

The measured product digest is
`9e13a90855cc4f40a7fa53f2f89e9cbc31b977ae6b54ec91a7f759fde709a4c8`.
[The updated report](../performance/verified-gaps-pr38/README.md) distinguishes
observed measurement verdicts from complete evidence delivery.

- API-key CPU/request meets the 15% primary limit in local and hosted cohorts;
  the 5% advanced result remains inconclusive.
- Local public RSS remains 31.61–35.93% above Axum, missing 20% in all five
  scenarios. Final diagnostic snapshots put most of the residual difference in
  main executable mappings; they are not substituted for peak-RSS acceptance.
- All-feature unused versus previous all-feature reduces CPU 37.86%, RSS 6.37%
  and allocated bytes/request 67.02%, but candidate all/default RSS adds 93.68%
  and no startup improvement is established.
- Six repeated N/2N estimates per lane complete the nine direct-Axum allocation
  count targets at both levels. Active paths increase count/bytes against
  previous APIKit. This measured tradeoff is retained, not hidden by public
  or unused-feature improvements.
- Thirty gated-file positive controls and an unchanged poisoned no-feature
  binary complete the declared disabled file-exclusion scope. Global disabled
  runtime work remains unverified.
- Native Outbox producer time improves in the long campaign, but A/A also
  drifts. The historical 6.19% total-time regression is not declared closed.
  The two campaigns and uncertain short results are retained.

The Read Committed and data-modifying CTE semantics used in the design are
documented by PostgreSQL 17 in
[transaction isolation](https://www.postgresql.org/docs/17/transaction-iso.html)
and [WITH queries](https://www.postgresql.org/docs/17/queries-with.html).
The namespace-lock statement and subsequent duplicate statement remain
separate; the optimization only combines the new-event insert and quota update.

Five hosted workflows on 302cfb0 passed, including current-source Linux/Windows,
MSRV, native-service and compatibility gates. The earlier 3fb source was rejected
after a real consumer exposed output-dependent Send/Sync behavior despite its
green CI; the fix and permanent regression are part of 302cfb0.

**Final raw-evidence publication is incomplete.** The execution environment
disconnected during packaging after all planned local measurements and documents
were prepared. The committed recovery records are reconstructed from previously
observed outputs and accessible hosted checks; they are not the original full
JSON, trial arrays, stack archives or 288,850-byte inventory. Original hashes and
failure history are catalogued without asserting present artifact availability.
Complete delivery and independent raw replay remain blocked. No statistic or
failed result was regenerated as if it were the missing original.

## Acceptance and remaining scope

The 20% primary RSS and 15% primary CPU/request limits, advanced targets and
all other product thresholds are unchanged. Numerical outcomes, including
misses and overlapping intervals, belong to the evidence and target inventory.
An exploratory improvement or passing functional test cannot close a numerical
target. The historical combined inventory remains a historical snapshot.

Shared-host loopback observations do not establish dedicated-host capacity,
representative TLS/proxy/service behavior, Windows performance or deployment
soak acceptance. This increment neither closes a roadmap phase nor authorizes
a merge, publication or release.
