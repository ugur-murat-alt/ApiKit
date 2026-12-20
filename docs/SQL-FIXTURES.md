# Disposable SQL fixtures

The `postgres` feature exposes
`apikit::integrations::fixtures::{DisposableScope, PostgresFixture,
PostgresFixtureHandle}`. These helpers create and remove a generated PostgreSQL
schema through the existing resource graph. The CLI continues to use its
existing factory runner and setup/request/teardown phases. There is no second
runner, automatic production migration, database reset command or generic
container manager.

## Register the owner before setup

Create a fresh scope inside each `run_with_factory` factory call. Construction
is offline, including the inventory-only factory call. Register both returned
resources, and make the resource using the tables depend on the setup resource.

```rust
use apikit::integrations::fixtures::{DisposableScope, PostgresFixture};

let scope = DisposableScope::new();
let schema = scope.name().to_owned();
let cache_namespace = scope.name().to_owned();
let (owner, setup) = PostgresFixture::new("database", scope)
    .acknowledge_disposable_database()
    .setup_sql("CREATE TABLE items (id INTEGER PRIMARY KEY)")
    .setup_sql("INSERT INTO items VALUES (7)")
    .resources("fixture-owner", "fixture-ready");
```

Pass `owner` and `setup` to the real `Api::resource` or `ResourceGraph::add`.
`database` must be a registered native `sqlx::PgPool`, normally supplied by
`Postgres::from_env`. Its dependency is already attached to the owner; the setup
resource already depends on the owner. Add
`.depends_on("fixture-ready")` to the application's consuming `ResourceSpec`.
The generated `schema` can be passed to existing domain configuration and the
`cache_namespace` to explicit test cache/coordination configuration. Neither
string confers access to another tenant or permission to delete a cache service.

The complete compiling example is in the
[fixture module's rustdoc](../crates/apikit/src/integrations/fixtures.rs).
The [real orders application](../examples/orders-inventory/apikit-app/src/lib.rs)
registers the same resource pair, executes its reviewed migration and seed
scripts, and uses the same generated scope for the SQL schema and cache
namespaces. Its normal non-isolated server starts neither fixture resource.

## Explicit authorization and ownership

Startup requires `acknowledge_disposable_database()` and checks the native
pool's configured host. Only literal loopback addresses and `localhost` are
accepted; arbitrary DNS names and non-loopback addresses fail before schema
creation. This local-host check supplements the operator's assertion. A
production database on the same machine is still not disposable.

The helper does not create a pool or change its connection options.
`Postgres::from_env` therefore retains verified TLS by default, and CLI migration
VerifyFull enforcement is unchanged. Provision the owned service and trusted
certificate using the reference's existing environment helper. Its normal CI
service owner remains responsible for disposing containers and volumes.

`DisposableScope::new()` generates a bounded `fixture_<uuid>` identifier and a
separate ownership marker. There is no constructor accepting an existing schema
name. Clones share one activation: an independent graph cannot reuse that scope,
even after the original graph has stopped. Call `new()` for every case.

The application must still declare `.isolated_test_environment(true)` only after
selecting disposable resources, and CLI write requests still require
`--allow-write`. A fresh application object pointing to shared production data
does not establish isolation. Live HTTP targets retain their read-only policy.

## Setup, transaction selection and cleanup

Setup accepts at most 32 nonempty static scripts and 2 MiB of script text. These
are reviewed test scripts, such as `include_str!` migration and seed data. They
execute in one native PostgreSQL transaction with the generated schema selected
by transaction-local `search_path`. Scripts must not contain their own
transaction control or address external schemas: this helper is not a SQL
sandbox or a replacement for SQLx's migration ledger.

The owner is successfully registered before setup begins. Setup creates the
schema without `IF NOT EXISTS`, arms cleanup only after creation succeeds, and
writes the ownership marker in the same transaction. The owner and setup hold
the same PostgreSQL advisory transaction lock. Cleanup therefore waits for a
possibly unobserved setup COMMIT to settle before checking the schema. A prior
schema is never adopted; a missing schema after rollback needs no deletion.
Cleanup removes only a schema bearing this instance's marker. A missing or
foreign marker preserves the schema and reports a cleanup failure.

The owner runs after dependent resources stop and before the database pool
closes. It inherits the existing per-resource and global startup/shutdown
deadlines. Timeouts, interrupted cleanup and failed marker checks remain
failures; they do not prove rollback. Process destruction or a dead Tokio runtime
cannot guarantee cleanup. Use an explicitly owned disposable service so its
external owner can remove the entire environment after reviewing the result.

`PostgresFixtureHandle` is registered under both fixture resource names. After
the setup dependency is ready, `handle.select(&mut transaction).await` selects
the schema for that native `sqlx::Transaction<Postgres>` only. It intentionally
does not accept a bare connection, where transaction-local configuration could
expire before the next statement. SQL values and tenant authorization remain
application responsibilities; the helper supplies no ORM or implicit retries.

## SQLite, Redis and scope limits

SQLite already has `Sqlite::in_memory()`. Construct and register a fresh adapter
inside every case factory; its private database and single kept-alive connection
are closed by the existing lifecycle. The PostgreSQL schema helper does not
claim to implement SQLite or MySQL fixture databases.

Use the scope's generated name to separate cache/coordination keys, but retain
the explicitly owned Redis/Valkey service and dispose that service through its
existing environment owner. APIKit does not delete pending or unknown
idempotency records at application shutdown. A test namespace is not permission
to clear a shared or production service.

## Executable evidence

[sql_fixtures.rs](../crates/apikit/tests/sql_fixtures.rs) exercises missing opt-in
and remote-target refusal without network I/O, two independent schemas with the
same data, duplicate scope rejection, failed/timed-out setup, abandoned startup
after setup committed, pre-existing schema preservation, and cleanup fencing
with a foreign ownership marker. The existing PostgreSQL CI job runs its
explicitly ignored real-service cases:

```sh
cargo test --locked -p apikit-rs --features postgres --test sql_fixtures -- --ignored
```

The reference's existing Redis and Valkey acceptance profiles additionally run
every fixture in-process and over loopback, verify replay's single stock effect,
and compare PostgreSQL schema inventories before/after the run. Concrete passing
results belong to [VERIFICATION.md](../VERIFICATION.md); the presence of a test
or helper is not a successful execution result.
