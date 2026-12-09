# ADR 0002: Resource DAG and ownership

Status: accepted; bounded coordination amendment in ADR 0006.

Resources have name, type, dependencies, required/optional and start/stop budgets. Graph validation occurs before I/O. Start topologically, reverse cleanup on stop or required failure. A typed immutable registry supplies only declared dependencies to adapters. Optional resources can degrade; dependents still obey their requirements. Driver-specific recovery stays in the driver. Bounded parallel waves, on-demand health, task supervision and cancellation-safe startup coordination are implemented; [ADR 0006](0006-core-lifecycle-supervision.md) defines the global budgets, result ownership and explicit in-place recovery increment. Continuous monitoring, automatic replacement and restart policy remain future work. Async Drop is impossible; require explicit shutdown and cancellation-safe adapters. Do not claim crash-safe cleanup.
