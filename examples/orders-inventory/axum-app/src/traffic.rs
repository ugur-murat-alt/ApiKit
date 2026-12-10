use crate::{auth::Principal, error::Problem, state::State};
use axum::{
    body::{to_bytes, Body},
    extract::Request,
    http::{header, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

const RATE: &str = r#"
local used = tonumber(redis.call('GET', KEYS[1]) or '0')
if used >= tonumber(ARGV[1]) then return 0 end
local next = redis.call('INCR', KEYS[1])
if next == 1 then redis.call('EXPIRE', KEYS[1], ARGV[2]) end
return 1
"#;

// The inventory bounds retained uncertain claims. Completed claims leave the
// inventory only after their replay TTL; pending claims never silently expire.
const CLAIM: &str = r#"
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
if redis.call('EXISTS', KEYS[1]) == 1 then
    if redis.call('HGET', KEYS[1], 'fingerprint') ~= ARGV[1] then return {'conflict'} end
    local state = redis.call('HGET', KEYS[1], 'state')
    if state == 'complete' then return {'replay', redis.call('HGET', KEYS[1], 'reply')} end
    if state == 'unknown' then return {'unknown'} end
    if now - tonumber(redis.call('HGET', KEYS[1], 'started')) > 10000 then return {'unknown'} end
    return {'pending'}
end
redis.call('ZREMRANGEBYSCORE', KEYS[2], '-inf', now)
if redis.call('ZCARD', KEYS[2]) >= 512 then return {'full'} end
redis.call('HSET', KEYS[1], 'fingerprint', ARGV[1], 'owner', ARGV[2], 'state', 'pending', 'started', now)
redis.call('ZADD', KEYS[2], '+inf', KEYS[1])
return {'new'}
"#;
const COMPLETE: &str = r#"
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
if redis.call('HGET', KEYS[1], 'owner') ~= ARGV[1] then return 0 end
redis.call('HSET', KEYS[1], 'state', 'complete', 'reply', ARGV[2])
redis.call('PEXPIRE', KEYS[1], 600000)
redis.call('ZADD', KEYS[2], now + 600000, KEYS[1])
return 1
"#;
const UNKNOWN: &str = r#"
if redis.call('HGET', KEYS[1], 'owner') ~= ARGV[1] then return 0 end
redis.call('HSET', KEYS[1], 'state', 'unknown')
return 1
"#;

pub async fn rate(state: &State, principal: &Principal) -> Result<(), Problem> {
    let _slot = state
        .redis_slots
        .try_acquire()
        .map_err(|_| Problem::unavailable())?;
    let mut connection = state.redis.get_multiplexed_async_connection().await?;
    let key = format!(
        "{}:rate:{}:{}",
        state.namespace, principal.tenant, principal.subject
    );
    let accepted: i32 = redis::Script::new(RATE)
        .key(key)
        .arg(state.rate_limit)
        .arg(state.rate_window)
        .invoke_async(&mut connection)
        .await?;
    if accepted == 1 {
        Ok(())
    } else {
        Err(Problem(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "The configured request quota is exhausted.",
        ))
    }
}

#[derive(Clone)]
pub struct RequestKey(pub String);
#[derive(Serialize, Deserialize)]
struct Reply {
    body: Vec<u8>,
    status: u16,
    content_type: String,
    location: Option<String>,
}

pub async fn idempotent(
    state: &State,
    principal: &Principal,
    request: Request,
    next: Next,
) -> Response {
    match run_idempotent(state, principal, request, next).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

async fn run_idempotent(
    state: &State,
    principal: &Principal,
    request: Request,
    next: Next,
) -> Result<Response, Problem> {
    let mut values = request.headers().get_all("idempotency-key").iter();
    let raw_key = match (values.next(), values.next()) {
        (Some(value), None) => value.to_str().map_err(|_| invalid_key())?,
        _ => return Err(invalid_key()),
    };
    if raw_key.is_empty()
        || raw_key.len() > 128
        || !raw_key.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(invalid_key());
    }
    let request_key = raw_key.to_owned();
    let key = format!(
        "{}:idempotency:{}",
        state.namespace,
        digest(&[
            principal.tenant.as_bytes(),
            principal.subject.as_bytes(),
            b"orders:create",
            raw_key.as_bytes(),
        ])
    );
    let inventory = format!("{}:idempotency_inventory", state.namespace);
    let (mut parts, body) = request.into_parts();
    let body = to_bytes(body, 65536).await.map_err(|_| {
        Problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_limit",
            "Request body exceeds its bound.",
        )
    })?;
    let mut hash = Sha256::new();
    let uri = parts.uri.to_string();
    for component in [
        parts.method.as_str().as_bytes(),
        uri.as_bytes(),
        body.as_ref(),
    ] {
        hash.update((component.len() as u64).to_be_bytes());
        hash.update(component);
    }
    for name in [
        "content-type",
        "content-encoding",
        "host",
        "accept",
        "accept-language",
        "accept-encoding",
        "if-match",
        "if-none-match",
    ] {
        hash.update(name.as_bytes());
        for value in parts.headers.get_all(name).iter() {
            hash.update((value.as_bytes().len() as u64).to_be_bytes());
            hash.update(value.as_bytes());
        }
        hash.update(0u64.to_be_bytes());
    }
    let fingerprint = format!("{:x}", hash.finalize());
    let owner = uuid::Uuid::new_v4().to_string();
    let outcome: Vec<String> = {
        let _slot = state
            .redis_slots
            .try_acquire()
            .map_err(|_| Problem::unavailable())?;
        let mut connection = state.redis.get_multiplexed_async_connection().await?;
        redis::Script::new(CLAIM)
            .key(&key)
            .key(&inventory)
            .arg(fingerprint)
            .arg(&owner)
            .invoke_async(&mut connection)
            .await?
    };
    match outcome.first().map(String::as_str) {
        Some("replay") => {
            let reply: Reply =
                serde_json::from_str(outcome.get(1).ok_or_else(Problem::unavailable)?)
                    .map_err(|_| Problem::unavailable())?;
            if reply.body.len() > 65536 || !(200..300).contains(&reply.status) {
                return Err(Problem::unavailable());
            }
            let mut response = (
                StatusCode::from_u16(reply.status).map_err(|_| Problem::unavailable())?,
                reply.body,
            )
                .into_response();
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(&reply.content_type).map_err(|_| Problem::unavailable())?,
            );
            if let Some(location) = reply.location {
                response.headers_mut().insert(
                    header::LOCATION,
                    HeaderValue::from_str(&location).map_err(|_| Problem::unavailable())?,
                );
            }
            response
                .headers_mut()
                .insert("idempotency-status", HeaderValue::from_static("replayed"));
            return Ok(response);
        }
        Some("new") => {}
        Some("pending") => {
            let mut response = Problem::conflict("idempotency_in_progress").into_response();
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
            return Ok(response);
        }
        Some("unknown") => return Err(Problem::conflict("idempotency_outcome_unknown")),
        Some("conflict") => return Err(Problem::conflict("idempotency_fingerprint_conflict")),
        _ => return Err(Problem::unavailable()),
    }
    parts.extensions.insert(RequestKey(request_key));
    let response = next.run(Request::from_parts(parts, Body::from(body))).await;
    if !response.status().is_success() {
        // A non-success response does not prove that a remote write did not commit.
        let _slot = state
            .redis_slots
            .try_acquire()
            .map_err(|_| Problem::unavailable())?;
        let mut connection = state.redis.get_multiplexed_async_connection().await?;
        let _: i32 = redis::Script::new(UNKNOWN)
            .key(&key)
            .arg(&owner)
            .invoke_async(&mut connection)
            .await?;
        let mut response = response;
        response.headers_mut().insert(
            "idempotency-status",
            HeaderValue::from_static("outcome-unknown"),
        );
        return Ok(response);
    }
    let (mut parts, body) = response.into_parts();
    let body = to_bytes(body, 65536)
        .await
        .map_err(|_| Problem::unavailable())?;
    let reply = Reply {
        body: body.to_vec(),
        status: parts.status.as_u16(),
        content_type: parts
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("application/json")
            .to_owned(),
        location: parts
            .headers
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
    };
    let encoded = serde_json::to_vec(&reply).map_err(|_| Problem::unavailable())?;
    let _slot = state
        .redis_slots
        .try_acquire()
        .map_err(|_| Problem::unavailable())?;
    let mut connection = state.redis.get_multiplexed_async_connection().await?;
    let saved: i32 = redis::Script::new(COMPLETE)
        .key(&key)
        .key(inventory)
        .arg(owner)
        .arg(encoded)
        .invoke_async(&mut connection)
        .await?;
    if saved != 1 {
        return Err(Problem::unavailable());
    }
    parts
        .headers
        .insert("idempotency-status", HeaderValue::from_static("created"));
    Ok(Response::from_parts(parts, Body::from(body)))
}

pub fn digest(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    format!("{:x}", hash.finalize())
}
pub fn now_ms() -> Result<u64, Problem> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Problem::unavailable())?
            .as_millis(),
    )
    .map_err(|_| Problem::unavailable())
}

fn invalid_key() -> Problem {
    Problem(
        StatusCode::BAD_REQUEST,
        "idempotency_key_invalid",
        "A valid idempotency key is required.",
    )
}
