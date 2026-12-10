use crate::{
    audit,
    database::{domain_error, transaction, unavailable},
    queries::*,
    resources::Services,
};
use apikit::{
    axum::{
        extract::FromRequestParts,
        http::{header, request::Parts},
        response::IntoResponse,
    },
    core::OperationContext,
    integrations::{
        cache::{CacheError, ScopedKey},
        OperationBudget,
    },
    prelude::*,
    telemetry::PrometheusExporter,
    TraceContext,
};
use orders_domain::{AdjustStock, AuditEntry, CatalogProduct, CreateOrder, Order, Product};
use std::sync::{Arc, Mutex};

/// Merely groups APIKit-installed extensions; this extractor never authenticates
/// a header, constructs a principal, or creates a fresh request deadline.
pub struct RequestData {
    pub principal: PrincipalContext,
    pub operation: OperationContext,
    pub trace: TraceContext,
}

impl<S: Send + Sync> FromRequestParts<S> for RequestData {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self {
            principal: parts
                .extensions
                .get::<PrincipalContext>()
                .cloned()
                .ok_or_else(ApiError::internal)?,
            operation: parts
                .extensions
                .get::<OperationContext>()
                .cloned()
                .ok_or_else(ApiError::internal)?,
            trace: parts
                .extensions
                .get::<TraceContext>()
                .cloned()
                .ok_or_else(ApiError::internal)?,
        })
    }
}

impl RequestData {
    fn tenant(&self) -> ApiResult<String> {
        self.principal
            .tenant()
            .map(|value| value.as_str().to_owned())
            .ok_or_else(ApiError::internal)
    }
    fn budget(&self, services: &Services) -> ApiResult<OperationBudget> {
        OperationBudget::from_context(&self.operation)
            .with_sql_metrics(services.sql_metrics.clone())
            .map_err(|_| ApiError::internal())
    }
}

fn services(state: &AppState) -> ApiResult<Arc<Services>> {
    state
        .resources()
        .get::<Services>("application")
        .ok_or_else(ApiError::internal)
}

pub async fn products(
    State(state): State<AppState>,
    request: RequestData,
    ValidatedQuery(query): ValidatedQuery<ProductQuery>,
) -> ApiResult<Json<CursorPage<Product>>> {
    let services = services(&state)?;
    let tenant = request.tenant()?;
    let codec = product_codec(&tenant, &query)?;
    let page = CursorQuery {
        limit: query.limit,
        after: query.cursor,
    }
    .resolve(&codec)?;
    let after = page.after().map(|key| key.0.clone());
    let limit = page.fetch_limit();
    let direction = query.sort;
    let result = transaction(&services, &request.budget(&services)?, move |connection| {
        Box::pin(async move {
            orders_domain::list_products(
                connection,
                &tenant,
                query.min_price,
                after.as_ref(),
                direction == SortDirection::Desc,
                limit,
            )
            .await
        })
    })
    .await?;
    Ok(Json(CursorPage::from_overfetch(
        result,
        &page,
        &codec,
        product_key,
        |left, right| direction.apply(left.0.cmp(&right.0)),
    )?))
}

pub async fn product(
    State(state): State<AppState>,
    request: RequestData,
    Path(id): Path<String>,
) -> ApiResult<Json<Product>> {
    let services = services(&state)?;
    let tenant = request.tenant()?;
    transaction(&services, &request.budget(&services)?, move |connection| {
        Box::pin(async move { orders_domain::get_product(connection, &tenant, &id).await })
    })
    .await
    .map(Json)
}

pub async fn catalog(
    State(state): State<AppState>,
    request: RequestData,
    Path(id): Path<String>,
) -> ApiResult<Json<CatalogProduct>> {
    orders_domain::validate_id(&id).map_err(domain_error)?;
    let services = services(&state)?;
    let tenant = request.tenant()?;
    let key = ScopedKey::tenant(
        &services.settings.namespace,
        &tenant,
        &format!("catalog-v1:{id}"),
    )
    .map_err(|_| ApiError::internal())?;
    let budget = request.budget(&services)?;
    // CacheAside's loader error is intentionally untyped; retain a domain 404
    // without converting cache/backend uncertainty into a domain decision.
    let failure = Mutex::new(None);
    let value = services
        .catalog
        .get_or_load(&key, &budget, async {
            let loaded = transaction(&services, &budget, move |connection| {
                Box::pin(
                    async move { orders_domain::catalog_product(connection, &tenant, &id).await },
                )
            })
            .await;
            match loaded {
                Ok(value) => serde_json::to_vec(&value)
                    .map(Arc::<[u8]>::from)
                    .map_err(|_| CacheError::Load),
                Err(error) => {
                    *failure.lock().map_err(|_| CacheError::Load)? = Some(error);
                    Err(CacheError::Load)
                }
            }
        })
        .await;
    match value {
        Ok(value) => serde_json::from_slice(&value)
            .map(Json)
            .map_err(|_| ApiError::internal()),
        Err(CacheError::Load) => Err(failure
            .into_inner()
            .map_err(|_| ApiError::internal())?
            .unwrap_or_else(unavailable)),
        Err(_) => Err(unavailable()),
    }
}

/// The transport value and its OpenAPI header parameter share this definition.
#[derive(Clone)]
pub struct OrderKey(String);
impl HeaderSpec for OrderKey {
    const NAME: &'static str = "idempotency-key";
    const MAX_BYTES: usize = 128;
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string", "minLength":1, "maxLength":128, "pattern":"^[!-~]+$"})
    }
    fn parse(value: &str) -> Result<Self, HeaderValueError> {
        if value.is_empty() || !value.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
            return Err(HeaderValueError);
        }
        Ok(Self(value.to_owned()))
    }
    fn rejection(_: apikit::HeaderRejection) -> ApiError {
        // Retain the existing reference error code as metadata becomes complete.
        apikit::idempotency::IdempotencyError::InvalidKey.into()
    }
}

pub async fn create_order(
    State(state): State<AppState>,
    request: RequestData,
    RequestHeader(key): RequestHeader<OrderKey>,
    Json(input): Json<CreateOrder>,
) -> ApiResult<(StatusCode, Json<Order>)> {
    input.validate().map_err(domain_error)?;
    // Header validation precedes idempotency lookup, including replay. The
    // domain ledger retains exactly the same scoped business key.
    let key = key.0;
    let services = services(&state)?;
    let tenant = request.tenant()?;
    let actor = request.principal.identity().opaque_key();
    let audit = audit::prepare(
        &request.principal,
        "order.created",
        "order",
        &request.trace,
        &request.operation,
    )
    .await?;
    let order = transaction(&services, &request.budget(&services)?, move |connection| {
        Box::pin(async move {
            orders_domain::create_order(connection, &tenant, &actor, &key, &input, &audit).await
        })
    })
    .await?;
    Ok((StatusCode::CREATED, Json(order)))
}

pub async fn order(
    State(state): State<AppState>,
    request: RequestData,
    Path(id): Path<String>,
) -> ApiResult<Json<Order>> {
    let services = services(&state)?;
    let tenant = request.tenant()?;
    transaction(&services, &request.budget(&services)?, move |connection| {
        Box::pin(async move { orders_domain::get_order(connection, &tenant, &id).await })
    })
    .await
    .map(Json)
}

pub async fn orders(
    State(state): State<AppState>,
    request: RequestData,
    ValidatedQuery(query): ValidatedQuery<PageParams>,
) -> ApiResult<Json<CursorPage<Order>>> {
    let services = services(&state)?;
    let tenant = request.tenant()?;
    let codec = id_codec(&tenant, "orders-v1")?;
    let page = CursorQuery {
        limit: query.limit,
        after: query.cursor,
    }
    .resolve(&codec)?;
    let after = page.after().map(|key| key.0.clone());
    let limit = page.fetch_limit();
    let result = transaction(&services, &request.budget(&services)?, move |connection| {
        Box::pin(async move {
            orders_domain::list_orders(connection, &tenant, after.as_deref(), limit).await
        })
    })
    .await?;
    Ok(Json(CursorPage::from_overfetch(
        result,
        &page,
        &codec,
        |value| IdCursor(value.id.clone()),
        |a, b| a.0.cmp(&b.0),
    )?))
}

pub async fn adjust_stock(
    State(state): State<AppState>,
    request: RequestData,
    Path(id): Path<String>,
    Json(input): Json<AdjustStock>,
) -> ApiResult<Json<Product>> {
    input.validate().map_err(domain_error)?;
    let services = services(&state)?;
    let tenant = request.tenant()?;
    let actor = request.principal.identity().opaque_key();
    let audit = audit::prepare(
        &request.principal,
        "inventory.adjusted",
        "inventory",
        &request.trace,
        &request.operation,
    )
    .await?;
    transaction(&services, &request.budget(&services)?, move |connection| {
        Box::pin(async move {
            orders_domain::adjust_stock(connection, &tenant, &actor, &id, input.delta, &audit).await
        })
    })
    .await
    .map(Json)
}

pub async fn audit_log(
    State(state): State<AppState>,
    request: RequestData,
    ValidatedQuery(query): ValidatedQuery<PageParams>,
) -> ApiResult<Json<CursorPage<AuditEntry>>> {
    let services = services(&state)?;
    let tenant = request.tenant()?;
    let codec = id_codec(&tenant, "audit-v1")?;
    let page = CursorQuery {
        limit: query.limit,
        after: query.cursor,
    }
    .resolve(&codec)?;
    let after = page.after().map(|key| key.0.clone());
    let limit = page.fetch_limit();
    let result = transaction(&services, &request.budget(&services)?, move |connection| {
        Box::pin(async move {
            orders_domain::list_audit(connection, &tenant, after.as_deref(), limit).await
        })
    })
    .await?;
    Ok(Json(CursorPage::from_overfetch(
        result,
        &page,
        &codec,
        |value| IdCursor(value.id.clone()),
        |a, b| a.0.cmp(&b.0),
    )?))
}

pub async fn metrics(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    let services = services(&state)?;
    Ok((
        [(header::CONTENT_TYPE, PrometheusExporter::CONTENT_TYPE)],
        PrometheusExporter::new(services.metrics.clone()).render(),
    ))
}
