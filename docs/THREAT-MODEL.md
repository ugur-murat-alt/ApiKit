# APIKit threat model and defensive source review

## Planned data-flow review obligations (ADR 0035)

The [product direction](adr/0035-product-evolution-and-data-flows.md) adds no
implemented transform or crypto mechanism. Byte/binary, compression and optional
payload-protection implementations must extend this review before acceptance:

| Boundary | Required design and verification |
| --- | --- |
| Byte/record exhaustion | Separate wire/decoded/message/queued-byte and working-buffer limits; split/coalesced frames, slow peers, cancellation and post-load cleanup under the existing owners. Async timeouts do not preempt arbitrary CPU work. |
| Compression | Explicit native negotiation and algorithms, expansion/CPU limits, correct representation/cache/flush behavior and a threat decision for secret plus untrusted input/history. Never silently enable decompression in an existing managed client. |
| Transport and payload protection | TLS termination/trusted hops and optional payload recipient boundaries are separate. Use reviewed standards/libraries, tenant/purpose-bound key access, rotation and authenticated-record handling; no custom primitives or downgrade. |
| Long-lived authority | Verified issuer/subject/tenant and authoritative object checks remain independent of codec. Expiry, ongoing revocation, authority outage, reconnect and key changes need real flow tests; a handshake snapshot is not online revocation. |
| Validation and delivery | Do not claim hidden plaintext schema validation for opaque ciphertext or remote processing from queue/write completion. Preserve native signatures, idempotency and unknown outcomes; log no payload or key material. |

These are planned acceptance obligations, not new findings against an external
system and not evidence that the capabilities have shipped. Earlier reviewed
baselines and current implemented controls follow unchanged below.

Review baseline: `c001c292b458a05eda96ca9e6a4959d29339b39d`, main after PR #16.
Updated by the security/release-stability change, 2026-12-10.
Scope: owned repository source, configuration and CI; existing and added isolated
regressions. No production endpoint, external issuer, credential or third-party
system was probed. This is a bounded source review, not certification or a claim
that every vulnerability has been excluded. Exact CI evidence belongs in
[VERIFICATION](../VERIFICATION.md).

## Post-PR-34 production acceptance amendment (ADR 0031)

Baseline `ee4dee40d00299459775b8f365f397d57842059f`; this amendment preserves
the earlier source-review history. [Production readiness](PRODUCTION-READINESS.md)
maps all phase criteria to executed evidence and remaining acceptance.

The new defensive fixtures exercise native peer disconnect/response truncation,
same-address service restart, owned TLS termination and uncertain mutation
acknowledgement. A small PUT can commit before its receipt is found invalid;
`OutcomeUnknown` now preserves this fact, matching multipart completion.
Successful destination acknowledgement without persisted outbox settlement is
also not successful durable delivery. Cleanup cancellation retains ownership;
process death/orphan upload lifecycle and HA reconciliation remain deployment
responsibilities. No new write retry, authorization policy or implicit rollback
is introduced.

The TLS fixture uses a temporary CA and owned loopback proxy/application; it
does not accept a real deployment's ingress/issuer/IAM or native outbound TLS.
Source packaging checks provenance and never authorize publishing. Fresh
dependency audits, native compatibility tooling and exact candidate/platform
results remain required; source presence is not a test result or certification.
No third-party endpoint or production credentials are probed.

## Assets, actors and trust assumptions

### Post-PR-38 consumer composition (ADR 0033)

The additive endpoint contract transform uses the same canonical validator;
protected access, version/path validation and authorization remain mandatory.
The coordination resource spec binds the native Redis handle type before I/O
and retains explicit noeviction acknowledgement. It neither resolves credentials
nor changes namespace persistence or reconciliation policy.

HTTP error conversion accepts categorical operation/SQL errors only; arbitrary
driver strings and domain payloads are not copied into a response. Domain
mapping is caller-owned and only confirmed rollback releases a transaction body
error. Unknown commit, rollback and migration outcomes remain distinct from
ordinary business rejection and never trigger an automatic retry. Native gRPC,
job, event and storage error contracts remain separate.

An application can answer errors in its own form ([guide](ERRORS.md)). `OwnError`
sends one answer of a handler unchanged; what is in it is trusted application output,
like a success body. It does not open the route: answers of extractors and libraries
are still replaced. An `ErrorFormat` sees only the public side of an error, never the
cause, and if it panics the client gets the ordinary problem document without the
text of the panic. `detail` and `data` may repeat input, so a format in XML or HTML
has to escape them. It cannot turn an error into a success.

Independent productivity-task workspaces and telemetry logs are trusted local
experiment inputs, not a sandbox for hostile participants or provider-signed
attestations. Frozen acceptance hashes, input provenance and failed/incomplete
outcomes support reproducibility; missing telemetry remains unknown. See
[ADR 0033](adr/0033-consumer-cost-and-productivity-experiments.md).

Assets are protected application data and effects; verified identity/tenant
membership; provider credentials; cache/replay representations and uncertain
idempotency evidence; finite request/resource capacity; release integrity and
consumer compatibility. Application data classification, retention and business
authorization remain deployment responsibilities.

An untrusted HTTP caller can choose method, URL, headers, body and timing, reuse
their own valid credentials, and originate concurrent requests. A credential for
one principal or tenant does not grant another tenant's data. Remote dependency
responses and DNS results are untrusted inputs inside administrator-approved
origins. Repository contributions and dependency updates require review before
becoming trusted build inputs.

Application code, configured authenticators/authorizers, SecretProvider, custom
OIDC document sources, authoritative resource-policy lookups and deployment
configuration are trusted. `from_verified` and legacy `TrustedScope` are trusted
application assertions, not cryptographic verifiers. This model does not promise
isolation against malicious in-process application code, a compromised host,
OS administrator, runtime termination or unauthorized production configuration.

## Runtime boundaries

```mermaid
flowchart TD
    Client["Untrusted HTTP caller"] --> Edge["Deployment TLS and ingress"]
    Edge --> Request["APIKit request coordinator"]
    CLI["Authorized CLI and isolated fixtures"] --> Request
    Request --> Identity["Configured verifier and domain policy"]
    Identity --> Providers["Secret and identity providers"]
    Request --> Traffic["Scoped cache and idempotency"]
    Traffic --> Stores["Owned Moka or Redis namespace"]
    Request --> Domain["Application handler"]
    Domain --> Adapters["Managed native adapters"]
    Adapters --> Services["Approved data and HTTP services"]
```

The graph shows ownership, not an alternative request scheduler. The existing
coordinator applies admission/global quota, verified identity, authorization,
scoped quota, cache/idempotency, extraction and handler execution under one
absolute deadline. The response retains its capacity lease until EOF/error/drop.
TLS terminates outside the built-in plaintext listener. The deployment must
restrict access to that listener; HTTP headers are never proof of a trusted
proxy, principal, tenant or deadline.

## Reviewed controls and remaining assumptions

| Boundary / threat | Enforced control and source evidence | Remaining responsibility or limit |
|---|---|---|
| Forged identity or stale injected extensions | `request.rs` removes previous principals and verifier-managed scope. Verification, expiry, declared permission, typed policy, extra legacy hook and final expiry must all succeed. `app.rs` rejects protected routes without providers and incompatible metadata. | Custom verifier correctness and provider availability; no anonymous fallback after failure. |
| Cross-tenant/object access | `crates/apikit-core/src/identity.rs` checks exact tenant and issuer-qualified owner identity, all-of permissions/roles and required resource context. `app.rs` rejects resource-dependent route policies; application domain code must load authoritative `ResourceContext` and evaluate the object policy. | A multi-issuer application must map issuer-local tenants to an application-wide TenantId; the library cannot infer object ownership or load its authoritative resource automatically. |
| Token/key confusion | `auth/jwt.rs`, `auth/api_key.rs`, `auth/oidc.rs` bound inputs, pin algorithms/issuer/audience/token kind, validate public keys and use existing crypto libraries. OIDC pins HTTPS origins and bounds refresh concurrency/TTL/cooldown. | Key TTL is not instant revocation. Authentication is checked before response delivery, not by online lookup on each stream frame. |
| Cached data or replay crossing authorization | `request.rs`, `traffic.rs`, `http_cache.rs`, `idempotency.rs` authorize before reuse; canonical issuer/subject and separate tenant scope partition keys. Protected routes cannot use public cache. Schema-enabled reuse checks the complete representation before HEAD/304. | Tenant-shared representations must be valid for all authorized members. Correct domain invalidation and permitted Vary fields remain explicit application policy. |
| Duplicate effects after uncertain completion | Atomic claim/CAS, fenced reconciliation, persistent pending/unknown evidence and Once-only resilience are implemented by `idempotency.rs` and coordination backends. | TTL bounds completed replay, not exactly-once execution. Process/Redis state loss and business effects are not one durable transaction. Never erase uncertain evidence to permit an automatic retry. |
| Credential/identity disclosure | SecretValue lacks plaintext Debug/Serialize, uses zeroize, and provider errors are categorical. CLI uses bounded known-value/common-field redaction; audit identifiers are redacted by default. | Redaction does not cover unknown/transformed secrets, arbitrary app logs, OS environment, memory dumps or driver copies. Trusted ApiError details must already be safe. |
| Cleartext or unverified service transport | SQL resources force PostgreSQL VerifyFull/MySQL VerifyIdentity. Redis requires verified `rediss` by default and always rejects URL fragments; the explicit unencrypted test option additionally accepts `redis`. Managed public outbound/default OIDC require approved HTTPS origins; CLI production live targets require HTTPS. | Incoming TLS/proxy, real CA/hostname/expiry acceptance and custom raw-client/private-service policy require deployment validation. No new TLS/HTTP implementation is introduced. |
| Unsafe outbound destination/redirect | `integrations/http/managed.rs` checks approved exact origins, public DNS addresses or explicit pinned private services, and same-origin redirects. Proxy/native retry/decompression are disabled in managed transport. | Network egress policy and custom/raw adapters; allowed origins do not make all returned data trustworthy. |
| Resource exhaustion | Existing request/body/concurrency, connection, startup/shutdown, key cardinality, capture, token and schema bounds. Offline schemas reject external retrieval. Tasks use the existing supervisor. | Async timeout cannot preempt crypto/CPU/blocking code. Logical bounds are not hard process RAM, global socket or cross-process quotas; CORS preflight is outside managed request accounting. |
| CLI writes or production test impact | One runner, explicit named live authorization, read-only live methods, write opt-in plus isolated factory assertion, and production migration-apply rejection. | A factory pointing to production is not isolation; a misbehaving GET can still cause effects. Local filesystem/code execution permissions remain trusted. |
| Background-job exhaustion or repeated effects (ADR 0024) | Optional jobs have fixed supervised workers, bounded outstanding entries/serialized payloads/results/history, per-definition concurrency, deadlines and explicit repeatable retries. CLI execution requires factory isolation plus write opt-in; static discovery submits no work. | Volatile accepted work can be lost on process death. Retry/timeout/cancellation may leave committed effects; application idempotency and current tenant/object authorization remain required. No durable/transactional delivery or CPU isolation is implied. |
| Dependency/release drift | Committed locks, audit/deny policy, explicit MSRV, strict Clippy, Rust public API and existing OpenAPI/SDK/feature CI checks. | Advisory databases and static compatibility tools are incomplete. Reviewed exceptions, upstream notices, distribution obligations and behavioral review remain necessary. |
| Object-storage tenant escape, unbounded transfer or capability disclosure (ADR 0027) | Optional managed storage requires verified tenant/permissions, validated relative keys and scope-bound cursors; exact byte/chunk limits, finite buffer/operation admission, owned multipart cleanup and redacted categorical errors. S3 uses native OpenDAL signing/transport with HTTPS, no redirects/proxy/implicit retries; presigned GET has finite tenant/identity-bound issuance. PUT presigning fails closed because exact-length enforcement is not verified. | Domain object ACL/IAM and endpoint/egress policy remain app/operator-owned. URLs are reusable bearer credentials outside process quotas; no online revocation. Provider lifecycle must clean unknown-ID/crash leftovers; timeout is not rollback. Buffer accounting is not RSS, and production TLS/provider/load acceptance remains open. |

Paths in the table are under `crates/apikit/src` unless qualified. The core
architecture and ADRs 0008–0016 remain authoritative for existing owners and
bounded behavior; [ADR 0018](adr/0018-security-release-stability.md) records this
increment.

The job submission handle is a trusted in-process capability. It does not verify
an HTTP caller or turn serialized tenant/principal IDs into authority. Reload
current authoritative access/business state for delayed or recurring work where
required. Job traces, discovery and CLI reports omit payloads/results and raw
failure/panic text. The storage extension redacts document contents and durable
IDs from Debug and distinguishes unknown commit outcomes; its fencing contract
protects queue state only. No backend is installed or independently validated by
the jobs module. Event Bus and Transactional Outbox have separate contracts. See
[JOBS](JOBS.md) and [ADR 0024](adr/0024-supervised-background-jobs.md).

## Findings and disposition

1. **Known-value redaction gap in raw JSON CLI input.** The typed JSON input path
   registered sensitive field values for later diagnostic redaction; valid JSON
   supplied as raw bytes did not. The raw path now contributes the same bounded
   inventory without altering the sent bytes or preventing malformed negative
   tests. Regression checks cover echoed secret values and raw-byte preservation.
2. **Production live-target transport policy was not enforced by environment.**
   The environment was parsed but discarded, leaving the development HTTP
   loopback exception available to a production target. Production now requires
   HTTPS at configuration validation, before dispatch; development/test keep
   explicit literal-loopback HTTP. This is a configuration hardening change,
   not evidence of an authentication bypass or a remote exploit.
3. **Release gates were incomplete.** MSRV and dependency/license policy were
   unspecified; facade/workspace Clippy permitted warnings, including deprecated
   provider initialization. This change adds enforceable gates and removes the
   observed warnings. Tool success cannot substitute for source or deployment
   review; the package-specific license exception remains documented. Both
   advisory ignore lists are empty after the SQLx update.
4. **The first dependency gate found affected bundled SQLite.**
   [CI job 149213728941](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564022056/job/149213728941)
   reported `libsqlite3-sys 0.30.1` under
   [RUSTSEC-2026-0459 / CVE-2026-119375](https://rustsec.org/advisories/RUSTSEC-2026-0459.html).
   The advisory marks `libsqlite3-sys >=0.39.0` patched. The remediation uses
   published SQLx 0.9.1 and an optional direct `libsqlite3-sys 0.40` dependency
   floor, instead of suppressing the advisory or patching SQLite locally.
   SQLx native types are public consumer API, so this deliberately moves the
   unpublished development workspace to its then-internal 0.3.0 label; native SQLx consumers must align dependencies.
   The SQLite feature checks the compile-time version floor, and its existing
   isolated in-memory regression also checks the linked version with
   `SELECT sqlite_version()`. Exact candidate CI evidence and the earlier failed
   dependency check are recorded separately in VERIFICATION. The regenerated
   root and benchmark graphs also select `rsa 0.10.0`, and the former
   RUSTSEC-2023-0071 advisory exception has been removed.

The review found no confirmed broken auth/tenant/cache/idempotency isolation
control in the inspected paths. This statement covers those paths and the
baseline above; it is not a repository-wide absence-of-vulnerability guarantee.

## Regression and coverage map

| Invariant | Existing or added isolated verification |
|---|---|
| Identity/tenant/owner/expiry | `crates/apikit-core/tests/identity.rs`; facade `authentication_runtime.rs`, `auth_api_key.rs`, `auth_jwt.rs`, `auth_oidc.rs`, `auth_cors.rs` |
| Authorization before cached/replayed output | Facade `traffic_runtime.rs`, `integration_identity_traffic.rs`, `schema_traffic.rs`, `http_cache.rs` and `request_lifecycle.rs` |
| Persistent uncertain claims, fencing and capacity | Facade `idempotency.rs`, `rate_limits.rs`; owned Redis/Valkey namespace tests in `integrations/redis_coordination.rs`; no flush or production endpoint |
| Secret input and bounded diagnostics | `crates/apikit-core/tests/configuration_secrets.rs` and unit regressions in `crates/apikit-cli/src/inputs.rs` |
| TLS policy and handshake boundary | Production/development/test matrix in `crates/apikit-cli/src/live.rs`; facade `redis_tls.rs` covers provider ownership and rejection of an incomplete TLS handshake on owned loopback. SQL verification modes were source-reviewed; certificate-chain/hostname acceptance is not established by these tests. |
| Patched SQLite dependency and linked library | Cargo-audit scans the regenerated root and benchmark lockfiles; cargo-deny checks the all-feature product graph. `integrations/sql.rs` has a SQLite 3.54.0 compile-time floor and checks `SELECT sqlite_version()` in `managed_sqlite_pool_is_ready_and_closes`. No untrusted database/WAL fixture or vulnerability reproduction is used. |
| Public/release contracts | Existing stable CI and `.github/workflows/security.yml`: minimal facade plus all-feature/all-target workspace MSRV checks on Linux/Windows, strict Clippy, dependency audit/deny and Rust SemVer; `contracts.yml` retains OpenAPI/SDK acceptance. Facade `macro_ui.rs`/`macro_contracts.rs` and `examples/renamed-macros` cover macro consumers. |

Facade test filenames refer to `crates/apikit/tests`; unqualified source files
refer to `crates/apikit/src`. Current job results belong in VERIFICATION; a test's
presence is not a claim that it ran successfully.

## Residual production gates

Before a stable public release, validate the actual TLS terminator, certificate
chain/hostname/expiry and proxy reachability, production identity-provider/key
rotation, application object policies, namespace ACL/noeviction/persistence,
secret rotation/access and audit retention. Dedicated-load/CPU/memory/soak
acceptance remains the performance workstream. Benchmark workloads and acceptance
criteria are unchanged. Only the dependency reconciliation needed for the SQLx
upgrade permits inactive version differences, retaining exact active pins and
shared-release source/checksum integrity in recorded baseline evidence.

SQLite database and companion WAL files remain application-controlled inputs.
Deployments overriding native linkage must verify the actual deployed SQLite
version; a lockfile or compile-time header check alone does not establish the
version of an externally supplied system library.

Repository: https://github.com/ugur-murat-alt/ApiKit
Version: c001c292b458a05eda96ca9e6a4959d29339b39d plus the security/release-stability changes described above

## Optional realtime boundary (ADR 0022)

The initial WS/SSE slice retains verified handshake identity and typed tenant
policy, with separate connection lifetime/cancellation and finite queue/native
buffers. Supplied Origin is checked against an exact configured allowlist.
Credential expiry closes a silent session; online revocation is explicit.
Authoritative per-message resource checks use the existing AuthorizationPolicy.
HTTP cache/idempotency do not apply automatically. A private committed handoff
prevents rejected handshakes from starting domain callbacks. Supervisor factory
RAII cancellation covers body drop, panic and abort; resources stop after owned
workers. Fair WS I/O retains cancellation priority without starving heartbeats.

An operation socket may identify its caller by the first message instead of the
handshake. Anyone can then open such a connection, so the time until a verified
caller (5 s), the size of the first message (16 KiB), the attempts (one) and the
number of such connections per route are bounded. Whoever keeps all of these
places busy keeps others from signing in on that route, not those who are; a
limit of connections per address belongs in the proxy. The Origin allowlist applies as before. With
`or_headers` a credential in the handshake is verified instead; a wrong one is
refused and does not fall back to the first message. Cookies are not accepted
there, so a foreign page cannot use a signed-in browser. An `origin_rule` of the
application replaces the allowlist for what it accepts: comparing only the end or
beginning of an origin lets a foreign page in. What `ConnectionContext::origin`
keeps of it (512 bytes at most) is the client's word; the package decides nothing by
it after the handshake. The
credential never reaches errors, observers or logs of the framework; it is part
of the input the application's own operation receives.

An application may ask where callers come from (`Api::client_info`), for example to
limit guesses. Threats and what answers them:

- *An invented `X-Forwarded-For`*: it counts only from the socket of a proxy the
  application named, and only the part that proxy and trusted ones before it
  appended. Garbage or addresses further left are not read, so nobody can choose
  an address or become unknown.
- *A tunnel on the same machine*: with any forwarding header it is `Unknown`. One
  that adds none looks like a local program; this cannot be detected and is
  documented at the type. There is no function that says "local", and the package
  grants nothing for an address.
- *Unknown addresses as a way around a limit*: `Unknown` is a value of its own and
  so one key, not a missing one. IPv6 counts by /64.
- *A proxy that passes the header on unchanged*, or a trusted network that
  contains clients, lets them choose an address. That is configuration; `/0` is
  refused.
- *Personal data*: addresses are not logged by the package, and the `Debug` text of
  an operation context says only that there is one.

A server on loopback or a private address is within reach of web pages open next
to it. `Api::allowed_hosts` answers DNS rebinding:

- *A page whose domain now points here* still names that domain in `Host`, which
  scripts cannot set. The name is compared before CORS, credentials and handlers,
  also for unknown paths and WebSocket handshakes. The answer is the same for every
  path and method, so nothing is learned but that a server is there.
- *Two readings of one request*: a missing, repeated or malformed `Host`, and a
  target that names another host than the header, are refused, not interpreted.
- *A trusted-looking `X-Forwarded-Host`* is not read.
- *Not covered*: it is off by default; routes a program serves beside the
  application have to ask themselves; programs on the machine can send any name;
  whoever controls a listed name, or a name below a listed `*.` one, is let in. A
  page that uses the plain address is a foreign origin and stopped by CORS and the
  origin list, which is why `with_addresses` does not weaken this. Refused names
  are neither logged nor repeated in the answer.

A connection without a request takes a place among `max_connections` only for a time:
`LifecycleConfig::head_timeout` for an unfinished head, `idle_timeout` for silence, on
`serve*` and `RunningApi::make_service`. That bounds what each one costs, not how many
come again: there is no limit for each address, and whoever opens connections faster
than they end still keeps others out. A proxy in front has to stop that.

An answer nobody reads is bounded: `LifecycleConfig::stall_timeout` closes a
connection whose client takes nothing of what waits for it. Over HTTP/2 that includes
one that keeps its window closed and sends pings, on `serve*` and
`RunningApi::make_service`. A client that takes a little at a time keeps its place, on
purpose, and over HTTP/2 the other streams of its connection with it; `max_connections`
and `max_file_transfers` bound how many can.

Files (feature `files`):

- *Reaching other files*: the package opens the path the handler gives and follows
  links, as any program does. Building it from a request is the application's
  mistake to make; the guide and the example show names that cannot.
- *One range too many*: only a single range is answered, so a small request cannot
  ask for many overlapping parts. Numbers beyond any size are cut to the size.
- *Access by parts*: the handler and the access policy run for every request, also
  for 304, `HEAD` and each part. A credential that expires ends a running
  transfer; one that is *revoked* meanwhile does not.
- *A mixture of two versions* never ends as a complete answer, as far as size and
  time of writing tell. `If-Range` continues only the exact version.
- *Content that somebody uploaded*: the declared type is binding for browsers
  (`nosniff`), but which type is safe is the application's decision.
- *Exhaustion*: transfers have a bounded number and a bounded queue; a read that
  hangs in the kernel keeps its place, so that it cannot take ever more threads.
  Opening files and reading small ones share 128 threads for the same reason.
- *Names in logs*: failures are logged without a path. The `ETag` tells size and
  times of a file; set one yourself where these are secret.

A folder (`Api::folder`) turns a path of a request into a file:

- *Leaving the folder*: each segment is decoded once and by itself, then refused if
  it is empty, begins with a dot or has a separator, `:` or a control character. What
  is left has to be the real path of the file below the real folder, so links, short
  names of Windows and other spellings do not count.
- *Between that and opening it* somebody who can write to the folder could put a link
  there. Whoever can do that can change the page itself; let nobody.
- *Files that should not be there*, such as source maps or a backup with an ordinary
  name, are served. The folder is what is public.
- *A page in place of a missing script* would hide mistakes and be cached under its
  name; `page_for_unknown` answers only for pages.

A client that is answered before it sent everything may go on for a while, so that it
gets the answer; what comes is thrown away. That is bounded, 5 seconds without a byte and
30 in all, and the connection counts in `max_connections`. It gives nobody a place they
could not have longer by asking for nothing (`idle_timeout`), but under load refusals
hold places and bandwidth too; a limit for each address belongs in the proxy.

Uploads (feature `uploads`):

- *Somebody else's upload*: only its owner, issuer, subject and tenant alike, finds it;
  for others it does not exist. With `Access::Public` the address is all there is to
  it, 122 random bits; use that only where nobody has an identity.
- *A full disk*: sizes are declared and reserved before the first byte, for all uploads
  together, for each owner and by the application's own quota. More than was declared
  is refused. The free space of the disk is not asked, nor are the records counted, a
  few KiB for each upload and less once it ended.
- *Endless uploads*: a silent client is cut off after `stall_timeout`, an idle upload
  is removed after `idle_timeout`, and requests that bring bytes have a limit of their
  own. A client that sends a little now and then keeps one of these.
- *Two writers*: the later request stops the earlier one and waits for it. Whoever may
  use an upload can also disturb it; nobody else can.
- *Names and types* come from the client and are only handed on. They are no path.
- *Bytes that were lost*: nothing is confirmed before the disk has it. What was
  confirmed is never taken back; if it cannot be kept the upload ends.
- *Access that was taken away* does not stop an upload by itself: the credential is
  asked for each request, and `Uploads::cancel_where` ends the rest.
- *Lists* (`Uploads::list_where`) have the uploads of everybody, with names clients
  gave. Whoever shows them picks those of the caller (`UploadOwner::of`).
- *At rest* unfinished files and their records, with the names clients gave, are plain
  files with the permissions of the process.

Read addresses (`Api::read_links`) are a credential in a URL:

- *Leaks* by `Referer`, caches and the logs of this package are closed; the browser's
  history, a proxy's log and a person who passes it on are not. That is why it is for
  one thing, short, and why the application decides again on each use.
- *Guessing*: 122 random bits; an unknown, expired and revoked one answer alike.
- *Access of yesterday*: the address keeps who its owner is, not their roles. A
  sign-out or a deleted key ends it only if the application asks for that when it
  decides, or calls `revoke_where`.
- *Use as a signature*: it is none. Nothing about the thing or the owner is in it, so
  there is no key to lose, and no other process can check it.

An authenticator may give a reason and a time (`AuthenticationRefusal`). Its texts
are fixed at compile time, so no part of a credential or account gets into them.
That an account exists can still be told by *which* reason is given; the built-in
categories stay generic, and a special reason belongs after verification. A limit
per address can lock out others behind the same address, and one per account lets
anybody lock that account: which to use is the application's decision.

An application can end the open connections of a caller whose access it took
away (`AppState::connections`). Verification and revocation race: a verifier may
have read the old permission before the change and finish after it. Revocations
are therefore kept while any verification that began before them is running, at
most 1024 of them; a verification that missed one because of this limit is
refused with 503, never let in. Each send and each call asks again whether the
connection was ended. Left to the application: changing the permission first,
emptying the verifier's cache, a self-contained token that stays valid until it
expires, and telling its other processes.

A call that takes away its own caller's access (`Call::end_connection`) leaves the
connection open until its reply is sent. In that time no new call starts, also
none that was sent before and waits. A client can not keep a WebSocket by reading
nothing, confirming nothing or sending all the time: one deadline, which nothing
it does can move, holds for the last reply and the close. What it still sends is
read and thrown away without memory. Server-sent events are different: while a
client does not read its HTTP response, neither this end nor `end_where` nor
`max_lifetime` can free its place, although nothing new is sent to it.
`LifecycleConfig::stall_timeout` does, once the client has taken nothing for so
long; one that takes a little now and then keeps it.
Calls that already run beside it go on until it has finished. Where that matters
they belong into one lane (`Operation::in_order`). The change comes before the
request to end, or a failure in between tells a caller of an end that did not
happen.

A relay (`OperationSocket::relay`) gets a call after the same checks as an
operation. An answer or message bound to a call is sent only on the connection of
that call and only until the call is over; one returned elsewhere ends that
connection unsent. A plain `Outgoing::message` has no such mark: whom it is meant
for is the application's responsibility, and so is the bound of its queue. A client
that lets calls run into their deadline can not start others beyond
`queue_capacity` while the application still holds them. With `max_in_flight` a
client that confirms pings early only harms itself.

A relay that is not ready (`Relay::poll_ready`) leaves further calls unread. One
client can make a connection hold two messages of the largest size and the one that is
arriving, all charged to its tenant. While nothing is read a lost client is not
noticed; the deadlines of the waiting calls bound that time. A client that confirms
nothing (`max_in_flight`) is excused for `send_timeout` in all, however often its
calls stop the reading. A message that waits for memory gives up its place in the
queue meanwhile, so it holds up no other connection.

`min_bytes_per_second` is what keeps a client from holding memory for a message it
hardly sends or takes. Lowered, a slow attacker holds it that much longer: 16 MiB at
1 KiB per second are more than four hours. Lower it together with `max_message_bytes`.

What a client says when it closes (`EndedBy::Client`) is its own text, of at most 123
bytes. `SignIn::silent_when` hides an error from the client only; observers and the
close code still have it.

WebSocket messages are not compressed and an offer to do so is declined, unless an
operation socket is given `compression`
([ADR 0039](adr/0039-websocket-compression.md)). Threats and what answers them:

- *The length of an encrypted message reveals what a secret and an attacker's text
  have in common* (CRIME, BREACH): messages know nothing of each other in either
  direction, so only a message that holds both is in danger. The server compresses
  only what the application named; which operations, feeds and texts join the two is
  for the application to know. Errors are never compressed, and an operation that
  signs in cannot be named. That holds for what the server sends: a browser
  compresses its own messages as it likes, also the one with the credential, and no
  answer in the handshake forbids it.
- *A small message that becomes a huge one*: what comes out is counted while it is
  read and refused beyond `max_message_bytes`, 16 KiB before the client has signed
  in. Memory is charged for the length found, before it is used. Input made to be
  slow (empty blocks) costs less than 0.5 ms for each 16 KiB and becomes nothing.
  Longer work is done in steps between which other connections run.
- *Broken or truncated streams, marks on the wrong frame, a message inside another*:
  the connection ends with a protocol error. The mark is taken off a frame before
  the protocol library sees it; everything else about frames is still checked there.
- *A receiver who makes others pay*: a shared text is compressed in pieces, each by
  whoever sends it first. Somebody who stops reading holds up none of the others.

A proxy that compresses server-sent events or HTTP replies brings the first threat
as well and is the operator's choice.

Feeds and logs share the memory of `LiveLimits`
([ADR 0042](adr/0042-numbered-log.md)). With the default rule nobody can push out
events of another tenant, but those who came first can hold all that is not reserved.
`Share::OldestFirst` lets anyone who can cause events push out the kept events of all
others beyond their reservation; it is not for tenants that do not trust each other. A
`Log` checks no access: whoever may read it is decided before `Log::read`, also for a
client that returns with a position. A position is a client's claim and grants nothing.

Regression sources cover these feature boundaries on owned loopback; exact
executed CI evidence remains separate in VERIFICATION. No external endpoint or
production credentials were probed. Native TLS/proxy/browser-session acceptance,
application object policy and sustained-load/resource limits remain deployment
gates. [Usage and limitations](REALTIME.md).

## Optional event and webhook boundary (ADR 0025)

This extension is based on post-PR-25 main
`b6eeae77c85f192439965b034d48ddf2de820f8a`. It does not change the historical
review baseline or imply that a production receiver or broker was tested.

| Boundary | Enforced design | Remaining responsibility or limit |
|---|---|---|
| Forged event attribution | Typed envelope validation separates event/envelope versions; serialized actor/tenant fields never reconstruct PrincipalContext. Local policy checks trusted principal/tenant and current expiry. | Application-owned ingress verifies external producers and performs authoritative object checks; a signed payload does not establish all business permissions. |
| Event overload and cancellation | Finite subscription/consumer/queue-byte budgets, checked 256 MiB aggregate configured-wire ceiling, atomic local fan-out admission and deadline-bound accepted work use the existing application task owner. Close/drain and forced cutoff are distinct. | Application serializers and blocking/non-yielding code are trusted; logical quotas are not hard RSS. Process termination can lose accepted events. |
| Forged or stale webhook | Official Standard Webhooks verification covers raw body, delivery ID and timestamp before decoding or claiming deduplication. Body/header/key counts and freshness are bounded; duplicate signing headers fail closed. | TLS termination, accurate clocks, secret generation/distribution and rotation are deployment responsibilities. Signature validity is not durable processing or user authentication. |
| Cross-scope replay | Receiver claims partition configured endpoint/key scope, trusted tenant and delivery ID; event/header IDs and trusted tenant must agree. Rotation retains the same logical scope. | Configure separate secrets/scopes for independent receivers. Shared keys can authorize multiple senders; APIKit cannot infer their intended business authority. |
| Repeated/uncertain effects | Explicit repeatable delivery uses existing bounded ResilienceManager attempts. Receiver pending claims are not expired/evicted; completed claims have finite retention and only explicit post-domain completion succeeds. | Uncompleted claim drop allows redelivery. A prior operation may already have committed; handlers need business idempotency. Claims are process-local and not atomic with a business transaction. |
| Unsafe outbound service or information disclosure | ManagedHttpClient retains named approved origins, checked DNS/pins, POST redirect restrictions, finite budgets and categorical errors. Secrets/signatures/payloads/identity values stay out of inventory and metric labels. | Approved receiver compromise, application logs, raw-client escape hatches and network egress controls remain outside this module. |

The local bus and webhook receiver supply no durable exactly-once or distributed
at-least-once guarantee. Durable external adapters and Transactional Outbox need
their own persistence/acknowledgement/recovery review. Existing isolated CI
regressions and owned loopback examples test the implemented boundary; their
actual results remain in VERIFICATION and the PR. [Delivery contract](EVENTS-WEBHOOKS.md).

## Optional gRPC boundary (ADR 0023)

The new transport accepts untrusted native HTTP/2 metadata, protobuf messages,
RPC timing and flow-control behavior. It reuses existing request admission,
verified identity, typed authorization, resource/task owners and finite
operation deadlines. Metadata cannot establish PrincipalContext or tenant
membership. A client-supplied grpc-timeout can only reduce the configured
budget. Native message limits and bounded supervised output queues supplement
the existing capacity and shutdown controls.

Native gRPC statuses/trailers remain separate from HTTP JSON normalization and
cache/replay. Domain Status details are trusted application output and require
redaction. Static protobuf descriptors expose contract metadata only; offline
export does not enable server reflection, external discovery or schema fetching.
The existing CLI runs generated/typed clients only against owned loopback with
explicit isolation/write gates, including expected access/domain failures.

The shared REST/gRPC quote domain checks tenant membership against its managed
authoritative catalog. Regression sources also exercise stream cancellation,
deadlines and cleanup; exact executed coverage is recorded separately from
their presence. No external target or production credentials are probed.
Production TLS/mTLS/proxy, online entitlement changes, noncooperative work and
load/soak acceptance remain application/deployment gates. This amendment is an
ownership/contract review, not a production security certification.

## Static plugin boundary (ADR 0028)

The plugin interface composes reviewed, statically linked Rust code with the
same trust level as application resources, handlers and authenticators. It
does not add a binary loader, remote installation, code execution from request
data or a sandbox. The manifest's capabilities and version requirements are
bounded compatibility/configuration assertions; they do not establish code
provenance, identity, tenant membership or business authorization.

| Boundary | Enforced design | Remaining responsibility or limit |
|---|---|---|
| Incompatible or ambiguous composition | Public plugin identity, versions/interface, required compiled features and prior dependencies are validated before the plugin callback; duplicates and conflicting singleton contributions fail, and the first failure prevents resource startup. | A compatible manifest is not behavioral or security proof; review and test the downstream crate and its dependencies. |
| Ownership and cleanup | Typed registrar contributions enter the existing ResourceGraph and application task infrastructure; dependent resources retain explicit typed edges, bounded startup/rollback/shutdown and shared cancellation. | Registration callbacks must be bounded and free of I/O. Trusted Rust code can call arbitrary APIs outside the registrar; detached/blocking work and process termination remain outside the lifecycle contract. |
| Authentication or tenant policy bypass | Plugin routes and adapters use existing registration/validation and request/delivery policies; capability declarations grant no PrincipalContext or access policy exception. | Custom verifier/domain correctness and authoritative object/tenant checks remain application responsibilities. |
| Metadata or error disclosure | Inventory contains bounded public manifest metadata; plugin failures use categorical diagnostics rather than arbitrary callback/configuration errors. | Do not put secrets in public IDs/version requirements, contract schemas, application logs or downstream errors. Static metadata is not intended as a secret store. |
| Supply-chain or feature expansion | `plugins` is default-disabled, its semantic-version dependency is optional, and native integrations retain explicit Cargo features and existing audit/license/MSRV/API gates. | Cargo build scripts and dependency feature unification are ordinary trusted build behavior; the interface does not authenticate plugin authors or certify the complete downstream graph. |

The owned downstream examples and negative compatibility/lifecycle tests
exercise this boundary without loading untrusted code or probing external
targets. Their execution status is recorded separately in VERIFICATION.
Plugin registration/discovery is not health, live connectivity, production
security acceptance or a measured runtime-cost guarantee. See [PLUGINS](PLUGINS.md).
