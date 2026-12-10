use crate::{models::validate_identity, *};
use serde_json::Value;
use sqlx::PgConnection;

type ProductRow = (String, String, i32, i32);
type OrderRow = (String, String, i32, String, i32, i32);

fn product((id, name, price_minor, available): ProductRow) -> Product {
    Product {
        id,
        name,
        price_minor,
        available,
    }
}

fn validate_fetch_limit(limit: u32) -> Result<(), DomainError> {
    if !(1..=201).contains(&limit) {
        return Err(DomainError::Invalid(
            "fetch limit must be between 1 and 201",
        ));
    }
    Ok(())
}

fn encode_audit(record: &Value) -> Result<String, DomainError> {
    if !record.is_object() {
        return Err(DomainError::Invalid("audit record must be an object"));
    }
    let record = serde_json::to_string(record).map_err(|_| DomainError::Database)?;
    if record.len() > 16_384 {
        return Err(DomainError::Invalid("audit record is too large"));
    }
    Ok(record)
}

pub async fn get_product(
    connection: &mut PgConnection,
    tenant: &str,
    id: &str,
) -> Result<Product, DomainError> {
    validate_identity(tenant, None)?;
    validate_id(id)?;
    sqlx::query_as::<_, ProductRow>(
        "SELECT id, name, price_minor, available FROM products WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(connection)
    .await
    .map_err(|_| DomainError::Database)?
    .map(product)
    .ok_or(DomainError::NotFound)
}

pub async fn catalog_product(
    connection: &mut PgConnection,
    tenant: &str,
    id: &str,
) -> Result<CatalogProduct, DomainError> {
    validate_identity(tenant, None)?;
    validate_id(id)?;
    let (id, name, price_minor) = sqlx::query_as::<_, (String, String, i32)>(
        "SELECT id, name, price_minor FROM products WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(connection)
    .await
    .map_err(|_| DomainError::Database)?
    .ok_or(DomainError::NotFound)?;
    Ok(CatalogProduct {
        id,
        name,
        price_minor,
    })
}

/// SQL predicates and the complete key order agree with APIKit's app-supplied
/// comparator. UUID text columns use the deterministic PostgreSQL C collation.
pub async fn list_products(
    connection: &mut PgConnection,
    tenant: &str,
    min_price: Option<i32>,
    after: Option<&ProductKey>,
    descending: bool,
    fetch_limit: u32,
) -> Result<Vec<Product>, DomainError> {
    validate_identity(tenant, None)?;
    validate_fetch_limit(fetch_limit)?;
    if min_price.is_some_and(|value| !(0..=MAX_PRICE_MINOR).contains(&value)) {
        return Err(DomainError::Invalid(
            "minimum price is outside the allowed range",
        ));
    }
    if let Some(key) = after {
        key.validate()?;
    }
    let sql = if descending {
        "SELECT id, name, price_minor, available FROM products
         WHERE tenant_id = $1 AND ($2::integer IS NULL OR price_minor >= $2)
           AND ($3::integer IS NULL OR (price_minor, id) < ($3, $4))
         ORDER BY price_minor DESC, id DESC LIMIT $5"
    } else {
        "SELECT id, name, price_minor, available FROM products
         WHERE tenant_id = $1 AND ($2::integer IS NULL OR price_minor >= $2)
           AND ($3::integer IS NULL OR (price_minor, id) > ($3, $4))
         ORDER BY price_minor ASC, id ASC LIMIT $5"
    };
    let rows = sqlx::query_as::<_, ProductRow>(sql)
        .bind(tenant)
        .bind(min_price)
        .bind(after.map(|key| key.price_minor))
        .bind(after.map(|key| key.id.as_str()))
        .bind(i64::from(fetch_limit))
        .fetch_all(connection)
        .await
        .map_err(|_| DomainError::Database)?;
    Ok(rows.into_iter().map(product).collect())
}

/// The caller MUST roll back on every error. Claim, inventory, order lines and
/// the already-redacted audit record commit as one PostgreSQL transaction.
///
/// PostgreSQL's unique constraint serializes identical scoped keys even after
/// Redis loss/restart. It is a business ledger, not an HTTP replay cache or an
/// automatic retry policy. Do not retry an uncertain commit with a new key.
pub async fn create_order(
    connection: &mut PgConnection,
    tenant: &str,
    actor: &str,
    request_key: &str,
    input: &CreateOrder,
    audit_payload: &Value,
) -> Result<Order, DomainError> {
    validate_identity(tenant, Some(actor))?;
    validate_request_key(request_key)?;
    let canonical_request = input.canonical_request()?;
    let audit = encode_audit(audit_payload)?;
    let id = uuid::Uuid::new_v4().to_string();
    let inserted = sqlx::query(
        "INSERT INTO orders (tenant_id, id, principal_id, request_key, canonical_request, status, total_minor)
         VALUES ($1, $2, $3, $4, $5, 'pending', 0)
         ON CONFLICT (tenant_id, principal_id, request_key) DO NOTHING",
    )
    .bind(tenant)
    .bind(&id)
    .bind(actor)
    .bind(request_key)
    .bind(&canonical_request)
    .execute(&mut *connection)
    .await
    .map_err(|_| DomainError::Database)?
    .rows_affected();
    if inserted == 0 {
        let (existing_id, existing_request) = sqlx::query_as::<_, (String, String)>(
            "SELECT id, canonical_request FROM orders
             WHERE tenant_id = $1 AND principal_id = $2 AND request_key = $3 AND status = 'confirmed'",
        )
        .bind(tenant)
        .bind(actor)
        .bind(request_key)
        .fetch_optional(&mut *connection)
        .await
        .map_err(|_| DomainError::Database)?
        .ok_or(DomainError::Database)?;
        if canonical_request != existing_request {
            return Err(DomainError::IdempotencyConflict);
        }
        return get_order(connection, tenant, &existing_id).await;
    }

    let mut inputs: Vec<_> = input.items.iter().collect();
    inputs.sort_unstable_by(|left, right| left.product_id.cmp(&right.product_id));
    let mut items = Vec::with_capacity(inputs.len());
    let mut total_minor = 0_i32;
    // Lock every product in one consistent order before applying any decrement.
    // This avoids cross-order lock inversion and validates a full multi-line order.
    for item in inputs {
        let (price, stock) = sqlx::query_as::<_, (i32, i32)>(
            "SELECT price_minor, available FROM products
             WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(tenant)
        .bind(&item.product_id)
        .fetch_optional(&mut *connection)
        .await
        .map_err(|_| DomainError::Database)?
        .ok_or(DomainError::NotFound)?;
        if stock < item.quantity {
            return Err(DomainError::InsufficientStock);
        }
        total_minor = price
            .checked_mul(item.quantity)
            .and_then(|line| total_minor.checked_add(line))
            .ok_or(DomainError::Invalid(
                "order total exceeds the supported minor-unit range",
            ))?;
        items.push(OrderLine {
            product_id: item.product_id.clone(),
            quantity: item.quantity,
            unit_price_minor: price,
        });
    }
    for item in &items {
        let changed = sqlx::query(
            "UPDATE products SET available = available - $3
             WHERE tenant_id = $1 AND id = $2 AND available >= $3",
        )
        .bind(tenant)
        .bind(&item.product_id)
        .bind(item.quantity)
        .execute(&mut *connection)
        .await
        .map_err(|_| DomainError::Database)?
        .rows_affected();
        if changed != 1 {
            return Err(DomainError::InsufficientStock);
        }
        sqlx::query(
            "INSERT INTO order_lines (tenant_id, order_id, product_id, quantity, unit_price_minor)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(tenant)
        .bind(&id)
        .bind(&item.product_id)
        .bind(item.quantity)
        .bind(item.unit_price_minor)
        .execute(&mut *connection)
        .await
        .map_err(|_| DomainError::Database)?;
    }
    sqlx::query(
        "UPDATE orders SET status = 'confirmed', total_minor = $3 WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(&id)
    .bind(total_minor)
    .execute(&mut *connection)
    .await
    .map_err(|_| DomainError::Database)?;
    append_audit(connection, tenant, actor, "order.created", &id, &audit).await?;
    Ok(Order {
        id,
        status: "confirmed".into(),
        total_minor,
        items,
    })
}

fn orders_from_rows(rows: Vec<OrderRow>) -> Vec<Order> {
    let mut orders: Vec<Order> = Vec::new();
    for (id, status, total_minor, product_id, quantity, unit_price_minor) in rows {
        let item = OrderLine {
            product_id,
            quantity,
            unit_price_minor,
        };
        if let Some(order) = orders.last_mut().filter(|order| order.id == id) {
            order.items.push(item);
        } else {
            orders.push(Order {
                id,
                status,
                total_minor,
                items: vec![item],
            });
        }
    }
    orders
}

pub async fn get_order(
    connection: &mut PgConnection,
    tenant: &str,
    id: &str,
) -> Result<Order, DomainError> {
    validate_identity(tenant, None)?;
    validate_id(id)?;
    let rows = sqlx::query_as::<_, OrderRow>(
        "SELECT o.id, o.status, o.total_minor, l.product_id, l.quantity, l.unit_price_minor
         FROM orders o JOIN order_lines l ON (l.tenant_id, l.order_id) = (o.tenant_id, o.id)
         WHERE o.tenant_id = $1 AND o.id = $2 AND o.status = 'confirmed'
         ORDER BY o.id, l.product_id",
    )
    .bind(tenant)
    .bind(id)
    .fetch_all(connection)
    .await
    .map_err(|_| DomainError::Database)?;
    orders_from_rows(rows).pop().ok_or(DomainError::NotFound)
}

pub async fn list_orders(
    connection: &mut PgConnection,
    tenant: &str,
    after: Option<&str>,
    fetch_limit: u32,
) -> Result<Vec<Order>, DomainError> {
    validate_identity(tenant, None)?;
    validate_fetch_limit(fetch_limit)?;
    if let Some(id) = after {
        validate_id(id)?;
    }
    let rows = sqlx::query_as::<_, OrderRow>(
        "WITH page AS (
           SELECT id, tenant_id, status, total_minor FROM orders
           WHERE tenant_id = $1 AND status = 'confirmed' AND ($2::text IS NULL OR id > $2)
           ORDER BY id LIMIT $3
         )
         SELECT o.id, o.status, o.total_minor, l.product_id, l.quantity, l.unit_price_minor
         FROM page o JOIN order_lines l ON (l.tenant_id, l.order_id) = (o.tenant_id, o.id)
         ORDER BY o.id, l.product_id",
    )
    .bind(tenant)
    .bind(after)
    .bind(i64::from(fetch_limit))
    .fetch_all(connection)
    .await
    .map_err(|_| DomainError::Database)?;
    Ok(orders_from_rows(rows))
}

/// A successful adjustment and its audit entry are one caller-owned transaction.
pub async fn adjust_stock(
    connection: &mut PgConnection,
    tenant: &str,
    actor: &str,
    id: &str,
    delta: i32,
    audit_payload: &Value,
) -> Result<Product, DomainError> {
    validate_identity(tenant, Some(actor))?;
    validate_id(id)?;
    AdjustStock { delta }.validate()?;
    let audit = encode_audit(audit_payload)?;
    let existing = sqlx::query_as::<_, ProductRow>(
        "SELECT id, name, price_minor, available FROM products
         WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(&mut *connection)
    .await
    .map_err(|_| DomainError::Database)?
    .ok_or(DomainError::NotFound)?;
    let mut result = product(existing);
    let available = result
        .available
        .checked_add(delta)
        .ok_or(DomainError::Database)?;
    if available < 0 {
        return Err(DomainError::InsufficientStock);
    }
    if available > MAX_STOCK {
        return Err(DomainError::Invalid("stock exceeds the supported range"));
    }
    sqlx::query("UPDATE products SET available = $3 WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(id)
        .bind(available)
        .execute(&mut *connection)
        .await
        .map_err(|_| DomainError::Database)?;
    append_audit(connection, tenant, actor, "inventory.adjusted", id, &audit).await?;
    result.available = available;
    Ok(result)
}

async fn append_audit(
    connection: &mut PgConnection,
    tenant: &str,
    actor: &str,
    action: &str,
    resource_id: &str,
    record: &str,
) -> Result<(), DomainError> {
    sqlx::query(
        "INSERT INTO audit_records (tenant_id, id, principal_id, action, resource_id, record)
         VALUES ($1, $2, $3, $4, $5, $6::jsonb)",
    )
    .bind(tenant)
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(actor)
    .bind(action)
    .bind(resource_id)
    .bind(record)
    .execute(connection)
    .await
    .map_err(|_| DomainError::Database)?;
    Ok(())
}

pub async fn list_audit(
    connection: &mut PgConnection,
    tenant: &str,
    after: Option<&str>,
    fetch_limit: u32,
) -> Result<Vec<AuditEntry>, DomainError> {
    validate_identity(tenant, None)?;
    validate_fetch_limit(fetch_limit)?;
    if let Some(id) = after {
        validate_id(id)?;
    }
    let rows = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT id, action, resource_id, record::text FROM audit_records
         WHERE tenant_id = $1 AND ($2::text IS NULL OR id > $2) ORDER BY id LIMIT $3",
    )
    .bind(tenant)
    .bind(after)
    .bind(i64::from(fetch_limit))
    .fetch_all(connection)
    .await
    .map_err(|_| DomainError::Database)?;
    rows.into_iter()
        .map(|(id, action, resource_id, record)| {
            let record = serde_json::from_str(&record).map_err(|_| DomainError::Database)?;
            Ok(AuditEntry {
                id,
                action,
                resource_id,
                record,
            })
        })
        .collect()
}
