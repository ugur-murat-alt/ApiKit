//! OpenAPI 3.1 export from the registered endpoint inventory. Handler types are
//! not reflected automatically; explicit schemas are the source of schema detail.
use crate::{Access, Api, AppError, Endpoint};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, Serialize)]
pub struct Contract {
    pub operation_id: Option<String>,
    pub summary: Option<String>,
    pub request_schema: Option<Value>,
    pub response_schema: Option<Value>,
    pub path_parameters: BTreeMap<String, Value>,
    pub deprecated: bool,
}
impl Contract {
    pub fn operation(mut self, id: impl Into<String>, summary: impl Into<String>) -> Self {
        self.operation_id = Some(id.into());
        self.summary = Some(summary.into());
        self
    }
    pub fn request_json(mut self, schema: Value) -> Self {
        self.request_schema = Some(schema);
        self
    }
    pub fn response_json(mut self, schema: Value) -> Self {
        self.response_schema = Some(schema);
        self
    }
    pub fn path_parameter(mut self, name: impl Into<String>, schema: Value) -> Self {
        self.path_parameters.insert(name.into(), schema);
        self
    }
    pub fn deprecated(mut self) -> Self {
        self.deprecated = true;
        self
    }
}
fn captures(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
        .filter_map(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
}
fn schema_shape(schema: &Value) -> bool {
    schema.is_object() || schema.is_boolean()
}

pub(crate) fn check_contracts(
    endpoints: impl IntoIterator<Item = Endpoint>,
) -> Result<(), AppError> {
    let mut ids = BTreeSet::new();
    for endpoint in endpoints {
        let contract = &endpoint.contract;
        if let Some(id) = &contract.operation_id {
            if id.trim().is_empty() || !ids.insert(id.clone()) {
                return Err(AppError::Invalid("empty or duplicate operation ID".into()));
            }
        }
        let names: BTreeSet<_> = captures(&endpoint.path).collect();
        if contract
            .path_parameters
            .iter()
            .any(|(name, schema)| !names.contains(name.as_str()) || !schema_shape(schema))
            || contract
                .request_schema
                .as_ref()
                .is_some_and(|v| !schema_shape(v))
            || contract
                .response_schema
                .as_ref()
                .is_some_and(|v| !schema_shape(v))
        {
            return Err(AppError::Invalid(format!(
                "invalid contract schema for {}",
                endpoint.path
            )));
        }
        if endpoint.success == 204 && contract.response_schema.is_some() {
            return Err(AppError::Invalid(
                "204 response cannot declare a JSON body".into(),
            ));
        }
    }
    Ok(())
}

impl Api {
    pub fn openapi(&self) -> Result<Value, AppError> {
        self.check()?;
        let mut paths = Map::new();
        for endpoint in self.endpoints() {
            let contract = &endpoint.contract;
            let mut operation = Map::new();
            if let Some(id) = &contract.operation_id {
                operation.insert("operationId".into(), json!(id));
            }
            if let Some(summary) = &contract.summary {
                operation.insert("summary".into(), json!(summary));
            }
            if contract.deprecated {
                operation.insert("deprecated".into(), json!(true));
            }
            // Access metadata is not a standard OpenAPI security scheme. No
            // assumptions about the app's actual credential type are made.
            operation.insert("x-apikit-access".into(), json!(endpoint.access));
            if let Some(policy) = &endpoint.policy {
                operation.insert("x-apikit-policy".into(), json!(policy));
            }
            let params: Vec<_> = captures(&endpoint.path)
                .map(|name| {
                    let schema = contract
                        .path_parameters
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    json!({"name": name, "in": "path", "required": true, "schema": schema})
                })
                .collect();
            if !params.is_empty() {
                operation.insert("parameters".into(), json!(params));
            }
            if let Some(schema) = &contract.request_schema {
                operation.insert(
                    "requestBody".into(),
                    json!({"required": true, "content": {"application/json": {"schema": schema}}}),
                );
            }
            let mut success = json!({"description": "Declared success response"});
            if let Some(schema) = &contract.response_schema {
                success["content"] = json!({"application/json": {"schema": schema}});
            }
            let mut responses = Map::new();
            responses.insert(endpoint.success.to_string(), success);
            responses.insert("default".into(), json!({"description": "Other responses; managed errors use application/problem+json"}));
            if endpoint.access != Access::Public {
                // Applications choose the actual 401/403 behavior via Authorizer.
                operation.insert("x-apikit-protected".into(), json!(true));
            }
            operation.insert("responses".into(), Value::Object(responses));
            paths
                .entry(endpoint.path)
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .expect("path object")
                .insert(
                    endpoint.method.as_str().to_ascii_lowercase(),
                    Value::Object(operation),
                );
        }
        Ok(
            json!({"openapi": "3.1.0", "info": {"title": self.name(), "version": self.api_version()}, "paths": paths,
            "x-apikit-contract-status": "registered_metadata_only"}),
        )
    }
}
