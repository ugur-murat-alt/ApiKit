# ADR 0002: Resource DAG and ownership

Status: accepted; sequential subset seeded.

Resources have name, type, dependencies, required/optional and start/stop budgets. Graph validation occurs before I/O. Start topologically, reverse cleanup on stop or required failure. A typed immutable registry supplies only declared dependencies to adapters. Optional resources can degrade; dependents still obey their requirements. Driver-specific recovery stays in the driver. Parallel DAG levels, monitored health and supervisor are future work with bounded fan-out and deterministic rollback. Async Drop is impossible; require explicit shutdown and cancellation-safe adapters. Do not claim crash-safe cleanup.
