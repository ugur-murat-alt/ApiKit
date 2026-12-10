use crate::error::Problem;
use axum::http::{HeaderMap, StatusCode};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

#[derive(Clone)]
pub struct Principal {
    pub tenant: &'static str,
    pub subject: &'static str,
    pub admin: bool,
}

pub fn verify(headers: &HeaderMap) -> Result<Principal, Problem> {
    let mut values = headers.get_all("x-api-key").iter();
    let candidate = match (values.next(), values.next()) {
        (Some(value), None) => value.to_str().map_err(|_| denied())?,
        _ => return Err(denied()),
    };
    if !valid_key(candidate) {
        return Err(denied());
    }
    let candidate = Sha256::digest(candidate.as_bytes());
    let mut matching = None;
    for (reference, tenant, subject, admin) in [
        (
            "ORDER_TENANT_A_ADMIN_KEY",
            "tenant-a",
            "tenant-a-admin",
            true,
        ),
        (
            "ORDER_TENANT_A_READER_KEY",
            "tenant-a",
            "tenant-a-reader",
            false,
        ),
        (
            "ORDER_TENANT_B_ADMIN_KEY",
            "tenant-b",
            "tenant-b-admin",
            true,
        ),
    ] {
        let key = Zeroizing::new(std::env::var(reference).map_err(|_| Problem::unavailable())?);
        if !valid_key(&key) {
            return Err(Problem::unavailable());
        }
        if bool::from(Sha256::digest(key.as_bytes()).ct_eq(&candidate)) {
            if matching.is_some() {
                return Err(Problem::unavailable());
            }
            matching = Some(Principal {
                tenant,
                subject,
                admin,
            });
        }
    }
    matching.ok_or_else(denied)
}
fn valid_key(key: &str) -> bool {
    (32..=4096).contains(&key.len())
        && key
            .bytes()
            .all(|byte| (0x21..=0x7e).contains(&byte) && byte != b',')
}
fn denied() -> Problem {
    Problem(
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
        "A valid API key is required.",
    )
}

pub fn authorize(principal: &Principal, route: &str, method: &str) -> Result<(), Problem> {
    let admin = method == "POST" || matches!(route, "/v1/audit" | "/v1/metrics");
    if admin && !principal.admin {
        return Err(Problem(
            StatusCode::FORBIDDEN,
            "forbidden",
            "The verified principal lacks the required permission.",
        ));
    }
    Ok(())
}
