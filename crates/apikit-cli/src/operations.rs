//! Calling typed operations by name for `call`, `test` and fixtures.
//!
//! In process the application's own authenticator verifies the credentials and
//! the operation runs without a transport. A local run opens one real loopback
//! WebSocket, so the handshake, the connection rule and the message format are
//! exercised as well.
use crate::{
    inputs::{OperationCall, PreparedRequest},
    transport::ResponseData,
};
use apikit::{
    auth::PrincipalContext,
    axum::http::{header, HeaderMap, HeaderValue},
    core::{CancellationToken, OperationContext},
    ApiError, RunningApi,
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration, time::Instant};
use tokio::net::TcpListener;

pub(crate) async fn dispatch(
    running: &Arc<RunningApi>,
    prepared: PreparedRequest,
    local: bool,
    deadline: Duration,
    listener: Option<&Arc<TcpListener>>,
) -> Result<ResponseData, String> {
    let follow = Follow {
        then: prepared.then,
        events: prepared.events,
    };
    let Some(call) = prepared.call else {
        #[cfg(feature = "live")]
        return crate::follow::event_stream(
            running,
            prepared.request,
            follow,
            local,
            deadline,
            listener,
        )
        .await;
        #[cfg(not(feature = "live"))]
        return Err(NEEDS_LIVE.into());
    };
    if let Some(name) = call.stray {
        return Err(format!(
            "{name} sends events; only the tested call can be followed"
        ));
    }
    if call.live && !cfg!(feature = "live") {
        return Err(NEEDS_LIVE.into());
    }
    if !call.live && follow.events > 0 {
        return Err("the tested operation sends no events".into());
    }
    let follow = call.live.then_some(follow);
    let headers = prepared.request.into_parts().0.headers;
    if !local {
        return tokio::time::timeout(
            deadline,
            in_process(
                running,
                headers,
                call.calls,
                follow,
                call.protected,
                deadline,
            ),
        )
        .await
        .map_err(|_| "operation deadline exceeded".to_owned())?;
    }
    #[cfg(feature = "websocket")]
    {
        let path = call.socket.ok_or(NO_SOCKET)?;
        let listener = match listener {
            Some(listener) => listener.clone(),
            None => crate::transport::local_listener().await?,
        };
        over_websocket(
            running, headers, call.calls, follow, &path, deadline, listener,
        )
        .await
    }
    #[cfg(not(feature = "websocket"))]
    {
        let _ = (listener, call.socket);
        Err("calling operations over a connection needs the CLI feature websocket".into())
    }
}

const NEEDS_LIVE: &str = "following a live operation needs the CLI feature live";

/// What a case does while the tested operation sends events.
#[cfg_attr(not(feature = "live"), allow(dead_code))]
pub(crate) struct Follow {
    pub then: Vec<OperationCall>,
    pub events: usize,
}

pub(crate) const NO_SOCKET: &str =
    "no operation socket speaks the built-in message format; test a custom format with a RealtimeExchange";

pub(crate) fn response(
    status: u16,
    body: &Value,
    started: Instant,
) -> Result<ResponseData, String> {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Ok(ResponseData {
        status,
        ms: started.elapsed().as_secs_f64() * 1000.0,
        headers,
        body: serde_json::to_vec(body).map_err(|_| "the reply could not be read")?,
        trace: Vec::new(),
        #[cfg(any(feature = "websocket", feature = "sse"))]
        exchange_failures: Vec::new(),
    })
}

pub(crate) fn refused(error: &ApiError, started: Instant) -> Result<ResponseData, String> {
    let mut body = json!({
        "status": error.status().as_u16(), "code": error.code(), "detail": error.detail(),
    });
    if let Some(data) = error.data() {
        body["data"] = data.clone();
    }
    if let Some(seconds) = error.retry_after_seconds() {
        body["retry_after"] = seconds.into();
    }
    response(error.status().as_u16(), &body, started)
}

fn unprepared(operation: &str, code: &str) -> String {
    format!("the call of {operation} before the tested one failed: {code}")
}

async fn in_process(
    running: &RunningApi,
    headers: HeaderMap,
    calls: Vec<OperationCall>,
    #[cfg_attr(not(feature = "live"), allow(unused_mut, unused_variables))] mut follow: Option<
        Follow,
    >,
    protected: bool,
    deadline: Duration,
) -> Result<ResponseData, String> {
    let handle = running
        .operations()
        .ok_or("the application registers no operations")?;
    let started = Instant::now();
    // Without credentials the operation itself decides, so that a missing
    // access rule shows up as an unexpected success.
    let principal = match authenticate(running, &headers, protected, deadline).await {
        Ok(principal) => principal,
        Err(error) => return refused(&error, started),
    };
    let last = calls.len() - 1;
    for (index, call) in calls.into_iter().enumerate() {
        let started = Instant::now();
        #[cfg(feature = "live")]
        if let Some(follow) = follow.take_if(|_| index == last) {
            return crate::follow::in_process(handle, principal, call, follow, started).await;
        }
        let result = handle
            .call::<Value>(&call.operation, principal.clone(), call.input)
            .await;
        match result {
            Ok(output) if index == last => return response(200, &output, started),
            Err(error) if index == last => return refused(&error, started),
            Ok(_) => {}
            Err(error) => return Err(unprepared(&call.operation, error.code())),
        }
    }
    unreachable!("the tested call is always present")
}

pub(crate) async fn authenticate(
    running: &RunningApi,
    headers: &HeaderMap,
    protected: bool,
    deadline: Duration,
) -> Result<Option<PrincipalContext>, ApiError> {
    if !protected || headers.is_empty() {
        return Ok(None);
    }
    let context = OperationContext::new(
        tokio::time::Instant::now() + deadline,
        CancellationToken::new(),
    );
    running.authenticate(headers, &context).await.map(Some)
}

#[cfg(feature = "websocket")]
async fn over_websocket(
    running: &Arc<RunningApi>,
    headers: HeaderMap,
    calls: Vec<OperationCall>,
    follow: Option<Follow>,
    path: &str,
    deadline: Duration,
    listener: Arc<TcpListener>,
) -> Result<ResponseData, String> {
    let address = listener
        .local_addr()
        .map_err(|_| "could not read loopback listener address")?;
    let (server, stop) = crate::transport::spawn_local_server(
        crate::transport::router(running),
        deadline,
        Some(running.clone()),
        listener,
    );
    let result = tokio::time::timeout(
        deadline,
        exchange(format!("ws://{address}{path}"), headers, calls, follow),
    )
    .await
    .map_err(|_| "operation deadline exceeded".to_owned())
    .and_then(|result| result);
    crate::transport::finish_local_server(server, stop, result).await
}

#[cfg(feature = "websocket")]
async fn exchange(
    url: String,
    headers: HeaderMap,
    calls: Vec<OperationCall>,
    follow: Option<Follow>,
) -> Result<ResponseData, String> {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::{
        client::IntoClientRequest, protocol::WebSocketConfig, Error,
    };
    let started = Instant::now();
    let mut request = url
        .into_client_request()
        .map_err(|_| "could not prepare the WebSocket handshake")?;
    request.headers_mut().extend(headers);
    let config = WebSocketConfig::default().max_message_size(Some(MAX_REPLY));
    let socket =
        match tokio_tungstenite::connect_async_with_config(request, Some(config), true).await {
            Ok((socket, _)) => socket,
            // A refused handshake is the reply: nothing could be called.
            Err(Error::Http(handshake)) => {
                let body = handshake
                    .body()
                    .as_deref()
                    .and_then(|body| serde_json::from_slice(body).ok())
                    .unwrap_or_default();
                return response(handshake.status().as_u16(), &body, started);
            }
            Err(_) => return Err("loopback WebSocket handshake failed".into()),
        };
    let mut client = Client {
        socket,
        last_id: 0,
        events: Vec::new(),
        end: None,
    };
    let last = calls.len() - 1;
    let mut reply = None;
    for (index, call) in calls.into_iter().enumerate() {
        let started = Instant::now();
        let value = client.ask(&call).await?;
        let error = value.get("error");
        if index != last {
            if let Some(error) = error {
                let code = error["code"].as_str().unwrap_or("unknown");
                return Err(unprepared(&call.operation, code));
            }
            continue;
        }
        reply = Some(match error {
            Some(error) => {
                let status = error["status"].as_u64().unwrap_or(500) as u16;
                response(status, error, started)?
            }
            None => {
                let mut result = value["result"].clone();
                #[cfg(feature = "live")]
                if let Some(follow) = &follow {
                    result["events"] = client.follow(follow).await?;
                }
                #[cfg(not(feature = "live"))]
                let _ = (&mut result, &follow, &client.events, &client.end);
                response(200, &result, started)?
            }
        });
    }
    let _ = client.socket.close(None).await;
    while let Some(Ok(_)) = client.socket.next().await {}
    reply.ok_or_else(|| "the operation did not reply".into())
}

#[cfg(feature = "websocket")]
const MAX_REPLY: usize = 8 * 1024 * 1024;

/// The built-in message format, as far as one case needs it.
#[cfg(feature = "websocket")]
struct Client {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    last_id: u64,
    /// Events that arrived while a reply was awaited.
    events: Vec<Value>,
    end: Option<String>,
}

#[cfg(feature = "websocket")]
impl Client {
    async fn ask(&mut self, call: &OperationCall) -> Result<Value, String> {
        use futures_util::SinkExt;
        use tokio_tungstenite::tungstenite::Message;
        self.last_id += 1;
        let id = self.last_id;
        let message = json!({"id": id, "op": call.operation, "input": call.input});
        self.socket
            .send(Message::Text(message.to_string().into()))
            .await
            .map_err(|_| "the connection ended before the call was sent")?;
        loop {
            let value = self.receive().await?;
            if value["id"] == id {
                return Ok(value);
            }
            if value.get("id").is_none() && value.get("stream").is_some() {
                self.keep(value);
                continue;
            }
            let code = value["error"]["code"].as_str().unwrap_or("unknown");
            return Err(format!("the server reported a connection error: {code}"));
        }
    }

    // Only the tested call is followed, so there is one stream.
    fn keep(&mut self, mut message: Value) {
        match message.get_mut("data") {
            Some(data) => self.events.push(data.take()),
            None => self.end = message["end"]["code"].as_str().map(str::to_owned),
        }
    }

    #[cfg(feature = "live")]
    async fn follow(&mut self, follow: &Follow) -> Result<Value, String> {
        for call in &follow.then {
            let reply = self.ask(call).await?;
            if let Some(error) = reply.get("error") {
                let code = error["code"].as_str().unwrap_or("unknown");
                return Err(crate::follow::failed_after(&call.operation, code));
            }
        }
        while self.events.len() < follow.events {
            if let Some(code) = &self.end {
                return Err(crate::follow::ended(code, self.events.len(), follow.events));
            }
            let message = self.receive().await?;
            self.keep(message);
        }
        self.events.truncate(follow.events);
        Ok(std::mem::take(&mut self.events).into())
    }

    /// The next complete message.
    async fn receive(&mut self) -> Result<Value, String> {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        let mut whole = String::new();
        loop {
            let text = match self.socket.next().await {
                Some(Ok(Message::Text(text))) => text,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                _ => return Err("the connection ended before the operation replied".into()),
            };
            // A piece of a long reply is a header line and raw text.
            let Some((head, piece)) = text.split_once('\n') else {
                let value = serde_json::from_str::<Value>(&text)
                    .map_err(|_| "the reply is not a JSON message")?;
                // Events may arrive between the pieces.
                if !whole.is_empty() && value.get("id").is_none() && value.get("stream").is_some() {
                    self.keep(value);
                    continue;
                }
                return Ok(value);
            };
            if piece.len() > MAX_REPLY - whole.len() {
                return Err("the reply exceeds the CLI limit".into());
            }
            whole.push_str(piece);
            let head: Value = serde_json::from_str(head).unwrap_or_default();
            if head["part"] == "last" {
                return serde_json::from_str(&whole)
                    .map_err(|_| "the reply is not a JSON message".into());
            }
        }
    }
}
