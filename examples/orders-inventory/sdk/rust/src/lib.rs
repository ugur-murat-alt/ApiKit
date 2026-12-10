//! Typed acceptance for the untouched OpenAPI Generator output.

#[cfg(test)]
mod tests {
    use apikit_client::apis::{configuration::Configuration, default_api, Error};
    use reqwest::header::{HeaderMap, HeaderValue};
    use serde_json::{json, Value};
    use std::time::Duration;

    const PRODUCT: &str = "00000000-0000-4000-8000-000000000001";

    fn configuration(key: &str) -> Configuration {
        assert_eq!(std::env::var("ORDER_SDK_ALLOW_WRITE").as_deref(), Ok("1"));
        let base_path = std::env::var("ORDER_SDK_BASE_URL").expect("owned SDK server");
        assert!(base_path.starts_with("http://127.0.0.1:"));
        let mut headers = HeaderMap::new();
        let mut credential =
            HeaderValue::from_str(&std::env::var(key).expect("explicit test key")).unwrap();
        credential.set_sensitive(true);
        headers.insert("x-api-key", credential);
        // ADR 0019 records the missing Contract header-parameter API. Consumers
        // explicitly configure this required runtime header; no spec is patched.
        headers.insert(
            "idempotency-key",
            HeaderValue::from_static("rust-sdk-order"),
        );
        Configuration {
            base_path,
            client: reqwest::Client::builder()
                .default_headers(headers)
                .timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()
                .unwrap(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn generated_client_creates_reads_replays_and_enforces_access() {
        let config = configuration("ORDER_TENANT_A_ADMIN_KEY");
        tokio::time::timeout(Duration::from_secs(25), async {
            let before = default_api::get_product(&config, PRODUCT).await.unwrap();
            assert_eq!(before.id, PRODUCT);
            let input =
                serde_json::from_value(json!({"items":[{"product_id":PRODUCT,"quantity":2}]}))
                    .unwrap();
            let created = default_api::create_order(&config, input).await.unwrap();
            assert_eq!(created.total_minor, 200);
            assert_eq!(created.status, "confirmed");
            let read = default_api::get_order(&config, &created.id).await.unwrap();
            assert_eq!(read.id, created.id);
            let again =
                serde_json::from_value(json!({"items":[{"product_id":PRODUCT,"quantity":2}]}))
                    .unwrap();
            let replay = default_api::create_order(&config, again).await.unwrap();
            assert_eq!(replay.id, created.id);
            assert_eq!(
                default_api::get_product(&config, PRODUCT)
                    .await
                    .unwrap()
                    .available,
                before.available - 2
            );

            let other = configuration("ORDER_TENANT_B_ADMIN_KEY");
            assert_http(
                default_api::get_order(&other, &created.id)
                    .await
                    .unwrap_err(),
                404,
            );
            let reader = configuration("ORDER_TENANT_A_READER_KEY");
            let forbidden =
                serde_json::from_value(json!({"items":[{"product_id":PRODUCT,"quantity":1}]}))
                    .unwrap();
            assert_http(
                default_api::create_order(&reader, forbidden)
                    .await
                    .unwrap_err(),
                403,
            );
        })
        .await
        .expect("generated Rust SDK acceptance exceeded deadline");
    }

    fn assert_http<T: std::fmt::Debug>(error: Error<T>, status: u16) {
        match error {
            Error::ResponseError(response) => {
                assert_eq!(response.status.as_u16(), status);
                let body: Value = serde_json::from_str(&response.content).unwrap();
                assert_eq!(body["status"], status);
                assert!(body["request_id"].is_string());
            }
            _ => panic!("expected a structured HTTP rejection"),
        }
    }
}
