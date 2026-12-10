//! OpenAPI 3.1 export from the same inventory consumed by the HTTP runtime and CLI.
use crate::{Access, Api, AppError, Endpoint};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SecurityScheme {
    Bearer,
    ApiKeyHeader { name: String },
    OpenIdConnect { discovery_url: String },
}

impl SecurityScheme {
    fn key(&self) -> String {
        match self {
            Self::Bearer => "bearerAuth".into(),
            Self::ApiKeyHeader { name } => format!("apiKey_{}", name.to_ascii_lowercase()),
            Self::OpenIdConnect { .. } => "oidcAuth".into(),
        }
    }
    fn definition(&self) -> Value {
        match self {
            Self::Bearer => json!({"type":"http", "scheme":"bearer"}),
            Self::ApiKeyHeader { name } => {
                json!({"type":"apiKey", "in":"header", "name":name.to_ascii_lowercase()})
            }
            Self::OpenIdConnect { discovery_url } => {
                json!({"type":"openIdConnect", "openIdConnectUrl":discovery_url})
            }
        }
    }
    pub(crate) fn valid(&self) -> bool {
        match self {
            Self::Bearer => true,
            Self::ApiKeyHeader { name } => {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            }
            Self::OpenIdConnect { discovery_url } => {
                if discovery_url.len() > 2048 || discovery_url.contains('#') {
                    return false;
                }
                let Ok(uri) = discovery_url.parse::<axum::http::Uri>() else {
                    return false;
                };
                uri.scheme_str() == Some("https")
                    && uri.host().is_some_and(|host| !host.is_empty())
                    && uri
                        .authority()
                        .is_some_and(|authority| valid_discovery_authority(authority.as_str()))
                    && uri.query().is_none()
            }
        }
    }

    /// Header names are case-insensitive. A generic bearer declaration (including
    /// the existing endpoint macro) can be fulfilled by an OIDC bearer verifier;
    /// exported metadata is then resolved to that verifier's discovery scheme.
    /// Explicit provider metadata must identify the same runtime verifier.
    pub(crate) fn matches_runtime(&self, runtime: &Self) -> bool {
        match (self, runtime) {
            (Self::Bearer, Self::OpenIdConnect { .. }) => true,
            (Self::ApiKeyHeader { name }, Self::ApiKeyHeader { name: actual }) => {
                name.eq_ignore_ascii_case(actual)
            }
            _ => self == runtime,
        }
    }
}

fn valid_discovery_authority(raw: &str) -> bool {
    if raw.contains('@') {
        return false;
    }
    // Uri::port() can report None for an invalid explicit port. Check the raw
    // suffix so an out-of-range or empty port is never treated as absent.
    let port = if raw.starts_with('[') {
        let Some((_, suffix)) = raw.split_once(']') else {
            return false;
        };
        if suffix.is_empty() {
            None
        } else {
            let Some(port) = suffix.strip_prefix(':') else {
                return false;
            };
            Some(port)
        }
    } else {
        raw.split_once(':').map(|(_, port)| port)
    };
    !port.is_some_and(|value| {
        value.is_empty()
            || !value.bytes().all(|byte| byte.is_ascii_digit())
            || value.parse::<u16>().map_or(true, |port| port == 0)
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct ResponseContract {
    pub status: u16,
    pub content_type: String,
    pub schema: Value,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Contract {
    pub operation_id: Option<String>,
    pub summary: Option<String>,
    pub request_schema: Option<Value>,
    /// Backward-compatible JSON schema for Endpoint::success.
    pub response_schema: Option<Value>,
    pub path_parameters: BTreeMap<String, Value>,
    pub deprecated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_schema: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub responses: Vec<ResponseContract>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityScheme>,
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
    pub fn response(mut self, status: u16, content_type: impl Into<String>, schema: Value) -> Self {
        self.responses.push(ResponseContract {
            status,
            content_type: content_type.into(),
            schema,
        });
        self
    }
    pub fn problem(mut self, status: u16) -> Self {
        let mut schema = problem_schema();
        schema["properties"]["status"]["const"] = json!(status);
        self = self.response(status, "application/problem+json", schema);
        self
    }
    pub fn security(mut self, scheme: SecurityScheme) -> Self {
        self.security = Some(scheme);
        self
    }
    pub fn query(mut self, schema: Value) -> Self {
        self.query_schema = Some(schema);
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
    /// Standalone schemas retain local references for offline CLI validation.
    pub fn response_schemas(&self, status: u16, success: u16) -> Vec<(&str, &Value)> {
        let mut schemas = Vec::new();
        if status == success {
            if let Some(schema) = &self.response_schema {
                schemas.push(("application/json", schema));
            }
        }
        schemas.extend(
            self.responses
                .iter()
                .filter(|r| r.status == status)
                .map(|r| (r.content_type.as_str(), &r.schema)),
        );
        schemas
    }
}

/// The controlled problem body, not a promise about arbitrary application-owned errors.
pub fn problem_schema() -> Value {
    json!({
        "type": "object",
        "required": ["type", "title", "status", "code", "detail"],
        "properties": {
            "type": {"type":"string"},
            "title": {"type":"string"},
            "status": {"type":"integer", "minimum":400, "maximum":599},
            "code": {"type":"string"},
            "detail": {"type":"string"},
            "instance": {"type":"string"},
            "request_id": {"type":"string"}
        }
    })
}

fn captures(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
        .filter_map(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
}

fn valid_media(media: &str) -> bool {
    let Some((kind, subtype)) = media.split_once('/') else {
        return false;
    };
    [kind, subtype].into_iter().all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"!#$&^_.+-".contains(&b))
    })
}

// Only walk schema-bearing positions, never instance data such as examples or const.
const MAP_KEYS: &[&str] = &[
    "properties",
    "patternProperties",
    "$defs",
    "definitions",
    "dependentSchemas",
];
const ARRAY_KEYS: &[&str] = &["allOf", "anyOf", "oneOf", "prefixItems"];
const SINGLE_KEYS: &[&str] = &[
    "items",
    "additionalProperties",
    "unevaluatedProperties",
    "unevaluatedItems",
    "contains",
    "not",
    "if",
    "then",
    "else",
    "propertyNames",
    "contentSchema",
];

fn walk_schema(schema: &Value, visit: &mut impl FnMut(&Value) -> bool) -> bool {
    if !visit(schema) {
        return false;
    }
    let Some(obj) = schema.as_object() else {
        return schema.is_boolean();
    };
    for key in MAP_KEYS {
        if let Some(children) = obj.get(*key) {
            let Some(children) = children.as_object() else {
                return false;
            };
            if !children.values().all(|child| walk_schema(child, visit)) {
                return false;
            }
        }
    }
    for key in ARRAY_KEYS {
        if let Some(children) = obj.get(*key) {
            let Some(children) = children.as_array() else {
                return false;
            };
            if !children.iter().all(|child| walk_schema(child, visit)) {
                return false;
            }
        }
    }
    SINGLE_KEYS
        .iter()
        .all(|key| obj.get(*key).is_none_or(|child| walk_schema(child, visit)))
}

fn schema_shape(schema: &Value) -> bool {
    walk_schema(schema, &mut |node| {
        let Some(obj) = node.as_object() else {
            return node.is_boolean();
        };
        if [
            "$id",
            "$anchor",
            "$dynamicAnchor",
            "$dynamicRef",
            "$recursiveRef",
            "$vocabulary",
        ]
        .iter()
        .any(|key| obj.contains_key(*key))
        {
            return false;
        }
        if obj.get("$schema").is_some_and(|dialect| {
            !matches!(
                dialect.as_str(),
                Some(
                    "https://json-schema.org/draft/2020-12/schema"
                        | "https://json-schema.org/draft/2020-12/schema#"
                )
            )
        }) {
            return false;
        }
        if let Some(reference) = obj.get("$ref") {
            let Some(pointer) = reference.as_str().and_then(|r| r.strip_prefix('#')) else {
                return false;
            };
            if pointer.contains('%') || (!pointer.is_empty() && !pointer.starts_with('/')) {
                return false;
            }
            let mut bytes = pointer.bytes();
            while let Some(byte) = bytes.next() {
                if byte == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
                    return false;
                }
            }
            // Restrict references to the root or top-level definitions, which
            // are schema positions rather than arbitrary annotations.
            if !pointer.is_empty()
                && !pointer.starts_with("/$defs/")
                && !pointer.starts_with("/definitions/")
            {
                return false;
            }
            return schema
                .pointer(pointer)
                .is_some_and(|target| target.is_object() || target.is_boolean());
        }
        true
    })
}

fn pointer_token(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

/// The inventory stores standalone Draft 2020-12 schemas. When embedding them
/// in OpenAPI, rebase local refs against the actual document location.
pub(crate) fn map_schema(schema: &mut Value, visit: &mut impl FnMut(&mut Map<String, Value>)) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };
    visit(obj);
    for key in MAP_KEYS {
        if let Some(children) = obj.get_mut(*key).and_then(Value::as_object_mut) {
            for child in children.values_mut() {
                map_schema(child, visit);
            }
        }
    }
    for key in ARRAY_KEYS {
        if let Some(children) = obj.get_mut(*key).and_then(Value::as_array_mut) {
            for child in children {
                map_schema(child, visit);
            }
        }
    }
    for key in SINGLE_KEYS {
        if let Some(child) = obj.get_mut(*key) {
            map_schema(child, visit);
        }
    }
}

fn embedded(schema: &Value, pointer: &str) -> Value {
    let mut schema = schema.clone();
    map_schema(&mut schema, &mut |obj| {
        if let Some(reference) = obj.get_mut("$ref") {
            if let Some(local) = reference.as_str().and_then(|s| s.strip_prefix('#')) {
                *reference = json!(format!("#{pointer}{local}"));
            }
        }
    });
    schema
}

pub(crate) fn check_contracts(
    endpoints: impl IntoIterator<Item = Endpoint>,
) -> Result<(), AppError> {
    let mut ids = BTreeSet::new();
    let mut security_definitions = BTreeMap::new();
    for endpoint in endpoints {
        let contract = &endpoint.contract;
        let invalid =
            || AppError::Invalid(format!("invalid contract schema for {}", endpoint.path));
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
            return Err(invalid());
        }
        if let Some(query) = &contract.query_schema {
            if !schema_shape(query)
                || query.get("type") != Some(&json!("object"))
                || !query.get("properties").is_some_and(Value::is_object)
            {
                return Err(invalid());
            }
        }
        if contract
            .security
            .as_ref()
            .is_some_and(|scheme| endpoint.access == Access::Public || !scheme.valid())
        {
            return Err(AppError::Invalid("invalid security declaration".into()));
        }
        if let Some(scheme) = &contract.security {
            let definition = scheme.definition();
            if security_definitions
                .insert(scheme.key(), definition.clone())
                .is_some_and(|previous| previous != definition)
            {
                return Err(AppError::Invalid(
                    "conflicting security declarations".into(),
                ));
            }
        }
        let mut pairs = BTreeSet::new();
        if contract.response_schema.is_some() {
            pairs.insert((endpoint.success, "application/json"));
            if matches!(endpoint.success, 204 | 205) {
                return Err(invalid());
            }
        }
        for response in &contract.responses {
            if !(200..600).contains(&response.status)
                || matches!(response.status, 204 | 205 | 304)
                || !valid_media(&response.content_type)
                || !schema_shape(&response.schema)
                || !pairs.insert((response.status, response.content_type.as_str()))
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

impl Api {
    pub fn openapi(&self) -> Result<Value, AppError> {
        self.check()?;
        let mut paths = Map::new();
        let mut schemes = Map::new();
        let mut components = Map::new();
        let mut endpoints = self.endpoints();
        endpoints.sort_by(|a, b| (&a.path, a.method.as_str()).cmp(&(&b.path, b.method.as_str())));
        for (index, endpoint) in endpoints.into_iter().enumerate() {
            let contract = &endpoint.contract;
            let method = endpoint.method.as_str().to_ascii_lowercase();
            let base = format!("/paths/{}/{}", pointer_token(&endpoint.path), method);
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
            operation.insert("x-apikit-access".into(), json!(endpoint.access));
            if let Some(policy) = &endpoint.policy {
                operation.insert("x-apikit-policy".into(), json!(policy));
            }
            if endpoint.access == Access::Public {
                operation.insert("security".into(), json!([]));
            } else {
                operation.insert("x-apikit-protected".into(), json!(true));
                operation.insert(
                    "x-apikit-verified-principal".into(),
                    json!(self.has_verified_authentication()),
                );
                if let Some(scheme) = &contract.security {
                    let key = scheme.key();
                    schemes.insert(key.clone(), scheme.definition());
                    operation.insert("security".into(), json!([{(key): []}]));
                } else {
                    operation.insert("x-apikit-security-unspecified".into(), json!(true));
                }
            }
            if let Some(policy) = self.authorization_for(&endpoint) {
                operation.insert(
                    "x-apikit-authorization".into(),
                    json!({
                        "deny_all": policy.is_deny_all(),
                        "roles_all": policy.required_roles().iter().map(|role| role.as_str()).collect::<Vec<_>>(),
                        "permissions_all": policy.required_permissions().iter().map(|permission| permission.as_str()).collect::<Vec<_>>(),
                        "tenant_required": policy.requires_tenant(),
                        // The configured tenant ID is intentionally not disclosed.
                        "fixed_tenant": policy.required_tenant().is_some(),
                        "resource_kind": policy.required_resource_kind().map(|kind| kind.as_str()),
                        "same_tenant": policy.requires_same_tenant(),
                        "owner_only": policy.requires_owner(),
                        "resource_required": policy.requires_resource(),
                    }),
                );
            }
            let mut params: Vec<_> = captures(&endpoint.path)
                .enumerate()
                .map(|(i, name)| {
                    let schema = contract
                        .path_parameters
                        .get(name)
                        .map(|s| embedded(s, &format!("{base}/parameters/{i}/schema")))
                        .unwrap_or_else(|| json!({}));
                    json!({"name": name, "in": "path", "required": true, "schema": schema})
                })
                .collect();
            if let Some(query) = &contract.query_schema {
                let name = format!("Query_{index}");
                let prefix = format!("/components/schemas/{name}");
                components.insert(name, embedded(query, &prefix));
                let required = query.get("required").and_then(Value::as_array);
                if let Some(properties) = query.get("properties").and_then(Value::as_object) {
                    for key in properties.keys() {
                        let mandatory = required.is_some_and(|items| {
                            items.iter().any(|v| v.as_str() == Some(key.as_str()))
                        });
                        params.push(json!({"name":key, "in":"query", "required":mandatory,
                            "schema":{"$ref":format!("#{prefix}/properties/{}", pointer_token(key))}}));
                    }
                }
            }
            if !params.is_empty() {
                operation.insert("parameters".into(), json!(params));
            }
            if let Some(schema) = &contract.request_schema {
                let schema = embedded(
                    schema,
                    &format!("{base}/requestBody/content/application~1json/schema"),
                );
                operation.insert(
                    "requestBody".into(),
                    json!({"required":true,"content":{"application/json":{"schema":schema}}}),
                );
            }
            let mut responses = Map::new();
            responses.insert(
                endpoint.success.to_string(),
                json!({"description":"Declared success response"}),
            );
            let statuses: BTreeSet<_> = contract
                .responses
                .iter()
                .map(|r| r.status)
                .chain([endpoint.success])
                .collect();
            for status in statuses {
                let code = status.to_string();
                let response = responses.entry(code.clone()).or_insert_with(|| {
                    json!({"description": axum::http::StatusCode::from_u16(status).ok().and_then(|s| s.canonical_reason()).unwrap_or("Declared response")})
                });
                let mut content = Map::new();
                for (media, schema) in contract.response_schemas(status, endpoint.success) {
                    let prefix = format!(
                        "{base}/responses/{code}/content/{}/schema",
                        pointer_token(media)
                    );
                    content.insert(media.into(), json!({"schema":embedded(schema, &prefix)}));
                }
                if !content.is_empty() {
                    response["content"] = Value::Object(content);
                }
            }
            responses.insert(
                "default".into(),
                json!({
                    "description":"Other responses; managed errors use application/problem+json",
                    "content":{"application/problem+json":{"schema":problem_schema()}}
                }),
            );
            operation.insert("responses".into(), Value::Object(responses));
            paths
                .entry(endpoint.path)
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .expect("path object")
                .insert(method, Value::Object(operation));
        }
        Ok(
            json!({"openapi":"3.1.0", "info":{"title":self.name(),"version":self.api_version()},
            "paths":paths, "components":{"schemas":components,"securitySchemes":schemes},
            "x-apikit-contract-status":"registered_metadata_only"}),
        )
    }
}
