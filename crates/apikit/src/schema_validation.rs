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
use std::{borrow::Cow, collections::BTreeMap, sync::Arc};

const MIN_PROBLEM_BODY_BYTES: usize = 4 * 1024;

/// Explicit body-buffering policy. Disabled unless installed with
/// `Api::schema_validation`; request limits can only tighten this ceiling.
/// Error `application/problem+json` bodies get at least 4 KiB so a small payload
/// ceiling can still carry a validated protocol error. Request and ordinary
/// response limits are unchanged. Problem schemas and status checks still apply.
/// Declared byte streams keep their byte contract and are never JSON-buffered;
/// registered JSON/text responses and problem envelopes are still validated.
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

/// The compiler is reachable only when the application installs validation.
/// Keeping its entry point in this construction-time registration allows an
/// enabled-but-unused build to discard compiler code. Request validation still
/// uses the same concrete PreparedValidation; this adds no request dispatch.
#[derive(Clone, Copy)]
pub(crate) struct InstalledValidation {
    policy: SchemaValidation,
    prepare: PrepareValidation,
}

type PrepareValidation = fn(
    &Endpoint,
    SchemaValidation,
    &mut Option<Arc<jsonschema::Validator>>,
) -> Result<PreparedValidation, AppError>;

impl InstalledValidation {
    pub(crate) fn new(policy: SchemaValidation) -> Self {
        Self {
            policy,
            prepare: PreparedValidation::new,
        }
    }

    pub(crate) fn check(self) -> Result<(), AppError> {
        self.policy.check()
    }

    pub(crate) fn prepare(
        self,
        endpoint: &Endpoint,
        problem: &mut Option<Arc<jsonschema::Validator>>,
    ) -> Result<PreparedValidation, AppError> {
        (self.prepare)(endpoint, self.policy, problem)
    }
}

pub(crate) struct PreparedValidation {
    max_body_bytes: usize,
    status_only_success: Option<u16>,
    byte_success: Option<u16>,
    request: Option<jsonschema::Validator>,
    request_optional: bool,
    responses: BTreeMap<u16, BTreeMap<String, jsonschema::Validator>>,
    problem: Arc<jsonschema::Validator>,
    /// The route has an [`ErrorFormat`](crate::ErrorFormat).
    pub(crate) formats_errors: bool,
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
    pub(crate) fn new(
        endpoint: &Endpoint,
        policy: SchemaValidation,
        problem: &mut Option<Arc<jsonschema::Validator>>,
    ) -> Result<Self, AppError> {
        policy.check()?;
        let mut responses: BTreeMap<u16, BTreeMap<String, jsonschema::Validator>> = BTreeMap::new();
        let contract = &endpoint.contract;
        if let Some(schema) = &contract.response_schema {
            responses
                .entry(endpoint.success)
                .or_default()
                .insert("application/json".into(), compile(schema)?);
        }
        for response in &contract.responses {
            if !json_media(&response.content_type) && !text_media(&response.content_type) {
                return Err(AppError::Invalid(
                    "runtime schema validation supports only JSON and UTF-8 text media".into(),
                ));
            }
            responses
                .entry(response.status)
                .or_default()
                .insert(response.content_type.clone(), compile(&response.schema)?);
        }
        let request = contract.request_schema.as_ref().map(compile).transpose()?;
        // This holder belongs to one check/build pass. Explicit route error
        // schemas remain in responses; only the immutable fallback is shared.
        let problem = match problem {
            Some(problem) => problem.clone(),
            slot @ None => {
                let validator = Arc::new(compile(&crate::problem_schema())?);
                *slot = Some(validator.clone());
                validator
            }
        };
        Ok(Self {
            max_body_bytes: policy.max_body_bytes,
            status_only_success: (contract.response_bytes.is_none()
                && !responses.contains_key(&endpoint.success))
            .then_some(endpoint.success),
            byte_success: contract
                .response_bytes
                .is_some()
                .then_some(endpoint.success),
            request,
            request_optional: contract.request_body_optional,
            responses,
            problem,
            formats_errors: false,
        })
    }

    fn request_validator(&self, headers: &HeaderMap) -> Option<&jsonschema::Validator> {
        let validator = self.request.as_ref()?;
        // Match Axum Option<Json>: no Content-Type is absence; a present wrong
        // media type is still a rejection, and an empty JSON body is malformed.
        if self.request_optional && !headers.contains_key(header::CONTENT_TYPE) {
            None
        } else {
            Some(validator)
        }
    }

    pub(crate) fn request_is_passthrough(&self, headers: &HeaderMap) -> bool {
        self.request_validator(headers).is_none()
    }

    pub(crate) async fn request(
        &self,
        request: Request,
        route_limit: usize,
    ) -> Result<Request, ApiError> {
        let Some(validator) = self.request_validator(request.headers()) else {
            return Ok(request);
        };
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

    pub(crate) fn response_is_passthrough(&self, method: &Method, status: StatusCode) -> bool {
        // Conditional GET/HEAD is a protocol result with no entity body.
        // A status-only success has no declared body schema. Its presence is
        // computed from the immutable response alternatives during preparation.
        // Byte success still verifies its managed producer and media metadata.
        (status == StatusCode::NOT_MODIFIED && (method == Method::GET || method == Method::HEAD))
            || self.status_only_success == Some(status.as_u16())
    }

    pub(crate) async fn response(&self, method: &Method, response: Response) -> Response {
        // The coordinator writes the answer and checks that the route declares it.
        #[cfg(feature = "files")]
        if response
            .extensions()
            .get::<crate::files::FileReply>()
            .is_some()
        {
            return response;
        }
        // The package made it, and it gets its form only after this. What the route
        // declares for the status describes that form.
        if self.formats_errors && crate::error::is_managed(&response) {
            return response;
        }
        let status = response.status();
        if self.byte_success == Some(status.as_u16()) {
            #[cfg(feature = "byte-streams")]
            if crate::byte_streams::valid_response(&response) {
                return response;
            }
            return response_error();
        }
        if self.response_is_passthrough(method, status) {
            return response;
        }
        let alternatives = self.responses.get(&status.as_u16());
        let Some(media) = media(response.headers()) else {
            return response_error();
        };
        let validator =
            if let Some(validator) = alternatives.and_then(|schemas| schemas.get(media.as_ref())) {
                validator
            } else if alternatives.is_none()
                && (status.is_client_error() || status.is_server_error())
                && media == "application/problem+json"
            {
                self.problem.as_ref()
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
        let is_problem = media == "application/problem+json";
        let is_json = json_media(&media);
        let is_text = text_media(&media);
        let response_limit = if is_problem && (status.is_client_error() || status.is_server_error())
        {
            self.max_body_bytes.max(MIN_PROBLEM_BODY_BYTES)
        } else {
            self.max_body_bytes
        };
        // End the header borrow (or release normalization storage) before the
        // response moves into its bounded body read.
        drop(media);
        let (parts, body) = response.into_parts();
        let Ok(bytes) = to_bytes(body, response_limit).await else {
            return response_error();
        };
        let value = if is_json {
            serde_json::from_slice::<Value>(&bytes).ok()
        } else if is_text {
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
        if is_problem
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

fn media(headers: &HeaderMap) -> Option<Cow<'_, str>> {
    let mut values = headers.get_all(header::CONTENT_TYPE).iter();
    let first = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    let media = first.split(';').next()?.trim();
    Some(if media.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(media.to_ascii_lowercase())
    } else {
        Cow::Borrowed(media)
    })
}

fn json_media(media: &str) -> bool {
    media == "application/json"
        || media
            .strip_prefix("application/")
            .is_some_and(|subtype| subtype.len() > 5 && subtype.ends_with("+json"))
}

fn text_media(media: &str) -> bool {
    matches!(
        media,
        "text/plain" | "text/html" | "application/xml" | "text/xml"
    )
}

pub(crate) async fn origin_response(
    State(validation): State<Arc<PreparedValidation>>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let id = crate::FromScope::<crate::RequestContext>::from_extensions(request.extensions())
        .expect("managed request context")
        .id;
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
        PreparedValidation::new(&endpoint, SchemaValidation::new(32), &mut None).unwrap()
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

    #[test]
    fn passthrough_preserves_explicit_schema_and_protocol_boundaries() {
        let ordinary = prepared(Contract::default());
        let required = prepared(Contract::default().request_json(json!({"type":"string"})));
        let optional =
            prepared(Contract::default().optional_request_json(json!({"type":"string"})));
        let mut headers = HeaderMap::new();
        assert!(ordinary.request_is_passthrough(&headers));
        assert!(!required.request_is_passthrough(&headers));
        assert!(optional.request_is_passthrough(&headers));
        headers.insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
        assert!(ordinary.request_is_passthrough(&headers));
        assert!(!required.request_is_passthrough(&headers));
        assert!(!optional.request_is_passthrough(&headers));
        let typed = prepared(Contract::default().response_json(json!({"type":"string"})));
        let explicit = prepared(Contract::default().response(
            200,
            "application/json",
            json!({"type":"string"}),
        ));
        for method in [Method::GET, Method::HEAD, Method::POST] {
            assert!(ordinary.response_is_passthrough(&method, StatusCode::OK));
            assert!(!typed.response_is_passthrough(&method, StatusCode::OK));
            assert!(!explicit.response_is_passthrough(&method, StatusCode::OK));
            assert!(!ordinary.response_is_passthrough(&method, StatusCode::BAD_REQUEST));
            assert_eq!(
                typed.response_is_passthrough(&method, StatusCode::NOT_MODIFIED),
                method == Method::GET || method == Method::HEAD,
            );
        }
    }

    #[cfg(feature = "byte-streams")]
    #[tokio::test]
    async fn byte_success_retains_producer_validation_on_the_schema_fast_path() {
        use crate::{byte_streams::ByteDownload, ByteStreamContract};
        use axum::body::Bytes;

        let validation =
            prepared(Contract::default().response_bytes(ByteStreamContract::new(64, 8, 16)));
        for method in [Method::GET, Method::HEAD, Method::POST] {
            assert!(!validation.response_is_passthrough(&method, StatusCode::OK));
            let plain = (
                [(header::CONTENT_TYPE, "application/octet-stream")],
                "bytes",
            )
                .into_response();
            assert_rejected(validation.response(&method, plain).await).await;
        }
        let managed = ByteDownload::bytes(Bytes::from_static(b"bytes"), 8)
            .unwrap()
            .into_response();
        let response = validation.response(&Method::GET, managed).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(response.into_body(), 64).await.unwrap().as_ref(),
            b"bytes"
        );
    }

    #[tokio::test]
    async fn media_lookup_preserves_case_parameters_and_duplicate_rejection() {
        for (declared, mixed, body) in [
            (
                "application/json",
                "Application/JSON; charset=UTF-8",
                "\"hello\"",
            ),
            (
                "application/vnd.apikit+json",
                "Application/Vnd.Apikit+Json; charset=UTF-8",
                "\"hello\"",
            ),
            ("text/plain", "Text/Plain; charset=UTF-8", "hello"),
        ] {
            let schema = json!({"type":"string", "const":"hello"});
            let validation = prepared(
                Contract::default()
                    .request_json(schema.clone())
                    .response(200, declared, schema),
            );
            for content_type in [declared, mixed] {
                if json_media(declared) {
                    let request = Request::builder()
                        .header(header::CONTENT_TYPE, content_type)
                        .body(Body::from(body))
                        .unwrap();
                    let request = validation.request(request, 32).await.unwrap();
                    assert_eq!(
                        &to_bytes(request.into_body(), 32).await.unwrap()[..],
                        body.as_bytes(),
                    );
                }
                let response = ([(header::CONTENT_TYPE, content_type)], body).into_response();
                let response = validation.response(&Method::POST, response).await;
                assert_eq!(response.status(), StatusCode::OK);
                assert_eq!(
                    &to_bytes(response.into_body(), 32).await.unwrap()[..],
                    body.as_bytes(),
                );
            }
            let mut response = ([(header::CONTENT_TYPE, declared)], body).into_response();
            response
                .headers_mut()
                .append(header::CONTENT_TYPE, "application/json".parse().unwrap());
            assert_rejected(validation.response(&Method::POST, response).await).await;
        }
        let validation = prepared(Contract::default().request_json(json!({"type":"string"})));
        let request = Request::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("\"hello\""))
            .unwrap();
        let error = validation.request(request, 32).await.unwrap_err();
        assert_eq!(
            error.into_response().status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
    }

    #[tokio::test]
    async fn shared_problem_fallback_does_not_replace_status_or_route_constraints() {
        let mut common_problem = None;
        let mut restricted = crate::problem_schema();
        restricted["properties"]["code"]["const"] = json!("only_this_route");
        let endpoint = Endpoint::new(HttpMethod::Get, "/restricted", Access::Public, 200)
            .contract(Contract::default().response(400, "application/problem+json", restricted));
        let restricted =
            PreparedValidation::new(&endpoint, SchemaValidation::default(), &mut common_problem)
                .unwrap();
        let endpoint = Endpoint::new(HttpMethod::Get, "/ordinary", Access::Public, 200).contract(
            Contract::default().response(422, "application/json", json!({"type":"string"})),
        );
        let ordinary =
            PreparedValidation::new(&endpoint, SchemaValidation::default(), &mut common_problem)
                .unwrap();
        let unrelated =
            || ApiError::new(StatusCode::BAD_REQUEST, "ordinary", "Ordinary.").into_response();
        assert_rejected(restricted.response(&Method::GET, unrelated()).await).await;
        assert_eq!(
            ordinary.response(&Method::GET, unrelated()).await.status(),
            StatusCode::BAD_REQUEST,
        );
        // Explicit alternatives for 422 do not permit the generic problem fallback.
        assert_rejected(
            ordinary
                .response(
                    &Method::GET,
                    ApiError::invalid("Wrong representation.").into_response(),
                )
                .await,
        )
        .await;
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
        let validation =
            prepared(Contract::default().response(400, "application/problem+json", problem));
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
