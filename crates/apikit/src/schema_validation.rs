//! Optional body validation uses the registry's standalone schemas, never a second registry.
use crate::{
    contract::{document_within_budget, schema_shape},
    ApiError, AppError, Endpoint,
};
use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{header, HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

/// Explicit body-buffering policy. Disabled unless installed with
/// `Api::schema_validation`; request limits can only tighten this ceiling.
/// Registered streaming/binary media are unsupported in this mode.
#[derive(Clone, Copy, Debug)]
pub struct SchemaValidation {
    max_body_bytes: usize,
}

impl Default for SchemaValidation {
    fn default() -> Self {
        Self::new(1024 * 1024)
    }
}

impl SchemaValidation {
    pub fn new(max_body_bytes: usize) -> Self {
        Self { max_body_bytes }
    }

    pub(crate) fn check(self) -> Result<(), AppError> {
        if !(1..=16 * 1024 * 1024).contains(&self.max_body_bytes) {
            return Err(AppError::Invalid(
                "schema validation body limit must be 1..=16777216 bytes".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) struct PreparedValidation {
    max_body_bytes: usize,
    success: u16,
    request: Option<jsonschema::Validator>,
    request_optional: bool,
    responses: BTreeMap<(u16, String), jsonschema::Validator>,
    problem: jsonschema::Validator,
}

fn compile(schema: &Value) -> Result<jsonschema::Validator, AppError> {
    let invalid = || AppError::Invalid("invalid or unsupported runtime body schema".into());
    if !schema_shape(schema) {
        return Err(invalid());
    }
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
        .map_err(|_| invalid())
}

impl PreparedValidation {
    pub(crate) fn new(endpoint: &Endpoint, policy: SchemaValidation) -> Result<Self, AppError> {
        policy.check()?;
        let mut responses = BTreeMap::new();
        let contract = &endpoint.contract;
        if let Some(schema) = &contract.response_schema {
            responses.insert(
                (endpoint.success, "application/json".into()),
                compile(schema)?,
            );
        }
        for response in &contract.responses {
            if !json_media(&response.content_type) && !text_media(&response.content_type) {
                return Err(AppError::Invalid(
                    "runtime schema validation supports only JSON and UTF-8 text media".into(),
                ));
            }
            responses.insert(
                (response.status, response.content_type.clone()),
                compile(&response.schema)?,
            );
        }
        Ok(Self {
            max_body_bytes: policy.max_body_bytes,
            success: endpoint.success,
            request: contract.request_schema.as_ref().map(compile).transpose()?,
            request_optional: contract.request_body_optional,
            responses,
            problem: compile(&crate::problem_schema())?,
        })
    }

    pub(crate) async fn request(
        &self,
        request: Request,
        route_limit: usize,
    ) -> Result<Request, ApiError> {
        let Some(validator) = &self.request else {
            return Ok(request);
        };
        // Match Axum Option<Json>: no Content-Type is absence; a present wrong
        // media type is still a rejection, and an empty JSON body is malformed.
        if self.request_optional && !request.headers().contains_key(header::CONTENT_TYPE) {
            return Ok(request);
        }
        if !media(request.headers()).is_some_and(|media| json_media(&media)) {
            return Err(ApiError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "Request content type must be JSON.",
            ));
        }
        if request.headers().contains_key(header::CONTENT_ENCODING) {
            return Err(ApiError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_content_encoding",
                "Encoded request bodies are unsupported by schema validation.",
            ));
        }
        let (parts, body) = request.into_parts();
        let bytes = to_bytes(body, self.max_body_bytes.min(route_limit))
            .await
            .map_err(|_| ApiError::payload_too_large())?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_json",
                "Request body must contain valid JSON.",
            )
        })?;
        // The wire byte ceiling was enforced while reading. Apply independent
        // depth/node limits, not the registration document's 1 MiB budget.
        if !document_within_budget(&value, usize::MAX) || !validator.is_valid(&value) {
            return Err(ApiError::invalid(
                "Request body does not match the registered schema.",
            ));
        }
        Ok(Request::from_parts(parts, Body::from(bytes)))
    }

    pub(crate) async fn response(&self, method: &Method, response: Response) -> Response {
        let status = response.status();
        // Conditional GET/HEAD is a protocol result with no entity body.
        if status == StatusCode::NOT_MODIFIED && (method == Method::GET || method == Method::HEAD) {
            return response;
        }
        let alternatives = self
            .responses
            .keys()
            .any(|(code, _)| *code == status.as_u16());
        if !alternatives && status.as_u16() == self.success {
            // An untyped contract declares status only. Never pretend it
            // provides a body schema or buffer an undeclared stream.
            return response;
        }
        let Some(media) = media(response.headers()) else {
            return response_error();
        };
        let validator =
            if let Some(validator) = self.responses.get(&(status.as_u16(), media.clone())) {
                validator
            } else if !alternatives
                && (status.is_client_error() || status.is_server_error())
                && media == "application/problem+json"
            {
                &self.problem
            } else {
                return response_error();
            };
        if method == Method::HEAD {
            return response;
        }
        if response.headers().contains_key(header::CONTENT_ENCODING) {
            return response_error();
        }
        let (parts, body) = response.into_parts();
        let Ok(bytes) = to_bytes(body, self.max_body_bytes).await else {
            return response_error();
        };
        let value = if json_media(&media) {
            serde_json::from_slice::<Value>(&bytes).ok()
        } else if text_media(&media) {
            std::str::from_utf8(&bytes)
                .ok()
                .map(|text| Value::String(text.into()))
        } else {
            None
        };
        let Some(value) = value else {
            return response_error();
        };
        if !document_within_budget(&value, usize::MAX) || !validator.is_valid(&value) {
            return response_error();
        }
        if media == "application/problem+json"
            && value.get("status").and_then(Value::as_u64) != Some(u64::from(status.as_u16()))
        {
            return response_error();
        }
        Response::from_parts(parts, Body::from(bytes))
    }
}

fn response_error() -> Response {
    let mut response = ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "response_contract_violation",
        "Response did not match the registered API contract.",
    )
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

fn media(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(header::CONTENT_TYPE).iter();
    let first = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    Some(first.split(';').next()?.trim().to_ascii_lowercase())
}

fn json_media(media: &str) -> bool {
    media == "application/json"
        || media
            .strip_prefix("application/")
            .is_some_and(|subtype| subtype.len() > 5 && subtype.ends_with("+json"))
}

fn text_media(media: &str) -> bool {
    matches!(media, "text/plain" | "text/html")
}

pub(crate) async fn origin_response(
    State(validation): State<Arc<PreparedValidation>>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let id = request
        .extensions()
        .get::<crate::RequestContext>()
        .expect("managed request context")
        .id
        .clone();
    let response = crate::error::normalize_response(next.run(request).await, &id);
    validation.response(&method, response).await
}
