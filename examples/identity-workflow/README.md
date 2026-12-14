# Identity workflow reference

This workspace implements the fourteen-operation E1 identity application with
APIKit and an independent native Axum application. Both use a real Keycloak
provider, PostgreSQL-backed browser sessions, local authoritative memberships,
and a transactional profile-change outbox. The same acceptance driver exercises
both applications.

The [E1 acceptance contract](../../docs/E1-IDENTITY-ACCEPTANCE.md) defines the
acceptance gates. This README describes how the application works and how to run
it; it does not turn a successful build, protocol run, or source count into full
E1 acceptance.

## Components and ownership

| Component | Responsibility | Lifetime and comparison treatment |
| --- | --- | --- |
| `identity-domain` | Local user, membership, preferences and directory SQL; profile mutation and event data | Framework-independent business code; queries borrow the caller's PostgreSQL connection and do not commit its transaction |
| `identity-session` | Provider verification, browser challenges, encrypted credentials, authoritative sessions, CSRF and refresh fencing | Shared application infrastructure, counted on **both** sides; borrows the application's single pool and starts no background tasks |
| `support/settings.rs` | Offline configuration, bounded configuration-file reads and PostgreSQL connection settings | Shared application infrastructure, counted on both sides |
| `identity-apikit` | Canonical route contracts, typed resources, resource-backed authenticator, existing operation context, SQL/outbox integration and supervised jobs | APIKit application infrastructure; APIKit owns request, resource and background-work lifetimes |
| `identity-axum` | Direct Axum/Tower middleware, SQLx transactions, Hyper connections, outbox leases and bounded task ownership | Native application infrastructure; does not depend on APIKit |
| `identity-fixture`, `scripts/`, `fixtures/`, `sdk/` | Explicit disposable setup, the shared acceptance driver, provider fixture and generated-client consumers | Verification infrastructure, reported separately |

APIKit binds the session verifier through its typed resource registry. Verified
authentication carries the session identity into the handler, and the handler
checks current authority again inside its data transaction. The native
application performs the corresponding checks in its middleware and transaction.
Neither arm introduces another identity server, DI container, ORM, pool, or
shared lifecycle abstraction.

The applications share the domain and provider/session adapter, not their HTTP
or worker implementation. The native outbox uses the same durable versioned
PostgreSQL schema and receipt semantics through direct SQLx calls. Its schema is
installed by the common explicit fixture utility; its running server has no
APIKit dependency.

## Build and inspect offline

Use Rust/Cargo 1.95 or newer. This example is a separate Cargo workspace with its
own lockfile. From this directory:

```sh
cargo build --workspace --locked
cargo fmt --all --check
cargo check --workspace --all-targets --locked
cargo test --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

The following commands need no provider, database, or credentials:

```sh
target/debug/identity-apikit discover --json
target/debug/identity-apikit check --json
target/debug/identity-apikit openapi --pretty
target/debug/identity-apikit contract sdk --help
```

If `CARGO_TARGET_DIR` is set, use that artifact directory instead of `target`.
`discover`, `check`, OpenAPI and SDK generation consume the same canonical
registry. Redirect status/headers, the cookie security scheme, the required CSRF
header, and the verified-principal route requirements are declared there.
`doctor` is different: it starts and probes the configured resources, then shuts
them down. It does not migrate schemas or start the serving outbox worker.

## Configuration and explicit setup

Set `E1_CONFIG_FILE` to an absolute path to a protected JSON file. The shared
loader rejects unknown fields and files larger than 64 KiB. Missing credentials
are allowed for offline inspection, but resource startup requires all three
credentials: PostgreSQL access, the confidential provider-client secret, and the
session encryption key. There are no default credentials.

This is the configuration shape for an independently provisioned environment;
replace the placeholders before starting an application:

```json
{
  "database_url": "postgres://identity_app:<password>@db.example.test/identity?sslmode=verify-full",
  "schema": "identity",
  "issuer": "https://login.example.test/realms/identity",
  "client_id": "identity-reference",
  "client_secret": "<confidential-client secret>",
  "redirect_uri": "https://app.example.test/auth/callback",
  "app_origin": "https://app.example.test",
  "root_ca_pem": null,
  "session_key_base64": "<base64 session encryption key from a secure secret source>",
  "isolated": false
}
```

Keep the file readable only by the application operator, for example mode
`0600`. The APIKit adapter resolves these credentials through its existing
`SecretProvider`; the native adapter reads the same protected settings. The
session encryption key is a URL-safe, padded base64 encoding of 32 cryptographically random
bytes. Keep it stable across restarts that must preserve sessions. A new key
cannot decrypt existing challenges or credentials; this reference does not
implement a key-rotation ring.

`issuer` and `app_origin` must use HTTPS. The callback must be exactly the
configured application's `/auth/callback`; browser input cannot choose another
callback or provider. Register that exact redirect URI and application origin
with the confidential Keycloak client, require S256 PKCE, and configure RS256
signing. `root_ca_pem`, when present, contains an explicit provider trust-root
PEM rather than a file path. Normal WebPKI trust and hostname validation remain
enabled. PostgreSQL separately uses verified TLS for `isolated: false`; a
private PostgreSQL CA belongs in its connection configuration, such as
`sslrootcert`, rather than the provider's trust-root field.

### Migrations and local identities

Serving and resource probes never create schema, users or memberships. Explicit
setup must install all of the following before either arm starts:

1. The domain and authoritative-session schema, native browser-session store
   and admission trigger through `identity_session::Services::migrate`.
2. The existing versioned PostgreSQL outbox schema, with the
   `identity-profile` namespace and capacity 4096.
3. The `identity_profile_receipts` table used by the idempotent local consumer.
4. Locally provisioned users and memberships matching the actual provider's
   exact issuer and subject identifiers.

The concrete shared setup is in
[`identity-fixture`](apikit-app/src/bin/identity-fixture.rs). Its invocation is
explicit:

```sh
E1_CONFIG_FILE=/absolute/private/disposable-config.json \
  target/debug/identity-fixture --allow-write
```

That utility requires `isolated: true`, an `e1_` schema and a loopback PostgreSQL
host. It is a disposable fixture command, not a production migration CLI. For
an independently managed deployment, use the same reviewed setup operations
from an operator-owned migration entry point. Applying only the two checked-in
SQL files would omit the established session-store migration, admission trigger,
outbox and receipt setup. The runtime database role should be provisioned for
its application operations separately from the migration role.

[`identity_users` and `identity_memberships`](domain/migrations/0001_identity.sql)
are local authority. A verified `(issuer, subject)` must map to a provisioned
user with an active default membership. Provider role claims, a tenant header,
or a requested object ID cannot select or create a tenant. This application
does not implement public registration or tenant switching. The shared
acceptance runner seeds its disposable local identities from the actual
Keycloak-created subjects.

### Start an application

After explicit setup, probe the real APIKit resources and start the chosen arm:

```sh
E1_CONFIG_FILE=/absolute/private/config.json \
  target/debug/identity-apikit doctor --json

E1_CONFIG_FILE=/absolute/private/config.json \
  target/debug/identity-apikit serve --addr 127.0.0.1:8080
```

The equivalent native command is:

```sh
E1_CONFIG_FILE=/absolute/private/config.json \
  target/debug/identity-axum serve --addr 127.0.0.1:8081
```

These listeners are intended to sit behind the configured trusted HTTPS
termination. Browser traffic must use `app_origin`; plain HTTP cannot satisfy
the secure cookie contract. The reference reuses the repository's existing
transport fixture for acceptance and does not implement another E2 transport.

## Fourteen identity operations

All private operations require the opaque session cookie and a currently active
local membership. Every unsafe operation additionally requires the exact
configured `Origin` and a session-bound `X-CSRF-Token`. Read the token from the
`GET /me` response header; it is not a field in the profile JSON.

| Method and path | Success | Observable behavior |
| --- | --- | --- |
| `GET /auth/login` | `303` | Create a short-lived browser-bound challenge and redirect to the fixed provider with state, nonce and S256 PKCE |
| `GET /auth/callback` | `303` | Consume the challenge once, verify the real code exchange, create a fresh browser-session ID and redirect to `/me` |
| `POST /auth/refresh` | `204` | Rotate the provider credential under a committed per-session fence |
| `POST /auth/logout` | `204` | Revoke the local session and clear its cookie; `X-Provider-SSO: unchanged` reports the separate provider outcome |
| `GET /me` | `200` | Return the local profile and the CSRF response header |
| `PATCH /me` | `200` | Change the allowed `display_name` field and stage its event in the same transaction |
| `GET /me/preferences` | `200` | Return stored preferences or the explicit defaults |
| `PUT /me/preferences` | `200` | Replace validated `theme`, `locale` and `email_notifications` preferences |
| `GET /me/sessions` | `200` | List up to fifty current-user sessions using public IDs, timestamps and a current-session flag |
| `DELETE /me/sessions/{session_id}` | `204` | Revoke an owned session; clear the cookie when it is the current session |
| `DELETE /me/sessions` | `204` | Revoke all of this user's sessions in the current tenant and clear the current cookie |
| `GET /users` | `200` | Read the current tenant's directory with `directory:read`; default limit 20, maximum 50, offset at most 10,000 |
| `GET /users/{user_id}` | `200` | Read a directory entry in the current tenant with `directory:read` |
| `GET /me/permissions` | `200` | Return the currently authoritative local permission set |

Profile changes reject unknown fields, empty/control-containing names and names
over 64 characters. Preference themes are `system`, `light` or `dark`; locales
are `en` or `tr`; defaults are `system`, `en` and no email notifications. Foreign
or missing object/session identifiers produce the same not-found outcome.
Profile, directory and session-management JSON never expose provider credentials
or the cookie's opaque native-store ID. Authentication failures are `401`,
permission/CSRF failures `403`, a live competing refresh `409`, and unconfirmed
provider/storage outcomes `503`.

`/health/live` and `/health/ready` are operational endpoints outside these
fourteen operations. Login and callback are declared protocol transitions:
automatic `HEAD` and generic safe-read probes must not initiate those flows.

## Session and provider guarantees

The confidential authorization-code flow supports **S256 PKCE and RS256 ID
tokens**. Mature libraries own wire encoding and cryptographic verification:
`huskarl` 0.11.11 and `huskarl-crypto-native` 0.11.4. The adapter verifies the
configured issuer, signature and supported algorithm, audience/authorized
party, nonce and token time bounds before accepting identity. Discovery and
token endpoints must use the configured issuer's HTTPS origin; redirects and
automatic retries are disabled, with one real HTTP send per code/refresh
exchange. Streaming bodies, request size, concurrent
provider requests and elapsed time are bounded. See the
[provider/session design](session/README.md) for the exact validation profile,
dependency rationale and numerical limits.

`tower-sessions` and `tower-sessions-sqlx-store` own the PostgreSQL browser-record
format. `__Host-apikit-session` is Secure, HttpOnly, host-only, `Path=/` and
`SameSite=Lax`. Its random opaque credential differs from the public session UUID.
The callback replaces the pre-authentication browser ID. Challenges expire
after five minutes and are consumed before authorization-code exchange. Nonce,
PKCE pending state and server-side refresh credentials use `cookie::PrivateJar`
authenticated encryption with separate purpose names and the versioned
`cookie-private-v1:` storage prefix. These encrypted records stay in PostgreSQL.
Old Fernet or unrecognized records require login again; no fallback decoder
reuses a rotating credential or clears an uncertain outcome. Provider access
tokens are not application authentication credentials
and are not returned to the browser.

Authentication reads current session revocation, fixed expiry and local
membership. Application sessions default to one hour; refresh does not extend
that local expiry. The application's local logout does not log out the
provider's SSO session. Conversely, provider-side revocation is confirmed when a
refresh receives `invalid_grant`; every ordinary local request does not contact
the provider to discover external SSO changes.

Refresh commits its attempt and generation before making the provider request.
Only that attempt can store the successor credential. Logout, expiry, membership
removal and revocation prevent a late response from reviving access. A lost
response, cancellation, malformed reply or uncertain provider error leaves an
unconfirmed outcome and requires login; the old credential is never retried. A
crash after the provider rotates a token therefore leaves a rejected in-flight session,
rather than assuming the remote side did nothing. An acknowledged successor
database row can establish success if a final database commit acknowledgment
was lost. HTTP and PostgreSQL are not one atomic transaction.

There are two deliberate availability limits. Signing keys are an immutable
startup JWKS snapshot; a new signing-key ID fails closed until restart. A
request-scoped refresh witness is shared within one started service, not across
processes. Another process rejects an in-flight session until its owner commits;
after owner death it never reclaims the old refresh credential for retry.
PostgreSQL still owns the durable generation fence.

## Transactions, outbox and bounded ownership

The profile change transaction rechecks the current session and active
membership, holds the required authority locks, updates the profile and stages
its event before one commit. Rejected authorization or a failed stage rolls the
transaction back. The provider exchange happens outside SQL transactions.
The same domain mutation primitive receives a borrowed `PgConnection` in both
applications, so neither adapter hides a second commit.

The local receipt consumer is **at least once**. A unique event ID and
`INSERT ... ON CONFLICT DO NOTHING` make its receipt effect idempotent; a crash
between that effect and delivery acknowledgment can still cause redelivery.
Namespace/scope, lease and generation checks fence acknowledgments. The shared
profile is a ten-second lease, up to four concurrent deliveries, a three-second
delivery budget, a two-second storage budget and at most three attempts. Unknown
outcomes remain explicit and can exhaust to `unknown`; they are not reported as
confirmed delivery. This receipt example does not claim exactly-once external
email, payment or other side effects. Retained outbox records count toward its
4096-record capacity; identity cleanup does not delete them.

Both applications use a 16 KiB request-body limit, 64 admitted operations, 128
connections and an original ten-second request deadline. PostgreSQL has one
pool with at most eight connections and bounded acquisition/statement/lock
timeouts. Startup, provider calls, worker delivery, cleanup and shutdown have
bounded owners. The APIKit arm uses the existing operation context and
supervisor; the native arm owns its connection and background tasks directly.
Cancellation does not spawn detached token exchange or delivery work, and an
unconfirmed mutation is not converted into success.

The supervised retention job removes bounded batches of expired challenges and
browser records. Expired authoritative session outcomes are retained for seven
days before deletion. Database admission also bounds challenges, native browser
records and authoritative sessions, including short-lived orphans. See
[session limits](session/README.md#bounds-and-lifecycle) for those capacities and
the explicit treatment of abandoned encrypted credentials.

## Run the common acceptance driver

The fixture pins Keycloak 26.8.2 and its official distribution checksum in
[`fixtures/keycloak.json`](fixtures/keycloak.json). The driver starts a fresh
native Keycloak and PostgreSQL under one owner, creates an ephemeral CA and
realm, imports actual users, writes private configuration, explicitly migrates
and seeds each application schema, and shuts everything down. It uses real
provider HTTPS and hostname/CA verification. It does not establish container
execution evidence.

Prerequisites are Python 3.12 or newer on POSIX with assertions enabled,
OpenSSL, PostgreSQL executables including `initdb`, `postgres` and `psql`, a
compatible Java runtime and the checksum-matching Keycloak archive. Full browser
mode additionally needs Python Playwright and a working sandboxed Chromium.
The runner does not install these tools. Use `--preflight` to check capabilities
without claiming application acceptance.

From this directory, supply paths to the actual installed services and compiled
binaries. For example, after setting `E1_TARGET`, `E1_POSTGRES_BIN`,
`E1_KEYCLOAK_ARCHIVE` and a fresh `E1_REPORT` path:

```sh
python3 scripts/run_acceptance.py \
  --allow-write \
  --client browser \
  --apikit-bin "$E1_TARGET/debug/identity-apikit" \
  --axum-bin "$E1_TARGET/debug/identity-axum" \
  --fixture-bin "$E1_TARGET/debug/identity-fixture" \
  --postgres-bin "$E1_POSTGRES_BIN" \
  --keycloak-archive "$E1_KEYCLOAK_ARCHIVE" \
  --report "$E1_REPORT"
```

Use `--postgres-share` when the PostgreSQL installation needs an explicit share
directory, and `--chromium-executable` when Chromium is not in Playwright's
managed location. The browser fixture trusts only its ephemeral certificate's
explicit SPKI pin; its native clients validate the fixture CA and hostnames.
`--allow-write` authorizes only this owned disposable fixture setup. The normal
application never starts a provider or creates test users.

The common cases cover real login/callback rejection and replay, cookie/CSRF
behavior, local membership and tenant/object checks, preferences and session
management, expiry, concurrent refresh, real provider-session revocation,
provider failures, logout racing a real provider response, application death
after provider rotation, profile/outbox rollback and process recovery, and
bounded challenge retention. The response gate used for outcome tests holds an
actual provider response under a short bound; it does not fabricate a successful
token exchange or expose token bodies.

For generated-client verification, provide Node/npm and the repository's pinned
OpenAPI Generator 7.20.0, then generate and compile the separate consumers:

```sh
target/debug/identity-apikit contract sdk --language rust \
  --output ../../target/identity-reference/sdk/rust --json
target/debug/identity-apikit contract sdk --language typescript \
  --output ../../target/identity-reference/sdk/typescript --json
cargo build --manifest-path sdk/rust/Cargo.toml --locked
npm ci --prefix sdk/typescript
sdk/typescript/node_modules/.bin/tsc -p sdk/typescript/tsconfig.json
```

The generation directories must be new; the CLI does not overwrite an earlier
candidate. `--tool` selects an explicit generator executable when it is not
available as `openapi-generator-cli`. The authored consumers intentionally
reference these canonical output locations, independently of `CARGO_TARGET_DIR`.
Generated files are build artifacts; the consumers remain reviewable in `sdk/`.

Add both `--sdk-rust-bin` and `--sdk-ts-script` to the acceptance invocation. The
Rust consumer is `identity-sdk-acceptance` in its actual Cargo artifact directory
(`sdk/rust/target/debug` without a target-directory override). The compiled
TypeScript entry point is
`../../target/identity-reference/sdk/compiled-typescript/examples/identity-workflow/sdk/typescript/acceptance.js`.
The driver checks both consumers against both applications and records their
artifact hashes. Supplying only one consumer is an error; omitting both leaves
that evidence lane unverified.

Each run requires a new report path and snapshots its test inputs and binaries.
Failed attempts remain evidence. By default the generated credentials and
service files are removed after bounded cleanup. `--keep-private-workdir`
retains a private diagnostic directory; keep it outside the checkout and never
publish its configuration, provider data or logs as a report.

Explicit `--client protocol` runs real TLS and provider HTTP exchanges without a
browser. Even if every protocol case passes, it exits with incomplete status
`2`; it cannot prove browser cookie, redirect or JavaScript enforcement. Browser
execution, generated clients, matched runtime measurements and independent
developer/agent trials are distinct evidence. The driver records unavailable
telemetry as `null`, and acceptance-process RSS/CPU snapshots are not a matched
runtime benchmark. Consult the current exact-candidate report and the main E1
acceptance document for what was actually executed.

## Fair source accounting

[`comparison.json`](comparison.json) freezes the comparison scope and the
20% primary / 40% advanced infrastructure-reduction targets. Run the existing
repository counter through the example adapter:

```sh
python3 scripts/measure_code.py --output /absolute/path/to/new-source-report.json
```

The report includes per-file hashes, category totals and authored configuration.
Shared provider/session/configuration infrastructure counts on **both** sides;
it is not reclassified as business logic to improve APIKit's result. Domain SQL
and business models, verification fixtures, test modules, generated SDKs and
dependency/framework source are reported or excluded symmetrically according to
the manifest. A failed source target stays a failed target. A smaller source
count alone establishes neither correctness nor developer productivity; those
claims need their separately recorded acceptance and experiment evidence.

## Consumer-efficiency build modes

The current APIKit reference consumes the optional reusable
`auth-oidc-client` provider adapter. The native reference keeps its independent
Huskarl integration; both still use the same authoritative local-session/domain
service, durable refresh fences and transactional outbox behavior. All authored
APIKit bridge code and the neutral provider interface count in the v2 source
comparison. Historical v1 source and runtime records remain unchanged.

```sh
# Development commands: discover/check/contract/doctor and serving.
cargo build --locked --manifest-path examples/identity-workflow/Cargo.toml -p identity-apikit
# Same serving application, without embedding the development CLI.
cargo build --locked --manifest-path examples/identity-workflow/Cargo.toml -p identity-apikit --no-default-features
```

Preserve the first binary separately before the second build when both are
needed. The existing acceptance driver accepts `--apikit-tooling-bin` for that
development binary; live operations and restarts still use `--apikit-bin`.
`benchmarks/identity_build.py --mode embedded|deployment` captures each mode's
actual feature graph, binaries and source identity. Timing reports for the two
modes stay separate. No compiler/strip/LTO override or safety policy change is
part of the deployment mode.

The default `cli` feature also retains the runtime schema compiler feature.
Deployment omits that unused compiler: this application has never installed a
runtime `schema_validation` policy. Native typed deserialization, domain
validation, static contract checks and response-header enforcement remain active
in both modes. The actual compiled feature inventories are reported separately.

The v2 source report is `measurements/source-consumer-efficiency.json`. It shows
both the current native comparison and the historical fixed native denominator;
source arithmetic alone does not establish task-time or browser acceptance.
