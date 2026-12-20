use apikit_rs::{
    axum::{http::StatusCode, response::IntoResponse},
    ApiError, ApiResult, CursorCodec, CursorPage, CursorQuery, CursorToken, FilterSet, Page,
    PageQuery, SortDirection, SortTerm, StableSort, TypedFilter, Validate, MAX_CURSOR_BYTES,
    MAX_FILTERS, MAX_PAGE_OFFSET,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Field {
    Price,
    Name,
    Created,
    Updated,
    Id,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    price: u32,
    id: u64,
}
impl Validate for Key {
    fn validate(&self) -> ApiResult<()> {
        if self.id == 0 {
            Err(ApiError::invalid("id must be positive"))
        } else {
            Ok(())
        }
    }
}
fn order(direction: SortDirection) -> StableSort<Field> {
    StableSort::new(
        vec![SortTerm::new(Field::Price, direction)],
        SortTerm::new(Field::Id, direction),
    )
    .unwrap()
}
fn codec(scope: &str) -> CursorCodec<Key> {
    CursorCodec::new(
        &json!({"route":"products/v1", "tenant":scope, "filters":[]}),
        &order(SortDirection::Asc),
    )
    .unwrap()
}
fn first(limit: u32, codec: &CursorCodec<Key>) -> apikit_rs::CursorRequest<Key> {
    CursorQuery { limit, after: None }.resolve(codec).unwrap()
}
fn token(value: serde_json::Value) -> CursorToken {
    URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(&value).unwrap())
        .try_into()
        .unwrap()
}
fn envelope(cursor: &CursorToken) -> serde_json::Value {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(cursor.as_str()).unwrap()).unwrap()
}

#[test]
fn tied_primary_values_resume_after_last_emitted_row_without_gaps() {
    let codec = codec("tenant-a");
    let rows = [
        Key { price: 10, id: 1 },
        Key { price: 10, id: 2 },
        Key { price: 10, id: 3 },
        Key { price: 20, id: 4 },
    ];
    let query = first(2, &codec);
    assert_eq!(query.fetch_limit(), 3);
    let page =
        CursorPage::from_overfetch(rows[..3].to_vec(), &query, &codec, Clone::clone, Ord::cmp)
            .unwrap();
    assert_eq!(page.items, rows[..2]);
    let after = page.next_cursor.unwrap();
    assert_eq!(codec.decode(&after).unwrap(), rows[1]);
    let next = CursorQuery {
        limit: 2,
        after: Some(after),
    }
    .resolve(&codec)
    .unwrap();
    let next_rows: Vec<_> = rows
        .iter()
        .filter(|row| *row > next.after().unwrap())
        .cloned()
        .collect();
    let next_page =
        CursorPage::from_overfetch(next_rows, &next, &codec, Clone::clone, Ord::cmp).unwrap();
    assert_eq!(next_page.items, rows[2..]);
    assert!(next_page.next_cursor.is_none());
}

#[test]
fn descending_comparator_and_binding_follow_the_selected_order() {
    let direction = SortDirection::Desc;
    let codec = CursorCodec::<Key>::new(&"products/v1", &order(direction)).unwrap();
    let page = CursorPage::from_overfetch(
        vec![
            Key { price: 20, id: 3 },
            Key { price: 10, id: 2 },
            Key { price: 10, id: 1 },
        ],
        &first(2, &codec),
        &codec,
        Clone::clone,
        |a, b| direction.apply(a.cmp(b)),
    )
    .unwrap();
    assert_eq!(
        codec.decode(page.next_cursor.as_ref().unwrap()).unwrap(),
        Key { price: 10, id: 2 }
    );
    let ascending = CursorCodec::<Key>::new(&"products/v1", &order(SortDirection::Asc)).unwrap();
    assert!(ascending
        .decode(page.next_cursor.as_ref().unwrap())
        .is_err());
}

#[test]
fn cursor_scope_includes_route_tenant_filters_and_snapshot_revision() {
    let sort = order(SortDirection::Asc);
    let scope =
        json!({"route":"products/v1", "tenant":"a", "filters":{"min_price":10}, "snapshot":1});
    let codec = CursorCodec::<Key>::new(&scope, &sort).unwrap();
    let cursor = codec.encode(&Key { price: 12, id: 2 }).unwrap();
    for (field, changed) in [
        ("route", json!("products/v2")),
        ("tenant", json!("b")),
        ("filters", json!({"min_price":20})),
        ("snapshot", json!(2)),
    ] {
        let mut other = scope.clone();
        other[field] = changed;
        assert!(CursorCodec::<Key>::new(&other, &sort)
            .unwrap()
            .decode(&cursor)
            .is_err());
    }
    let reordered = serde_json::from_str::<serde_json::Value>(
        r#"{"snapshot":1,"filters":{"min_price":10},"tenant":"a","route":"products/v1"}"#,
    )
    .unwrap();
    assert!(CursorCodec::<Key>::new(&reordered, &sort)
        .unwrap()
        .decode(&cursor)
        .is_ok());
}

#[test]
fn unsigned_cursor_keys_are_untrusted_and_validated_but_not_authenticated() {
    let codec = codec("a");
    let mut contents = envelope(&codec.encode(&Key { price: 10, id: 1 }).unwrap());
    contents["key"]["id"] = json!(0);
    assert!(codec.decode(&token(contents.clone())).is_err());
    // A valid changed position is accepted: this codec must never be used as
    // proof of authorization, signing or database snapshot isolation.
    contents["key"]["id"] = json!(2);
    assert_eq!(codec.decode(&token(contents)).unwrap().id, 2);
}

#[test]
fn malformed_version_key_and_envelope_are_rejected_without_echoing_tokens() {
    let codec = codec("tenant-private");
    let cursor = codec.encode(&Key { price: 10, id: 1 }).unwrap();
    let contents = envelope(&cursor);
    for changed in [
        {
            let mut v = contents.clone();
            v["version"] = json!(2);
            v
        },
        {
            let mut v = contents.clone();
            v["key"]["id"] = json!("1");
            v
        },
        {
            let mut v = contents.clone();
            v["extra"] = json!(true);
            v
        },
        {
            let mut v = contents.clone();
            v["binding"]["extra"] = json!(true);
            v
        },
    ] {
        let error = codec.decode(&token(changed)).unwrap_err();
        assert_eq!(
            error.into_response().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    for text in ["A", "____", "e30"] {
        assert!(codec.decode(&text.to_owned().try_into().unwrap()).is_err());
    }
    assert_eq!(format!("{cursor:?}"), "CursorToken([REDACTED])");
    assert!(!format!("{codec:?}").contains("tenant-private"));
}

#[test]
fn cursor_size_alphabet_and_serialization_are_bounded() {
    for invalid in [
        String::new(),
        "a=".into(),
        "a+b".into(),
        "é".into(),
        "a".repeat(MAX_CURSOR_BYTES + 1),
    ] {
        assert!(CursorToken::try_from(invalid).is_err());
    }
    assert!(
        serde_json::from_value::<CursorToken>(json!("a".repeat(MAX_CURSOR_BYTES + 1))).is_err()
    );
    assert!(CursorCodec::<Key>::new(&"x".repeat(1024), &order(SortDirection::Asc)).is_err());
    #[derive(Serialize)]
    struct LargeKey(String);
    impl Validate for LargeKey {
        fn validate(&self) -> ApiResult<()> {
            Ok(())
        }
    }
    let codec = CursorCodec::<LargeKey>::new(&"a", &order(SortDirection::Asc)).unwrap();
    assert!(codec.encode(&LargeKey("x".repeat(4096))).is_err());
}

#[test]
fn unordered_duplicate_overfetched_or_overlapping_rows_are_server_errors() {
    let codec = codec("a");
    let k = |id| Key { price: 10, id };
    for rows in [
        vec![k(2), k(1)],
        vec![k(1), k(1)],
        vec![k(1), k(2), k(3), k(4)],
    ] {
        let error =
            CursorPage::from_overfetch(rows, &first(2, &codec), &codec, Clone::clone, Ord::cmp)
                .unwrap_err();
        assert_eq!(
            error.into_response().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
    let after = codec.encode(&k(3)).unwrap();
    let request = CursorQuery {
        limit: 2,
        after: Some(after),
    }
    .resolve(&codec)
    .unwrap();
    assert!(
        CursorPage::from_overfetch(vec![k(3), k(4)], &request, &codec, Clone::clone, Ord::cmp)
            .is_err()
    );
    assert!(
        CursorPage::from_overfetch(vec![k(2)], &request, &codec, Clone::clone, Ord::cmp).is_err()
    );
    assert!(CursorPage::from_overfetch(
        vec![k(4), k(5), k(5)],
        &request,
        &codec,
        Clone::clone,
        Ord::cmp
    )
    .is_err());
    assert!(CursorPage::from_overfetch(
        vec![k(0)],
        &first(2, &codec),
        &codec,
        Clone::clone,
        Ord::cmp
    )
    .is_err());
    assert!(CursorPage::from_overfetch(
        vec![k(1)],
        &first(2, &codec),
        &super_codec(),
        Clone::clone,
        Ord::cmp
    )
    .is_err());
}
fn super_codec() -> CursorCodec<Key> {
    codec("different-scope")
}

#[test]
fn empty_exact_and_overfetched_pages_have_precise_continuation_evidence() {
    let codec = codec("a");
    let request = first(1, &codec);
    for rows in [vec![], vec![Key { price: 1, id: 1 }]] {
        assert!(
            CursorPage::from_overfetch(rows, &request, &codec, Clone::clone, Ord::cmp)
                .unwrap()
                .next_cursor
                .is_none()
        );
    }
    let page = CursorPage::from_overfetch(
        vec![Key { price: 1, id: 1 }, Key { price: 1, id: 2 }],
        &request,
        &codec,
        Clone::clone,
        Ord::cmp,
    )
    .unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.next_cursor.is_some());
}

#[test]
fn query_limits_fail_before_fetch_and_offset_never_exceeds_its_boundary() {
    let codec = codec("a");
    for limit in [0, 201, u32::MAX] {
        assert!(CursorQuery { limit, after: None }.resolve(&codec).is_err());
        assert!(PageQuery { limit, offset: 0 }.fetch_limit().is_err());
    }
    assert_eq!(first(200, &codec).fetch_limit(), 201);
    assert_eq!(
        PageQuery {
            limit: 200,
            offset: 0
        }
        .fetch_limit()
        .unwrap(),
        201
    );
    assert!(serde_json::from_value::<CursorQuery>(json!({"limit":-1})).is_err());
    assert!(serde_json::from_value::<CursorQuery>(json!({"offset":1})).is_err());
    assert_eq!(
        serde_json::from_value::<CursorQuery>(json!({}))
            .unwrap()
            .limit,
        50
    );
    assert!(Page::from_overfetch(
        vec![1],
        PageQuery {
            limit: 1,
            offset: u64::MAX
        }
    )
    .is_err());
    let page = Page::from_overfetch(
        vec![1, 2],
        PageQuery {
            limit: 1,
            offset: MAX_PAGE_OFFSET,
        },
    )
    .unwrap();
    assert!(page.next_offset.is_none());
    let page = Page::from_overfetch(
        vec![1, 2],
        PageQuery {
            limit: 1,
            offset: MAX_PAGE_OFFSET - 1,
        },
    )
    .unwrap();
    assert_eq!(page.next_offset, Some(MAX_PAGE_OFFSET));
    assert!(Page::from_overfetch(
        vec![1, 2, 3],
        PageQuery {
            limit: 1,
            offset: 0
        }
    )
    .is_err());
}

#[test]
fn stable_sort_rejects_duplicate_fields_and_requires_room_for_unique_key() {
    let unique = SortTerm::new(Field::Id, SortDirection::Asc);
    assert_eq!(
        StableSort::new(vec![], unique.clone())
            .unwrap()
            .unique()
            .field,
        Field::Id
    );
    assert!(StableSort::new(vec![unique.clone()], unique.clone()).is_err());
    let price = SortTerm::new(Field::Price, SortDirection::Asc);
    assert!(StableSort::new(vec![price.clone(), price.clone()], unique.clone()).is_err());
    let name = SortTerm::new(Field::Name, SortDirection::Asc);
    let created = SortTerm::new(Field::Created, SortDirection::Desc);
    let updated = SortTerm::new(Field::Updated, SortDirection::Desc);
    assert!(StableSort::new(
        vec![price.clone(), name.clone(), created.clone()],
        unique.clone()
    )
    .is_ok());
    assert!(StableSort::new(vec![price, name, created, updated], unique).is_err());
    assert!(serde_json::from_value::<SortTerm<Field>>(
        json!({"field":"unknown","direction":"asc"})
    )
    .is_err());
    assert!(serde_json::from_value::<SortTerm<Field>>(
        json!({"field":"id","direction":"sideways"})
    )
    .is_err());
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "field",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum ProductFilter {
    MinPrice(u32),
    Name(String),
}
impl Validate for ProductFilter {
    fn validate(&self) -> ApiResult<()> {
        match self {
            Self::MinPrice(value) if *value <= 1_000_000 => Ok(()),
            Self::Name(value) if !value.is_empty() && value.len() <= 64 => Ok(()),
            _ => Err(ApiError::invalid("invalid product filter")),
        }
    }
}
impl TypedFilter for ProductFilter {
    type Key = Field;
    fn key(&self) -> Field {
        match self {
            Self::MinPrice(_) => Field::Price,
            Self::Name(_) => Field::Name,
        }
    }
}

#[test]
fn typed_filters_reject_unknown_variants_duplicates_and_invalid_values() {
    let valid = FilterSet::new(vec![
        ProductFilter::MinPrice(10),
        ProductFilter::Name("a".into()),
    ])
    .unwrap();
    assert_eq!(valid.filters().len(), 2);
    let roundtrip: FilterSet<ProductFilter> =
        serde_json::from_value(serde_json::to_value(&valid).unwrap()).unwrap();
    assert_eq!(roundtrip.filters().len(), 2);
    assert!(FilterSet::new(vec![ProductFilter::MinPrice(1), ProductFilter::MinPrice(2)]).is_err());
    assert!(FilterSet::new(vec![ProductFilter::MinPrice(1); MAX_FILTERS + 1]).is_err());
    for input in [
        json!([{"field":"unknown","value":1}]),
        json!([{"field":"name","value":""}]),
        json!([{"field":"min_price","value":-1}]),
        json!([{"field":"min_price","value":1_000_001}]),
        json!([{"field":"name","value":"a"},{"field":"name","value":"b"}]),
        json!(vec![
            json!({"field":"min_price","value":1});
            MAX_FILTERS + 1
        ]),
    ] {
        assert!(serde_json::from_value::<FilterSet<ProductFilter>>(input).is_err());
    }
    assert!(FilterSet::<ProductFilter>::default().filters().is_empty());
}

#[cfg(feature = "macros")]
#[test]
fn query_schemas_advertise_the_same_public_bounds() {
    let cursor = apikit_rs::request_schema::<CursorQuery>();
    assert_eq!(cursor["properties"]["limit"]["minimum"], 1);
    assert_eq!(cursor["properties"]["limit"]["maximum"], 200);
    let offset = apikit_rs::request_schema::<PageQuery>();
    assert_eq!(offset["properties"]["offset"]["maximum"], MAX_PAGE_OFFSET);
    let token = apikit_rs::request_schema::<CursorToken>();
    assert_eq!(token["maxLength"], MAX_CURSOR_BYTES);
    assert_eq!(token["pattern"], "^[A-Za-z0-9_-]+$");
}

#[test]
fn filter_count_bound_is_independent_of_duplicate_validation() {
    #[derive(Deserialize)]
    struct Number(u32);
    impl Validate for Number {
        fn validate(&self) -> ApiResult<()> {
            Ok(())
        }
    }
    impl TypedFilter for Number {
        type Key = u32;
        fn key(&self) -> u32 {
            self.0
        }
    }
    assert!(FilterSet::new((0..MAX_FILTERS as u32).map(Number).collect()).is_ok());
    assert!(FilterSet::new((0..=MAX_FILTERS as u32).map(Number).collect()).is_err());
    assert!(serde_json::from_value::<FilterSet<Number>>(json!(
        (0..MAX_FILTERS as u32).collect::<Vec<_>>()
    ))
    .is_ok());
    assert!(serde_json::from_value::<FilterSet<Number>>(json!(
        (0..=MAX_FILTERS as u32).collect::<Vec<_>>()
    ))
    .is_err());
}

#[tokio::test]
async fn cursor_queries_traverse_the_real_registry_router_and_reject_invalid_requests() {
    use apikit_rs::{
        axum::{
            body::{to_bytes, Body},
            http::Request,
            Json,
        },
        Access, Api, Endpoint, HttpMethod, ValidatedQuery,
    };
    use tower::ServiceExt;
    async fn list(
        ValidatedQuery(query): ValidatedQuery<CursorQuery>,
    ) -> ApiResult<Json<CursorPage<Key>>> {
        let codec = codec("tenant-a");
        let request = query.resolve(&codec)?;
        let rows = (1..=4)
            .map(|id| Key { price: 10, id })
            .filter(|key| request.after().is_none_or(|after| key > after))
            .take(request.fetch_limit() as usize)
            .collect();
        Ok(Json(CursorPage::from_overfetch(
            rows,
            &request,
            &codec,
            Clone::clone,
            Ord::cmp,
        )?))
    }
    let running = Api::new("pagination")
        .route(
            Endpoint::new(HttpMethod::Get, "/products", Access::Public, 200),
            list,
        )
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .uri("/products?limit=2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
    assert_eq!(body["items"][0]["id"], 1);
    assert_eq!(body["items"][1]["id"], 2);
    let next = body["next_cursor"].as_str().unwrap();
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .uri(format!("/products?limit=2&after={next}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
    assert_eq!(body["items"][0]["id"], 3);
    assert_eq!(body["items"][1]["id"], 4);
    assert!(body["next_cursor"].is_null());
    for (query, status) in [
        ("limit=0", StatusCode::UNPROCESSABLE_ENTITY),
        ("limit=201", StatusCode::UNPROCESSABLE_ENTITY),
        ("after=A", StatusCode::UNPROCESSABLE_ENTITY),
        ("after=bad%3D", StatusCode::BAD_REQUEST),
        ("offset=1", StatusCode::BAD_REQUEST),
    ] {
        let response = running
            .router()
            .oneshot(
                Request::builder()
                    .uri(format!("/products?{query}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        assert!(response.headers().contains_key("x-request-id"));
        assert_eq!(
            response.headers()["content-type"],
            "application/problem+json"
        );
    }
    running.shutdown().await.unwrap();
}
