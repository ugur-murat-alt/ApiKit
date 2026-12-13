# Optional object storage

The `object-storage` feature supplies a provider-neutral adapter contract and a
managed, tenant-scoped handle. `object-storage-s3` adds the Apache
[OpenDAL](https://opendal.apache.org/) S3 adapter.
Both are disabled by default. The existing Resource Lifecycle, verified
PrincipalContext, OperationContext, metrics and optional ResilienceManager
remain the owners; this module adds no server, scheduler or background worker.

Baseline: main `e07133b43df0f1213b2bb47bf697601711cdff04` after PR #30.
[ADR 0027](adr/0027-object-storage.md) records the design. Implementation,
executed verification and product acceptance are separate: current evidence
belongs in [VERIFICATION](../VERIFICATION.md) and the PR.

## Configure one resource

Enable only the feature you need:

```toml
apikit = { path = "../ApiKit/crates/apikit", features = ["object-storage-s3"] }
```

Register the S3 adapter through the existing typed resource graph. Construction
does not contact a service or resolve credentials:

```rust
use apikit::{
    core::ResourceKey,
    object_storage::{
        s3::{S3Config, S3Credentials, S3Resource}, ObjectStorage, StoragePolicy,
    },
    secrets::{EnvironmentSecretProvider, SecretRef},
    Api,
};
use std::sync::Arc;

const FILES: ResourceKey<ObjectStorage> = ResourceKey::new("files");
let storage = S3Resource::new(
    S3Config::new("application-files", "eu-central-1"),
    S3Credentials::new(
        SecretRef::parse("env:APIKIT_S3_ACCESS_KEY")?,
        SecretRef::parse("env:APIKIT_S3_SECRET_KEY")?,
    ),
    Arc::new(EnvironmentSecretProvider),
    StoragePolicy::default(),
);
let api = Api::new("Files").resource_key(&FILES, storage);
```

`S3Config::with_endpoint` accepts an operator-configured S3-compatible origin.
Endpoint userinfo, query strings, fragments and path prefixes are rejected.
HTTPS with verified certificates is the default. `allow_http_loopback_test`
permits only an explicitly configured numeric loopback HTTP origin; it does
not permit arbitrary private addresses, DNS names or invalid TLS. Configure
deployment egress controls separately. Endpoints and buckets must never come
from an HTTP request.
This slice supports ordinary S3 bucket semantics; S3 Express directory buckets
are rejected because their ordering/pagination contract differs. Virtual-hosted
mode additionally rejects bucket names containing dots.

`S3Credentials::with_session_token` adds an explicit SecretRef. Startup resolves
only these references under the graph's existing deadline/cancellation. No
ambient AWS credential chain, EC2 metadata discovery or anonymous fallback is
used. A redacted credential provider supplies an explicit native signing chain;
plaintext credentials are not stored in the S3 builder's diagnostic fields.
Signing itself remains with OpenDAL/reqsign. Credentials are not refreshed in place; rotate through a new resource
lifetime. Native client copies remain outside SecretValue's zeroization
guarantee. The native reqwest transport supplies TLS, sockets and HTTP; native
OpenDAL supplies S3 requests, signing, readers, writers and listing. Proxy inheritance, redirects and
implicit transport retries are disabled.

Startup constructs the client without a remote probe or mutation. The default
health result is **unprobed**, so `doctor` is not a successful S3 connectivity
check and may exit 2. Use an explicitly authorized object operation or the
disposable service acceptance runner to establish actual service behavior.

## Managed operations and tenant boundary

Get the handle with `FILES.require(state.resources())`. Every managed operation
receives a verified `&PrincipalContext` and the caller's `&OperationContext`.
For HTTP handlers derive the latter with
`request_context.operation_context(&request_cancellation)` so the original
request deadline and cancellation remain authoritative.

| Operation | Managed behavior |
|---|---|
| `upload(principal, key, UploadOptions, ByteStream, context)` | Exact declared length, allowed media type, bounded input chunks and part buffering; small bounded PUT or sequential multipart; receipt after observed completion |
| `download(principal, key, context)` | Metadata plus lazy byte stream; admission, deadline, cancellation and size accounting continue until EOF, error or drop |
| `metadata(principal, key, context)` | Native HEAD metadata; categorical not-found/error handling; optional explicit read retry |
| `list(principal, prefix, limit, cursor, context)` | Bounded one-page listing and tenant-relative names; opaque typed cursor tied to its original scope |
| `delete(principal, key, context)` | One native delete attempt; no automatic mutation retry or rollback claim |
| `presign(principal, key, options, context)` | Additional sharing permission, finite TTL and provider capability check; S3 supports GET only in this increment |

The default permissions are `objects:read`, `objects:write`, `objects:delete`
and `objects:share`. Sharing also requires the underlying read/write grant.
The tenant must be present on the current verified principal. The managed key
adds the configured namespace and a collision-free encoding of that tenant;
callers supply a validated relative key. Absolute keys, traversal, empty/dot
segments, ambiguous separators and oversized inputs are rejected. Returned
metadata names are tenant-relative. Listing validates returned keys and binds
pagination state to the same prefix and tenant.

This is tenant storage isolation, not a business ACL database. Applications
must still enforce object ownership, retention, classifications and grants
before calling the handle. The raw adapter trait is trusted infrastructure;
it does not authenticate callers. Do not expose a raw adapter to untrusted
request code or reconstruct a principal from request headers or serialized
tenant names. A provider-neutral implementation must obey the same bounded
body, metadata, token and multipart-result contracts.

`ListCursor` is deliberately opaque and in-process. This slice does not expose
an unsigned provider continuation token as an HTTP authorization boundary.
Applications needing stateless HTTP pagination require their own reviewed
cursor transport; the example returns the first bounded page and a truthful
`continuation_available` flag. Native S3 listing uses a bounded `start_after`
offset; a full page can provide a cursor even when the next page is empty.
A continuation is a way to resume, not proof of additional objects.

## Resource and transfer bounds

`StoragePolicy::validate` checks finite values before use. Defaults are:

| Setting | Default |
|---|---:|
| Maximum object / upload / download length | 256 MiB each |
| Simultaneous operations | 8 |
| Shared accounted buffer reservation | 64 MiB |
| Multipart part size | 5 MiB |
| Maximum accepted input/download chunk | 256 KiB |
| Maximum listing page | 1,000 objects |
| Pending multipart cleanup records | 16 |
| Operation timeout | 60 seconds |
| Cleanup attempt budget | 5 seconds |
| Maximum presigned lifetime | 15 minutes |

Admission and byte reservations are fail-fast. Smaller shared buffer capacity
can reduce effective transfer concurrency below `max_in_flight`; no unbounded
wait queue is created. Multipart upload reservation includes one APIKit
assembly part plus one part retained by the native OpenDAL writer, the incoming
chunk allowance, and bounded retained multipart receipts/native state. The
conservative allowance is `2 * part_size + max_chunk_bytes + receipts`.
If the caller drops a multipart operation, its native writer and byte
reservation remain owned by the cleanup journal until cleanup releases them.
Pending writers therefore consume the same finite budget instead of forming
an unaccounted buffer backlog.
Listing reserves a conservative metadata allowance for every requested entry
before fetching a page. Upload reads only the next chunk/part as the native
operation is ready. Multipart parts are sent sequentially, avoiding a second
part task pool. Complete file length is never used to preallocate a large
whole-file buffer; a small object fitting within one configured part may use
one bounded native PUT.

The buffer budget accounts for APIKit-owned assembly, the bounded native writer
part, admitted body chunks and the explicitly reserved receipt/list metadata.
It is not a hard RSS limit: caller-owned allocations, retained shared byte
backings, native HTTP/TLS buffers, metadata decoding and OS sockets remain
separate. An input producer must not allocate an unbounded chunk before handing
it to the API. Excessive chunks are rejected, not silently accepted as free
memory. Transfer limits are per-operation byte totals and deadlines, not a
distributed bytes-per-second quota. Direct presigned transfers bypass this
process entirely.

## Multipart cleanup and uncertain writes

Multipart initiation reserves a finite cleanup record before remote work.
OpenDAL retains native protocol IDs inside its writer. The S3 adapter stores
that writer behind a bounded opaque local handle; the common cleanup journal
owns that handle and invokes the native abort operation. Owned upload handles
remain available if the caller cancels, drops the future, sends
an invalid body or encounters a provider failure. A bounded abort is attempted
on ordinary errors. Explicit `cleanup_pending(context)` retries known pending
aborts under the caller's remaining deadline, tightened by the cleanup budget
(5 seconds by default). Resource Lifecycle shutdown closes admission, cancels operations and
attempts cleanup before releasing the native adapter. It does not create a
detached async task in Drop. Upload preserves its original failure if the
subsequent inline abort also fails; that additional cleanup failure remains in
the snapshot and pending journal. Explicit `cleanup_pending` and `shutdown`
report unresolved cleanup through `CleanupFailed` or the applicable
deadline/cancellation error. An upload error does not prove cleanup succeeded.

If a native initiation response is lost, the process can lack the remote
upload ID even while retaining its local handle. Process termination also loses
the in-memory writer and journal. Configure the bucket's
native [AbortIncompleteMultipartUpload lifecycle
rule](https://docs.aws.amazon.com/AmazonS3/latest/userguide/mpu-abort-incomplete-mpu-lifecycle-config.html)
for crash/response-loss recovery. APIKit neither scans arbitrary buckets nor
deletes unrelated multipart uploads. A local successful abort cannot prove
that a concurrent remote completion never committed.

The owned process-death acceptance independently observes an incomplete upload
after killing its client, then opens a new APIKit journal. An empty journal's
successful `cleanup_pending` does not remove or disprove that remote orphan.
The fixture aborts only the independently verified exact object key and checks
that a separate committed object's bytes survive. Its lifecycle import/export
requires only the intended enabled multipart-abort rule and rejects additional
expiration/transition rules. Rule readback, explicit native abort and actual
age-triggered provider cleanup are distinct results; the last still requires
provider/operator evidence over the configured lifecycle interval.

`OutcomeUnknown` distinguishes a mutation whose result cannot be established
after dispatch. Timeout/cancellation is not rollback; inspect the authoritative
object/version and application state before deciding whether to retry. The
library does not promise exactly-once writes, transactional metadata updates,
automatic overwrite prevention or cross-process cleanup durability.

## Presigned access

Presigned URLs are bearer credentials. The manager requires a current tenant
principal, the underlying operation permission and `objects:share`; TTL is
bounded by configured policy and remaining identity lifetime. `PresignedRequest`
has redacted Debug and no automatic Serialize/Display. Read `.url()` only at
an intentional delivery boundary. Send responses with `Cache-Control: no-store`
and keep URLs, signatures and tokens out of logs, metrics and tracing.

The example returns a usable capability only through its deliberately
authorized HTTP response. CLI JSON/report diagnostics redact S3 signed URLs,
including derived URLs absent from the SecretProvider's known-secret list;
ordinary non-capability URLs are unaffected. Do not copy a masked CLI value
into a client and treat it as a usable link.

The S3 adapter generates **GET URLs only**. Although the common contract can
describe a bounded PUT, this increment has no verified native capability that
enforces the exact upload byte limit. Passing a nominal length or an unsigned
required-header hint would not establish that guarantee. S3 PUT presigning
therefore returns `Unsupported`; use managed streaming upload.
No handwritten signer or unchecked direct-upload workaround is supplied.

An issued URL can be reused within its provider-enforced validity. APIKit
cannot revoke it on logout, apply request concurrency/rate limits to its
subsequent use, or prove a download completed. Provider credential expiration,
bucket policy, object changes and clock correctness can shorten usability.
Issuance success is not evidence of object existence or transfer completion.

## Resilience and observation

The S3 resource may bind the existing ResilienceManager by name with
`with_resilience`. Register that same manager as a Resource Lifecycle dependency
so it remains alive until storage cleanup finishes. Only metadata reads are
replayable through this binding. Upload, download streams, listing, deletion,
multipart completion and capability issuance have no implicit application
retry. Native transport retries are disabled, preventing stacked retry loops.

`with_metrics` reuses a static `OperationKind::Outbound` series from the existing
finite Metrics registry. Operation outcomes and duration are recorded without
tenant/object/URL labels. `snapshot()` adds active operation count, reserved
buffer bytes, pending cleanup, cleanup failures, unknown multipart outcomes
and closed state. Its `uploaded_bytes` counts payload bytes only after a final
successful managed upload; a native writer accepting a buffered part is not
counted as a completed upload. `downloaded_bytes` counts bytes yielded to the
consumer, including a partial download. Neither counter measures network
traffic, protocol overhead or remote storage billing. These are local
observations, not a durable delivery ledger or performance benchmark.

Storage errors map to safe HTTP categories through `From<StorageError>`:
invalid input/length (400), expired identity (401), denied (403), missing (404),
conflict (409), size (413), capacity/closed/cancelled (503), deadline (504), and
provider/integrity/unknown-mutation/cleanup failure (502). Raw provider bodies,
keys, credentials and signed URLs do not become public error strings.

## Working file API and CLI

The [file-management example](../examples/quickstart/examples/object_storage.rs)
contains protected upload/download/metadata/list/delete/download-URL endpoints.
It uses verified API keys and tenant assignment, a 32 MiB file cap, four active
operations and a 32 MiB shared buffer reservation. Downloads stream with
`attachment`, `nosniff` and `no-store`; upload requires the typed
`x-object-size` header and verifies that length against the actual stream.
The upload handler lazily slices native HTTP frames into the configured 256 KiB
storage chunks without copying their payload or polling ahead. A large valid
HTTP frame therefore does not cause a false chunk-limit rejection; upstream
frame allocations remain outside the managed buffer accounting described above.

```sh
cargo build --locked -p quickstart --example object_storage --features object-storage
target/debug/examples/object_storage discover --json
target/debug/examples/object_storage check --json
```

`discover` lists the real feature flags, registered resource graph, protected
routes and fixture contracts without resolving S3 secrets or contacting the
provider. Bucket names, endpoints and namespace/credential settings are not
published. No parallel storage command/report format is added; CLI report v1,
factory isolation, write opt-in and exit semantics remain unchanged.

Configure these variables before running the service:

| Variable | Meaning |
|---|---|
| `APIKIT_S3_BUCKET` | Existing application bucket; no automatic creation |
| `APIKIT_S3_REGION` | Explicit region, example default `us-east-1` |
| `APIKIT_S3_ENDPOINT` | Optional trusted HTTPS S3-compatible origin |
| `APIKIT_S3_ACCESS_KEY`, `APIKIT_S3_SECRET_KEY` | SecretProvider environment references resolved at startup |
| `APIKIT_S3_SESSION_TOKEN` | Optional explicit session token reference |
| `APIKIT_OBJECT_KEY` | Application API-key secret; separate from S3 credentials |
| `APIKIT_OBJECT_NAMESPACE` | Application-owned namespace, default `files` |
| `APIKIT_OBJECT_TENANT` | Trusted assignment for the example API key, default `example-tenant` |

Then run `target/debug/examples/object_storage serve --addr 127.0.0.1:8080`.
For upload send `PUT /v1/files/{name}`, `x-api-key`, `x-object-size`, content type
and the streamed body. GET on that path downloads; append `/metadata` or
`/download-url` for those operations. DELETE removes the object. GET
`/v1/files` returns at most 100 entries. This small HTTP example accepts a
single path segment for the filename, while the Rust API supports validated
relative keys with multiple segments.

## Real-service verification and evidence

The dedicated fixture runner starts a native Garage S3 service by default and
uses the native mc client for independent cleanup checks. It owns a fresh
temporary data directory, random credentials and exact bucket on loopback,
and requires explicit write opt-in:

```sh
python3 scripts/run-object-storage-tests.py --allow-write --service garage
```

Use `--output <new-or-empty-directory>` to retain reports and raw failure
logs. The runner rejects missing/skipped required native tests, leftover
objects/uploads and unsuccessful graceful service shutdown. Forced cleanup
cannot turn a failed graceful exit into passing acceptance.

`--service minio` retains the alternative native fixture. Every downloaded
binary is checked against a repository-pinned SHA-256. For Garage 2.6.0 the
pin was recorded from the [official HTTPS binary](https://garagehq.deuxfleurs.fr/_releases/v2.6.0/x86_64-unknown-linux-musl/garage);
it was not independently matched to a published vendor checksum. The MinIO/mc
pins retain their upstream release-checksum provenance. These are disposable
test dependencies, not production storage provisioning.

A server that cannot start on the host is a failed/unverified provider attempt,
not a passed acceptance test; the verification record preserves that distinction. The runner exercises
the real S3 protocol and uses the native client to check remaining objects and
incomplete uploads before disposing the service. The example's CLI suite verifies JSON
roundtrip bytes, metadata, bounded listing, deletion, safe GET URL issuance,
length mismatch and missing authentication; setup/teardown use the same
protected routes. Capability issuance is not a substitute for the native
service test's actual signed GET request.

Manual example test mode additionally requires `APIKIT_OBJECT_TEST=1`, an HTTP
numeric loopback endpoint and an `apikit-test-` bucket. Every factory receives a
fresh namespace. These checks supplement the user's disposable-resource
attestation; a prefix by itself is not isolation. Normal service mode does not
assert that production resources are disposable.

The feature matrix includes contract-only and S3 builds. Existing default,
all-feature, MSRV 1.95.0, formatting, Clippy, audit/license and SemVer gates remain
unchanged. A missing compiler/service or explicitly ignored service test is
unverified, never a passed backend check. Consult the current verification
record for what actually ran; configured tests and workflows alone are not
execution evidence.

The applicable acceptance profile is a tenant file API with equivalent
authentication, exact byte limits, streaming, cleanup, pagination, presigning
and observable errors using native libraries directly. No matched consumer
source/time/token/tool-call or runtime benchmark was performed for this
increment. The [PRODUCT-TARGETS](PRODUCT-TARGETS.md) primary/advanced targets
remain unchanged and unmeasured here. Production TLS/provider interoperability,
IAM policy, failure recovery, long-running load, aggregate memory and regional
operations require separate acceptance.
