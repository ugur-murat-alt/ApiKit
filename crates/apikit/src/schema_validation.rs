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

const MIN_PROBLEM_BODY_BYTES: usize = 4 * 1024;

/// Explicit body-buffering policy. Disabled unless installed with
/// `Api::schema_validation`; request limits can only tighten this ceiling.
/// Error `application/problem+json` bodies get at least 4 KiB so a small payload
/// ceiling can still carry a validated protocol error. Request and ordinary
/// response limits are unchanged. Problem schemas and status checks still apply.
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
        // A tiny payload limit must not turn a legitimate 413/401/429 into 500
        // merely because the framework's problem envelope is larger. This is a
        // bounded allowance, not a trust bypass for handler-supplied problems:
        // their selected schema, HTTP status and document bounds still apply.
        let response_limit = if media == "application/problem+json"
            && (status.is_client_error() || status.is_server_error())
        {
            self.max_body_bytes.max(MIN_PROBLEM_BODY_BYTES)
        } else {
            self.max_body_bytes
        };
        let (parts, body) = response.into_parts();
        let Ok(bytes) = to_bytes(body, response_limit).await else {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Access, Contract, HttpMethod};
    use axum::Json;
    use serde_json::json;

    fn prepared(contract: Contract) -> PreparedValidation {
        let endpoint = Endpoint::new(HttpMethod::Post, "/items", Access::Public, 200);
        let endpoint = endpoint.contract(contract);
        PreparedValidation::new(&endpoint, SchemaValidation::new(32)).unwrap()
    }

    fn app_problem(status: StatusCode, body: Value) -> Response {
        let mut response = (status, Json(body)).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/problem+json"),
        );
        response
    }

    async fn assert_rejected(response: Response) {
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = to_bytes(response.into_body(), MIN_PROBLEM_BODY_BYTES)
            .await
            .unwrap();
        let problem: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(problem["code"], "response_contract_violation");
    }

    #[tokio::test]
    async fn tiny_payload_budget_preserves_bounded_problems_without_trusting_handler_bodies() {
        let validation = prepared(Contract::default().response_json(json!({"type":"string"})));
        let response = validation
            .response(&Method::POST, ApiError::payload_too_large().into_response())
            .await;
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let bytes = to_bytes(response.into_body(), MIN_PROBLEM_BODY_BYTES)
            .await
            .unwrap();
        assert!(bytes.len() > 32);
        let problem: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(problem["status"], 413);
        assert_eq!(problem["code"], "payload_too_large");

        let mut wrong_status = problem.clone();
        wrong_status["status"] = json!(401);
        let mut oversized = problem.clone();
        oversized["detail"] = json!("x".repeat(MIN_PROBLEM_BODY_BYTES));
        let mut deep = problem;
        let mut nested = Value::Null;
        for _ in 0..70 {
            nested = json!([nested]);
        }
        deep["extension"] = nested;
        for invalid in [json!({"status":413}), wrong_status, oversized, deep] {
            let response = app_problem(StatusCode::PAYLOAD_TOO_LARGE, invalid);
            assert_rejected(validation.response(&Method::POST, response).await).await;
        }
        let malformed = (
            StatusCode::PAYLOAD_TOO_LARGE,
            [(header::CONTENT_TYPE, "application/problem+json")],
            "{",
        )
            .into_response();
        assert_rejected(validation.response(&Method::POST, malformed).await).await;

        // A schema-valid ordinary response still obeys the original 32-byte cap.
        let success = Json("x".repeat(40)).into_response();
        assert_rejected(validation.response(&Method::POST, success).await).await;
    }

    #[tokio::test]
    async fn problem_allowance_preserves_explicit_registered_error_constraints() {
        let mut problem = crate::problem_schema();
        problem["properties"]["code"]["const"] = json!("expected_problem");
        let validation = prepared(Contract::default().response(
            400,
            "application/problem+json",
            problem,
        ));
        let mismatch = ApiError::new(
            StatusCode::BAD_REQUEST,
            "unexpected_problem",
            "A framework error must still satisfy the registered error schema.",
        )
        .into_response();
        assert_rejected(validation.response(&Method::POST, mismatch).await).await;
        let expected = ApiError::new(StatusCode::BAD_REQUEST, "expected_problem", "Expected.");
        let response = validation
            .response(&Method::POST, expected.into_response())
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
