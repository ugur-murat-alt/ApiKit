# ADR 0004: Explicit policies and optional adapters

Status: accepted; restrictive profiles/endpoint limits and initial PostgreSQL/SQLite/Moka/HTTP adapters implemented. ADR 0009 adds optional Redis/Valkey and scoped application-data cache source; HTTP caching and resilience remain separate work.

No implicit auth, cache, retry or database. Mandatory access declaration, restrictive resource defaults and typed profiles. SQLx pools with driver-specific APIs and explicit migrations; no ORM. Moka/Redis/Valkey for optional L1/L2 plus separate HTTP cache semantics. Cache privacy and identity scope before reuse; stale data and invalidation policies explicit. Retry requires repeatability, bounded attempts and deadlines. Idempotency opt-in with atomic scoped persistence; not exactly-once magic. Cargo features isolate optional integrations and no unused tasks. Add adapters only against real use cases and test budgets.
