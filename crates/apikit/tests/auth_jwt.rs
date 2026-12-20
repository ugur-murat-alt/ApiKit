#![cfg(feature = "auth-jwt")]

mod auth_support;

use apikit_rs::{
    auth::{
        jwt::{JwtAlgorithm, JwtAuthenticator, JwtConfig},
        AuthenticationError, AuthenticationMethod, Authenticator,
    },
    axum::http::{HeaderMap, HeaderValue},
    core::{CancellationToken, OperationContext, OperationError},
};
use auth_support::*;
use jsonwebtoken::{Algorithm, Header};
use serde_json::{json, Value};
use std::time::Duration;

#[tokio::test]
async fn verifies_signature_then_maps_only_signed_identity_claims() {
    let verifier = JwtAuthenticator::from_jwks(config(), JWKS_A).unwrap();
    let mut request = headers(&signed(&claims(), 'a'));
    request.insert("x-tenant-id", HeaderValue::from_static("tenant-b"));
    request.insert("x-user-id", HeaderValue::from_static("administrator"));
    let principal = verifier.authenticate(&request, &context()).await.unwrap();
    assert_eq!(principal.subject().as_str(), "user-7");
    assert_eq!(principal.issuer().as_str(), "https://issuer.example");
    assert_eq!(principal.tenant().unwrap().as_str(), "tenant-a");
    assert!(principal.has_role("reader"));
    assert!(principal.has_permission("orders:read"));
    assert_eq!(principal.authentication_method(), AuthenticationMethod::Jwt);
    assert!(principal.expires_at().is_some());
    assert!(!format!("{principal:?} {verifier:?}").contains("user-7"));

    let unmapped = JwtAuthenticator::from_jwks(
        JwtConfig::new(
            "https://issuer.example",
            "apikit-resource",
            [JwtAlgorithm::Rs256],
        )
        .unwrap(),
        JWKS_A,
    )
    .unwrap()
    .authenticate(&request, &context())
    .await
    .unwrap();
    assert!(unmapped.tenant().is_none());
    assert!(unmapped.roles().is_empty());
    assert!(unmapped.permissions().is_empty());
}

#[tokio::test]
async fn issuer_audience_subject_expiration_and_nbf_are_mandatory_or_checked() {
    let verifier = JwtAuthenticator::from_jwks(config(), JWKS_A).unwrap();
    let future = claims()["exp"].clone();
    for (claim, value) in [
        ("iss", json!("https://different.example")),
        ("aud", json!("different-resource")),
        ("sub", json!("")),
        ("exp", json!(1)),
        ("nbf", future),
        ("iss", json!(["https://issuer.example"])),
        ("sub", json!(["user-7"])),
        ("aud", json!(7)),
        ("exp", json!("9999999999")),
        ("exp", json!(9999999999.5)),
        ("nbf", Value::Null),
        ("nbf", json!("0")),
    ] {
        let mut invalid = claims();
        invalid[claim] = value;
        assert_eq!(
            verifier
                .authenticate(&headers(&signed(&invalid, 'a')), &context())
                .await
                .unwrap_err(),
            AuthenticationError::InvalidCredentials,
            "claim {claim}"
        );
    }
    for missing in ["iss", "sub", "aud", "exp"] {
        let mut invalid = claims();
        invalid.as_object_mut().unwrap().remove(missing);
        assert!(verifier
            .authenticate(&headers(&signed(&invalid, 'a')), &context())
            .await
            .is_err());
    }
    let mut valid = claims();
    valid.as_object_mut().unwrap().remove("nbf");
    valid["aud"] = json!(["another-resource", "apikit-resource"]);
    assert!(verifier
        .authenticate(&headers(&signed(&valid, 'a')), &context())
        .await
        .is_ok());
}

#[tokio::test]
async fn invalid_mapped_claims_and_unbounded_grants_fail_closed() {
    let verifier = JwtAuthenticator::from_jwks(config(), JWKS_A).unwrap();
    for (name, value) in [
        ("tenant_id", json!(["tenant-a"])),
        ("tenant_id", json!(" tenant-a")),
        ("roles", json!("reader")),
        ("roles", json!(["*"])),
        ("permissions", json!([7])),
        ("permissions", json!(vec!["orders:read"; 129])),
    ] {
        let mut invalid = claims();
        invalid[name] = value;
        assert_eq!(
            verifier
                .authenticate(&headers(&signed(&invalid, 'a')), &context())
                .await
                .unwrap_err(),
            AuthenticationError::InvalidCredentials
        );
    }
}

#[tokio::test]
async fn tokens_cannot_choose_an_algorithm_key_or_remote_key_source() {
    let verifier = JwtAuthenticator::from_jwks(config(), JWKS_A).unwrap();
    let mut header = Header::new(Algorithm::RS256);
    header.typ = Some("at+jwt".into());
    header.kid = Some("key-a".into());
    let wrong_signature = signed_with_header(&claims(), &header, 'b');
    assert!(verifier
        .authenticate(&headers(&wrong_signature), &context())
        .await
        .is_err());
    assert!(verifier
        .authenticate(&headers(&signed(&claims(), 'b')), &context())
        .await
        .is_err());
    header.alg = Algorithm::RS512;
    assert!(verifier
        .authenticate(
            &headers(&signed_with_header(&claims(), &header, 'a')),
            &context()
        )
        .await
        .is_err());
    header.alg = Algorithm::RS256;
    header.jku = Some("https://untrusted.example/keys".into());
    assert!(verifier
        .authenticate(
            &headers(&signed_with_header(&claims(), &header, 'a')),
            &context()
        )
        .await
        .is_err());
    header.jku = None;
    header.x5u = Some("https://untrusted.example/certificate".into());
    assert!(verifier
        .authenticate(
            &headers(&signed_with_header(&claims(), &header, 'a')),
            &context()
        )
        .await
        .is_err());
    header.x5u = None;
    header.kid = None;
    assert!(verifier
        .authenticate(
            &headers(&signed_with_header(&claims(), &header, 'a')),
            &context()
        )
        .await
        .is_err());
}

#[tokio::test]
async fn id_tokens_are_not_resource_server_credentials() {
    let verifier = JwtAuthenticator::from_jwks(config(), JWKS_A).unwrap();
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("key-a".into()); // default typ is JWT, not at+jwt
    assert!(verifier
        .authenticate(
            &headers(&signed_with_header(&claims(), &header, 'a')),
            &context()
        )
        .await
        .is_err());
    let verifier = JwtAuthenticator::from_jwks(
        config().access_token_claim("token_use", "access").unwrap(),
        JWKS_A,
    )
    .unwrap();
    let mut access = claims();
    access["token_use"] = json!("access");
    assert!(verifier
        .authenticate(
            &headers(&signed_with_header(&access, &header, 'a')),
            &context()
        )
        .await
        .is_ok());
    access["token_use"] = json!("id");
    assert!(verifier
        .authenticate(
            &headers(&signed_with_header(&access, &header, 'a')),
            &context()
        )
        .await
        .is_err());
    access.as_object_mut().unwrap().remove("token_use");
    assert!(verifier
        .authenticate(
            &headers(&signed_with_header(&access, &header, 'a')),
            &context()
        )
        .await
        .is_err());
}

#[test]
fn jwks_is_bounded_public_unambiguous_and_pinned_to_one_algorithm_per_key() {
    let original: Value = serde_json::from_slice(JWKS_A).unwrap();
    let mut duplicate = original.clone();
    duplicate["keys"]
        .as_array_mut()
        .unwrap()
        .push(original["keys"][0].clone());
    assert!(
        JwtAuthenticator::from_jwks(config(), &serde_json::to_vec(&duplicate).unwrap()).is_err()
    );
    for (name, value) in [
        ("use", json!("enc")),
        ("key_ops", json!(["sign"])),
        ("key_ops", json!(["verify", "sign"])),
        ("alg", json!("HS256")),
        ("kid", json!("")),
        ("n", json!("AQAB")),
        ("e", json!("AA")),
        ("e", json!("AQ")),
        ("e", json!("Ag")),
        ("e", json!("BA")),
        ("d", json!("private-material-is-forbidden")),
    ] {
        let mut invalid = original.clone();
        invalid["keys"][0][name] = value;
        assert!(
            JwtAuthenticator::from_jwks(config(), &serde_json::to_vec(&invalid).unwrap()).is_err(),
            "JWK field {name}"
        );
    }
    let mut oversized = original.clone();
    oversized["padding"] = json!("a".repeat(256 * 1024));
    assert!(
        JwtAuthenticator::from_jwks(config(), &serde_json::to_vec(&oversized).unwrap()).is_err()
    );
    let mut too_many = original.clone();
    too_many["keys"] = json!((0..65)
        .map(|index| {
            let mut key = original["keys"][0].clone();
            key["kid"] = json!(format!("key-{index}"));
            key
        })
        .collect::<Vec<_>>());
    assert!(
        JwtAuthenticator::from_jwks(config(), &serde_json::to_vec(&too_many).unwrap()).is_err()
    );
    let mut unlabelled = original;
    unlabelled["keys"][0].as_object_mut().unwrap().remove("alg");
    let jwks = serde_json::to_vec(&unlabelled).unwrap();
    assert!(JwtAuthenticator::from_jwks(config(), &jwks).is_ok());
    let ambiguous = JwtConfig::new(
        "https://issuer.example",
        "apikit-resource",
        [JwtAlgorithm::Rs256, JwtAlgorithm::Rs512],
    )
    .unwrap();
    assert!(JwtAuthenticator::from_jwks(ambiguous, &jwks).is_err());
    assert!(JwtAuthenticator::from_jwks(config(), JWKS_B).is_ok());
    assert!(JwtConfig::new("https://issuer.example", "", [JwtAlgorithm::Rs256]).is_err());
    assert!(JwtConfig::new("https://issuer.example", "apikit-resource", []).is_err());
    assert!(config().roles_claim("tenant_id").is_err());
    assert!(config().tenant_claim("iss").is_err());
}

#[test]
fn malformed_curve_keys_reject_the_entire_snapshot_even_with_a_valid_rsa_key() {
    let allowed = || {
        JwtConfig::new(
            "https://issuer.example",
            "apikit-resource",
            [
                JwtAlgorithm::Rs256,
                JwtAlgorithm::Es256,
                JwtAlgorithm::Es384,
                JwtAlgorithm::EdDsa,
            ],
        )
        .unwrap()
    };
    let original: Value = serde_json::from_slice(JWKS_A).unwrap();
    let curves: Value =
        serde_json::from_slice(include_bytes!("fixtures/auth/jwks-curves.json")).unwrap();
    let mut valid = original.clone();
    valid["keys"]
        .as_array_mut()
        .unwrap()
        .extend(curves["keys"].as_array().unwrap().iter().cloned());
    assert!(JwtAuthenticator::from_jwks(allowed(), &serde_json::to_vec(&valid).unwrap()).is_ok());

    // All-zero coordinates have the correct encoded widths but are not points
    // on P-256/P-384. Ed25519 also rejects short/overlong and low-order keys.
    for malformed in [
        json!({"kid":"invalid","kty":"EC","crv":"P-256","alg":"ES256","x":"A".repeat(43),"y":"A".repeat(43)}),
        json!({"kid":"invalid","kty":"EC","crv":"P-384","alg":"ES384","x":"A".repeat(64),"y":"A".repeat(64)}),
        json!({"kid":"invalid","kty":"OKP","crv":"Ed25519","alg":"EdDSA","x":"AA"}),
        json!({"kid":"invalid","kty":"OKP","crv":"Ed25519","alg":"EdDSA","x":"A".repeat(44)}),
        json!({"kid":"invalid","kty":"OKP","crv":"Ed25519","alg":"EdDSA","x":"A".repeat(43)}),
    ] {
        let mut invalid = original.clone();
        invalid["keys"].as_array_mut().unwrap().push(malformed);
        assert!(
            JwtAuthenticator::from_jwks(allowed(), &serde_json::to_vec(&invalid).unwrap()).is_err()
        );
    }
}

#[tokio::test]
async fn cancellation_and_deadline_take_precedence_over_valid_ready_credentials() {
    let verifier = JwtAuthenticator::from_jwks(config(), JWKS_A).unwrap();
    let cancellation = CancellationToken::new();
    let cancelled = OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(30),
        cancellation.clone(),
    );
    cancellation.cancel();
    assert_eq!(
        verifier
            .authenticate(&headers(&signed(&claims(), 'a')), &cancelled)
            .await
            .unwrap_err(),
        AuthenticationError::Operation(OperationError::Cancelled)
    );
    let expired = OperationContext::new(tokio::time::Instant::now(), CancellationToken::new());
    assert_eq!(
        verifier
            .authenticate(&headers(&signed(&claims(), 'a')), &expired)
            .await
            .unwrap_err(),
        AuthenticationError::Operation(OperationError::Deadline)
    );
    assert_eq!(
        verifier
            .authenticate(&HeaderMap::new(), &context())
            .await
            .unwrap_err(),
        AuthenticationError::MissingCredentials
    );
}
