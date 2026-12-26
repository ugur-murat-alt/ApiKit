# ADR 0007: Central HTTP lifecycle and restrictive endpoint budgets

Status: implemented; default/all-feature HTTP regressions and clippy passed on Linux/Windows. See [verification evidence](../../VERIFICATION.md) for the tested commit and independent PostgreSQL result. The original branch's CLI compilation blocker is resolved by the integrated CLI work; combined-branch CI and other phase-0 exit gates remain separate. This record was renumbered from 0006 to 0007 during integration; core keeps ADR 0006.

## Decision

The `apikit` facade owns one request coordinator implementation for admission, authorization, absolute deadline/cancellation and response completion. Attach the same coordinator to each Axum method handler and routing fallback, with its selected policy/runtime bound at construction. Axum selects the route and handles method/HEAD/nesting behavior; `MatchedPath` is used only for sanitized tracing. Tower supplies body limits and Tokio supplies semaphores, deadlines and cancellation tokens. No runtime URL-to-policy lookup, new HTTP engine, task scheduler or policy framework is introduced.

Resolve limits during API validation with precedence `Config` > named `PolicyProfile` > endpoint `RequestLimits`. Unspecified endpoint values inherit; zero or widening overrides fail before resource startup. Profile access must exactly match the endpoint declaration. Concurrency is enforced by the global pool, a shared named-profile pool and an optional independent endpoint pool. Acquisition never waits; an unsuccessful lower scope releases all earlier permits and returns a scoped 503 problem. Deadline ties retain the higher-priority scope's error code.

Start the effective absolute deadline at managed middleware ingress and reuse it for authorization, input and handler work. Preserve `RequestContext`'s fields and add `RequestCancellation` as a separate extension. A request owns a child cancellation token and cancels it at response creation, deadline expiry or future drop. `RequestContext::run` applies the same deadline/cancellation to app-owned futures without spawning tasks. Trusted in-process parent context may shorten the deadline or provide cancellation; HTTP headers cannot assert these controls.

Normalize unmanaged error responses without reading their bodies. `ApiError` uses typed response metadata to preserve its controlled code/detail and add correlation with the final status. Preserve HTTP semantics such as `Allow`, authentication challenges, retry hints and bodyless HEAD. Axum's native final response handling retains `Allow` and removes HEAD bodies; APIKit adds no manual HEAD stripping. Explicit application `application/problem+json` bodies remain app-owned; readiness JSON has a private preservation marker because it represents resource state, including on 503. Health and routing fallbacks use application-only budgets.

## Compatibility and consequences

- Existing `Config`, `Endpoint`, `PolicyProfile`, `RequestContext` and `Authorizer` field/signature contracts are retained. `RequestLimits`, `Api::route_with_limits` and cancellation helpers are additive. Keeping body overrides outside `PolicyProfile` avoids a new required public field.
- Custom non-problem 4xx/5xx bodies now become generic safe RFC 9457 problems. Applications needing controlled detail should use `ApiError`; applications returning explicit problem JSON retain responsibility for validity, redaction and correlation in their bodies.
- A status override cannot disguise a managed `ApiError` as a 1xx/2xx/3xx response: that invalid combination becomes a generic correlated 500 with its original detail/code discarded. Ordinary successful and redirect responses are unchanged.
- Mandatory access and budgets apply per method, with HEAD using GET. Missing configuration cannot silently become public. Endpoint overrides do not change authentication requirements.
- Deadlines/cancellation cannot undo a committed side effect. Non-yielding CPU code, detached jobs, network disconnect detection, streaming response lifetimes, dependency pools and server-drain bounds are outside this change. Unknown-length request body limits are enforced as data is consumed, not by eager buffering.
- Bounded traces and request spans record actual framework decisions with static labels and route patterns. Metrics and distributed-context propagation remain separate work. No performance claim is made without a benchmark.

## Amendment: errors in a form of the application (26 December 2026)

Some answers have a form that others decided (OAuth, S3, published APIs). Two opt-ins
exist; without them nothing above changes. See the [guide](../ERRORS.md).

- `OwnError` marks one answer of a handler as its own. A switch for a whole route was
  rejected: text of extractors and libraries, which can quote input, would pass too.
- `ErrorFormat` turns managed errors into another form, for a route
  (`Contract::errors`) or all of them (`Api::errors`, the only way to reach unknown
  paths, 405 and refused hosts). It runs once, as the last step, after normalization,
  schema validation and the challenge of a 401; at that point the private cause is
  gone. It gives bytes, not a response, and other statuses are declared as data, so
  that OpenAPI, the CLI and the answer come from one value.

## ADR 0016 amendment

The coordinator and restrictive policy ordering above are retained. Completion
ownership now moves into the response body: existing scoped permits, original
deadline, cancellation and terminal observation remain until EOF/error/drop.
Native HEAD and trailers are preserved. Generated bounded timeout/rejection
problems stay readable; a post-header failure terminates the stream. Additive
LifecycleConfig supplies bounded server/connection/task ownership. This
supersedes the header-completion and unbounded-stream/drain limitations of the
original increment; CPU isolation and arbitrary detached work remain excluded.
See [ADR 0016](0016-performance-lifecycle.md) for compatibility and evidence.

## References

- [Axum MatchedPath and request extensions](https://docs.rs/axum/latest/axum/extract/struct.MatchedPath.html)
- [Tokio cancellation tokens and child/drop semantics](https://docs.rs/tokio-util/latest/tokio_util/sync/struct.CancellationToken.html)
- [RFC 9457: problem details and application resource representations](https://www.rfc-editor.org/rfc/rfc9457.html)
