//! Native Tonic/Prost calls through the existing isolated APIKit CLI runner.
use apikit_cli::{GrpcExchange, HeaderSource, RequestSpec, RunnerServices, TestFixture, TestSuite};
use quickstart::grpc_example::{
    factory,
    proto::{ListQuotesRequest, QuoteReply, QuoteRequest, QuoteTotal},
    SERVICE_NAME,
};

fn quote_request(product_id: &str, quantity: u32) -> QuoteRequest {
    QuoteRequest {
        product_id: product_id.into(),
        quantity,
    }
}

fn quote(product_id: &str, quantity: u32, price: u64) -> QuoteReply {
    QuoteReply {
        product_id: product_id.into(),
        quantity,
        unit_price_minor: price,
        total_minor: u64::from(quantity) * price,
    }
}

fn request(method: &str, authenticated: bool) -> RequestSpec {
    let mut request = RequestSpec::new("POST", format!("/{SERVICE_NAME}/{method}"));
    if authenticated {
        request.headers.insert(
            "x-api-key".into(),
            HeaderSource::Env {
                env: "APIKIT_GRPC_KEY".into(),
            },
        );
    }
    request
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cases = [
        ("grpc.unary", "GetQuote", true),
        ("grpc.server-streaming", "ListQuotes", true),
        ("grpc.client-streaming", "SumQuotes", true),
        ("grpc.bidirectional", "ExchangeQuotes", true),
        ("grpc.unauthenticated", "GetQuote", false),
        ("grpc.tenant-denied", "GetQuote", true),
        ("grpc.invalid-quantity", "GetQuote", true),
    ];
    let mut suite = TestSuite::new();
    for (id, method, authenticated) in cases {
        suite = suite.case(TestFixture::new(id, request(method, authenticated), 200));
    }
    let mut rest = RequestSpec::new("GET", "/v1/quotes/coffee?quantity=2");
    rest.headers.insert(
        "x-api-key".into(),
        HeaderSource::Env {
            env: "APIKIT_GRPC_KEY".into(),
        },
    );
    let mut rest = TestFixture::new("rest.quote", rest, 200);
    rest.checks
        .json
        .insert("/product_id".into(), serde_json::json!("coffee"));
    rest.checks
        .json
        .insert("/quantity".into(), serde_json::json!(2));
    rest.checks
        .json
        .insert("/unit_price_minor".into(), serde_json::json!(1250));
    rest.checks
        .json
        .insert("/total_minor".into(), serde_json::json!(2500));
    suite = suite.case(rest);
    let services = RunnerServices::new()
        .with_grpc_exchange(
            "grpc.unary",
            GrpcExchange::unary(quote_request("coffee", 2), quote("coffee", 2, 1250)).unwrap(),
        )
        .unwrap()
        .with_grpc_exchange(
            "grpc.server-streaming",
            GrpcExchange::server_streaming(
                ListQuotesRequest { quantity: 2 },
                vec![quote("coffee", 2, 1250), quote("tea", 2, 700)],
            )
            .unwrap(),
        )
        .unwrap()
        .with_grpc_exchange(
            "grpc.client-streaming",
            GrpcExchange::client_streaming(
                vec![quote_request("coffee", 2), quote_request("tea", 3)],
                QuoteTotal {
                    count: 2,
                    total_minor: 4600,
                },
            )
            .unwrap(),
        )
        .unwrap()
        .with_grpc_exchange(
            "grpc.bidirectional",
            GrpcExchange::bidirectional(
                vec![quote_request("coffee", 2), quote_request("tea", 3)],
                vec![quote("coffee", 2, 1250), quote("tea", 3, 700)],
            )
            .unwrap(),
        )
        .unwrap()
        .with_grpc_exchange(
            "grpc.unauthenticated",
            GrpcExchange::unary(quote_request("coffee", 1), QuoteReply::default())
                .unwrap()
                .expect_code(tonic::Code::Unauthenticated),
        )
        .unwrap()
        .with_grpc_exchange(
            "grpc.tenant-denied",
            GrpcExchange::unary(quote_request("private", 1), QuoteReply::default())
                .unwrap()
                .expect_code(tonic::Code::PermissionDenied),
        )
        .unwrap()
        .with_grpc_exchange(
            "grpc.invalid-quantity",
            GrpcExchange::unary(quote_request("coffee", 0), QuoteReply::default())
                .unwrap()
                .expect_code(tonic::Code::InvalidArgument),
        )
        .unwrap();
    std::process::ExitCode::from(
        apikit_cli::run_with_factory_services(factory, suite, services).await,
    )
}
