# ADR 0027: Bounded optional object storage

Status: implemented first slice; exact candidate execution is recorded
separately in [VERIFICATION](../../VERIFICATION.md) and the PR.
Baseline: main `e07133b43df0f1213b2bb47bf697601711cdff04`, after merged PR #30.
Complements ADRs 0002, 0006, 0008, 0011, 0013, 0018, 0020 and 0021.

## Problem and scope

Applications need tenant-scoped file operations without repeating client setup,
secret resolution, byte/concurrency admission, cancellation and cleanup logic.
Large uploads must stream with a finite working set. A completed local future,
observed remote object commit and cleanup after process death are distinct
guarantees. Capability links also bypass application request enforcement after
issuance. Concealing these differences would make an apparently convenient
storage API unsafe.

This increment implements a small optional managed facade and a native
S3-compatible adapter. It does not implement an object-storage server, signer,
HTTP transport, filesystem store, transfer scheduler, IAM platform or durable
cleanup database. Transactional Outbox and Plugin Interface remain separate
roadmap items.

## Decisions

### Optional contract and native integration

`object-storage` gates `ObjectStorageAdapter`, shared operation types,
StoragePolicy and managed ObjectStorage. `object-storage-s3` additionally gates
Apache OpenDAL 0.59.5's core, S3 service and native reqwest transport integration.
The provider-neutral feature does not pull in S3 or an HTTP adapter. Existing
default features and Rust 1.95.0 MSRV remain unchanged. No independent crate is
needed for this bounded surface.

The adapter trait describes byte streaming, object metadata, one bounded list
page, native PUT/delete, multipart initiation/parts/completion/abort, and
presigned requests. Raw adapters are trusted infrastructure and return full
provider keys. The managed facade alone applies application namespace, verified
tenant scope, permissions and resource budgets. Provider errors and opaque IDs
are never reused as public diagnostic text.

S3 requests, canonicalization, signing, pagination, readers/writers and multipart
XML remain with OpenDAL. Its native reqwest client handles sockets, HTTP and TLS.
A native connector configuration disables ambient proxy use, redirects and
implicit retries; it is not a new HTTP implementation. TLS uses the native Rustls transport. Applications with multiple/custom
crypto providers must install their chosen default before startup; this adapter
does not select a process-wide provider on their behalf. Endpoint origins are
trusted configuration, not request input; HTTPS
is required except for explicitly selected numeric loopback HTTP tests.

The initial object_store 0.14.2 candidate was rejected during dependency audit:
its mandatory chrono and humantime graph triggered
[RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543.html) and
[RUSTSEC-2026-0542](https://rustsec.org/advisories/RUSTSEC-2026-0542.html).
These are unmaintained-package advisories with no patched versions, and the
existing policy treats them as blocking. No exception or weakened audit gate
was introduced. The replacement keeps the public managed/S3 configuration
surface while changing only the native adapter; final graph/audit results are
recorded separately. The rejected candidate also established why an unsigned
Content-Length hint must never be presented as a bounded PUT capability.

### One resource owner, explicit identity

S3Resource implements the existing Resource trait and returns ObjectStorage.
SecretRef/SecretProvider resolve explicit access/secret/session references
inside the existing startup OperationContext. No ambient credential discovery,
metadata-service call, unsigned fallback, bucket creation or startup probe is
introduced. Initial health is truthfully unprobed. Native credential copies
can outlive SecretValue's zeroization; in-place refresh is not claimed.
An explicit native reqsign credential chain uses a redacted provider wrapper;
the S3 builder does not receive plaintext access/secret/token diagnostic
fields. The wrapper supplies credentials, not signing or cryptographic code.
S3 Express directory buckets are rejected because this slice relies on ordinary
bucket ordering/pagination semantics.

All managed operations require a current verified PrincipalContext with a
tenant and explicit grant. A validated relative key is mapped beneath the
configured namespace and collision-free encoded tenant prefix. Storage cannot
select another tenant through a key, a list prefix or an opaque cursor. Results
return relative keys. Key validation rejects traversal/ambiguous encodings
instead of relying on provider URL normalization. Business ownership and
classification still require application domain checks.

The request OperationContext is tightened by storage policy and identity
expiration. Resource closure rejects new work and signals accepted work.
Download streams retain operation and memory leases through their actual body
lifetime, including cancellation/deadline/error/drop. The module creates no
per-transfer task, background retry queue or second TaskSupervisor.

### Finite working set and transfer ownership

Admission and memory reservation use bounded fail-fast semaphores shared by
all handle clones. There is no pending request queue. Exact declared upload
length is checked against consumed bytes before native completion; object,
upload/download, chunk, listing, multipart-record, deadline and capability TTL
limits are independent. Invalid configurations fail before operation I/O.
Multipart upload reservations include one APIKit assembly part plus one part
retained by the native OpenDAL writer, incoming chunk allowance and bounded
retained part receipts/native state: `2 * part_size + max_chunk_bytes + receipts`.
List pages reserve a conservative per-entry metadata allowance before dispatch.
Explicit pending cleanup also tightens its caller context by the configured
cleanup timeout.

Small objects may use one bounded PUT. Larger objects use sequential multipart
parts with fixed assembly/native buffers, not complete-file accumulation or an additional
parallel part pool. The caller's async stream and the response consumer provide
backpressure. Multipart part/token counts are bounded before retention.

The memory accounting covers APIKit-controlled assembly, the reserved native
writer part, admitted chunks and bounded receipt/list metadata,
not process RSS, arbitrary producer allocation, shared byte backings, native
HTTP/TLS buffers or OS sockets. Limits are per logical operation; distributed
bandwidth quotas and fleet-wide resource allocation remain deployment work.
No performance or literal zero-cost claim follows from these source bounds.

### Multipart cleanup and uncertainty

Each initiation first reserves a bounded in-memory cleanup record. The S3
adapter keeps each native OpenDAL writer in a bounded map behind an opaque
local handle; native code owns the real protocol upload ID and part state.
The common journal owns that handle through caller-future drop. Drop changes
state without spawning detached work. Ordinary failures attempt native bounded abort. Explicit
`cleanup_pending` and Resource Lifecycle shutdown retry pending owned handles;
shutdown closes admission, cancels/drains active work and releases the native
client. Failed cleanup remains observable and consumes bounded journal capacity.
The native writer's memory reservation transfers into that journal on caller
drop and is released only when cleanup releases the writer. Backlogged cleanup
therefore retains byte permits and can reject new uploads before the shared
buffer allowance is exceeded.

An initiation whose response is lost may create a remote upload without a
known protocol ID, even though a local writer handle exists. Process death
loses both that writer and the local journal. Configure the provider's
AbortIncompleteMultipartUpload lifecycle policy for these cases. APIKit does
not scan arbitrary bucket uploads or claim full crash cleanup from an in-memory
record. Errors/snapshots distinguish known pending cleanup and unknown outcomes.

Once a mutation is dispatched, transport failure/cancellation can leave an
unknown remote result. `OutcomeUnknown` requires reconciliation before retry;
it does not mean rollback. Successful multipart completion removes its local
cleanup record, but abort after an ambiguous completion cannot reverse a
committed object. There is no exactly-once guarantee or transactional coupling
to an application database.

### Safe presigned capability boundary

URL issuance requires the underlying operation grant plus an additional sharing
grant and current tenant identity. TTL cannot exceed either configured maximum
or remaining identity lifetime. PresignedRequest redacts Debug and implements
neither automatic Serialize nor Display; `.url()` is an explicit disclosure.
The example intentionally returns that credential with `Cache-Control:no-store`.
URLs, signatures, keys and tenant values do not become metric labels.
The existing CLI redactor also recognizes S3 signature-bearing URLs derived
outside its known-secret list, masking them in successful JSON reports and
failed-assertion diagnostics. Ordinary URLs remain unchanged; the deliberately
authorized HTTP capability response is still usable by its intended caller.

The generic contract can express exact-length/content-type PUT capabilities,
but the supplied S3 adapter supports GET only. An exact-length native capability
contract has not been verified for this slice; a nominal required-header value
does not establish a signed/enforced byte bound. S3 PUT issuance fails closed
with Unsupported. We retain bounded managed upload instead of inventing a
signer or presenting an unenforced limit.

An issued URL is a reusable bearer credential within provider validity. It
bypasses APIKit request admission, transfer accounting and later identity
revocation. Issuance is not an object-existence or completed-download probe.
Provider credentials, bucket policy, clock skew and object changes affect
actual usability independently of the requested lifetime.

### Resilience, diagnostics and CLI

Native retries are disabled. Explicit metadata-read retry can use the existing
ResilienceManager; no automatic replay is applied to uploads, streaming bodies,
listing, deletion, multipart completion or capability issuance. Applications
must preserve graph ordering for a shared resilience resource. Retry/circuit
failure remains within the original operation budget.

Metrics reuse the existing Outbound kind with static registered names; no
breaking variant is added to public exhaustive core enums. A small snapshot
exposes active work, buffer reservations, byte counters, cleanup state and
closure. Uploaded bytes count payloads only after final successful managed
completion; native buffered writes are not completed transfers. Downloaded
bytes count payload yielded to consumers, including partial reads. Neither is
a wire-traffic counter. Categorical StorageError maps into existing ApiError
without exposing provider strings or bearer data.

Existing discover/check use feature inventory, resource DAG and route/fixture
contracts. There is no parallel storage registry or command/report format.
Discovery never resolves secrets or performs resource I/O. The example uses
the existing API-key verifier, typed header, request lifecycle, ResourceKey,
factory test runner, isolation attestation and write opt-in. Its first-page
HTTP list does not pretend to serialize the opaque Rust cursor.

## Product-owner license decision (2026-12-12)

The original root license audit rejected the mandatory transitive
`tiny-keccak 2.0.2` package's CC0-1.0 declaration. The product owner approved
accepting that exact version through cargo-deny's per-package license
exception. The selected OpenDAL adapter, lockfiles, package licenses and
APIKit's MIT OR Apache-2.0 license are unchanged. CC0 is not added to the
global allow list. The review acknowledges CC0's lack of an express patent
or trademark license; retain the upstream license text and applicable
notices. See [supply-chain policy](../SUPPLY-CHAIN.md) and the
[original dependency evidence](../evidence/object-storage-dependencies.json).
Future versions require review. The policy decision is not evidence of a
passing native audit: retain the original failure and rerun the existing
license/security and integration gates on the actual integrated candidate.

## Verification and acceptance

Focused tests cover identity/tenant and path boundaries, size/chunk/length
limits, finite concurrency/memory, stream lifetimes, cancellation/deadline,
mutation uncertainty, cleanup ownership, signed-URL restrictions and metadata
redaction. The isolated fixture defaults to native Garage 2.6.0 and retains
an explicit MinIO alternative. It owns the server, random credentials,
temporary data and exact bucket; tests never accept a production destination.
The native mc client independently checks empty object and incomplete-upload
inventories after cleanup. Binary hashes are repository-pinned; Garage's pin
was observed from its official HTTPS download, without an independently
verified published vendor checksum. MinIO/mc keep their upstream release hash
provenance. Startup restrictions and failed attempts remain visible separately.
Native service operations and real CLI roundtrip assertions are distinct from
static discovery and mock-adapter regressions.

The existing default/all-feature, independent-feature, MSRV, formatting,
Clippy, audit/license and SemVer gates remain. CI budget is conserved through
focused local/service checks and one integrated candidate, without weakening
the gates. An unavailable compiler, failed command, ignored service case or
unexecuted workflow remains explicitly unverified.

This advances the capability/technical-quality lanes in PRODUCT-TARGETS. The
declared comparison profile is equivalent tenant file management over mature
native libraries, with matching auth, streaming, limits, cleanup and error
semantics. Matched application source reduction, developer/agent productivity,
active/enabled-unused/disabled runtime overhead and production-scale load are
unmeasured. Existing primary/advanced thresholds and historical evidence remain
unchanged. TLS/IAM/provider interoperability, long soak and operational recovery
acceptance remain open.

## Primary references

- [Apache OpenDAL](https://opendal.apache.org/)
- [OpenDAL source and native service implementations](https://github.com/apache/opendal)
- [Historical rejected-candidate header canonicalization](https://github.com/apache/arrow-rs-object-store/blob/v0.14.2/src/aws/credential.rs)
- [AWS incomplete-multipart lifecycle policy](https://docs.aws.amazon.com/AmazonS3/latest/userguide/mpu-abort-incomplete-mpu-lifecycle-config.html)
- Existing [lifecycle](../CORE-LIFECYCLE.md), [identity](../AUTHENTICATION.md),
  [resilience](../CONFIGURATION-RESILIENCE.md), [release](../RELEASE-POLICY.md)
  and [product targets](../PRODUCT-TARGETS.md).
