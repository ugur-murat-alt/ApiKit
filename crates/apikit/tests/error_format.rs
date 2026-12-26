//! An application whose form of errors somebody else decided: what its handlers
//! answer goes out as it is, and what the package refuses comes in that form.
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId,
        SubjectId,
    },
    axum::{
        body::{to_bytes, Body},
        http::{header, HeaderMap, HeaderValue, Request, StatusCode},
        response::{IntoResponse, Response},
        Json,
    },
    core::OperationContext,
    prelude::*,
    AllowedHosts, Config, ErrorFormat, OwnError,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::sync::Notify;
use tower::ServiceExt;

const PRIVATE: &str = "private-text-of-a-library";

#[derive(Deserialize)]
struct Count {
    #[allow(dead_code)]
    count: u8,
}

fn taken() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "conflict", "Taken.")
}

fn get(path: &str) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, 200)
}

fn post(path: &str) -> Endpoint {
    Endpoint::new(HttpMethod::Post, path, Access::Public, 200)
}

fn request(method: &str, path: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "api.example")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

async fn text(response: Response) -> String {
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

/// `{"error": ..}` of OAuth (RFC 6749, 5.2), which knows no 422.
fn oauth() -> ErrorFormat {
    let schema = json!({
        "type": "object", "required": ["error"], "additionalProperties": false,
        "properties": {"error": {"type": "string"}, "error_description": {"type": "string"}}
    });
    ErrorFormat::new("application/json", schema, |error, _| {
        json!({"error": error.code(), "error_description": error.detail()}).to_string()
    })
    .status(422, 400)
}

/// The errors of a store that speaks XML.
fn store() -> ErrorFormat {
    ErrorFormat::new("application/xml", json!({"type": "string"}), |error, id| {
        format!(
            "<Error><Code>{}</Code><RequestId>{id}</RequestId></Error>",
            error.code()
        )
    })
}

/// Status, content type and code of an error in the form of [`oauth`].
async fn expect_oauth(response: Response, status: u16, code: &str) -> Value {
    assert_eq!(response.status().as_u16(), status);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert!(response.headers().contains_key("x-request-id"));
    let body: Value = serde_json::from_str(&text(response).await).unwrap();
    assert_eq!(body["error"], code, "{body}");
    assert!(!body.to_string().contains(PRIVATE), "{body}");
    body
}

struct NobodyEnters;

#[async_trait::async_trait]
impl Authenticator for NobodyEnters {
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
    async fn authenticate(
        &self,
        _: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        Err(AuthenticationError::InvalidCredentials)
    }
}

fn answer() -> Response {
    let mut response = (
        StatusCode::CONFLICT,
        [
            (header::CONTENT_TYPE, "application/xml"),
            (header::ETAG, "\"v1\""),
            (header::CONTENT_LANGUAGE, "tr"),
        ],
        "<Error><Code>BucketAlreadyExists</Code></Error>",
    )
        .into_response();
    for cookie in ["a=1", "b=2"] {
        let cookie = HeaderValue::from_static(cookie);
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

#[tokio::test]
async fn an_own_error_goes_out_as_it_is_and_nothing_else_does() {
    let running = Api::new("own errors")
        .route(get("/own"), || async { OwnError(answer()) })
        .route(get("/other"), || async { answer() })
        .route(get("/refused"), || async {
            OwnError(taken().with_source(std::io::Error::other(PRIVATE)))
        })
        .build()
        .await
        .unwrap();
    let ask = |method: &'static str, path: &'static str| {
        let router = running.router();
        async move { router.oneshot(request(method, path, "")).await.unwrap() }
    };

    let response = ask("GET", "/own").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let headers = response.headers().clone();
    assert_eq!(headers[header::CONTENT_TYPE], "application/xml");
    assert_eq!(headers[header::ETAG], "\"v1\"");
    assert_eq!(headers[header::CONTENT_LANGUAGE], "tr");
    assert_eq!(headers.get_all(header::SET_COOKIE).iter().count(), 2);
    assert!(headers.contains_key("x-request-id"));
    assert_eq!(
        text(response).await,
        "<Error><Code>BucketAlreadyExists</Code></Error>"
    );

    let response = ask("HEAD", "/own").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/xml");
    assert_eq!(text(response).await, "");

    // Without being asked for nothing changes, and an ApiError stays one.
    for (path, detail) in [("/other", None), ("/refused", Some("Taken."))] {
        let response = ask("GET", path).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        let body: Value = serde_json::from_str(&text(response).await).unwrap();
        assert!(!body.to_string().contains("Bucket"), "{body}");
        assert!(!body.to_string().contains(PRIVATE), "{body}");
        if let Some(detail) = detail {
            assert_eq!(body["detail"], detail);
        }
    }
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn what_a_handler_did_not_answer_itself_comes_in_the_form_of_the_route() {
    let contract = || Contract::default().errors(oauth());
    let running = Api::new("token")
        .config(Config {
            max_body_bytes: 32,
            ..Config::default()
        })
        .authenticator(NobodyEnters)
        .route(
            post("/count").contract(contract()),
            |_: Json<Count>| async { "counted" },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/mine", Access::Authenticated, 200)
                .contract(contract()),
            || async { "mine" },
        )
        .route(get("/library").contract(contract()), || async {
            (StatusCode::BAD_GATEWAY, PRIVATE)
        })
        .route(get("/cause").contract(contract()), || async {
            Err::<(), _>(ApiError::unexpected(std::io::Error::other(PRIVATE)))
        })
        .route(get("/wait").contract(contract()), || async {
            let busy = ApiError::new(StatusCode::TOO_MANY_REQUESTS, "slow_down", "Later.");
            Err::<(), _>(busy.with_retry_after(Duration::from_secs(7)))
        })
        .route(get("/own").contract(contract()), || async {
            OwnError((
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "invalid_grant"})),
            ))
        })
        .route(get("/wrong").contract(contract()), || async {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            Err::<(), _>(ApiError::new(status, "invalid_request", "No."))
        })
        .route(
            Endpoint::new(HttpMethod::Get, "/hidden", Access::Authenticated, 200)
                .contract(Contract::default().errors(oauth().status(401, 403))),
            || async { "hidden" },
        )
        .route(get("/fine").contract(contract()), || async { "fine" })
        .build()
        .await
        .unwrap();
    let ask = |method: &'static str, path: &'static str, body: &'static str| {
        let router = running.router();
        async move { router.oneshot(request(method, path, body)).await.unwrap() }
    };

    // Text of an extractor quotes the input.
    let response = ask("POST", "/count", r#"{"count":"x"}"#).await;
    expect_oauth(response, 400, "unprocessable_entity").await;
    let large = r#"{"count":1,"more":"0123456789abcdef"}"#;
    let response = ask("POST", "/count", large).await;
    expect_oauth(response, 413, "payload_too_large").await;

    let response = ask("GET", "/mine", "").await;
    assert!(response.headers().contains_key(header::WWW_AUTHENTICATE));
    expect_oauth(response, 401, "authentication_required").await;

    let response = ask("GET", "/hidden", "").await;
    assert!(response.headers().contains_key(header::WWW_AUTHENTICATE));
    expect_oauth(response, 403, "authentication_required").await;
    let response = ask("GET", "/wrong", "").await;
    expect_oauth(response, 400, "invalid_request").await;

    let response = ask("GET", "/library", "").await;
    expect_oauth(response, 502, "bad_gateway").await;
    let response = ask("GET", "/cause", "").await;
    expect_oauth(response, 500, "internal_error").await;

    let response = ask("GET", "/wait", "").await;
    assert_eq!(response.headers()[header::RETRY_AFTER], "7");
    let body = expect_oauth(response, 429, "slow_down").await;
    assert_eq!(body["error_description"], "Later.");

    let response = ask("GET", "/own", "").await;
    assert_eq!(text(response).await, r#"{"error":"invalid_grant"}"#);
    let response = ask("GET", "/fine", "").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(text(response).await, "fine");

    // No route, so its form does not apply.
    let response = ask("GET", "/unknown", "").await;
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    drop(response);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_full_server_and_a_deadline_answer_in_the_form_of_the_route() {
    let (entered, leave) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (inside, go) = (entered.clone(), leave.clone());
    let contract = || Contract::default().errors(oauth());
    let running = Api::new("busy")
        .config(Config {
            max_concurrent_requests: 1,
            request_timeout: Duration::from_millis(300),
            ..Config::default()
        })
        .route(get("/hold").contract(contract()), move || {
            let (inside, go) = (inside.clone(), go.clone());
            async move {
                inside.notify_one();
                go.notified().await;
                "left"
            }
        })
        .route(get("/next").contract(contract()), || async { "next" })
        .build()
        .await
        .unwrap();
    let first = tokio::spawn(running.router().oneshot(request("GET", "/hold", "")));
    entered.notified().await;
    let response = running.router().oneshot(request("GET", "/next", ""));
    expect_oauth(response.await.unwrap(), 503, "capacity_exceeded").await;
    let late = first.await.unwrap().unwrap();
    let status = late.status().as_u16();
    expect_oauth(late, status, "request_deadline_exceeded").await;
    assert!(status >= 500);
    drop(leave);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_form_of_the_application_holds_where_no_route_has_its_own() {
    let running = Api::new("store")
        .errors(store())
        .allowed_hosts(AllowedHosts::new(["api.example"]).unwrap())
        .route(get("/plain"), || async { Err::<(), _>(taken()) })
        .route(
            get("/token").contract(Contract::default().errors(oauth())),
            || async { Err::<(), _>(taken()) },
        )
        .build()
        .await
        .unwrap();
    let mut foreign = request("GET", "/plain", "");
    foreign
        .headers_mut()
        .insert(header::HOST, "foreign.example".parse().unwrap());
    for (asked, status, code) in [
        (request("GET", "/plain", ""), 409, "conflict"),
        (request("GET", "/unknown", ""), 404, "not_found"),
        (request("POST", "/plain", ""), 405, "method_not_allowed"),
        (foreign, 421, "host_not_allowed"),
    ] {
        let response = running.router().oneshot(asked).await.unwrap();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/xml");
        if status == 405 {
            assert_eq!(response.headers()[header::ALLOW], "GET,HEAD");
        }
        let id = response.headers()["x-request-id"].to_str().unwrap();
        let expected = format!("<Error><Code>{code}</Code><RequestId>{id}</RequestId></Error>");
        assert_eq!(text(response).await, expected);
    }
    let response = running.router().oneshot(request("GET", "/token", ""));
    expect_oauth(response.await.unwrap(), 409, "conflict").await;
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_form_that_fails_says_nothing() {
    let failing = ErrorFormat::new("application/json", json!({}), |_, _| -> String {
        panic!("{PRIVATE}")
    });
    let running = Api::new("failing form")
        .route(
            get("/failing").contract(Contract::default().errors(failing)),
            || async { Err::<(), _>(taken()) },
        )
        .build()
        .await
        .unwrap();
    let response = running.router().oneshot(request("GET", "/failing", ""));
    let response = response.await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    let body = text(response).await;
    assert!(body.contains("Taken.") && !body.contains(PRIVATE), "{body}");
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn openapi_promises_the_form_that_is_sent() {
    let api = Api::new("described")
        .errors(store())
        .route(get("/plain"), || async { "plain" })
        .route(
            get("/token").contract(Contract::default().errors(oauth())),
            || async { "token" },
        );
    let document = api.openapi().unwrap();
    let default = |path: &str| {
        let answer = &document["paths"][path]["get"]["responses"]["default"];
        answer["content"].as_object().unwrap().clone()
    };
    let plain = default("/plain");
    assert_eq!(plain.keys().collect::<Vec<_>>(), ["application/xml"]);
    let token = default("/token");
    assert_eq!(token.keys().collect::<Vec<_>>(), ["application/json"]);
    let schema = &token["application/json"]["schema"];
    assert_eq!(schema["required"], json!(["error"]));

    // What a route says about its errors is about this form, too.
    let described = |contract: Contract| {
        let contract = contract.errors(oauth());
        let api = Api::new("described").route(get("/").contract(contract), || async { "" });
        let document = api.openapi().unwrap();
        document["paths"]["/"]["get"]["responses"].clone()
    };
    let answers = described(Contract::default().problem(422).problem(400).problem(401));
    let media = |status: &str| answers[status]["content"].as_object().unwrap().clone();
    assert!(answers.get("422").is_none());
    for status in ["400", "401"] {
        let media = media(status);
        assert_eq!(media.keys().collect::<Vec<_>>(), ["application/json"]);
        assert_eq!(media["application/json"], token["application/json"]);
    }
    let both = json!({"type": "object", "title": "both"});
    let contract = Contract::default().response(400, "application/json", both);
    let answers = described(contract.problem(422));
    let schema = &answers["400"]["content"]["application/json"]["schema"];
    assert_eq!(schema["title"], "both");

    let odd = |content_type: &str, schema: Value| ErrorFormat::new(content_type, schema, |_, _| "");
    for format in [
        odd("json", json!({})),
        odd("text/plain\r\nx: y", json!({})),
        odd("application/json", json!("no schema")),
        odd("application/json", json!({})).status(422, 200),
        odd("application/json", json!({})).status(200, 400),
    ] {
        let route = Contract::default().errors(format.clone());
        let route = Api::new("odd").route(get("/").contract(route), || async { "" });
        assert!(route.check().is_err());
        let all = Api::new("odd").errors(format);
        assert!(all.check().is_err());
    }
}

#[cfg(feature = "schema-validation")]
#[tokio::test]
async fn a_checked_route_declares_its_own_errors_and_not_those_of_the_package() {
    let grant = json!({
        "type": "object", "required": ["error"],
        "properties": {"error": {"enum": ["invalid_grant"]}}
    });
    let contract = || {
        Contract::default()
            .response_json(json!({"type": "string"}))
            .response(400, "application/json", grant.clone())
            .errors(oauth())
    };
    let own = |error: &'static str| async move {
        OwnError((StatusCode::BAD_REQUEST, Json(json!({"error": error}))))
    };
    let running = Api::new("checked")
        .schema_validation(SchemaValidation::default())
        .route(get("/declared").contract(contract()), move || {
            own("invalid_grant")
        })
        .route(get("/undeclared").contract(contract()), move || {
            own(PRIVATE)
        })
        .route(get("/managed").contract(contract()), || async {
            // The route declares only its own body for this status.
            let error = ApiError::new(StatusCode::BAD_REQUEST, "say_more", "Say more.");
            Err::<(), _>(error)
        })
        .build()
        .await
        .unwrap();
    let ask = |path: &'static str| {
        let router = running.router();
        async move { router.oneshot(request("GET", path, "")).await.unwrap() }
    };
    expect_oauth(ask("/declared").await, 400, "invalid_grant").await;
    let response = ask("/undeclared").await;
    expect_oauth(response, 500, "response_contract_violation").await;
    expect_oauth(ask("/managed").await, 400, "say_more").await;
    running.shutdown().await.unwrap();
}

#[cfg(feature = "schema-validation")]
#[tokio::test]
async fn a_checked_route_may_declare_xml() {
    let schema = json!({"type": "string", "pattern": "^<Error>"});
    let contract = || Contract::default().response(409, "application/xml", schema.clone());
    let running = Api::new("checked xml")
        .schema_validation(SchemaValidation::default())
        .errors(store())
        .route(get("/own").contract(contract()), || async {
            OwnError(answer())
        })
        .route(get("/odd").contract(contract()), || async {
            let xml = [(header::CONTENT_TYPE, "application/xml")];
            OwnError((StatusCode::CONFLICT, xml, "<Other/>"))
        })
        .build()
        .await
        .unwrap();
    for (path, status, code) in [
        ("/own", 409, "BucketAlreadyExists"),
        ("/odd", 500, "response_contract_violation"),
    ] {
        let response = running.router().oneshot(request("GET", path, ""));
        let response = response.await.unwrap();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/xml");
        let body = text(response).await;
        assert!(body.contains(&format!("<Code>{code}</Code>")), "{body}");
    }
    running.shutdown().await.unwrap();
}

/// A challenge of the application is a header like any other.
#[tokio::test]
async fn an_own_401_keeps_its_challenge() {
    struct Anybody;
    #[async_trait::async_trait]
    impl Authenticator for Anybody {
        fn security_scheme(&self) -> SecurityScheme {
            SecurityScheme::Bearer
        }
        async fn authenticate(
            &self,
            _: &HeaderMap,
            _: &OperationContext,
        ) -> Result<PrincipalContext, AuthenticationError> {
            PrincipalContext::from_verified(
                PrincipalId::new(
                    IssuerId::new("tests").unwrap(),
                    SubjectId::new("ada").unwrap(),
                ),
                None,
                [],
                [],
                AuthenticationMethod::ApiKey,
                None,
            )
            .map_err(|_| AuthenticationError::InvalidCredentials)
        }
    }
    const CHALLENGE: &str = "Bearer error=\"insufficient_user_authentication\"";
    let protected = |path: &str| Endpoint::new(HttpMethod::Get, path, Access::Authenticated, 200);
    let running = Api::new("step up")
        .authenticator(Anybody)
        .route(protected("/own"), || async {
            let challenge = [(header::WWW_AUTHENTICATE, CHALLENGE)];
            OwnError((StatusCode::UNAUTHORIZED, challenge, "sign in again"))
        })
        .route(protected("/silent"), || async {
            OwnError((StatusCode::UNAUTHORIZED, "sign in again"))
        })
        .build()
        .await
        .unwrap();
    for (path, challenge) in [("/own", CHALLENGE), ("/silent", "Bearer")] {
        let response = running.router().oneshot(request("GET", path, ""));
        let response = response.await.unwrap();
        let sent = response.headers()[header::WWW_AUTHENTICATE].to_str();
        assert_eq!(sent.unwrap(), challenge);
        assert_eq!(text(response).await, "sign in again");
    }
    running.shutdown().await.unwrap();
}

/// tus clients and players act on the status, whatever the application prefers.
#[cfg(feature = "uploads")]
#[tokio::test]
async fn uploads_and_files_keep_their_statuses() {
    use apikit_rs::uploads::{Finished, Upload, UploadLimits, UploadRules, UploadedFile, Uploads};
    struct Refuses;
    #[async_trait::async_trait]
    impl UploadRules for Refuses {
        async fn begin(
            &self,
            _: &AppState,
            _: Option<&PrincipalContext>,
            _: &Upload,
            _: u64,
        ) -> ApiResult<()> {
            Err(taken())
        }
        async fn finish(&self, _: &AppState, _: &Upload, _: &UploadedFile) -> ApiResult<Finished> {
            Err(taken())
        }
    }
    let folder = std::env::temp_dir().join(format!("apikit-form-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let uploads = Uploads::new(folder.join("unfinished"), UploadLimits::default(), Refuses);
    let running = Api::new("uploads")
        .errors(oauth().status(412, 400).status(409, 400))
        .uploads("/uploads", Access::Public, uploads)
        .route(
            get("/file").contract(Contract::default().response_file()),
            || async { Err::<(), _>(taken()) },
        )
        .route(get("/plain"), || async { Err::<(), _>(taken()) })
        .build()
        .await
        .unwrap();
    for (method, path, status, code) in [
        ("POST", "/uploads", 412, "unsupported_upload_protocol"),
        ("PATCH", "/uploads/x", 412, "unsupported_upload_protocol"),
        ("GET", "/file", 409, "conflict"),
        ("GET", "/plain", 400, "conflict"),
    ] {
        let response = running.router().oneshot(request(method, path, ""));
        let response = response.await.unwrap();
        assert_eq!(
            response.headers().contains_key("tus-version"),
            status == 412
        );
        expect_oauth(response, status, code).await;
    }
    running.shutdown().await.unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
}

/// The package catches the panic of an operation; its text stays inside.
#[cfg(feature = "operations")]
#[tokio::test]
async fn a_caught_panic_and_a_cause_stay_inside() {
    use apikit_rs::operations::{Call, Operation, Operations};
    async fn panics(_: Call, _: ()) -> ApiResult<()> {
        panic!("{PRIVATE}")
    }
    async fn fails(_: Call, _: ()) -> ApiResult<()> {
        Err(ApiError::unexpected(std::io::Error::other(PRIVATE)))
    }
    let operation = |name: &str, path: &str| {
        Operation::new(name, Access::Public).http(HttpMethod::Post, path, 204)
    };
    // Whatever a format prints of an error, the cause is not in it.
    let curious = ErrorFormat::new("text/plain", json!({"type": "string"}), |error, _| {
        let source = error.source().map(ToString::to_string);
        format!("{} {error:?} {source:?}", error.code())
    });
    let running = Api::new("operations")
        .errors(curious)
        .operations(
            Operations::new()
                .add(operation("panics", "/panics"), panics)
                .add(operation("fails", "/fails"), fails),
        )
        .build()
        .await
        .unwrap();
    for path in ["/panics", "/fails"] {
        let response = running.router().oneshot(request("POST", path, "null"));
        let response = response.await.unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/plain");
        let body = text(response).await;
        assert!(body.starts_with("internal_error "), "{body}");
        assert!(body.ends_with(" None"), "{body}");
        assert!(!body.contains(PRIVATE), "{body}");
    }
    running.shutdown().await.unwrap();
}
