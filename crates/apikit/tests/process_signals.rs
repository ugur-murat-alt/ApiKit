//! Who reacts to a process signal. Alone in its binary: a signal reaches every
//! test of the process that receives it.
#![cfg(unix)]
use apikit_rs::{core::CancellationToken, Api};
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    signal::unix::{signal, SignalKind},
};

fn terminate_self() {
    let status = std::process::Command::new("kill")
        .args(["-TERM", &std::process::id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

async fn alive(address: SocketAddr) -> bool {
    let Ok(mut stream) = TcpStream::connect(address).await else {
        return false;
    };
    stream
        .write_all(b"GET /health/live HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response.starts_with("HTTP/1.1 200")
}

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .expect("bounded test")
}

#[tokio::test]
async fn an_embedded_server_leaves_signals_to_the_application() {
    // The application's own handler; it also keeps this process alive.
    let mut application = signal(SignalKind::terminate()).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let running = Api::new("embedded").build().await.unwrap();
    let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
    assert!(within(alive(address)).await);
    terminate_self();
    within(application.recv()).await.unwrap();
    // Give a server that also listened the time to begin draining.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(within(alive(address)).await);
    assert!(!serving.is_finished());
    stop.cancel();
    within(serving).await.unwrap().unwrap();

    // The process owner's entry point does stop on the same signal.
    let reserved = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let running = Api::new("owner").build().await.unwrap();
    let serving = tokio::spawn(running.serve(address));
    within(async {
        while !alive(address).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    terminate_self();
    within(serving).await.unwrap().unwrap();
}
