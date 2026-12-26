//! Response checks use the same registered JSON schema as the application.
//! Schema compilation is offline; diagnostic text never includes response data.

use apikit::axum::http::{header, HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fmt;

const MAX_CHECKS: usize = 128;
const MAX_POINTER_BYTES: usize = 4096;
const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
const MAX_DOCUMENT_NODES: usize = 16_384;
const MAX_DOCUMENT_DEPTH: usize = 64;

/// Optional checks in addition to the expected HTTP status.
///
/// Header values compare exactly against at least one response header value;
/// names are case-insensitive. `schema` overrides the registered success schema.
/// Schemas use Draft 2020-12, enforce known `format` values, and support local
/// JSON-pointer `$ref`s. External references, `$id`, dynamic references and
/// custom vocabularies are rejected rather than partially interpreted.
#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResponseChecks {
    pub json: BTreeMap<String, Value>,
    pub headers: BTreeMap<String, String>,
    pub schema: Option<Value>,
    pub max_ms: Option<u64>,
    /// Exact opaque octets; never included in diagnostics or reports.
    pub bytes: Option<Vec<u8>>,
    pub byte_length: Option<u64>,
    /// SHA-256 of the complete received body, as 64 hexadecimal digits.
    pub sha256: Option<String>,
}

impl ResponseChecks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Assert a JSON Pointer against the actual response. Repeating an exact
    /// pointer replaces its expectation; pointer and value bounds are validated
    /// by the existing runner before resources start.
    pub fn json(mut self, pointer: impl Into<String>, expected: Value) -> Self {
        self.json.insert(pointer.into(), expected);
        self
    }

    /// Assert a response header. Existing case-insensitive duplicate and input
    /// validation remain authoritative.
    pub fn header(mut self, name: impl Into<String>, expected: impl Into<String>) -> Self {
        self.headers.insert(name.into(), expected.into());
        self
    }

    /// Supply the existing explicit offline response-schema override.
    pub fn schema(mut self, schema: Value) -> Self {
        self.schema = Some(schema);
        self
    }

    /// Assert the existing positive response duration budget in milliseconds.
    pub fn max_ms(mut self, maximum: u64) -> Self {
        self.max_ms = Some(maximum);
        self
    }

    pub fn bytes(mut self, expected: Vec<u8>) -> Self {
        self.bytes = Some(expected);
        self
    }

    pub fn byte_length(mut self, expected: u64) -> Self {
        self.byte_length = Some(expected);
        self
    }

    pub fn sha256(mut self, expected: impl Into<String>) -> Self {
        self.sha256 = Some(expected.into());
        self
    }
}

impl fmt::Debug for ResponseChecks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResponseChecks")
            .field("json_assertions", &self.json.len())
            .field("header_assertions", &self.headers.len())
            .field("schema", &self.schema.is_some())
            .field("max_ms", &self.max_ms)
            .field(
                "byte_assertions",
                &(self.bytes.is_some() || self.byte_length.is_some() || self.sha256.is_some()),
            )
            .finish()
    }
}

/// A validated, reusable set of response assertions. Compile before starting
/// resources so malformed schemas and expectations cannot become passing tests.
pub struct PreparedChecks {
    json: Vec<(String, Value)>,
    headers: Vec<(HeaderName, HeaderValue)>,
    schema: Option<jsonschema::Validator>,
    registered: BTreeMap<String, jsonschema::Validator>,
    max_ms: Option<u64>,
    redirect_success: Option<u16>,
    private_no_store: bool,
    response_headers: BTreeMap<u16, BTreeMap<String, jsonschema::Validator>>,
    bytes: Option<Vec<u8>>,
    byte_length: Option<u64>,
    sha256: Option<[u8; 32]>,
    registered_bytes: Option<apikit::ByteStreamContract>,
}

impl fmt::Debug for PreparedChecks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedChecks")
            .field("json_assertions", &self.json.len())
            .field("header_assertions", &self.headers.len())
            .field("schema", &self.schema.is_some())
            .field("registered_media_count", &self.registered.len())
            .field("max_ms", &self.max_ms)
            .finish()
    }
}

impl PreparedChecks {
    pub(crate) fn byte_assertion_storage(&self) -> usize {
        self.bytes.as_ref().map_or(0, Vec::len)
    }

    #[cfg(feature = "grpc")]
    pub(crate) fn duration_failures(&self, duration_ms: f64) -> Vec<String> {
        if self.max_ms.is_some_and(|limit| duration_ms > limit as f64) {
            vec!["gRPC exchange exceeded the asserted duration budget".into()]
        } else {
            Vec::new()
        }
    }

    pub fn new(checks: &ResponseChecks, contract_schema: Option<&Value>) -> Result<Self, String> {
        if checks.max_ms == Some(0) {
            return Err("response duration budget must be positive".into());
        }
        if checks.json.len() + checks.headers.len() > MAX_CHECKS {
            return Err("too many response assertions".into());
        }
        if checks
            .bytes
            .as_ref()
            .is_some_and(|bytes| bytes.len() > MAX_DOCUMENT_BYTES)
            || checks
                .byte_length
                .is_some_and(|length| length > MAX_DOCUMENT_BYTES as u64)
        {
            return Err("byte assertion exceeds CLI response limit".into());
        }
        let sha256 = checks
            .sha256
            .as_ref()
            .map(|value| {
                if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return Err("SHA-256 assertion must be 64 hexadecimal digits".to_owned());
                }
                let mut bytes = [0u8; 32];
                for (index, byte) in bytes.iter_mut().enumerate() {
                    *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
                        .map_err(|_| "invalid SHA-256 assertion".to_owned())?;
                }
                Ok(bytes)
            })
            .transpose()?;
        let mut json = Vec::with_capacity(checks.json.len());
        for (pointer, expected) in &checks.json {
            validate_pointer(pointer)?;
            check_document_bounds(expected)?;
            json.push((pointer.clone(), expected.clone()));
        }
        let mut headers = Vec::with_capacity(checks.headers.len());
        let mut names = HashSet::new();
        for (name, expected) in &checks.headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| "invalid response header assertion name")?;
            if !names.insert(name.clone()) {
                return Err("duplicate response header assertion".into());
            }
            if expected.len() > MAX_POINTER_BYTES {
                return Err("response header assertion is too large".into());
            }
            let expected = HeaderValue::from_str(expected)
                .map_err(|_| "invalid response header assertion value")?;
            headers.push((name, expected));
        }
        let schema = checks
            .schema
            .as_ref()
            .or(contract_schema)
            .map(compile_schema)
            .transpose()?;
        Ok(Self {
            json,
            headers,
            schema,
            registered: BTreeMap::new(),
            max_ms: checks.max_ms,
            redirect_success: None,
            private_no_store: false,
            response_headers: BTreeMap::new(),
            bytes: checks.bytes.clone(),
            byte_length: checks.byte_length,
            sha256,
            registered_bytes: None,
        })
    }

    /// Compile all alternatives for the expected status before resource startup.
    /// Explicit fixture schemas override the body schema, not the declared media.
    pub fn for_endpoint(
        checks: &ResponseChecks,
        endpoint: Option<&apikit::Endpoint>,
        expected: u16,
    ) -> Result<Self, String> {
        let Some(endpoint) = endpoint else {
            return Self::new(checks, None);
        };
        let byte_success =
            expected == endpoint.success && endpoint.contract.response_bytes.is_some();
        if byte_success && (checks.schema.is_some() || !checks.json.is_empty()) {
            return Err("opaque byte response requires byte assertions, not a JSON schema".into());
        }
        let legacy_success = !byte_success
            && expected == endpoint.success
            && endpoint
                .contract
                .responses
                .iter()
                .all(|response| response.status != expected);
        let mut prepared = Self::new(
            checks,
            if legacy_success {
                endpoint.contract.response_schema.as_ref()
            } else {
                None
            },
        )?;
        // Header and privacy contracts apply to every representation, including
        // opaque success bodies and the ordinary problem responses of a byte route.
        prepared.redirect_success = endpoint.contract.redirect.then_some(endpoint.success);
        prepared.private_no_store = endpoint.contract.private_no_store;
        prepared.prepare_headers(&endpoint.contract)?;
        if byte_success {
            prepared.registered_bytes = endpoint.contract.response_bytes;
        } else if !legacy_success {
            for (media, schema) in endpoint
                .contract
                .response_schemas(expected, endpoint.success)
            {
                prepared
                    .registered
                    .insert(media.to_owned(), compile_schema(schema)?);
            }
        }
        Ok(prepared)
    }

    fn prepare_headers(&mut self, contract: &apikit::Contract) -> Result<(), String> {
        for (status, headers) in &contract.response_headers {
            for (name, schema) in headers {
                self.response_headers
                    .entry(*status)
                    .or_default()
                    .insert(name.clone(), compile_schema(schema)?);
            }
        }
        Ok(())
    }

    /// Evaluate every independent check, including when the status is wrong.
    /// The caller decides whether a non-2xx status is an expected negative case.
    pub fn failures(
        &self,
        status: u16,
        expected: u16,
        headers: &HeaderMap,
        body: &[u8],
        duration_ms: f64,
    ) -> Vec<String> {
        let mut failures = Vec::new();
        if self.private_no_store
            && headers.get(apikit::axum::http::header::CACHE_CONTROL)
                != Some(&HeaderValue::from_static("private, no-store"))
        {
            failures.push("declared private no-store response header is missing or invalid".into());
        }
        if let Some(declared) = self.response_headers.get(&status) {
            for (name, schema) in declared {
                let mut values = headers.get_all(name).iter();
                let valid = values.next().is_some_and(|value| {
                    value.as_bytes().len() <= 8192
                        && value
                            .to_str()
                            .is_ok_and(|value| schema.is_valid(&Value::String(value.into())))
                }) && values.next().is_none();
                if !valid {
                    failures.push("declared response header is missing or invalid".into());
                }
            }
        }
        if let Some(success) = self.redirect_success {
            if apikit::Contract::default()
                .redirect()
                .check_response_headers(status, success, headers)
                .is_err()
                || status == success && !body.is_empty()
            {
                failures
                    .push("declared redirect requires one valid Location and an empty body".into());
            }
        }
        if status != expected {
            failures.push("unexpected HTTP status".into());
        }
        if !duration_ms.is_finite() || duration_ms < 0.0 {
            failures.push("invalid response duration measurement".into());
        } else if self.max_ms.is_some_and(|limit| duration_ms > limit as f64) {
            failures.push("response exceeded duration budget".into());
        }
        for (index, (name, expected)) in self.headers.iter().enumerate() {
            if !headers.get_all(name).iter().any(|value| value == expected) {
                failures.push(format!("response header assertion {} failed", index + 1));
            }
        }
        if self
            .bytes
            .as_ref()
            .is_some_and(|expected| expected.as_slice() != body)
        {
            failures.push("response byte assertion failed".into());
        }
        if self
            .byte_length
            .is_some_and(|expected| expected != body.len() as u64)
        {
            failures.push("response byte length assertion failed".into());
        }
        if self
            .sha256
            .is_some_and(|expected| <[u8; 32]>::from(Sha256::digest(body)) != expected)
        {
            failures.push("response SHA-256 assertion failed".into());
        }
        if let Some(limits) = self.registered_bytes {
            if response_media(headers).as_deref() != Some("application/octet-stream")
                || headers.contains_key(header::CONTENT_ENCODING)
            {
                failures
                    .push("response does not use the declared opaque byte representation".into());
            }
            if body.len() as u64 > limits.max_bytes {
                failures.push("response exceeds the declared byte limit".into());
            }
        }
        // A fixture schema overrides the registered body schema, but keeps its
        // decoder. Only legacy/unregistered schemas assume a JSON body.
        let standalone_schema = self.schema.as_ref().filter(|_| self.registered.is_empty());
        if !self.json.is_empty() || standalone_schema.is_some() {
            if !json_content_type(headers) {
                failures.push("response Content-Type is not a JSON media type".into());
            }
            match serde_json::from_slice::<Value>(body) {
                Ok(value) => {
                    for (index, (pointer, expected)) in self.json.iter().enumerate() {
                        if value.pointer(pointer) != Some(expected) {
                            failures.push(format!("JSON assertion {} failed", index + 1));
                        }
                    }
                    if standalone_schema.is_some_and(|schema| !schema.is_valid(&value)) {
                        failures.push("response does not match JSON schema".into());
                    }
                }
                Err(_) => failures.push("response is not valid JSON".into()),
            }
        }
        if !self.registered.is_empty() {
            match response_media(headers).and_then(|media| {
                self.registered
                    .get(&media)
                    .map(|validator| (media, validator))
            }) {
                None => failures
                    .push("response Content-Type is not declared for the expected status".into()),
                Some((media, registered)) => {
                    let validator = self.schema.as_ref().unwrap_or(registered);
                    let value = if is_json_media(&media) {
                        serde_json::from_slice::<Value>(body).ok()
                    } else if is_text_media(&media) {
                        std::str::from_utf8(body)
                            .ok()
                            .map(|s| Value::String(s.to_owned()))
                    } else {
                        failures
                            .push("registered response media has no supported body decoder".into());
                        None
                    };
                    if let Some(value) = value {
                        if !validator.is_valid(&value) {
                            failures.push("response does not match JSON schema".into());
                        }
                    } else if is_json_media(&media) || is_text_media(&media) {
                        failures
                            .push("response body could not be decoded for registered media".into());
                    }
                }
            }
        }
        failures
    }
}

fn is_text_media(media: &str) -> bool {
    matches!(
        media,
        "text/plain" | "text/html" | "application/xml" | "text/xml"
    )
}

fn compile_schema(schema: &Value) -> Result<jsonschema::Validator, String> {
    check_schema_policy(schema)?;
    // Disable retrieval explicitly even when features unify elsewhere.
    jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .offline()
        .should_validate_formats(true)
        .should_ignore_unknown_formats(false)
        .with_pattern_options(
            jsonschema::PatternOptions::fancy_regex()
                .backtrack_limit(10_000)
                .size_limit(1024 * 1024),
        )
        .build(schema)
        .map_err(|_| "invalid or unsupported registered JSON schema".into())
}

pub(crate) fn check_endpoint_schemas(endpoint: &apikit::Endpoint) -> Result<(), String> {
    let contract = &endpoint.contract;
    for schema in contract
        .request_schema
        .iter()
        .chain(contract.response_schema.iter())
        .chain(contract.query_schema.iter())
        .chain(contract.path_schema.iter())
        .chain(contract.path_parameters.values())
        .chain(contract.responses.iter().map(|r| r.schema.as_ref()))
        .chain(
            contract
                .response_headers
                .values()
                .flat_map(|headers| headers.values()),
        )
    {
        compile_schema(schema)?;
    }
    Ok(())
}

pub(crate) fn check_header_schemas(headers: &[apikit::HeaderContract]) -> Result<(), String> {
    for header in headers {
        compile_schema(header.schema())?;
    }
    Ok(())
}

/// Parse repeatable `--assert-json POINTER=JSON` arguments. Duplicate targets
/// are errors, so one assertion cannot silently overwrite another.
pub fn parse_json_assertions(values: Vec<String>) -> Result<BTreeMap<String, Value>, String> {
    if values.len() > MAX_CHECKS {
        return Err("too many JSON assertions".into());
    }
    let mut assertions = BTreeMap::new();
    for value in values {
        if value.len() > MAX_DOCUMENT_BYTES {
            return Err("JSON assertion is too large".into());
        }
        let (pointer, expected) = value
            .split_once('=')
            .ok_or("assertion must be POINTER=JSON")?;
        validate_pointer(pointer)?;
        let expected: Value =
            serde_json::from_str(expected).map_err(|_| "assertion value must be valid JSON")?;
        check_document_bounds(&expected)?;
        if assertions.insert(pointer.to_owned(), expected).is_some() {
            return Err("duplicate JSON pointer assertion".into());
        }
    }
    Ok(assertions)
}

/// Parse repeatable `--assert-header NAME=VALUE` arguments without exposing
/// values in diagnostics. Header names are normalized for duplicate detection.
pub fn parse_header_assertions(values: Vec<String>) -> Result<BTreeMap<String, String>, String> {
    if values.len() > MAX_CHECKS {
        return Err("too many response header assertions".into());
    }
    let mut assertions = BTreeMap::new();
    for value in values {
        let (name, expected) = value
            .split_once('=')
            .ok_or("header assertion must be NAME=VALUE")?;
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| "invalid response header assertion name")?;
        if expected.len() > MAX_POINTER_BYTES {
            return Err("response header assertion is too large".into());
        }
        HeaderValue::from_str(expected).map_err(|_| "invalid response header assertion value")?;
        if assertions
            .insert(name.as_str().to_owned(), expected.to_owned())
            .is_some()
        {
            return Err("duplicate response header assertion".into());
        }
    }
    Ok(assertions)
}

fn validate_pointer(pointer: &str) -> Result<(), String> {
    if pointer.len() > MAX_POINTER_BYTES || (!pointer.is_empty() && !pointer.starts_with('/')) {
        return Err("invalid JSON pointer".into());
    }
    let mut bytes = pointer.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
            return Err("invalid JSON pointer escape".into());
        }
    }
    Ok(())
}

fn response_media(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(header::CONTENT_TYPE).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    let media = value.split(';').next()?.trim().to_ascii_lowercase();
    let (kind, subtype) = media.split_once('/')?;
    if [kind, subtype].into_iter().any(|part| {
        part.is_empty()
            || !part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&byte))
    }) {
        return None;
    }
    Some(media)
}

fn is_json_media(media: &str) -> bool {
    media == "application/json"
        || media
            .strip_prefix("application/")
            .is_some_and(|subtype| subtype.len() > 5 && subtype.ends_with("+json"))
}

fn json_content_type(headers: &HeaderMap) -> bool {
    response_media(headers).is_some_and(|media| is_json_media(&media))
}

/// Bound both programmatically registered schemas and file-loaded assertions.
/// Iterative traversal avoids exhausting the stack before a depth check.
fn check_document_bounds(document: &Value) -> Result<(), String> {
    let mut pending = vec![(document, 0usize)];
    let mut nodes = 0usize;
    let mut bytes = 0usize;
    while let Some((value, depth)) = pending.pop() {
        nodes += 1;
        if nodes > MAX_DOCUMENT_NODES || depth > MAX_DOCUMENT_DEPTH {
            return Err("response assertion document exceeds structural limits".into());
        }
        match value {
            Value::Object(object) => {
                if object.len() > MAX_DOCUMENT_NODES {
                    return Err("response assertion document exceeds structural limits".into());
                }
                for (key, child) in object {
                    bytes = bytes.saturating_add(key.len());
                    pending.push((child, depth + 1));
                }
            }
            Value::Array(array) => {
                if array.len() > MAX_DOCUMENT_NODES {
                    return Err("response assertion document exceeds structural limits".into());
                }
                pending.extend(array.iter().map(|child| (child, depth + 1)));
            }
            Value::String(value) => bytes = bytes.saturating_add(value.len()),
            _ => bytes = bytes.saturating_add(32),
        }
        if bytes > MAX_DOCUMENT_BYTES {
            return Err("response assertion document exceeds size limit".into());
        }
    }
    Ok(())
}

fn check_schema_policy(schema: &Value) -> Result<(), String> {
    check_document_bounds(schema)?;
    let mut pending = vec![schema];
    let mut seen = HashSet::new();
    while let Some(node) = pending.pop() {
        // Addresses only identify visited immutable nodes; no dereference or
        // unsafe operation is needed, including for recursive local schemas.
        if !seen.insert(node as *const Value as usize) {
            continue;
        }
        let Some(object) = node.as_object() else {
            if node.is_boolean() {
                continue;
            }
            return Err("response JSON schema must be an object or boolean".into());
        };
        if object.contains_key("$id") || object.contains_key("id") {
            return Err(
                "schema identifiers are unsupported; use local JSON-pointer references".into(),
            );
        }
        if object.contains_key("$dynamicRef")
            || object.contains_key("$recursiveRef")
            || object.contains_key("$vocabulary")
        {
            return Err("dynamic references and custom vocabularies are unsupported".into());
        }
        if let Some(dialect) = object.get("$schema") {
            if !matches!(
                dialect.as_str(),
                Some(
                    "https://json-schema.org/draft/2020-12/schema"
                        | "https://json-schema.org/draft/2020-12/schema#"
                )
            ) {
                return Err("only JSON Schema Draft 2020-12 is supported".into());
            }
        }
        if let Some(reference) = object.get("$ref") {
            let pointer = reference
                .as_str()
                .and_then(|reference| reference.strip_prefix('#'))
                .ok_or("only local JSON-pointer schema references are supported")?;
            // URI-fragment percent escapes and anchors require separate URI
            // resolution. Reject explicitly; never guess or retrieve them.
            if pointer.contains('%') {
                return Err("percent-encoded schema references are unsupported".into());
            }
            validate_pointer(pointer)?;
            pending.push(
                schema
                    .pointer(pointer)
                    .ok_or("unresolved local schema reference")?,
            );
        }
        for key in [
            "properties",
            "patternProperties",
            "$defs",
            "definitions",
            "dependentSchemas",
        ] {
            if let Some(children) = object.get(key).and_then(Value::as_object) {
                pending.extend(children.values());
            }
        }
        for key in ["allOf", "anyOf", "oneOf", "prefixItems"] {
            if let Some(children) = object.get(key).and_then(Value::as_array) {
                pending.extend(children.iter());
            }
        }
        for key in [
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
        ] {
            if let Some(child) = object.get(key) {
                pending.push(child);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn json_headers() -> HeaderMap {
        HeaderMap::from_iter([(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )])
    }

    fn prepared(schema: Value) -> Result<PreparedChecks, String> {
        PreparedChecks::new(
            &ResponseChecks {
                schema: Some(schema),
                ..Default::default()
            },
            None,
        )
    }

    #[test]
    fn typed_header_schemas_use_the_same_offline_compiler_and_reject_invalid_patterns() {
        #[derive(Clone)]
        struct FixtureHeader<const KIND: u8>;
        impl<const KIND: u8> apikit::HeaderSpec for FixtureHeader<KIND> {
            const NAME: &'static str = "x-fixture";
            fn schema() -> Value {
                match KIND {
                    0 => json!({"type":"string", "pattern":"^[a-z]+$", "maxLength":16}),
                    1 => json!({"type":"string", "pattern":"["}),
                    _ => json!({"type":"string", "$ref":"https://schema.invalid/private"}),
                }
            }
            fn parse(_: &str) -> Result<Self, apikit::HeaderValueError> {
                Ok(Self)
            }
        }
        fn headers<const KIND: u8>() -> Vec<apikit::HeaderContract> {
            apikit::Api::new("Header preflight")
                .route(
                    apikit::Endpoint::new(
                        apikit::HttpMethod::Get,
                        "/",
                        apikit::Access::Public,
                        200,
                    ),
                    || async {},
                )
                .request_header::<FixtureHeader<KIND>>(apikit::HttpMethod::Get, "/")
                .request_headers(apikit::HttpMethod::Get, "/")
        }
        assert!(check_header_schemas(&headers::<0>()).is_ok());
        assert!(check_header_schemas(&headers::<1>()).is_err());
        let error = check_header_schemas(&headers::<2>()).unwrap_err();
        assert!(!error.contains("schema.invalid"));
    }

    #[test]
    fn pointer_escapes_root_and_missing_null_are_distinct() {
        let checks = ResponseChecks {
            json: parse_json_assertions(vec![
                "/a~1b/~0=null".into(),
                "={\"a/b\":{\"~\":null}}".into(),
            ])
            .unwrap(),
            ..Default::default()
        };
        let checks = PreparedChecks::new(&checks, None).unwrap();
        assert!(checks
            .failures(200, 200, &json_headers(), br#"{"a/b":{"~":null}}"#, 1.0)
            .is_empty());
        assert_eq!(
            checks
                .failures(200, 200, &json_headers(), br#"{}"#, 1.0)
                .len(),
            2
        );
        for invalid in ["a=1", "/a~=1", "/a~2=1", "/a=not-json"] {
            assert!(parse_json_assertions(vec![invalid.into()]).is_err());
        }
        assert!(parse_json_assertions(vec!["/a=1".into(), "/a=2".into()]).is_err());
    }

    #[test]
    fn header_assertions_are_case_insensitive_and_detect_duplicates() {
        let checks = ResponseChecks {
            headers: parse_header_assertions(vec!["X-Result=ok".into()]).unwrap(),
            ..Default::default()
        };
        let checks = PreparedChecks::new(&checks, None).unwrap();
        let mut headers = HeaderMap::new();
        headers.append("x-result", HeaderValue::from_static("first"));
        headers.append("x-result", HeaderValue::from_static("ok"));
        assert!(checks.failures(200, 200, &headers, b"", 1.0).is_empty());
        assert!(
            parse_header_assertions(vec!["X-Result=ok".into(), "x-result=bad".into()]).is_err()
        );
        assert!(parse_header_assertions(vec!["X-Result=bad\r\nvalue".into()]).is_err());
        let checks = ResponseChecks {
            headers: BTreeMap::from([
                ("X-Result".into(), "ok".into()),
                ("x-result".into(), "ok".into()),
            ]),
            ..Default::default()
        };
        assert!(PreparedChecks::new(&checks, None).is_err());
    }

    #[test]
    fn status_failure_does_not_hide_other_assertions() {
        let checks = ResponseChecks {
            json: BTreeMap::from([("/a".into(), json!(1))]),
            headers: BTreeMap::from([("x-result".into(), "ok".into())]),
            schema: Some(json!({"type":"object", "required":["id"]})),
            max_ms: Some(10),
            ..Default::default()
        };
        let checks = PreparedChecks::new(&checks, None).unwrap();
        let failures = checks.failures(500, 200, &json_headers(), br#"{}"#, 11.0);
        assert_eq!(failures.len(), 5);
    }

    #[test]
    fn negative_http_response_is_valid_when_expected() {
        let checks = ResponseChecks {
            json: BTreeMap::from([("/code".into(), json!("unauthorized"))]),
            ..Default::default()
        };
        let checks = PreparedChecks::new(&checks, None).unwrap();
        let headers = HeaderMap::from_iter([(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json; charset=utf-8"),
        )]);
        assert!(checks
            .failures(401, 401, &headers, br#"{"code":"unauthorized"}"#, 1.0)
            .is_empty());
    }

    #[test]
    fn schema_validates_nested_refs_arrays_and_constraints() {
        let checks = prepared(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$defs": {"item": {"type":"object", "required":["id"],
                "properties":{"id":{"type":"integer", "minimum":1}}, "additionalProperties":false}},
            "type":"array", "minItems":1, "items":{"$ref":"#/$defs/item"}
        }))
        .unwrap();
        assert!(checks
            .failures(200, 200, &json_headers(), br#"[{"id":1}]"#, 1.0)
            .is_empty());
        for body in [
            r#"[{"id":0}]"#,
            r#"[{"id":"1"}]"#,
            r#"[{"id":1,"extra":true}]"#,
            "[]",
        ] {
            assert!(checks
                .failures(200, 200, &json_headers(), body.as_bytes(), 1.0)
                .iter()
                .any(|failure| failure == "response does not match JSON schema"));
        }
    }

    /// A case expects what the application sends instead of problem documents.
    #[test]
    fn declared_errors_are_checked_in_the_form_of_the_application() {
        let schema = json!({"type": "string", "pattern": "^<Error>"});
        let format = apikit::ErrorFormat::new("application/xml", schema, |error, _| {
            format!("<Error>{}</Error>", error.code())
        });
        let endpoint = apikit::Endpoint::new(
            apikit::HttpMethod::Get,
            "/items",
            apikit::Access::Public,
            200,
        )
        .contract(apikit::Contract::default().problem(422));
        let api = apikit::Api::new("store")
            .errors(format.status(422, 400))
            .route(endpoint, || async { "" });
        let endpoints = api.endpoints();
        let checks =
            PreparedChecks::for_endpoint(&ResponseChecks::default(), Some(&endpoints[0]), 400)
                .unwrap();
        let xml = HeaderMap::from_iter([(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/xml"),
        )]);
        let failures =
            |headers: &HeaderMap, body: &[u8]| checks.failures(400, 400, headers, body, 1.0).len();
        assert_eq!(failures(&xml, b"<Error>no</Error>"), 0);
        assert_eq!(failures(&xml, b"<Other/>"), 1);
        assert_eq!(failures(&json_headers(), b"{}"), 1);
    }

    #[test]
    fn registered_status_media_selection_and_legacy_schema() {
        let endpoint = apikit::Endpoint::new(
            apikit::HttpMethod::Get,
            "/items",
            apikit::Access::Public,
            200,
        )
        .contract(
            apikit::Contract::default()
                .response_json(json!({"type":"integer"}))
                .response(200, "text/plain", json!({"const":"ready"}))
                .problem(404),
        );
        let plain = HeaderMap::from_iter([(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        )]);
        let problem = HeaderMap::from_iter([(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        )]);
        let success =
            PreparedChecks::for_endpoint(&ResponseChecks::default(), Some(&endpoint), 200).unwrap();
        assert!(success
            .failures(200, 200, &json_headers(), b"1", 1.0)
            .is_empty());
        assert!(success.failures(200, 200, &plain, b"ready", 1.0).is_empty());
        assert!(!success.failures(200, 200, &plain, b"wrong", 1.0).is_empty());
        assert!(!success.failures(200, 200, &problem, b"1", 1.0).is_empty());
        let negative =
            PreparedChecks::for_endpoint(&ResponseChecks::default(), Some(&endpoint), 404).unwrap();
        let body = br#"{"type":"about:blank","title":"Not Found","status":404,"code":"missing","detail":"Not found"}"#;
        assert!(negative.failures(404, 404, &problem, body, 1.0).is_empty());
        assert!(!negative
            .failures(404, 404, &json_headers(), body, 1.0)
            .is_empty());
        assert!(!negative.failures(404, 404, &problem, b"1", 1.0).is_empty());
        let override_checks = ResponseChecks {
            schema: Some(json!({"type":"string"})),
            ..Default::default()
        };
        let overridden =
            PreparedChecks::for_endpoint(&override_checks, Some(&endpoint), 200).unwrap();
        assert!(overridden
            .failures(200, 200, &json_headers(), br#""explicit""#, 1.0)
            .is_empty());
        assert!(!overridden
            .failures(200, 200, &problem, br#""explicit""#, 1.0)
            .is_empty());
    }

    #[test]
    fn byte_responses_keep_identity_headers_and_problem_validation() {
        let endpoint = apikit::Endpoint::new(
            apikit::HttpMethod::Get,
            "/private-bytes",
            apikit::Access::Authenticated,
            200,
        )
        .contract(
            apikit::Contract::default()
                .response_bytes(apikit::ByteStreamContract::new(64, 16, 32))
                .private_no_store()
                .response_header(200, "x-receipt", json!({"type":"string", "const":"ready"}))
                .response_header(403, "x-denied", json!({"type":"string", "const":"denied"}))
                .problem(403),
        );
        let body = [0, 255, 1];
        let checks = PreparedChecks::for_endpoint(
            &ResponseChecks::new().bytes(body.to_vec()),
            Some(&endpoint),
            200,
        )
        .unwrap();
        let headers = HeaderMap::from_iter([
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            ),
            (
                HeaderName::from_static("x-receipt"),
                HeaderValue::from_static("ready"),
            ),
        ]);
        assert!(checks.failures(200, 200, &headers, &body, 1.0).is_empty());
        for name in ["cache-control", "x-receipt"] {
            let mut missing = headers.clone();
            missing.remove(name);
            assert!(!checks.failures(200, 200, &missing, &body, 1.0).is_empty());
        }
        let mut wrong = headers.clone();
        wrong.insert("x-receipt", HeaderValue::from_static("wrong"));
        assert!(!checks.failures(200, 200, &wrong, &body, 1.0).is_empty());
        let mut repeated = headers.clone();
        repeated.append("x-receipt", HeaderValue::from_static("ready"));
        assert!(!checks.failures(200, 200, &repeated, &body, 1.0).is_empty());

        // A byte route's error still uses its ordinary JSON problem contract.
        let negative =
            PreparedChecks::for_endpoint(&ResponseChecks::default(), Some(&endpoint), 403).unwrap();
        let mut problem_headers = HeaderMap::from_iter([
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/problem+json"),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            ),
            (
                HeaderName::from_static("x-denied"),
                HeaderValue::from_static("denied"),
            ),
        ]);
        let problem = br#"{"type":"about:blank","title":"Forbidden","status":403,"code":"forbidden","detail":"Denied"}"#;
        assert!(negative
            .failures(403, 403, &problem_headers, problem, 1.0)
            .is_empty());
        assert!(!negative
            .failures(403, 403, &problem_headers, b"{}", 1.0)
            .is_empty());
        problem_headers.remove("x-denied");
        assert!(!negative
            .failures(403, 403, &problem_headers, problem, 1.0)
            .is_empty());

        let malformed = endpoint.map_contract(|contract| {
            contract.response_header(200, "x-receipt", json!({"type":"string", "pattern":"["}))
        });
        assert!(
            PreparedChecks::for_endpoint(&ResponseChecks::default(), Some(&malformed), 200)
                .is_err()
        );
    }

    #[test]
    fn explicit_schema_overrides_success_contract_and_false_is_enforced() {
        let contract = json!({"type":"integer"});
        let inherited = PreparedChecks::new(&ResponseChecks::default(), Some(&contract)).unwrap();
        assert!(inherited
            .failures(200, 200, &json_headers(), b"1", 1.0)
            .is_empty());
        assert!(!inherited
            .failures(200, 200, &json_headers(), br#""wrong""#, 1.0)
            .is_empty());
        let explicit = ResponseChecks {
            schema: Some(json!({"type":"string"})),
            ..Default::default()
        };
        let overridden = PreparedChecks::new(&explicit, Some(&contract)).unwrap();
        assert!(overridden
            .failures(200, 200, &json_headers(), br#""right""#, 1.0)
            .is_empty());
        assert!(!prepared(json!(false))
            .unwrap()
            .failures(200, 200, &json_headers(), b"null", 1.0)
            .is_empty());
    }

    #[test]
    fn explicit_schema_uses_registered_media_decoder_and_retains_preflight_checks() {
        let endpoint = apikit::Endpoint::new(
            apikit::HttpMethod::Get,
            "/ready",
            apikit::Access::Public,
            200,
        )
        .contract(
            apikit::Contract::default()
                .response(200, "text/plain", json!({"type":"string"}))
                .response(200, "application/json", json!({"type":"boolean"})),
        );
        let mut checks = ResponseChecks {
            schema: Some(json!({"type":"string", "const":"ready"})),
            ..Default::default()
        };
        let plain = HeaderMap::from_iter([(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        )]);
        let compiled = PreparedChecks::for_endpoint(&checks, Some(&endpoint), 200).unwrap();
        assert!(compiled
            .failures(200, 200, &plain, b"ready", 1.0)
            .is_empty());
        assert!(compiled
            .failures(200, 200, &json_headers(), br#""ready""#, 1.0)
            .is_empty());
        assert!(!compiled
            .failures(200, 200, &plain, b"wrong", 1.0)
            .is_empty());
        assert!(!compiled.failures(200, 200, &plain, &[0xff], 1.0).is_empty());
        assert!(!compiled
            .failures(200, 200, &json_headers(), b"true", 1.0)
            .is_empty());
        assert!(!compiled
            .failures(200, 200, &HeaderMap::new(), b"ready", 1.0)
            .is_empty());

        // Explicit JSON assertions still require JSON, even on a text route.
        checks.json.insert(String::new(), json!("ready"));
        assert!(!PreparedChecks::for_endpoint(&checks, Some(&endpoint), 200)
            .unwrap()
            .failures(200, 200, &plain, b"ready", 1.0)
            .is_empty());

        // Overriding an assertion never excuses an invalid registered schema.
        let mut invalid = endpoint;
        invalid.contract.responses[0].schema = json!({"type":"unknown"}).into();
        assert!(PreparedChecks::for_endpoint(&checks, Some(&invalid), 200).is_err());
    }

    #[test]
    fn malformed_schema_and_remote_references_are_configuration_errors() {
        for schema in [
            json!({"type":"not-a-type"}),
            json!({"required":"not-an-array"}),
            json!({"$ref":"https://example.invalid/schema"}),
            json!({"$ref":"file:///private/config.json"}),
            json!({"$ref":"relative.json"}),
            json!({"$ref":"#/$defs/missing"}),
            json!({"$ref":"#/%24defs/item", "$defs":{"item":true}}),
            json!({"$schema":"http://json-schema.org/draft-07/schema#"}),
            json!({"$schema":"https://example.invalid/custom-dialect"}),
            json!({"$defs":{"child":{"$id":"https://example.invalid/", "$ref":"#/secret"}}}),
            json!({"$dynamicRef":"https://example.invalid/schema"}),
            json!({"$vocabulary":{"https://example.invalid/vocab":true}}),
        ] {
            assert!(prepared(schema).is_err());
        }
    }

    #[test]
    fn local_refs_cannot_hide_external_refs_in_annotation_values() {
        let schema = json!({
            "$ref":"#/examples/0",
            "examples":[{"$ref":"https://example.invalid/schema"}]
        });
        assert!(prepared(schema).is_err());
        // An ordinary const is instance data, not a schema reference.
        assert!(prepared(json!({"const":{"$ref":"some-data"}})).is_ok());
    }

    #[test]
    fn formats_are_asserted_and_unknown_formats_do_not_silently_pass() {
        let checks = prepared(json!({"type":"string", "format":"uuid"})).unwrap();
        assert!(checks
            .failures(
                200,
                200,
                &json_headers(),
                br#""550e8400-e29b-41d4-a716-446655440000""#,
                1.0
            )
            .is_empty());
        assert!(!checks
            .failures(200, 200, &json_headers(), br#""not-a-uuid""#, 1.0)
            .is_empty());
        assert!(prepared(json!({"type":"string", "format":"application-secret-format"})).is_err());
    }

    #[test]
    fn invalid_content_type_and_malformed_json_are_separate_failures() {
        let checks = prepared(json!({"type":"object"})).unwrap();
        let failures = checks.failures(200, 200, &HeaderMap::new(), b"not-json", 1.0);
        assert_eq!(
            failures,
            [
                "response Content-Type is not a JSON media type",
                "response is not valid JSON"
            ]
        );
        let mut headers = json_headers();
        headers.append(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        assert!(!checks.failures(200, 200, &headers, b"{}", 1.0).is_empty());
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("Application/Vnd.Example+Json; charset=UTF-8"),
        );
        assert!(checks.failures(200, 200, &headers, b"{}", 1.0).is_empty());
    }

    #[test]
    fn diagnostics_and_debug_never_include_expected_or_actual_secrets() {
        let checks = ResponseChecks {
            json: BTreeMap::from([("/private-key".into(), json!("expected-secret"))]),
            headers: BTreeMap::from([("x-secret".into(), "expected-secret".into())]),
            schema: Some(json!({"const":"expected-secret"})),
            ..Default::default()
        };
        assert!(!format!("{checks:?}").contains("expected-secret"));
        let checks = PreparedChecks::new(&checks, None).unwrap();
        let result = checks.failures(
            200,
            200,
            &json_headers(),
            br#"{"private-key":"actual-secret"}"#,
            1.0,
        );
        let diagnostics = format!("{result:?} {checks:?}");
        for secret in ["actual-secret", "expected-secret", "private-key"] {
            assert!(!diagnostics.contains(secret));
        }
        let error = prepared(json!({"type":"schema-secret"})).err().unwrap();
        assert!(!error.contains("schema-secret"));
    }

    #[test]
    fn zero_duration_budget_and_oversized_schemas_are_rejected() {
        assert!(PreparedChecks::new(
            &ResponseChecks {
                max_ms: Some(0),
                ..Default::default()
            },
            None
        )
        .is_err());
        let mut deep = json!(true);
        for _ in 0..=MAX_DOCUMENT_DEPTH {
            deep = json!({"items":deep});
        }
        assert!(prepared(deep).is_err());
        assert!(prepared(json!({"description":"x".repeat(MAX_DOCUMENT_BYTES + 1)})).is_err());
        let many = Value::Array(vec![Value::Bool(true); MAX_DOCUMENT_NODES + 1]);
        assert!(prepared(json!({"allOf":many})).is_err());
    }
}
