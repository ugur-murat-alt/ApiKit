# Active E1 identity measurements

`identity_profile.py` measures the complete reference applications' authenticated
`GET /me` path with real PostgreSQL and a real Keycloak 26.8.2 authorization-code
login using PKCE S256. It reuses `run.py`'s bounded worker ownership, HTTP framing,
latency and process sampling, paired ordering, bootstrap estimator and current
product-target evaluator. It also reuses the identity acceptance fixture's
existing service owner, TLS relay, provisioning and protocol client.

This profile is separate from the generic HTTP fixtures' API-key `/auth` case.
No identity bypass, injected principal or provider token fixture establishes the
measured session. The load carries the actual opaque application cookie obtained
from the provider-backed login.

## Build and run

The host needs the repository's Rust toolchain, Python 3, native OpenSSL, Java 21
and PostgreSQL executables. Download the official native Keycloak distribution
named by `examples/identity-workflow/fixtures/keycloak.json`; the service fixture
verifies its pinned SHA-256 before extraction. No existing database, provider
realm, browser profile or externally supplied service URL is accepted.

Run from a checkout containing the identity example and benchmark scripts:

```sh
python3 benchmarks/identity_build.py \
  --cache-root /path/to/owned-cargo-cache \
  --out /path/to/new-build-evidence

python3 benchmarks/identity_profile.py \
  --allow-write \
  --build /path/to/new-build-evidence/build.json \
  --postgres-bin /path/to/postgresql/bin \
  --postgres-share /path/to/postgresql/share \
  --keycloak-archive /path/to/keycloak-26.8.2.tar.gz \
  --work-dir /path/to/private-temporary-parent \
  --out /path/to/new-runtime-evidence \
  --trials 6 --seconds 3 --warmup 1 --concurrency 4 --client-workers 2
```

`--postgres-share` is optional for a conventional installed PostgreSQL. Explicit
`--allow-write` authorizes only the supervisor's new temporary PostgreSQL
cluster, generated `e1_` schemas and generated provider realm. The run removes
its private tree after bounded service cleanup. `--keep-private-workdir` retains
that `0700` tree for debugging; it contains credentials and must not be published.
The public output contains no request cookies, CSRF values, passwords, provider
tokens, private keys or configuration JSON. Credentials travel only in private
configuration files and owned process memory.

The builder fixes the same release settings for both applications: optimization
level 3, debug information level 1, 16 codegen units, no LTO, no incremental
compilation and the native target. Compiler artifacts are selected by actual
Cargo package, target, source file, features and release profile. It copies and
hashes both apps and the fixture utility, records the locked dependency/feature
trees, compiler, per-file source hashes and machine Cargo artifact stream, and
rejects changed inputs. Both arms share one scoped workspace cache and Cargo
feature unification. Its elapsed build time is an observation of that cache,
not a controlled development-time or cold-build comparison.
Cargo has a finite build deadline (`--build-timeout`, default 1200 seconds);
timeout or controller cancellation uses the existing owned process-group
terminate/kill/wait cleanup before preserving the failed build attempt.

Output directories must be new. Failed startup, load, response verification,
shutdown and source-drift attempts remain failed and are preserved. A retry uses
a new directory; it never replaces a failed measurement automatically. The load
engine retains compressed raw latency samples, process samples, memory mapping
snapshots and worker outcomes for both warmup and measured work.

## What the paired profile includes

Each arm/trial starts a new application process with two Tokio workers and a new
seeded database schema. Both apps use their real request limits, session store,
membership and profile authorization, SQL pool and background workers. The
fixture performs a real provider login, verifies the expected tenant/profile,
anonymous `401`, invalid-CSRF `403` and foreign-tenant object `404`, and verifies
the rejected mutation did not change the profile before timed work.

The timed load uses verified HTTPS through the existing bounded loopback relay,
HTTP/1 keepalive and the same number of client connections/workers. Every sample
requires status `200`, the exact profile body, `Cache-Control: no-store` and the
correct CSRF response header. Verification runs outside the latency timer.
Cross-arm matching uses the canonical JSON profile value; each arm's wire body
hash and byte length are retained, and its workers verify those actual bytes.
TLS setup, login, migration and seeding are preparation outside timed requests.
The server does not call Keycloak on the steady authenticated `GET /me` path.

Trials alternate arm order using the existing balanced-order function. The
report calculates effects from paired trial values and uses the existing
10,000-resample 95% bootstrap. At least six complete pairs are required for a
reported interval; additional individual requests do not create independent
trials. The existing throughput, P50, P99, CPU/request and peak sampled RSS
thresholds remain unchanged. A zero CPU tick delta stays zero and cannot become
a fabricated positive observation. Allocation targets remain unverified.

## Scope and limitations

Latency covers the native TLS relay, the application and actual PostgreSQL
session/profile work. CPU and RSS sample the application PID only: they exclude
the client, relay, PostgreSQL and Keycloak. PostgreSQL/provider processes and OS
caches remain shared across fresh application trials. The report records the
host, load averages, budgets, service versions, artifact hashes and explicit
scope; it does not claim total service cost, production throughput, open-loop
overload behavior or environment isolation on a shared host.

This measurement cannot complete the browser acceptance lane, the remaining
endpoint workflows, independent developer/agent trials, enabled-unused feature
costs, disabled-feature isolation or allocation measurements. Its
`full_e1_acceptance` and `browser_verified` fields stay false. See the identity
acceptance and productivity evidence separately. A generic API-key benchmark or
an unrelated disabled-module sentinel is not substituted for those E1 results.

The optional feature-residency and disabled-module tools remain separate:
`profile_feature_idle.py` and `check_disabled_modules.py` retain their original
contracts. The APIKit feature subset used by this example alone does not cover
its example-owned OIDC, Fernet and session dependencies; such a subset must not
be called full E1 enabled-unused isolation.
