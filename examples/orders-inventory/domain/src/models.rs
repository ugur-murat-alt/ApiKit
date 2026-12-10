use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt};

pub const MAX_ITEMS: usize = 20;
pub const MAX_QUANTITY: i32 = 1_000;
pub const MAX_STOCK: i32 = 1_000_000;
pub const MAX_PRICE_MINOR: i32 = 1_000_000;

/// Stable public failures; native database errors never become response details.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DomainError {
    Invalid(&'static str),
    NotFound,
    InsufficientStock,
    IdempotencyConflict,
    Database,
}

impl fmt::Display for DomainError {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str(match self {
            Self::Invalid(message) => message,
            Self::NotFound => "resource not found",
            Self::InsufficientStock => "insufficient stock",
            Self::IdempotencyConflict => "request key already has different order items",
            Self::Database => "database operation failed",
        })
    }
}

impl std::error::Error for DomainError {}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Product {
    pub id: String,
    pub name: String,
    #[schemars(range(min = 1, max = 1_000_000))]
    pub price_minor: i32,
    #[schemars(range(min = 0, max = 1_000_000))]
    pub available: i32,
}

/// Metadata is immutable in this example; mutable stock is intentionally absent.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CatalogProduct {
    pub id: String,
    pub name: String,
    #[schemars(range(min = 1, max = 1_000_000))]
    pub price_minor: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct ProductKey {
    #[schemars(range(min = 1, max = 1_000_000))]
    pub price_minor: i32,
    pub id: String,
}

impl ProductKey {
    pub fn validate(&self) -> Result<(), DomainError> {
        validate_id(&self.id)?;
        if !(1..=MAX_PRICE_MINOR).contains(&self.price_minor) {
            return Err(DomainError::Invalid("price is outside the allowed range"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OrderItemInput {
    pub product_id: String,
    #[schemars(range(min = 1, max = 1_000))]
    pub quantity: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CreateOrder {
    #[schemars(length(min = 1, max = 20))]
    pub items: Vec<OrderItemInput>,
}

impl CreateOrder {
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.items.is_empty() || self.items.len() > MAX_ITEMS {
            return Err(DomainError::Invalid(
                "an order requires 1 to 20 distinct items",
            ));
        }
        let mut products = BTreeSet::new();
        for item in &self.items {
            validate_id(&item.product_id)?;
            if !(1..=MAX_QUANTITY).contains(&item.quantity) {
                return Err(DomainError::Invalid("quantity must be between 1 and 1000"));
            }
            if !products.insert(&item.product_id) {
                return Err(DomainError::Invalid("duplicate product in order"));
            }
        }
        Ok(())
    }

    /// The durable business key compares validated semantics, independent of
    /// JSON whitespace or line ordering. APIKit's transport fingerprint remains
    /// stricter: its separate replay record binds the original request bytes.
    pub fn canonical_request(&self) -> Result<String, DomainError> {
        self.validate()?;
        let mut normalized = self.clone();
        normalized
            .items
            .sort_unstable_by(|left, right| left.product_id.cmp(&right.product_id));
        serde_json::to_string(&normalized).map_err(|_| DomainError::Database)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OrderLine {
    pub product_id: String,
    #[schemars(range(min = 1, max = 1_000))]
    pub quantity: i32,
    #[schemars(range(min = 1, max = 1_000_000))]
    pub unit_price_minor: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Order {
    pub id: String,
    pub status: String,
    #[schemars(range(min = 1))]
    pub total_minor: i32,
    #[schemars(length(min = 1, max = 20))]
    pub items: Vec<OrderLine>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AdjustStock {
    #[schemars(range(min = -1_000_000, max = 1_000_000))]
    pub delta: i32,
}

impl AdjustStock {
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.delta == 0 || !(-MAX_STOCK..=MAX_STOCK).contains(&self.delta) {
            return Err(DomainError::Invalid(
                "stock delta must be nonzero and bounded",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AuditEntry {
    pub id: String,
    pub action: String,
    pub resource_id: String,
    /// Only policy-redacted records produced by the application audit adapter
    /// are accepted by mutation handlers. Relational tenant scope stays separate.
    pub record: serde_json::Value,
}

pub fn validate_id(value: &str) -> Result<(), DomainError> {
    let id = uuid::Uuid::parse_str(value)
        .map_err(|_| DomainError::Invalid("identifier must be a canonical UUID"))?;
    if value != id.hyphenated().to_string() {
        return Err(DomainError::Invalid("identifier must be a canonical UUID"));
    }
    Ok(())
}

pub fn validate_request_key(value: &str) -> Result<(), DomainError> {
    if value.is_empty() || value.len() > 128 || !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(DomainError::Invalid(
            "Idempotency-Key must contain 1 to 128 visible ASCII bytes",
        ));
    }
    Ok(())
}

pub(crate) fn validate_identity(tenant: &str, actor: Option<&str>) -> Result<(), DomainError> {
    let visible = |value: &str, max| {
        !value.is_empty() && value.len() <= max && value.bytes().all(|b| b.is_ascii_graphic())
    };
    if !visible(tenant, 128) || actor.is_some_and(|value| !visible(value, 256)) {
        return Err(DomainError::Invalid("invalid verified identity"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u8, quantity: i32) -> OrderItemInput {
        OrderItemInput {
            product_id: format!("00000000-0000-4000-8000-{id:012}"),
            quantity,
        }
    }

    #[test]
    fn canonical_business_key_ignores_line_order_but_preserves_quantity() {
        let input = CreateOrder {
            items: vec![item(2, 1), item(1, 2)],
        };
        let reversed = CreateOrder {
            items: vec![item(1, 2), item(2, 1)],
        };
        let changed = CreateOrder {
            items: vec![item(1, 3), item(2, 1)],
        };
        assert_eq!(
            input.canonical_request().unwrap(),
            reversed.canonical_request().unwrap()
        );
        assert_ne!(
            input.canonical_request().unwrap(),
            changed.canonical_request().unwrap()
        );
    }

    #[test]
    fn invalid_orders_never_reach_database() {
        for items in [
            vec![],
            vec![item(1, 0)],
            vec![item(1, 1001)],
            vec![item(1, 1), item(1, 2)],
            vec![item(1, 1); 21],
        ] {
            assert!(CreateOrder { items }.validate().is_err());
        }
        assert!(validate_request_key(" ").is_err());
        assert!(validate_request_key(&"a".repeat(129)).is_err());
        assert!(AdjustStock { delta: 0 }.validate().is_err());
        assert!(validate_id("00000000000040008000000000000001").is_err());
    }

    #[test]
    fn unknown_order_fields_are_rejected() {
        let input = r#"{"items":[{"product_id":"00000000-0000-4000-8000-000000000001","quantity":1}],"tenant":"other"}"#;
        assert!(serde_json::from_str::<CreateOrder>(input).is_err());
    }
}
