//! One definition, one function: in process and over HTTP.
#![cfg(feature = "operations")]
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, IssuerId, Permission, PrincipalContext,
        PrincipalId, SubjectId,
    },
    axum::{
        body::{to_bytes, Body},
        http::{HeaderMap, Request, StatusCode},
    },
    core::{metrics::OperationOutcome, OperationContext},
    operations::{Call, Operation, Operations, OperationsHandle, RawJson},
    prelude::*,
    Config,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tower::ServiceExt;

#[derive(Deserialize, JsonSchema, ApiModel)]
#[api_model(validate = check_post)]
#[serde(deny_unknown_fields)]
struct Post {
    room: u64,
    text: String,
}

fn check_post(post: &Post) -> ApiResult<()> {
    if post.text.trim().is_empty() {
        return Err(ApiError::invalid("text is empty"));
    }
    Ok(())
}

// A hand-written rule beside the derive must run as well.
#[derive(Deserialize, JsonSchema, ApiModel)]
struct Rename {
    name: String,
}

impl Validate for Rename {
    fn validate(&self) -> ApiResult<()> {
        if self.name.len() > 8 {
            return Err(ApiError::invalid("name is too long"));
        }
        Ok(())
    }
}

#[derive(Deserialize, JsonSchema, ApiModel)]
struct History {
    room: u64,
    limit: Option<u8>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
struct Posted {
    room: u64,
    text: String,
    by: Option<String>,
}

fn by(call: &Call) -> Option<String> {
    call.principal()
        .map(|principal| principal.subject().as_str().to_owned())
}

async fn post(call: Call, input: Post) -> ApiResult<Posted> {
    call.check()?;
    Ok(Posted {
        room: input.room,
        text: input.text,
        by: by(&call),
    })
}

async fn history(_: Call, input: History) -> ApiResult<Vec<u64>> {
    Ok((0..u64::from(input.limit.unwrap_or(2)))
        .map(|index| input.room + index)
        .collect())
}

#[derive(Debug, thiserror::Error)]
#[error("connection to 10.0.0.7 refused")]
struct Backend;

type Seen = Arc<Mutex<Vec<(String, OperationOutcome, Option<String>)>>>;

fn operations(seen: Seen) -> Operations {
    Operations::new()
        .add(
            Operation::new("messages.post", Access::Permission("chat:write".into())).http(
                HttpMethod::Post,
                "/rooms/{room}/messages",
                201,
            ),
            post,
        )
        .add(
            Operation::new("messages.list", Access::Public)
                .read_only()
                .http(HttpMethod::Get, "/rooms/{room}/messages", 200)
                .summary("Recent messages"),
            history,
        )
        .add(
            Operation::new("rooms.rename", Access::Public),
            |_, input: Rename| async move { Ok(input.name) },
        )
        .add(
            Operation::new("rooms.leave", Access::Public).http(HttpMethod::Post, "/leave", 204),
            |_, ()| async { Ok(()) },
        )
        .add(
            Operation::new("fail.panic", Access::Public).http(HttpMethod::Post, "/panic", 200),
            |_, ()| async {
                if true {
                    panic!("secret detail");
                }
                Ok(())
            },
        )
        .add(
            Operation::new("fail.unexpected", Access::Public).http(HttpMethod::Post, "/bad", 200),
            |_, ()| async { Err::<(), _>(ApiError::unexpected(Backend)) },
        )
        .add(Operation::new("fail.own", Access::Public), |_, ()| async {
            Err::<(), _>(
                ApiError::new(
                    StatusCode::CONFLICT,
                    "room_archived",
                    "The room is archived.",
                )
                .with_data(json!({"since": 5})),
            )
        })
        .add(
            Operation::new("slow", Access::Public).timeout(Duration::from_millis(20)),
            |_, ()| std::future::pending::<ApiResult<()>>(),
        )
        .add(
            Operation::new("single", Access::Public).concurrency(1),
            |_, ()| async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(())
            },
        )
        .fallback(
            Operation::new("elsewhere", Access::Authenticated),
            |call: Call, input: RawJson| async move {
                RawJson::new(format!(
                    "{{\"asked\":{:?},\"input\":{}}}",
                    call.name(),
                    input.get()
                ))
                .map_err(ApiError::unexpected)
            },
        )
        .observe(move |event| {
            seen.lock().unwrap().push((
                event.name().to_owned(),
                event.outcome(),
                event
                    .error()
                    .and_then(|error| Some(error.source()?.to_string())),
            ));
        })
}

struct Header;

#[async_trait::async_trait]
impl Authenticator for Header {
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::ApiKeyHeader {
            name: "x-user".into(),
        }
    }
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        let name = headers
            .get("x-user")
            .and_then(|value| value.to_str().ok())
            .ok_or(AuthenticationError::MissingCredentials)?;
        Ok(user(name, name == "ada"))
    }
}

fn user(name: &str, writes: bool) -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("tests").unwrap(),
            SubjectId::new(name).unwrap(),
        ),
        None,
        [],
        writes.then(|| Permission::new("chat:write").unwrap()),
        AuthenticationMethod::ApiKey,
        None,
    )
    .unwrap()
}

async fn running(seen: Seen) -> apikit_rs::RunningApi {
    Api::new("chat")
        .authenticator(Header)
        .operations(operations(seen))
        .build()
        .await
        .unwrap()
}

async fn refused(handle: &OperationsHandle, name: &str, input: Value) -> ApiError {
    handle.call::<Value>(name, None, input).await.unwrap_err()
}

#[tokio::test]
async fn in_process_calls_share_rules_errors_and_observation() {
    let seen = Seen::default();
    let running = running(seen.clone()).await;
    let handle = running.operations().unwrap().clone();

    let posted: Posted = handle
        .call(
            "messages.post",
            Some(user("ada", true)),
            json!({"room": 1, "text": "hi"}),
        )
        .await
        .unwrap();
    assert_eq!(posted.by.as_deref(), Some("ada"));

    for (principal, status) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some(user("bob", false)), StatusCode::FORBIDDEN),
    ] {
        let error = handle
            .call::<Value>("messages.post", principal, json!({"room": 1, "text": "hi"}))
            .await
            .unwrap_err();
        assert_eq!(error.status(), status);
    }

    for (name, input, code) in [
        ("messages.list", json!({"room": "x"}), "invalid_input"),
        (
            "rooms.rename",
            json!({"name": "far too long"}),
            "validation_failed",
        ),
        ("fail.own", json!(null), "room_archived"),
        ("fail.panic", json!(null), "internal_error"),
        ("fail.unexpected", json!(null), "internal_error"),
        ("slow", json!(null), "endpoint_deadline_exceeded"),
    ] {
        let error = refused(&handle, name, input).await;
        assert_eq!(error.code(), code, "{name}");
        assert!(!format!("{error:?}").contains("10.0.0.7"));
    }
    assert_eq!(
        refused(&handle, "fail.own", json!(null)).await.data(),
        Some(&json!({"since": 5}))
    );

    let first = tokio::spawn({
        let handle = handle.clone();
        async move { handle.call::<()>("single", None, json!(null)).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        refused(&handle, "single", json!(null)).await.code(),
        "endpoint_capacity_exceeded"
    );
    first.await.unwrap().unwrap();
    drop(handle);
    running.shutdown().await.unwrap();

    let seen = seen.lock().unwrap();
    let find = |name: &str| {
        seen.iter()
            .find(|(seen, ..)| seen == name)
            .unwrap_or_else(|| panic!("{name} was not observed"))
    };
    assert_eq!(find("messages.post").1, OperationOutcome::Success);
    assert_eq!(find("messages.list").1, OperationOutcome::ClientError);
    assert_eq!(find("fail.own").1, OperationOutcome::ClientError);
    assert_eq!(find("slow").1, OperationOutcome::Deadline);
    assert_eq!(find("fail.unexpected").1, OperationOutcome::ServerError);
    assert_eq!(
        find("fail.unexpected").2.as_deref(),
        Some("connection to 10.0.0.7 refused")
    );
    assert!(find("fail.panic")
        .2
        .as_deref()
        .unwrap()
        .contains("secret detail"));
    assert!(seen
        .iter()
        .any(|(name, outcome, _)| name == "single" && *outcome == OperationOutcome::Rejected));
}

#[tokio::test]
async fn unregistered_names_reach_the_fallback_under_its_own_access() {
    let running = running(Seen::default()).await;
    let handle = running.operations().unwrap();
    assert_eq!(
        refused(handle, "old.thing", json!(1)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let reply: Value = handle
        .call("old.thing", Some(user("bob", false)), json!({"n": 1}))
        .await
        .unwrap();
    assert_eq!(reply, json!({"asked": "old.thing", "input": {"n": 1}}));
}

#[tokio::test]
async fn dropping_a_call_is_observed_as_cancelled() {
    let seen = Seen::default();
    let running = running(seen.clone()).await;
    let call = running
        .operations()
        .unwrap()
        .call::<()>("single", None, json!(null));
    assert!(tokio::time::timeout(Duration::from_millis(20), call)
        .await
        .is_err());
    assert_eq!(seen.lock().unwrap()[0].1, OperationOutcome::Cancelled);
}

#[tokio::test]
async fn http_serves_the_same_definition_through_the_managed_route() {
    let running = running(Seen::default()).await;
    let send = |method: &str, path: &str, user: Option<&str>, body: Option<Value>| {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(user) = user {
            request = request.header("x-user", user);
        }
        let request = match body {
            Some(body) => request
                .header("content-type", "application/json")
                .body(Body::from(body.to_string())),
            None => request.body(Body::empty()),
        }
        .unwrap();
        let router = running.router();
        async move {
            let response = router.oneshot(request).await.unwrap();
            let status = response.status().as_u16();
            let body = to_bytes(response.into_body(), 65536).await.unwrap();
            (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
        }
    };
    let messages = "/rooms/4/messages";
    assert_eq!(
        send("POST", messages, Some("ada"), Some(json!({"text": "hi"}))).await,
        (201, json!({"room": 4, "text": "hi", "by": "ada"}))
    );
    assert_eq!(
        send("GET", "/rooms/4/messages?limit=3", None, None).await,
        (200, json!([4, 5, 6]))
    );
    assert_eq!(send("POST", "/leave", None, None).await, (204, Value::Null));
    for (method, path, user, body, status, code) in [
        (
            "POST",
            messages,
            None,
            Some(json!({"text": "hi"})),
            401,
            "authentication_required",
        ),
        (
            "POST",
            messages,
            Some("bob"),
            Some(json!({"text": "hi"})),
            403,
            "forbidden",
        ),
        (
            "POST",
            messages,
            Some("ada"),
            Some(json!({"text": " "})),
            422,
            "validation_failed",
        ),
        // The body may not replace the room the path named.
        (
            "POST",
            messages,
            Some("ada"),
            Some(json!({"room": 5, "text": "hi"})),
            422,
            "invalid_input",
        ),
        (
            "POST",
            messages,
            Some("ada"),
            Some(json!([1])),
            422,
            "invalid_input",
        ),
        ("GET", "/rooms/x/messages", None, None, 422, "invalid_input"),
        (
            "GET",
            "/rooms/4/messages?limit=900",
            None,
            None,
            422,
            "invalid_input",
        ),
        (
            "GET",
            "/rooms/4/messages?limit=1&limit=2",
            None,
            None,
            422,
            "invalid_input",
        ),
        ("POST", "/panic", None, None, 500, "internal_error"),
        ("POST", "/bad", None, None, 500, "internal_error"),
    ] {
        let (actual, problem) = send(method, path, user, body).await;
        assert_eq!((actual, &problem["code"]), (status, &json!(code)), "{path}");
        assert!(!problem.to_string().contains("10.0.0.7"));
        assert!(!problem.to_string().contains("secret"));
    }
}

#[tokio::test]
async fn errors_are_presented_after_they_are_observed() {
    let seen = Arc::new(Mutex::new(None));
    let running = Api::new("chat")
        .operations(
            Operations::new()
                .add(Operation::new("fail", Access::Public), |_, ()| async {
                    Err::<(), _>(ApiError::unexpected(Backend))
                })
                .observe({
                    let seen = seen.clone();
                    move |event| {
                        *seen.lock().unwrap() = event
                            .error()
                            .and_then(ApiError::source)
                            .map(ToString::to_string);
                        panic!("a broken observer");
                    }
                })
                .present_errors(|error| match error.source() {
                    Some(_) => ApiError::new(StatusCode::BAD_GATEWAY, "backend_down", "Try later."),
                    None => error,
                }),
        )
        .build()
        .await
        .unwrap();
    let error = refused(running.operations().unwrap(), "fail", json!(null)).await;
    assert_eq!(error.code(), "backend_down");
    assert!(seen.lock().unwrap().as_ref().unwrap().contains("10.0.0.7"));
}

#[test]
fn definitions_are_checked_before_anything_starts() {
    let echo = |_: Call, _: ()| async { Ok(()) };
    let reject = |operations: Operations, reason: &str| {
        let error = Api::new("chat").operations(operations).check().unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    };
    let public = |name: &str| Operation::new(name, Access::Public);
    reject(Operations::new().add(public("a b"), echo), "names are");
    reject(
        Operations::new()
            .add(public("a"), echo)
            .add(public("a"), echo),
        "registered twice",
    );
    reject(
        Operations::new().add(Operation::new("a", Access::Authenticated), echo),
        "verified authenticator",
    );
    reject(
        Operations::new().add(public("a").timeout(Duration::from_secs(60)), echo),
        "timeout",
    );
    reject(
        Operations::new().add(public("a").policy("missing"), echo),
        "unknown policy profile",
    );
    reject(
        Operations::new().add(public("a").http(HttpMethod::Post, "/a/{id}", 204), echo),
        "path segments need an input",
    );
    reject(
        Operations::new().add(public("a").http(HttpMethod::Get, "/a/{id}", 200), history),
        "no field for path segment",
    );
    assert!(Api::new("chat")
        .config(Config::default())
        .operations(Operations::new().add(public("a"), echo))
        .operations(Operations::new())
        .check()
        .is_err());
}

#[test]
fn the_contract_lists_every_operation_and_divides_http_input() {
    let api = Api::new("chat")
        .authenticator(Header)
        .operations(operations(Seen::default()));
    let contracts = api.operation_contracts();
    let list = contracts
        .iter()
        .find(|contract| contract.name == "messages.list")
        .unwrap();
    assert!(list.read_only);
    assert_eq!(list.output["type"], "array");
    let document = api.openapi().unwrap();
    let post = &document["paths"]["/rooms/{room}/messages"]["post"];
    assert_eq!(post["operationId"], "messages.post");
    assert_eq!(post["parameters"][0]["name"], "room");
    let body = post["requestBody"].to_string();
    assert!(body.contains("text") && !body.contains("room"));
    let get = &document["paths"]["/rooms/{room}/messages"]["get"];
    assert_eq!(get["summary"], "Recent messages");
    assert_eq!(get["parameters"].as_array().unwrap().len(), 2);
}
