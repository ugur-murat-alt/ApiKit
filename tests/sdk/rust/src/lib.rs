//! Executed only by the owned, loopback quickstart SDK acceptance harness.

#[cfg(test)]
mod tests {
    use apikit_client::apis::{configuration::Configuration, default_api, Error};
    use serde_json::{json, Value};
    use std::time::Duration;

    #[tokio::test]
    async fn generated_rust_client_calls_the_real_api() {
        assert_eq!(std::env::var("APIKIT_SDK_ALLOW_WRITE").as_deref(), Ok("1"));
        let base = std::env::var("APIKIT_SDK_BASE_URL").expect("owned test server URL");
        assert!(base.starts_with("http://127.0.0.1:"));
        let config = Configuration { base_path: base, ..Default::default() };
        tokio::time::timeout(Duration::from_secs(20), async {
            let first = default_api::get_product(&config, 1).await.unwrap();
            assert_eq!(first.id, 1);
            assert_eq!(first.name, "Demo product");
            let all = default_api::list_products(&config).await.unwrap();
            assert!(all.iter().any(|product| product.id == 1));

            let echoed = default_api::contract_echo(&config, "rust_sdk", Some("abc_123"), Some("desc"), Some("full")).await.unwrap();
            assert_eq!(echoed.label, "rust_sdk");
            assert!(echoed.cursor_present);
            assert_eq!(echoed.sort, "desc");
            assert_eq!(echoed.mode, "full");
            let omitted = default_api::contract_echo(&config, "rust_sdk", None, None, None).await.unwrap();
            assert!(!omitted.cursor_present);
            assert_eq!(omitted.sort, "asc");
            assert_eq!(omitted.mode, "compact");
            assert_problem(default_api::contract_echo(&config, "invalid label", None, None, None).await.unwrap_err(), 400, "invalid_request_header");
            assert_problem(default_api::contract_echo(&config, "rust_sdk", None, None, Some("invalid")).await.unwrap_err(), 400, "invalid_request_header");

            let input = serde_json::from_value(json!({"id":2,"name":"Rust SDK item"})).unwrap();
            let created = default_api::create_product(&config, input).await.unwrap();
            assert_eq!(created.id, 2);
            assert_eq!(created.name, "Rust SDK item");
            assert_eq!(default_api::get_product(&config, 2).await.unwrap().name, created.name);

            // Above i32, still exactly representable by a TypeScript number.
            // This catches a generator silently narrowing the server's u64.
            let large = serde_json::from_value(json!({"id":4_294_967_296_u64,"name":"Wide Rust ID"})).unwrap();
            let large = default_api::create_product(&config, large).await.unwrap();
            assert_eq!(large.id, 4_294_967_296);
            assert_eq!(default_api::get_product(&config, 4_294_967_296).await.unwrap().id, large.id);

            let missing = default_api::get_product(&config, 9999).await.unwrap_err();
            assert_problem(missing, 404, "product_not_found");
            let duplicate = serde_json::from_value(json!({"id":1,"name":"Duplicate"})).unwrap();
            assert_problem(default_api::create_product(&config, duplicate).await.unwrap_err(), 409, "duplicate_product");
            let invalid = serde_json::from_value(json!({"id":9,"name":""})).unwrap();
            let error = default_api::create_product(&config, invalid).await.unwrap_err();
            match error {
                Error::ResponseError(response) => {
                    assert_eq!(response.status.as_u16(), 422);
                    let body: Value = serde_json::from_str(&response.content).unwrap();
                    assert_eq!(body["status"], 422);
                    assert!(body["request_id"].is_string());
                }
                other => panic!("expected a structured HTTP validation error: {other:?}"),
            }
        }).await.expect("generated client calls exceeded acceptance deadline");
    }

    fn assert_problem<T: std::fmt::Debug>(error: Error<T>, status: u16, code: &str) {
        match error {
            Error::ResponseError(response) => {
                assert_eq!(response.status.as_u16(), status);
                let body: Value = serde_json::from_str(&response.content).unwrap();
                assert_eq!(body["status"], status);
                assert_eq!(body["code"], code);
                assert!(body["request_id"].is_string());
            }
            other => panic!("expected a structured HTTP problem: {other:?}"),
        }
    }
}
