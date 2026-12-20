use apikit_rs::{
    auth::jwt::{JwtAlgorithm, JwtConfig},
    axum::http::{header, HeaderMap, HeaderValue},
    core::{CancellationToken, OperationContext},
};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde_json::{json, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const JWKS_A: &[u8] = include_bytes!("../fixtures/auth/jwks-a.json");
pub const JWKS_B: &[u8] = include_bytes!("../fixtures/auth/jwks-b.json");

pub fn config() -> JwtConfig {
    JwtConfig::new(
        "https://issuer.example",
        "apikit-resource",
        [JwtAlgorithm::Rs256],
    )
    .unwrap()
    .tenant_claim("tenant_id")
    .unwrap()
    .roles_claim("roles")
    .unwrap()
    .permissions_claim("permissions")
    .unwrap()
}

pub fn context() -> OperationContext {
    OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(30),
        CancellationToken::new(),
    )
}

pub fn claims() -> Value {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    json!({
        "iss": "https://issuer.example",
        "aud": "apikit-resource",
        "sub": "user-7",
        "exp": now + 600,
        "nbf": now - 10,
        "tenant_id": "tenant-a",
        "roles": ["reader"],
        "permissions": ["orders:read"]
    })
}

pub fn signed(claims: &Value, key: char) -> String {
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(format!("key-{key}"));
    header.typ = Some("at+jwt".into());
    signed_with_header(claims, &header, key)
}

pub fn signed_with_header(claims: &Value, header: &Header, key: char) -> String {
    let der: &[u8] = match key {
        'a' => include_bytes!("../fixtures/auth/rsa-a.der"),
        'b' => include_bytes!("../fixtures/auth/rsa-b.der"),
        _ => panic!("unknown disposable test key"),
    };
    encode(header, claims, &EncodingKey::from_rsa_der(der)).unwrap()
}

pub fn headers(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    headers
}
