use crate::{
    auth::Principal,
    error::Problem,
    middleware::RequestMeta,
    pagination::{Cursor, ListQuery, Page, ProductQuery},
    state::State as AppState,
    traffic::{digest, now_ms, RequestKey},
};
use axum::{
    extract::{Path, Query, State},
    http::{header, StatusCode},
    Extension, Json,
};
use orders_domain::{
    AdjustStock, AuditEntry, CatalogProduct, CreateOrder, Order, Product, ProductKey,
};
use std::sync::Arc;

pub async fn products(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<ProductQuery>,
) -> Result<Json<Page<Product>>, Problem> {
    if query.min_price.is_some_and(|price| price < 0) {
        return Err(Problem::invalid());
    }
    let scope = serde_json::json!({"route":"products/v1", "tenant":principal.tenant, "minimum_price":query.min_price, "sort":query.sort});
    let cursor = Cursor::<ProductKey>::new(query.limit, query.cursor.as_deref(), scope)?;
    if let Some(key) = &cursor.after {
        validate_id(&key.id)?;
        if key.price_minor < 0 {
            return Err(Problem::invalid());
        }
    }
    let after = cursor.after.clone();
    let descending = query.sort.descending();
    let items = state
        .transaction(move |connection| {
            Box::pin(async move {
                orders_domain::list_products(
                    connection,
                    principal.tenant,
                    query.min_price,
                    after.as_ref(),
                    descending,
                    query.limit + 1,
                )
                .await
            })
        })
        .await?;
    Ok(Json(cursor.page(
        items,
        |product| ProductKey {
            price_minor: product.price_minor,
            id: product.id.clone(),
        },
        |left, right| {
            if descending {
                right.cmp(left)
            } else {
                left.cmp(right)
            }
        },
    )?))
}
pub async fn product(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<Json<Product>, Problem> {
    validate_id(&id)?;
    let product = state
        .transaction(move |connection| {
            Box::pin(
                async move { orders_domain::get_product(connection, principal.tenant, &id).await },
            )
        })
        .await?;
    Ok(Json(product))
}
pub async fn catalog(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<Json<CatalogProduct>, Problem> {
    validate_id(&id)?;
    let key = format!(
        "{}:catalog:{}",
        state.namespace,
        digest(&[principal.tenant.as_bytes(), id.as_bytes()])
    );
    if let Some(bytes) = state.catalog.get(&key).await {
        return serde_json::from_slice(&bytes)
            .map(Json)
            .map_err(|_| Problem::unavailable());
    }
    let _slot = state
        .redis_slots
        .try_acquire()
        .map_err(|_| Problem::unavailable())?;
    let mut connection = state.redis.get_multiplexed_async_connection().await?;
    let stored: Option<Vec<u8>> = redis::cmd("GET")
        .arg(&key)
        .query_async(&mut connection)
        .await?;
    if let Some(bytes) = stored {
        if bytes.len() > 16384 {
            return Err(Problem::unavailable());
        }
        let value = serde_json::from_slice(&bytes).map_err(|_| Problem::unavailable())?;
        // An L2 hit is not promoted: its remaining TTL is not renewed by L1.
        return Ok(Json(value));
    }
    let product = state
        .transaction(move |database| {
            Box::pin(async move {
                orders_domain::catalog_product(database, principal.tenant, &id).await
            })
        })
        .await?;
    let bytes = serde_json::to_vec(&product).map_err(|_| Problem::unavailable())?;
    let _: () = redis::cmd("SET")
        .arg(&key)
        .arg(&bytes)
        .arg("EX")
        .arg(30)
        .query_async(&mut connection)
        .await?;
    state.catalog.insert(key, bytes).await;
    Ok(Json(product))
}
pub async fn orders(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Page<Order>>, Problem> {
    if !(1..=20).contains(&query.limit) {
        return Err(Problem::invalid());
    }
    let cursor = Cursor::<String>::new(
        query.limit,
        query.cursor.as_deref(),
        serde_json::json!({"route":"orders/v1","tenant":principal.tenant}),
    )?;
    if let Some(after) = &cursor.after {
        validate_id(after)?;
    }
    let after = cursor.after.clone();
    let items = state
        .transaction(move |connection| {
            Box::pin(async move {
                orders_domain::list_orders(
                    connection,
                    principal.tenant,
                    after.as_deref(),
                    query.limit + 1,
                )
                .await
            })
        })
        .await?;
    Ok(Json(cursor.page(
        items,
        |order| order.id.clone(),
        Ord::cmp,
    )?))
}
pub async fn order(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<Json<Order>, Problem> {
    validate_id(&id)?;
    let order = state
        .transaction(move |connection| {
            Box::pin(
                async move { orders_domain::get_order(connection, principal.tenant, &id).await },
            )
        })
        .await?;
    Ok(Json(order))
}
pub async fn create_order(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Extension(meta): Extension<RequestMeta>,
    Extension(key): Extension<RequestKey>,
    Json(input): Json<CreateOrder>,
) -> Result<(StatusCode, Json<Order>), Problem> {
    input.validate()?;
    let actor = actor_key(&principal);
    let audit = audit(&meta, "order.created", "order")?;
    let order = state
        .transaction(move |connection| {
            Box::pin(async move {
                orders_domain::create_order(
                    connection,
                    principal.tenant,
                    &actor,
                    &key.0,
                    &input,
                    &audit,
                )
                .await
            })
        })
        .await?;
    Ok((StatusCode::CREATED, Json(order)))
}
pub async fn adjust(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Extension(meta): Extension<RequestMeta>,
    Path(id): Path<String>,
    Json(input): Json<AdjustStock>,
) -> Result<Json<Product>, Problem> {
    validate_id(&id)?;
    input.validate()?;
    let actor = actor_key(&principal);
    let audit = audit(&meta, "inventory.adjusted", "inventory")?;
    let product = state
        .transaction(move |connection| {
            Box::pin(async move {
                orders_domain::adjust_stock(
                    connection,
                    principal.tenant,
                    &actor,
                    &id,
                    input.delta,
                    &audit,
                )
                .await
            })
        })
        .await?;
    Ok(Json(product))
}
pub async fn audits(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Page<AuditEntry>>, Problem> {
    if !(1..=20).contains(&query.limit) {
        return Err(Problem::invalid());
    }
    let cursor = Cursor::<String>::new(
        query.limit,
        query.cursor.as_deref(),
        serde_json::json!({"route":"audit/v1","tenant":principal.tenant}),
    )?;
    if let Some(after) = &cursor.after {
        validate_id(after)?;
    }
    let after = cursor.after.clone();
    let items = state
        .transaction(move |connection| {
            Box::pin(async move {
                orders_domain::list_audit(
                    connection,
                    principal.tenant,
                    after.as_deref(),
                    query.limit + 1,
                )
                .await
            })
        })
        .await?;
    Ok(Json(cursor.page(
        items,
        |entry| entry.id.clone(),
        Ord::cmp,
    )?))
}
pub async fn metrics(
    State(state): State<Arc<AppState>>,
) -> ([(header::HeaderName, &'static str); 1], String) {
    (
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        state.metrics.render(),
    )
}
pub async fn ready(State(state): State<Arc<AppState>>) -> Result<Json<serde_json::Value>, Problem> {
    state.ready().await?;
    Ok(Json(serde_json::json!({"status":"ready"})))
}
fn validate_id(id: &str) -> Result<(), Problem> {
    if uuid::Uuid::parse_str(id).is_ok_and(|value| value.to_string() == id) {
        Ok(())
    } else {
        Err(Problem::invalid())
    }
}
fn actor_key(principal: &Principal) -> String {
    digest(&[
        b"apikit-principal-v1",
        b"orders-reference",
        principal.subject.as_bytes(),
    ])
}
fn audit(
    meta: &RequestMeta,
    action: &str,
    resource_kind: &str,
) -> Result<serde_json::Value, Problem> {
    Ok(serde_json::json!({
        "record_version":1, "event_id":uuid::Uuid::new_v4().simple().to_string(),
        "observed_unix_ms":now_ms()?, "actor_kind":"service", "actor_id":"[REDACTED]",
        "tenant_id":"[REDACTED]", "action":action, "resource_kind":resource_kind,
        "resource_id":null, "outcome":"succeeded",
        "correlation":{"trace_id":meta.trace_id,"span_id":meta.span_id}
    }))
}
