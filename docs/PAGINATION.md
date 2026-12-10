# Typed pagination, filtering and sorting

APIKit provides bounded query/data helpers. Applications keep their database
queries, indexes, authorization, tenant predicates, collation and snapshot policy.
There is no SQL generator, ORM or expression language.

## Public bounds

| Helper | Enforced bound |
|---|---|
| `PageQuery`, `CursorQuery` | Default 50, limit 1–200 |
| Offset | At most 1,000,000 |
| Overfetch | At most `limit + 1` rows; extra rows are rejected |
| Cursor | At most 4,096 ASCII URL-safe base64 characters, no padding |
| Decoded cursor | At most 3,072 JSON bytes; Serde's normal recursion limit applies |
| Serialized scope and sort | At most 1,024 JSON bytes |
| Stable sort | 1–4 distinct typed fields, ending in an app-declared unique key |
| Filters | At most 16 predicates with distinct application-defined keys |

The serializer stops at its byte cap instead of building an unbounded output and
checking afterward. Cursor decoding checks token length and alphabet before
base64 allocation. Request/body/URI limits remain the transport's responsibility.
Large application predicate values must also be rejected by `Validate`.

`PageQuery` and `Page::from_overfetch` retain their existing public shapes and
behavior. `PageQuery::fetch_limit()` validates the query and returns the database
fetch bound. At the maximum allowed offset there is no next offset, even if one
extra row exists. A total result count is not inferred or queried.

## Cursor flow

Define a key representing the **complete database order**. The last field must be
unique within the query's authorized data set; sorting only by a non-unique price
or timestamp is insufficient.

```rust
use apikit::{
    ApiError, ApiResult, CursorCodec, CursorPage, CursorQuery, SortDirection,
    SortTerm, StableSort, Validate,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProductSort { Price, Id }

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct ProductKey { price_cents: u32, id: u64 }

impl Validate for ProductKey {
    fn validate(&self) -> ApiResult<()> {
        if self.id == 0 {
            return Err(ApiError::invalid("id must be positive"));
        }
        Ok(())
    }
}

let sort = StableSort::new(
    vec![SortTerm::new(ProductSort::Price, SortDirection::Asc)],
    SortTerm::new(ProductSort::Id, SortDirection::Asc),
)?;
// tenant_id comes from the verified principal/application authorization.
// Include validated filters and snapshot revision when they affect the query.
let scope = serde_json::json!({
    "route": "products/v1",
    "tenant": tenant_id,
    "filters": {"minimum_price": minimum_price},
    "snapshot": snapshot_revision,
});
let codec = CursorCodec::<ProductKey>::new(&scope, &sort)?;
let request = query.resolve(&codec)?; // query: CursorQuery, e.g. ValidatedQuery

// Application-owned, parameterized query, in this example:
// tenant = trusted tenant; price >= validated minimum;
// (price, id) > after; ORDER BY price ASC, id ASC; LIMIT fetch_limit.
let rows = repository.list_products(
    tenant_id, minimum_price, request.after(), request.fetch_limit()
).await?;
let page = CursorPage::from_overfetch(
    rows, &request, &codec,
    |row| ProductKey { price_cents: row.price_cents, id: row.id },
    Ord::cmp,
)?;
```

The repository call is illustrative application code, not an APIKit storage API.
`CursorQuery::resolve` validates the page size, decodes exactly the codec's key
type, validates its values and checks the version, scope and complete sort. A
resolved request has private fields; `limit()`, `fetch_limit()` and `after()` are
read-only accessors. Changing page size between requests is permitted.

`CursorPage::from_overfetch` verifies strictly increasing keys according to the
provided comparator, including the first row relative to `after` and the extra
row. Repeated keys, backward rows, oversized fetches and a mismatched codec are
server errors. The continuation uses the last **emitted** row; the extra row is
only evidence that another page exists. Empty or exact-size pages without an
extra row have no continuation.

For descending or mixed orders, compare each selected field using
`SortDirection::apply` and combine them in the same order as `StableSort::terms()`.
The comparator, database collation, NULL placement and unique key must agree.
APIKit can verify the supplied comparison; it cannot prove a declared database
field is unique or discover database sort semantics.

### Scope and trust

Tokens are versioned URL-safe base64 JSON. They are **unsigned and readable**.
They provide typed continuity checks, not authenticity, encryption, entitlement
or expiry. A client can choose another valid key within the same scope. Every
request must independently reapply authorization, trusted tenant predicates and
parameterized storage conditions; never copy tenant authority from a cursor.
Do not put secrets or confidential data in scope/key values.

Scope should identify the endpoint/version, trusted tenant or dataset, all
validated filters and any app-owned snapshot identity. Decode compares the
complete scope and stable sort. JSON object property order does not matter;
array/filter order does, so applications should construct it consistently. The
scope's bound prevents large filter inventories being embedded by accident.
When context is too large or confidential, the application can use a stable
opaque server-owned context identifier. Storage and signing integrations are not
provided by this helper.

Cursor pagination alone does not freeze data. Inserts, deletions or changing sort
keys can change later pages; repeatable snapshots or an application revision
policy are separate decisions. There is no total-count query or backwards-page
API. Cursor format version 1 rejects unknown versions; changing application key
shape or semantics should also change the scope's route/revision identifier.
Debug output redacts cursor tokens and codec context. Serializing a token sends
its intended public string representation.

## Typed filters and sort allowlists

Use Serde enums for client-selectable fields. `SortTerm<YourEnum>` rejects unknown
field/direction values and unknown object properties. The application chooses the
unique tie-breaker with `StableSort::new`; clients cannot deserialize a
`StableSort` and assert uniqueness themselves. Duplicate fields and more than
four total terms are rejected. A sort by unique key alone uses an empty primary
list plus that key.

Predicates are application types. For example:

```rust
use apikit::{ApiError, ApiResult, FilterSet, TypedFilter, Validate};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "snake_case", deny_unknown_fields)]
enum ProductFilter { MinimumPrice(u32), Name(String) }

#[derive(PartialEq, Eq)]
enum FilterKey { MinimumPrice, Name }

impl Validate for ProductFilter {
    fn validate(&self) -> ApiResult<()> {
        match self {
            Self::MinimumPrice(value) if *value <= 1_000_000 => Ok(()),
            Self::Name(value) if !value.is_empty() && value.len() <= 64 => Ok(()),
            _ => Err(ApiError::invalid("invalid product filter")),
        }
    }
}
impl TypedFilter for ProductFilter {
    type Key = FilterKey;
    fn key(&self) -> Self::Key {
        match self {
            Self::MinimumPrice(_) => FilterKey::MinimumPrice,
            Self::Name(_) => FilterKey::Name,
        }
    }
}

let filters = FilterSet::new(vec![ProductFilter::MinimumPrice(10)])?;
for filter in filters.filters() {
    // Exhaustive enum match supplies values to the application's native query.
}
```

`FilterSet` construction and deserialization both run value validation and reject
duplicate keys. Its bounded sequence decoder never accumulates more than 16
predicates. `TypedFilter::Key` defines conflict identity: minimum and maximum
price can be separate keys, while repeated minimum-price predicates can be
rejected. Cross-predicate constraints, such as minimum <= maximum, remain
application validation. Filtering's AND/OR semantics are also application-owned;
there is no parser, raw SQL fragment, dynamic operator registry or recursive
expression tree.

For URL query parameters, an application can deserialize its ordinary named
fields (such as `minimum_price` and `name`) and construct `FilterSet` afterward.
The helper's JSON sequence representation does not introduce a URL query syntax.

## OpenAPI and verification

With `macros`, pagination/query/response and sort/filter helpers implement
Schemars `JsonSchema`; public page-size, offset, cursor, sort and filter bounds are
represented in the schema. App predicate enums and key validation still need
their own schema constraints where expressible. Schema generation does not
replace `Validate`, authorization or database invariants.

`crates/apikit/tests/pagination.rs` covers multi-page traversal with ties,
descending order, endpoint/tenant/filter/snapshot mismatch, unknown versions,
typed key validation, readable unsigned-token behavior, bounds, duplicate and
unordered rows, overlap after a cursor, exact overfetch evidence, offset limits,
unknown filter/sort fields and schema bounds. Broad compilation and test evidence
belongs to GitHub CI and is recorded separately in `VERIFICATION.md`.
