//! Bounded pagination and typed query helpers; storage and authorization stay with the app.
use crate::{ApiError, ApiResult, Validate};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::{cmp::Ordering, fmt, io, marker::PhantomData};

/// Existing offset and cursor helpers deliberately share these hard bounds.
pub const MAX_PAGE_SIZE: u32 = 200;
pub const MAX_PAGE_OFFSET: u64 = 1_000_000;
pub const MAX_CURSOR_BYTES: usize = 4096;
pub const MAX_SORT_TERMS: usize = 4;
pub const MAX_FILTERS: usize = 16;
const MAX_CURSOR_JSON_BYTES: usize = MAX_CURSOR_BYTES / 4 * 3;
const MAX_BINDING_BYTES: usize = 1024;
const CURSOR_VERSION: u8 = 1;

/// Offset pagination. The application must supply deterministic ordering.
#[derive(Clone, Debug, Deserialize)]
#[cfg_attr(feature = "macros", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PageQuery {
    #[serde(default = "default_limit")]
    #[cfg_attr(feature = "macros", schemars(range(min = 1, max = 200)))]
    pub limit: u32,
    #[serde(default)]
    #[cfg_attr(feature = "macros", schemars(range(max = 1_000_000)))]
    pub offset: u64,
}
fn default_limit() -> u32 {
    50
}
impl Validate for PageQuery {
    fn validate(&self) -> ApiResult<()> {
        validate_limit(self.limit)?;
        if self.offset > MAX_PAGE_OFFSET {
            return Err(ApiError::invalid("offset must be at most 1000000"));
        }
        Ok(())
    }
}
impl PageQuery {
    /// Database fetch bound including exactly one continuation row.
    pub fn fetch_limit(&self) -> ApiResult<u32> {
        self.validate()?;
        Ok(self.limit + 1)
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "macros", derive(schemars::JsonSchema))]
pub struct Page<T> {
    #[cfg_attr(feature = "macros", schemars(length(max = 200)))]
    pub items: Vec<T>,
    #[cfg_attr(feature = "macros", schemars(range(max = 1_000_000)))]
    pub offset: u64,
    #[cfg_attr(feature = "macros", schemars(range(min = 1, max = 200)))]
    pub limit: u32,
    pub next_offset: Option<u64>,
}
impl<T> Page<T> {
    /// Pass at most limit + 1 ordered rows, with the extra row as continuation evidence.
    pub fn from_overfetch(mut items: Vec<T>, query: PageQuery) -> ApiResult<Self> {
        query.validate()?;
        let limit = query.limit as usize;
        if items.len() > limit + 1 {
            return Err(ApiError::internal());
        }
        let next_offset =
            if items.len() > limit && query.offset + u64::from(query.limit) <= MAX_PAGE_OFFSET {
                Some(query.offset + u64::from(query.limit))
            } else {
                None
            };
        items.truncate(limit);
        Ok(Self {
            items,
            offset: query.offset,
            limit: query.limit,
            next_offset,
        })
    }
}

fn validate_limit(limit: u32) -> ApiResult<()> {
    if !(1..=MAX_PAGE_SIZE).contains(&limit) {
        return Err(ApiError::invalid("limit must be 1..=200"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "macros", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Asc,
    Desc,
}
impl SortDirection {
    /// Apply direction to the application's comparison of one typed field.
    pub fn apply(self, order: Ordering) -> Ordering {
        match self {
            Self::Asc => order,
            Self::Desc => order.reverse(),
        }
    }
}

/// Use an application enum for F: an unknown field then fails Serde decoding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "macros", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SortTerm<F> {
    pub field: F,
    pub direction: SortDirection,
}
impl<F> SortTerm<F> {
    pub fn new(field: F, direction: SortDirection) -> Self {
        Self { field, direction }
    }
}

/// A checked list ending in an explicitly app-declared unique tie-breaker.
///
/// There is intentionally no Deserialize implementation: clients may choose
/// allowlisted primary fields, but cannot assert that a field is unique.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "macros", derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct StableSort<F> {
    #[cfg_attr(feature = "macros", schemars(length(min = 1, max = 4)))]
    terms: Vec<SortTerm<F>>,
}
impl<F: Eq> StableSort<F> {
    pub fn new(mut primary: Vec<SortTerm<F>>, unique: SortTerm<F>) -> ApiResult<Self> {
        if primary.len() >= MAX_SORT_TERMS {
            return Err(ApiError::invalid(
                "sort allows at most four fields including the unique key",
            ));
        }
        primary.push(unique);
        for (index, term) in primary.iter().enumerate() {
            if primary[..index]
                .iter()
                .any(|other| other.field == term.field)
            {
                return Err(ApiError::invalid("sort fields must not repeat"));
            }
        }
        Ok(Self { terms: primary })
    }
}
impl<F> StableSort<F> {
    pub fn terms(&self) -> &[SortTerm<F>] {
        &self.terms
    }
    pub fn unique(&self) -> &SortTerm<F> {
        // The constructor is the only way to create an instance.
        &self.terms[self.terms.len() - 1]
    }
}

/// Application predicates own both their permitted variants and value checks.
/// Key identifies incompatible duplicates (for example two minimum-price filters).
pub trait TypedFilter: Validate {
    type Key: Eq;
    fn key(&self) -> Self::Key;
}

/// Bounded, validated predicates. This does not interpret expressions or emit SQL.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "macros", derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct FilterSet<F> {
    #[cfg_attr(feature = "macros", schemars(length(max = 16)))]
    filters: Vec<F>,
}
impl<F> Default for FilterSet<F> {
    fn default() -> Self {
        Self {
            filters: Vec::new(),
        }
    }
}
impl<F: TypedFilter> FilterSet<F> {
    pub fn new(filters: Vec<F>) -> ApiResult<Self> {
        let result = Self { filters };
        result.validate()?;
        Ok(result)
    }
}
impl<F: TypedFilter> Validate for FilterSet<F> {
    fn validate(&self) -> ApiResult<()> {
        let filters = &self.filters;
        if filters.len() > MAX_FILTERS {
            return Err(ApiError::invalid("at most sixteen filters are allowed"));
        }
        let mut keys = Vec::with_capacity(filters.len());
        for filter in filters {
            filter.validate()?;
            let key = filter.key();
            if keys.contains(&key) {
                return Err(ApiError::invalid("filter keys must not repeat"));
            }
            keys.push(key);
        }
        Ok(())
    }
}
impl<F> FilterSet<F> {
    pub fn filters(&self) -> &[F] {
        &self.filters
    }
}
impl<'de, F: Deserialize<'de> + TypedFilter> Deserialize<'de> for FilterSet<F> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FiltersVisitor<F>(PhantomData<F>);
        impl<'de, F: Deserialize<'de> + TypedFilter> serde::de::Visitor<'de> for FiltersVisitor<F> {
            type Value = FilterSet<F>;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("at most sixteen valid, distinct typed filters")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                if seq.size_hint().is_some_and(|size| size > MAX_FILTERS) {
                    return Err(serde::de::Error::custom("too many filters"));
                }
                let mut values = Vec::new();
                while values.len() < MAX_FILTERS {
                    let Some(value) = seq.next_element()? else {
                        return FilterSet::new(values)
                            .map_err(|_| serde::de::Error::custom("invalid filters"));
                    };
                    values.push(value);
                }
                if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(serde::de::Error::custom("too many filters"));
                }
                FilterSet::new(values).map_err(|_| serde::de::Error::custom("invalid filters"))
            }
        }
        deserializer.deserialize_seq(FiltersVisitor(PhantomData))
    }
}

/// Opaque-to-client URL-safe token. Encoding is neither encryption nor signing.
#[derive(Clone, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "macros", derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct CursorToken(
    #[cfg_attr(
        feature = "macros",
        schemars(length(min = 1, max = 4096), regex(pattern = "^[A-Za-z0-9_-]+$"))
    )]
    String,
);
impl CursorToken {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for CursorToken {
    type Error = ApiError;
    fn try_from(value: String) -> ApiResult<Self> {
        if value.is_empty()
            || value.len() > MAX_CURSOR_BYTES
            || !value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            return Err(ApiError::invalid("invalid cursor"));
        }
        Ok(Self(value))
    }
}
impl fmt::Debug for CursorToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CursorToken([REDACTED])")
    }
}
impl<'de> Deserialize<'de> for CursorToken {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TokenVisitor;
        impl serde::de::Visitor<'_> for TokenVisitor {
            type Value = CursorToken;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a bounded URL-safe cursor")
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                if value.is_empty()
                    || value.len() > MAX_CURSOR_BYTES
                    || !value
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                {
                    return Err(E::custom("invalid cursor"));
                }
                Ok(CursorToken(value.to_owned()))
            }
            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
                value.try_into().map_err(|_| E::custom("invalid cursor"))
            }
        }
        deserializer.deserialize_str(TokenVisitor)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[cfg_attr(feature = "macros", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CursorQuery {
    #[serde(default = "default_limit")]
    #[cfg_attr(feature = "macros", schemars(range(min = 1, max = 200)))]
    pub limit: u32,
    #[serde(default)]
    pub after: Option<CursorToken>,
}
impl Default for CursorQuery {
    fn default() -> Self {
        Self {
            limit: default_limit(),
            after: None,
        }
    }
}
impl Validate for CursorQuery {
    fn validate(&self) -> ApiResult<()> {
        validate_limit(self.limit)
    }
}
impl CursorQuery {
    /// Check key structure/values and bind the continuation to this trusted query context.
    pub fn resolve<K: DeserializeOwned + Validate>(
        self,
        codec: &CursorCodec<K>,
    ) -> ApiResult<CursorRequest<K>> {
        self.validate()?;
        let after = self
            .after
            .as_ref()
            .map(|token| codec.decode(token))
            .transpose()?;
        Ok(CursorRequest {
            limit: self.limit,
            after,
            binding: codec.binding.clone(),
        })
    }
}

/// Resolved query. Private fields keep size and context validation intact.
pub struct CursorRequest<K> {
    limit: u32,
    after: Option<K>,
    binding: CursorBinding,
}
impl<K> CursorRequest<K> {
    pub fn limit(&self) -> u32 {
        self.limit
    }
    pub fn fetch_limit(&self) -> u32 {
        self.limit + 1
    }
    pub fn after(&self) -> Option<&K> {
        self.after.as_ref()
    }
}
impl<K> fmt::Debug for CursorRequest<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CursorRequest")
            .field("limit", &self.limit)
            .field("has_after", &self.after.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CursorBinding {
    scope: Value,
    order: Value,
}
#[derive(Serialize)]
struct BindingRef<'a, S: ?Sized, F> {
    scope: &'a S,
    order: &'a StableSort<F>,
}
#[derive(Serialize)]
struct EnvelopeRef<'a, K> {
    version: u8,
    binding: &'a CursorBinding,
    key: &'a K,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<K> {
    version: u8,
    binding: CursorBinding,
    key: K,
}

/// Typed cursor codec with bounded encoding and exact scope/order matching.
///
/// Scope must include the route/version, validated filters and any trusted
/// tenant/snapshot identity affecting the query. It must not contain secrets:
/// clients can decode and modify these unsigned tokens. Reapply authorization
/// and parameterized storage predicates on every request.
pub struct CursorCodec<K> {
    binding: CursorBinding,
    marker: PhantomData<fn() -> K>,
}
impl<K> fmt::Debug for CursorCodec<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CursorCodec([REDACTED])")
    }
}
impl<K> CursorCodec<K> {
    pub fn new<S: Serialize + ?Sized, F: Serialize>(
        scope: &S,
        order: &StableSort<F>,
    ) -> ApiResult<Self> {
        let bytes = bounded_json(&BindingRef { scope, order }, MAX_BINDING_BYTES)
            .map_err(|_| ApiError::invalid("cursor scope and order exceed the supported bound"))?;
        let binding = serde_json::from_slice(&bytes).map_err(|_| ApiError::internal())?;
        Ok(Self {
            binding,
            marker: PhantomData,
        })
    }
}
impl<K: Serialize + Validate> CursorCodec<K> {
    pub fn encode(&self, key: &K) -> ApiResult<CursorToken> {
        key.validate()?;
        let envelope = EnvelopeRef {
            version: CURSOR_VERSION,
            binding: &self.binding,
            key,
        };
        let bytes = bounded_json(&envelope, MAX_CURSOR_JSON_BYTES)
            .map_err(|_| ApiError::invalid("cursor key exceeds the supported bound"))?;
        URL_SAFE_NO_PAD.encode(bytes).try_into()
    }
}
impl<K: DeserializeOwned + Validate> CursorCodec<K> {
    pub fn decode(&self, token: &CursorToken) -> ApiResult<K> {
        let rejected = || ApiError::invalid("cursor does not match this query or is invalid");
        // Token construction enforces length/alphabet before decoder allocation.
        let bytes = URL_SAFE_NO_PAD
            .decode(token.as_str())
            .map_err(|_| rejected())?;
        if bytes.len() > MAX_CURSOR_JSON_BYTES {
            return Err(rejected());
        }
        let envelope: Envelope<K> = serde_json::from_slice(&bytes).map_err(|_| rejected())?;
        if envelope.version != CURSOR_VERSION || envelope.binding != self.binding {
            return Err(rejected());
        }
        envelope.key.validate().map_err(|_| rejected())?;
        Ok(envelope.key)
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "macros", derive(schemars::JsonSchema))]
pub struct CursorPage<T> {
    #[cfg_attr(feature = "macros", schemars(length(max = 200)))]
    pub items: Vec<T>,
    #[cfg_attr(feature = "macros", schemars(range(min = 1, max = 200)))]
    pub limit: u32,
    pub next_cursor: Option<CursorToken>,
}
impl<T> CursorPage<T> {
    /// Validate strictly ordered rows, including the overfetch row and the first
    /// row's relation to `after`. The app comparator must match the database's
    /// complete order, collation and NULL handling, including the unique key.
    /// Storage violations are server errors; a token always points at the last
    /// emitted row, never the extra row.
    pub fn from_overfetch<K: Serialize + Validate>(
        mut items: Vec<T>,
        request: &CursorRequest<K>,
        codec: &CursorCodec<K>,
        mut key: impl FnMut(&T) -> K,
        mut compare: impl FnMut(&K, &K) -> Ordering,
    ) -> ApiResult<Self> {
        let limit = request.limit as usize;
        if items.len() > limit + 1 || request.binding != codec.binding {
            return Err(ApiError::internal());
        }
        let has_more = items.len() > limit;
        let mut previous = None;
        let mut next_cursor = None;
        for (index, item) in items.iter().enumerate() {
            let current = key(item);
            current.validate().map_err(|_| ApiError::internal())?;
            if let Some(before) = previous.as_ref().or(request.after.as_ref()) {
                if compare(before, &current) != Ordering::Less {
                    return Err(ApiError::internal());
                }
            }
            if has_more && index + 1 == limit {
                next_cursor = Some(codec.encode(&current).map_err(|_| ApiError::internal())?);
            }
            previous = Some(current);
        }
        items.truncate(limit);
        Ok(Self {
            items,
            limit: request.limit,
            next_cursor,
        })
    }
}

/// Reject oversized serialized values while writing; do not allocate then check.
fn bounded_json(value: &impl Serialize, limit: usize) -> Result<Vec<u8>, serde_json::Error> {
    struct BoundedBytes {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl io::Write for BoundedBytes {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > self.limit - self.bytes.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "serialization bound exceeded",
                ));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut writer = BoundedBytes {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut writer, value)?;
    Ok(writer.bytes)
}
