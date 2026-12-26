//! Serving an operation through the ordinary managed HTTP route.
//!
//! The route keeps every existing owner: admission, authentication, access,
//! deadline, body limit, problem documents and OpenAPI. Only decoding the input
//! and running the function are shared with the other transports.
use super::{input::Fields, outcome, Frame, Input, InputText, Registration, Watch};
use crate::{
    request::CallLease, Access, ApiError, ApiResult, AppState, Contract, Endpoint, FromScope,
    HttpMethod, PrincipalContext, RequestLimits, RoutePolicy,
};
use apikit_core::OperationContext;
use axum::{
    body::Bytes,
    extract::{FromRequest, Query, RawPathParams, Request},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{json, Map, Value};
use std::{future::Future, pin::Pin, sync::Arc};

type Configure = Box<dyn FnOnce(Endpoint) -> Endpoint + Send + Sync>;

pub(crate) struct HttpRoute {
    method: HttpMethod,
    path: String,
    success: u16,
    configure: Option<Configure>,
    #[cfg(feature = "live")]
    pub(super) stream: Option<crate::realtime::ConnectionPolicy>,
}

impl HttpRoute {
    pub(super) fn new(method: HttpMethod, path: String, success: u16) -> Self {
        Self {
            method,
            path,
            success,
            configure: None,
            #[cfg(feature = "live")]
            stream: None,
        }
    }

    #[cfg(feature = "live")]
    pub(super) fn stream(path: String, policy: crate::realtime::ConnectionPolicy) -> Self {
        Self {
            stream: Some(policy),
            ..Self::new(HttpMethod::Get, path, 200)
        }
    }

    // Its reply is the first event, not an HTTP body.
    fn is_stream(&self) -> bool {
        #[cfg(feature = "live")]
        return self.stream.is_some();
        #[cfg(not(feature = "live"))]
        false
    }

    pub(super) fn configure(
        &mut self,
        next: impl FnOnce(Endpoint) -> Endpoint + Send + Sync + 'static,
    ) {
        self.configure = Some(match self.configure.take() {
            Some(first) => Box::new(move |endpoint| next(first(endpoint))),
            None => Box::new(next),
        });
    }
}

fn reads_query(method: HttpMethod) -> bool {
    matches!(method, HttpMethod::Get | HttpMethod::Delete)
}

fn captures(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
        .filter_map(|segment| segment.strip_prefix('{')?.strip_suffix('}'))
}

/// Derive the endpoint from the operation: same name, access, profile and
/// limits, with the input schema divided between path, query and body.
pub(super) fn endpoint(
    registration: &Registration,
    route: HttpRoute,
) -> Result<(Endpoint, RoutePolicy), String> {
    let definition = &registration.definition;
    let name = &definition.name;
    let summary = definition.summary.as_deref().unwrap_or(name);
    let mut contract = Contract::default().operation(name.as_str(), summary);
    if let Some(mut input) = (registration.input_schema)() {
        let mut captured = false;
        for capture in captures(&route.path) {
            captured = true;
            let mut property = input
                .get_mut("properties")
                .and_then(Value::as_object_mut)
                .and_then(|properties| properties.shift(capture))
                .ok_or_else(|| {
                    format!(
                        "operation {name}: its input has no field for path segment {{{capture}}}"
                    )
                })?;
            if let (Some(definitions), Some(property)) =
                (input.get("$defs").cloned(), property.as_object_mut())
            {
                property.insert("$defs".into(), definitions);
            }
            contract = contract.path_parameter(capture, property);
            if let Some(required) = input.get_mut("required").and_then(Value::as_array_mut) {
                required.retain(|field| field != capture);
                if required.is_empty() {
                    input.as_object_mut().expect("object").remove("required");
                }
            }
        }
        let remaining = input
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|properties| !properties.is_empty());
        if reads_query(route.method) {
            if remaining {
                contract = contract.query(input);
            } else if !captured {
                return Err(format!(
                    "operation {name}: a GET or DELETE input must be an object with named fields"
                ));
            }
        } else if remaining || !captured {
            contract = contract.request_json(input);
        }
        contract = contract.problem(422);
    } else if captures(&route.path).next().is_some() {
        return Err(format!(
            "operation {name}: path segments need an input with fields of the same name"
        ));
    }
    let output = (registration.output_schema)();
    if route.is_stream() {
        // Described with the operation; the transport declares its media type.
    } else if matches!(route.success, 204 | 205) {
        if output.get("type") != Some(&json!("null")) {
            return Err(format!(
                "operation {name}: a bodyless status needs a () result"
            ));
        }
    } else {
        contract = contract.response_json(output);
    }
    if definition.access != Access::Public {
        contract = contract.problem(401).problem(403);
    }
    let mut endpoint = Endpoint::new(
        route.method,
        route.path,
        definition.access.clone(),
        route.success,
    )
    .contract(contract);
    endpoint.policy = definition.profile.clone();
    if let Some(configure) = route.configure {
        endpoint = configure(endpoint);
    }
    if endpoint.access != definition.access || endpoint.policy != definition.profile {
        return Err(format!(
            "operation {name}: access and policy belong to the operation, not its endpoint"
        ));
    }
    // The operation's own concurrency limit spans transports, so the handler
    // takes it instead of giving this route a second one.
    let mut policy = RoutePolicy::new().limits(RequestLimits {
        concurrency: None,
        ..definition.limits
    });
    policy.authorization = definition.authorization.clone();
    Ok((endpoint, policy))
}

// Object key order must not depend on serde_json's optional preserve_order.
trait Shift {
    fn shift(&mut self, key: &str) -> Option<Value>;
}

impl Shift for Map<String, Value> {
    fn shift(&mut self, key: &str) -> Option<Value> {
        let value = self.get_mut(key).map(Value::take);
        self.retain(|name, _| name != key);
        value
    }
}

pub(super) type HandlerFuture = Pin<Box<dyn Future<Output = Response> + Send>>;

/// One non-generic handler per route; `index` selects the operation.
pub(crate) fn handler(
    index: usize,
    endpoint: &Endpoint,
) -> impl Fn(axum::extract::State<AppState>, RawPathParams, Request) -> HandlerFuture + Clone + Send + Sync
{
    let query = reads_query(endpoint.method);
    let success = StatusCode::from_u16(endpoint.success).unwrap_or(StatusCode::OK);
    move |axum::extract::State(state), path, request| {
        Box::pin(async move {
            match serve(index, query, success, state, path, request).await {
                Ok(response) => response,
                Err(error) => error.into_response(),
            }
        })
    }
}

async fn serve(
    index: usize,
    query: bool,
    success: StatusCode,
    state: AppState,
    path: RawPathParams,
    request: Request,
) -> ApiResult<Response> {
    let origin = super::CallOrigin::default();
    run(index, query, &state, path, request, origin, |output| {
        if success == StatusCode::NO_CONTENT || success == StatusCode::RESET_CONTENT {
            return Ok(success.into_response());
        }
        let mut frame = Frame::unbounded();
        frame.output(&output)?;
        let mut response = (success, frame.into_parts().0).into_response();
        let mut response = (success, frame.into_bytes()).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        Ok(response)
    })
    .await
}

/// Run one operation for an HTTP request the route has already admitted.
pub(super) async fn run<R>(
    index: usize,
    query: bool,
    state: &AppState,
    path: RawPathParams,
    request: Request,
    origin: super::CallOrigin,
    finish: impl FnOnce(super::Output) -> ApiResult<R>,
) -> ApiResult<R> {
    let runtime = state.operations_runtime()?;
    let operation = &runtime.list[index];
    let principal = request.extensions().get::<PrincipalContext>().cloned();
    let refuse =
        |error| runtime.refuse(&operation.name, Some(operation), principal.as_ref(), error);
    let context = FromScope::<OperationContext>::from_extensions(request.extensions())
        .ok_or_else(ApiError::internal)?;
    let lease = request
        .extensions()
        .get::<Arc<CallLease>>()
        .cloned()
        .ok_or_else(ApiError::internal)?;
    lease.hold(operation.budget.try_acquire_endpoint().map_err(&refuse)?);
    let input = read(query, path, request).await.map_err(&refuse)?;
    let call = runtime.call(
        state.clone(),
        operation,
        &operation.name,
        principal.clone(),
        context,
        &lease,
        origin,
    );
    let mut watch = Watch::start(runtime, &call);
    let result = super::guarded(async {
        let output = runtime.execute(call, input).await?;
        finish(output)
    })
    .await;
    if let Some(watch) = &mut watch {
        let error = result.as_ref().err();
        watch.report(outcome(error), error);
    }
    result.map_err(|error| runtime.present(error))
}

async fn read(query: bool, path: RawPathParams, request: Request) -> ApiResult<Input> {
    let refused = |status, detail: &'static str| ApiError::new(status, "invalid_input", detail);
    let mut text: Vec<(String, String)> = path
        .iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    if query {
        let Query(pairs) = Query::<Vec<(String, String)>>::try_from_uri(request.uri())
            .map_err(|_| refused(StatusCode::BAD_REQUEST, "The query string is not valid."))?;
        text.extend(pairs);
        return Fields::new(text, Map::new()).map(|fields| Input::Fields(Box::new(fields)));
    }
    let json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| {
            let media = media.trim().to_ascii_lowercase();
            media == "application/json"
                || (media.starts_with("application/") && media.ends_with("+json"))
        });
    let body = Bytes::from_request(request, &())
        .await
        .map_err(|rejection| {
            if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                ApiError::payload_too_large()
            } else {
                refused(rejection.status(), "The request body could not be read.")
            }
        })?;
    if !body.is_empty() && !json {
        return Err(refused(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "The request body must be application/json.",
        ));
    }
    if text.is_empty() {
        if body.is_empty() {
            return Ok(Input::Json(InputText::new("null")));
        }
        let body = String::from_utf8(body.into())
            .map_err(|_| refused(StatusCode::BAD_REQUEST, "The request body is not UTF-8."))?;
        return Ok(Input::Json(InputText::new(body)));
    }
    let body = if body.is_empty() {
        Map::new()
    } else {
        serde_json::from_slice(&body).map_err(super::invalid_input)?
    };
    Fields::new(text, body).map(|fields| Input::Fields(Box::new(fields)))
}
