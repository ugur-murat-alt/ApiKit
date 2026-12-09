# ADR 0003: Embed CLI in app, fast in-process testing

Status: accepted; seed status-only implementation.

Standalone CLI invokes Cargo application binary; application registers router via same API builder. In-process `oneshot` dispatch avoids socket/server setup, uses real middleware and resource graph. Local/live HTTP tests are distinct future modes. Do not implement dynamic code loading or introspection of another process. Explicit fixtures cover parameterized routes and writes; missing coverage is skipped and nonzero, not pass. Write guard requires app-selected test environment and CLI flag; this is not an isolation sandbox. JSON results, bounded captures and exit codes support humans/agents. Compilation time and dependency initialization remain real costs; cached binary speeds repetition.
