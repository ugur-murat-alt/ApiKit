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
    let call = prepared.call.ok_or("the request calls no operation")?;
    let headers = prepared.request.into_parts().0.headers;
    if !local {
        return tokio::time::timeout(
            deadline,
            in_process(running, headers, call.calls, call.protected, deadline),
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
        over_websocket(running, headers, call.calls, &path, deadline, listener).await
    }
    #[cfg(not(feature = "websocket"))]
    {
        let _ = (listener, call.socket);
        Err("calling operations over a connection needs the CLI feature websocket".into())
    }
}

pub(crate) const NO_SOCKET: &str =
    "no operation socket speaks the built-in message format; test a custom format with a RealtimeExchange";

fn response(status: u16, body: &Value, started: Instant) -> Result<ResponseData, String> {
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

fn refused(error: &ApiError, started: Instant) -> Result<ResponseData, String> {
    let mut body = json!({
        "status": error.status().as_u16(), "code": error.code(), "detail": error.detail(),
    });
    if let Some(data) = error.data() {
        body["data"] = data.clone();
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
    protected: bool,
    deadline: Duration,
) -> Result<ResponseData, String> {
    let handle = running
        .operations()
        .ok_or("the application registers no operations")?;
    let started = Instant::now();
    // Without credentials the operation itself decides, so that a missing
    // access rule shows up as an unexpected success.
    let principal = if protected && !headers.is_empty() {
        let context = OperationContext::new(
            tokio::time::Instant::now() + deadline,
            CancellationToken::new(),
        );
        match running.authenticate(&headers, &context).await {
            Ok(principal) => Some(principal),
            Err(error) => return refused(&error, started),
        }
    } else {
        None
    };
    let last = calls.len() - 1;
    for (index, call) in calls.into_iter().enumerate() {
        let started = Instant::now();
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

#[cfg(feature = "websocket")]
async fn over_websocket(
    running: &Arc<RunningApi>,
    headers: HeaderMap,
    calls: Vec<OperationCall>,
    path: &str,
    deadline: Duration,
    listener: Arc<TcpListener>,
) -> Result<ResponseData, String> {
    let address = listener
        .local_addr()
        .map_err(|_| "could not read loopback listener address")?;
    let (server, stop) = crate::transport::spawn_local_server(
        running.router(),
        deadline,
        Some(running.clone()),
        listener,
    );
    let result = tokio::time::timeout(
        deadline,
        exchange(format!("ws://{address}{path}"), headers, calls),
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
) -> Result<ResponseData, String> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        client::IntoClientRequest, protocol::WebSocketConfig, Error, Message,
    };
    const MAX_REPLY: usize = 8 * 1024 * 1024;
    let started = Instant::now();
    let mut request = url
        .into_client_request()
        .map_err(|_| "could not prepare the WebSocket handshake")?;
    request.headers_mut().extend(headers);
    let config = WebSocketConfig::default().max_message_size(Some(MAX_REPLY));
    let mut socket =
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
    let last = calls.len() - 1;
    let mut reply = None;
    for (id, call) in calls.into_iter().enumerate() {
        let started = Instant::now();
        let message = json!({"id": id, "op": call.operation, "input": call.input});
        socket
            .send(Message::Text(message.to_string().into()))
            .await
            .map_err(|_| "the connection ended before the call was sent")?;
        let mut whole = String::new();
        let value = loop {
            let text = match socket.next().await {
                Some(Ok(Message::Text(text))) => text,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                _ => return Err("the connection ended before the operation replied".into()),
            };
            // A piece of a long reply is a header line and raw text.
            if let Some((head, piece)) = text.split_once('\n') {
                if piece.len() > MAX_REPLY - whole.len() {
                    return Err("the reply exceeds the CLI limit".into());
                }
                whole.push_str(piece);
                let head: Value = serde_json::from_str(head).unwrap_or_default();
                if head["part"] != "last" {
                    continue;
                }
            } else {
                whole = text.to_string();
            }
            break serde_json::from_str::<Value>(&whole)
                .map_err(|_| "the reply is not a JSON message")?;
        };
        if value["id"] != id {
            let code = value["error"]["code"].as_str().unwrap_or("unknown");
            return Err(format!("the server reported a connection error: {code}"));
        }
        let error = value.get("error");
        if id != last {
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
            None => response(200, &value["result"], started)?,
        });
    }
    let _ = socket.close(None).await;
    while let Some(Ok(_)) = socket.next().await {}
    reply.ok_or_else(|| "the operation did not reply".into())
}
