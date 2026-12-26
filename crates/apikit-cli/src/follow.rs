//! Following a live operation for one test case: in process, or its own event
//! stream. A WebSocket is followed where the other calls of a case are made.
//!
//! The case sees one value: the reply with the data of the events after it as
//! `events`. Waiting is bounded by the deadline of the case.
use crate::{
    inputs::OperationCall,
    operations::{authenticate, refused, response, Follow},
    transport::ResponseData,
};
use apikit::{
    auth::PrincipalContext,
    axum::{
        body::{Body, Bytes},
        http::{HeaderMap, Request},
    },
    operations::OperationsHandle,
    RunningApi,
};
use futures_util::{stream::BoxStream, StreamExt};
use serde_json::Value;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::TcpListener;
use tower::ServiceExt;

const MAX_STREAM: usize = 8 * 1024 * 1024;

pub(crate) fn failed_after(operation: &str, code: &str) -> String {
    format!("the call of {operation} after the tested one failed: {code}")
}

pub(crate) fn ended(code: &str, received: usize, expected: usize) -> String {
    format!("the stream ended after {received} of {expected} events: {code}")
}

async fn call_all(
    handle: &OperationsHandle,
    principal: Option<&PrincipalContext>,
    calls: Vec<OperationCall>,
) -> Result<(), String> {
    for call in calls {
        handle
            .call::<Value>(&call.operation, principal.cloned(), call.input)
            .await
            .map_err(|error| failed_after(&call.operation, error.code()))?;
    }
    Ok(())
}

pub(crate) async fn in_process(
    handle: &OperationsHandle,
    principal: Option<PrincipalContext>,
    call: OperationCall,
    follow: Follow,
    started: Instant,
) -> Result<ResponseData, String> {
    let followed = handle
        .follow::<Value, Value>(&call.operation, principal.clone(), call.input, None)
        .await;
    let mut followed = match followed {
        Ok(followed) => followed,
        Err(error) => return refused(&error, started),
    };
    call_all(handle, principal.as_ref(), follow.then).await?;
    let mut events = Vec::new();
    while events.len() < follow.events {
        match followed.next().await {
            Ok(event) => events.push(event.data),
            Err(end) => return Err(ended(end.code(), events.len(), follow.events)),
        }
    }
    let mut reply = serde_json::to_value(&followed.reply).map_err(|_| "unreadable reply")?;
    reply["events"] = events.into();
    response(200, &reply, started)
}

type Chunks = BoxStream<'static, Result<Bytes, String>>;

/// `GET` on the event stream of a live operation. The calls that cause events
/// run in process, with the same credentials.
pub(crate) async fn event_stream(
    running: &Arc<RunningApi>,
    request: Request<Body>,
    follow: Follow,
    local: bool,
    deadline: Duration,
    listener: Option<&Arc<TcpListener>>,
) -> Result<ResponseData, String> {
    let handle = running
        .operations()
        .ok_or("the application registers no operations")?;
    let started = Instant::now();
    // The stream may be public while the calls after it are not.
    let principal = match authenticate(
        running,
        request.headers(),
        !follow.then.is_empty(),
        deadline,
    )
    .await
    {
        Ok(principal) => principal,
        Err(error) => return refused(&error, started),
    };
    let limit = tokio::time::Instant::now() + deadline;
    let late = |_| "operation deadline exceeded".to_owned();
    if !local {
        let work = async {
            let answer = crate::transport::router(running)
                .oneshot(request)
                .await
                .map_err(|_| "router service failure")?;
            let (parts, body) = answer.into_parts();
            let chunks = body
                .into_data_stream()
                .map(|chunk| chunk.map_err(|_| "the event stream failed".to_owned()))
                .boxed();
            let mut messages = Messages::new(chunks);
            let head = (parts.status.as_u16(), parts.headers);
            read(handle, principal, follow, head, &mut messages, started).await
        };
        return tokio::time::timeout_at(limit, work).await.map_err(late)?;
    }
    let listener = match listener {
        Some(listener) => listener.clone(),
        None => crate::transport::local_listener().await?,
    };
    let address = listener
        .local_addr()
        .map_err(|_| "could not read loopback listener address")?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "could not create local client")?;
    let (server, stop) = crate::transport::spawn_local_server(
        crate::transport::router(running),
        deadline,
        Some(running.clone()),
        listener,
    );
    // Kept until the server has stopped: leaving first would look like a
    // failed connection to it.
    let mut messages = None;
    let work = async {
        let answer = client
            .get(format!("http://{address}{}", request.uri()))
            .headers(request.headers().clone())
            .send()
            .await
            .map_err(|_| "loopback HTTP request failed")?;
        let head = (answer.status().as_u16(), answer.headers().clone());
        let chunks = futures_util::stream::unfold(answer, |mut answer| async move {
            match answer.chunk().await {
                Ok(chunk) => chunk.map(|chunk| (Ok(chunk), answer)),
                Err(_) => Some((Err("the event stream failed".to_owned()), answer)),
            }
        });
        let messages = messages.insert(Messages::new(chunks.boxed()));
        read(handle, principal, follow, head, messages, started).await
    };
    // Only the client is given up when time is over. The server is always
    // awaited, or the application could not release its resources.
    let result = tokio::time::timeout_at(limit, work)
        .await
        .map_err(late)
        .and_then(|result| result);
    crate::transport::finish_local_server(server, stop, result).await
}

/// The reply, the calls after it and the events they cause.
async fn read(
    handle: &OperationsHandle,
    principal: Option<PrincipalContext>,
    follow: Follow,
    (status, headers): (u16, HeaderMap),
    messages: &mut Messages,
    started: Instant,
) -> Result<ResponseData, String> {
    if status != 200 {
        while messages.more().await? {}
        let mut refusal = response(status, &Value::Null, started)?;
        refusal.headers = headers;
        refusal.body = std::mem::take(&mut messages.text);
        return Ok(refusal);
    }
    let Some((_, mut reply)) = messages.next().await? else {
        return Err("the event stream ended before the operation replied".into());
    };
    call_all(handle, principal.as_ref(), follow.then).await?;
    let mut events = Vec::new();
    while events.len() < follow.events {
        match messages.next().await? {
            Some((name, mut message)) if name.is_empty() => {
                events.push(message["data"].take());
            }
            Some((_, message)) => {
                let code = message["end"]["code"].as_str().unwrap_or("unknown");
                return Err(ended(code, events.len(), follow.events));
            }
            None => return Err(ended("connection_closed", events.len(), follow.events)),
        }
    }
    reply["events"] = events.into();
    response(200, &reply, started)
}

/// The server-sent events the framework itself writes.
struct Messages {
    chunks: Chunks,
    text: Vec<u8>,
    read: usize,
}

impl Messages {
    fn new(chunks: Chunks) -> Self {
        Self {
            chunks,
            text: Vec::new(),
            read: 0,
        }
    }

    async fn more(&mut self) -> Result<bool, String> {
        let Some(chunk) = self.chunks.next().await else {
            return Ok(false);
        };
        let chunk = chunk?;
        self.read += chunk.len();
        if self.read > MAX_STREAM {
            return Err("the event stream exceeds the CLI limit".into());
        }
        self.text.extend_from_slice(&chunk);
        Ok(true)
    }

    /// The name and data of the next event; comments are skipped.
    async fn next(&mut self) -> Result<Option<(String, Value)>, String> {
        loop {
            while let Some(end) = self.text.windows(2).position(|pair| pair == b"\n\n") {
                let event: Vec<u8> = self.text.drain(..end + 2).collect();
                let event = String::from_utf8_lossy(&event);
                let field = |name: &str| event.lines().find_map(|line| line.strip_prefix(name));
                if let Some(data) = field("data: ") {
                    let data = serde_json::from_str(data)
                        .map_err(|_| "the event stream holds no JSON events")?;
                    return Ok(Some((field("event: ").unwrap_or("").into(), data)));
                }
            }
            if !self.more().await? {
                return Ok(None);
            }
        }
    }
}
