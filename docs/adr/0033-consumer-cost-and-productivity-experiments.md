# ADR 0033: Consumer infrastructure cost and independent productivity experiments

Date: 2026-12-13.
Status: implemented candidate; execution evidence and remaining gates are in
[VERIFICATION](../../VERIFICATION.md).
Baseline: `88d72022b2ab9764522ee0535f8651936162c27e`, main after PR #38.
This extends [ADR 0030](0030-developer-agent-ergonomics.md); it does not rewrite
that decision or its measurements. No ADR 0033 existed in the baseline tree.

## Problem and acceptance

PR #38 retained two applicable source misses: SQLite 134/161 infrastructure
lines (16.77%) and enterprise 1,193/1,440 (17.15%). Configuration-inclusive
burdens were 194/223 (13.00%) and 1,213/1,466 (17.26%). The existing common
acceptance suites and classification manifests are the reference boundaries.
The 20% minimum applies independently to both profiles; the 40% advanced goal
and the distinct development-time/token/tool/correction/configuration targets
remain unchanged. Minimal REST retains its predeclared non-applicability.

The repeated work is concrete: handlers translate the same operation/SQL
failure categories, route customization reconstructs already declared contract
metadata, and a coordination adapter's Redis binding must be declared twice.
Domain validation, SQL, tenant predicates, audit persistence, native transaction
customization and explicit safety policy are not candidates for removal.

## Decisions

1. Add `From<core::OperationError> for ApiError`, using the existing request
   coordinator's cancellation/deadline categories. Callers may use `?` after
   `OperationContext::run`; it remains the same absolute deadline and cancellation
   owner, with no retry or detached task. HTTP mapping is an opt-in facade
   operation, not a change to transport-neutral errors or native gRPC status.
2. Add `From<SqlError> for ApiError` and
   `TransactionError<E>::into_api_error(map_body)`. Driver errors are categorical;
   commit/rollback uncertainty retains `transaction_outcome_unknown`, and
   migration uncertainty has its own `migration_outcome_unknown` category.
   The caller still maps business errors. The transaction engine releases
   `Body(E)` only after confirmed rollback; an interrupted/uncertain transaction
   takes precedence. The conversion performs no SQL or reconciliation and
   does not claim that an expired mutation was rolled back.
3. Add `Endpoint::map_contract(FnOnce(Contract) -> Contract)`. It transforms the
   existing canonical contract, allowing a shared endpoint definition to gain
   request/query metadata without duplicating operation IDs, summaries,
   responses, version or problems. The original replacement method `contract`
   remains. The returned contract passes the same route/schema/version/security
   validation; method, path, access and named policy are not changed by this
   method. No second registry, macro language or contract file is introduced.
4. Add `RedisCoordinationResource::into_spec(&key)`, binding its actual native
   Redis dependency as a typed graph edge. It returns an ordinary ResourceSpec,
   preserving explicit deployment/noeviction acknowledgement, namespace and
   capacity configuration. Graph preflight rejects absent or incompatible
   dependencies before startup. It does not open a connection or own another
   pool, and the old manual registration remains supported.
5. Adopt these public APIs in both references. SQLite retains its application
   global body cap instead of declaring the identical cap a second time on
   every endpoint. The enterprise wrapper retains schema selection and explicit
   server-side statement/lock timeouts in the original native transaction.
   Business sources, direct-Axum comparators and consumer configuration are
   unchanged. Common acceptance and exact baseline contract/inventory comparison
   verify the bounded application behavior independently of line arithmetic.
6. Add a small, versioned maintenance-task experiment controller alongside the
   existing source/command measurement tools. Fixed SQLite and enterprise briefs
   require the same new behavior in both implementations, frozen acceptance
   inputs, clean independent workspaces and separately identified cache state.
   Record all attempted tasks, required-check failures and corrective attempts;
   do not treat running the already implemented reference as development work.
   Provider-reported token usage is distinct from output bytes and estimates.
   Human/agent task time includes preparation, changes and required verification;
   measured command waits and configuration/tool events remain separately visible.

## Accounting and observed source changes

The existing physical/nonblank/noncomment method and unchanged runtime
classifications give these candidate arithmetic observations:

| Applicable profile | APIKit / direct Axum infrastructure | Reduction | Configuration-inclusive burden | Reduction |
|---|---:|---:|---:|---:|
| SQLite CRUD | 118 / 161 | 26.71% | 178 / 223 | 20.18% |
| Enterprise orders/inventory | 1,149 / 1,440 | 20.21% | 1,169 / 1,466 | 20.26% |

The actual APIKit consumers lose 16 and 44 infrastructure lines relative to
post-PR-38 main; these previous-main differences are distinct from the table's
direct-Axum denominator. Both primary arithmetic thresholds are met, including
configuration. Both 40% advanced thresholds remain missed. Whole-product
equivalence and matched human/agent productivity remain unverified. No portfolio
average, reclassified domain code, comparator padding or configuration transfer
is used. A new report preserves file hashes and exact classifications; historical
reports remain unchanged.

Framework implementation and new regression/controller code are disclosed as
library and verification work, not hidden consumer infrastructure. Small reusable
API additions are justified by removing repeated responsibilities and avoiding
contract/dependency drift, not by minimizing APIKit source size.

## Compatibility and module boundaries

Existing public struct/enum shapes, native driver types, trait requirements,
feature defaults and dependency lockfiles remain unchanged. There is no package
version, license, release or threshold change. The new error conversions are
additive; original explicit matching and custom errors remain available.
SQLite's example-local `operation_unavailable` mapper is replaced by the
coordinator's established `request_cancelled` / `request_deadline_exceeded`
categories. The common deadline/capacity acceptance still applies. Enterprise
HTTP failure categories and reconciliation instructions remain the same.

The [module audit](../ERGONOMICS-AUDIT.md) evaluates REST, realtime, gRPC, jobs,
events, outbox, storage and plugins together. Shared resource and operation
contracts are reused, while connection lifetime, protobuf status, volatile
admission, durable acknowledgement, tenant permissions and transfer cleanup
remain explicit. This change does not supply a universal ORM, scheduler,
delivery guarantee, authorization rule or automatic feature activation.
Source savings in the two references do not establish savings for every module.

## Evidence requirements and consequences

Regression coverage includes unchanged canonical metadata and route behavior,
invalid contract/protected-route rejection, typed dependency rejection before
I/O, expired work never being polled, single drop without retry, real SQLite
rollback, unknown commit/rollback precedence and native pool cleanup. Existing
common-profile tests remain required; a successful build or HTTP status alone
does not establish business parity. Actual local results and hosted checks are
reported separately in the verification ledger.

The experiment controller is reproducibility infrastructure. Controller tests,
acceptance command times, source counts and discovery bytes are not human/agent
productivity trials. A matched cohort needs independent sessions, identical
model/version/effort/tool permissions, trial order, hardware/cache declarations,
all attempts and trustworthy telemetry. Missing provider usage remains unknown;
incomplete, failed or skipped acceptance cannot become a productivity success.
No matched cohort or token/time/tool savings is invented for this increment.
The experiment README states how to run the missing trials and what evidence
is still required. Publication and merge remain separate product-owner actions.
