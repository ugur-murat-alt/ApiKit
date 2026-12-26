#![cfg(feature = "websocket")]

use apikit_rs::{
    realtime::{ConnectionError, ConnectionPolicy},
    Access, Api, Endpoint, HttpMethod,
};
use futures_util::{SinkExt, StreamExt};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn busy_outbound_queue_preserves_inbound_messages_and_heartbeat_progress() {
    let received = Arc::new(AtomicBool::new(false));
    let handler_received = received.clone();
    let policy = ConnectionPolicy {
        heartbeat_interval: Duration::from_millis(20),
        heartbeat_timeout: Duration::from_secs(1),
        max_lifetime: Some(Duration::from_secs(10)),
        idle_timeout: Duration::from_secs(5),
        send_timeout: Duration::from_secs(1),
        queue_capacity: 4,
        ..ConnectionPolicy::default()
    };
    let running = Api::new("realtime fairness")
        .websocket::<u64, u64, _, _>(
            Endpoint::new(HttpMethod::Get, "/stream", Access::Public, 101),
            policy,
            move |_, mut connection| {
                let received = handler_received.clone();
                async move {
                    let sender = connection.sender();
                    // Bound the entire fixture's outstanding native traffic, not
                    // only APIKit's queue. Unlimited TCP flooding measures host
                    // throughput and may correctly trip slow-consumer policy.
                    let credits = Arc::new(Semaphore::new(16));
                    let writer_credits = credits.clone();
                    let writer = async move {
                        loop {
                            let credit = writer_credits
                                .acquire()
                                .await
                                .map_err(|_| ConnectionError::Closed)?;
                            credit.forget();
                            if sender.send(0_u64).await.is_err() {
                                break;
                            }
                        }
                        Ok::<(), ConnectionError>(())
                    };
                    let reader = async {
                        while let Some(value) = connection.recv().await? {
                            if value == 7 {
                                received.store(true, Ordering::SeqCst);
                            } else if value == 8 {
                                credits.add_permits(8);
                            }
                        }
                        Ok::<(), ConnectionError>(())
                    };
                    tokio::try_join!(writer, reader)?;
                    Ok(())
                }
            },
        )
        .build()
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = running.router();
    let stop = CancellationToken::new();
    let shutdown = stop.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .unwrap();
    });
    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}/stream"))
        .await
        .unwrap();
    socket.send(Message::Text("7".into())).await.unwrap();
    let mut pings = 0;
    let mut messages = 0usize;
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Text(_) => {
                    messages += 1;
                    if messages.is_multiple_of(8) {
                        socket.send(Message::Text("8".into())).await.unwrap();
                    }
                }
                Message::Ping(_) => {
                    pings += 1;
                    // Tungstenite supplies the matching Pong. Flush the native
                    // reply instead of implementing a client protocol.
                    socket.flush().await.unwrap();
                }
                Message::Close(frame) => panic!(
                    "connection closed before fair progress: close={frame:?}, pings={pings}, messages={messages}, inbound_seven={}",
                    received.load(Ordering::SeqCst),
                ),
                _ => {}
            }
            if pings >= 2 && messages >= 8 && received.load(Ordering::SeqCst) {
                break;
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "a busy queue must not starve reads or heartbeat: pings={pings}, messages={messages}, inbound_seven={}",
            received.load(Ordering::SeqCst),
        )
    });
    drop(socket);
    stop.cancel();
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    running.shutdown().await.unwrap();
}
