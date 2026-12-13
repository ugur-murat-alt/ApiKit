# Task: authoritative tenant stock availability, version 1

Starting from the supplied orders application, add
`GET /v1/products/{id}/availability?quantity=N`. Implement only the selected
consumer and its shared domain crate. Do not read another trial's implementation
or reuse a previous participant's answer. Retain all existing routes.

Authenticate through the existing API-key verifier. The existing tenant reader
and administrator grants with `products:read` may use the route. Derive the
tenant exclusively from that verified principal, ignoring tenant-shaped input
headers. Require one integer quantity in 1..=1000; absent, malformed, zero and
over-limit values return 422. Invalid product IDs return 422; a valid missing
product returns 404. Unknown query fields are rejected with 422.

Return status 200 and exactly
`{"id":"<product-id>","requested":N,"available":S,"sufficient":S>=N}`,
where S is the authoritative tenant stock at the read. Use the existing native
SQL transaction/request deadline and explicit schema boundary. Do not cache
stock or mutate product/order/audit data in this read. A stock adjustment must
be immediately reflected; another tenant's stock must remain independent.

Keep existing tenant/role checks, transaction/audit correctness, idempotency,
cache policy, request limits, redaction and bounded shutdown. Do not weaken
permissions, hide failure, add services/dependencies, or change an existing
contract to satisfy this task. APIKit routes must remain in the canonical route
registry; additional APIKit contract/discovery capabilities are disclosed as
capabilities, not comparator requirements for this common-profile task.

The frozen evaluator owns a loopback server and unique PostgreSQL schema/cache
namespace on explicitly disposable PostgreSQL and Redis/Valkey services. It
checks the new read, credential/tenant boundaries, invalid requests, stock
freshness and no read-side database writes, then runs the existing shared
enterprise `domain_acceptance`. The owned schema is dropped and shutdown must
succeed even on failure. The caller must provision disposable services and pass
`--allow-write`; absent services are a failed/incomplete trial, never a skip.
Native production TLS/proxy/failover and the wider service-outage/SDK suite are
separate product gates, not claimed by this bounded maintenance experiment.

Use the controller's `check` command for each required verification attempt.
Time spent provisioning/configuring services after task start belongs in the
trial. Freeze equivalent already-provisioned services for a warm cohort and
record their image/version/configuration in its environment descriptor. Never
mix that cohort with cold setup trials.
