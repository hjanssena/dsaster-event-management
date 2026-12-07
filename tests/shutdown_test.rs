//! Graceful shutdown of the HTTP server (`graceful-shutdown` spec, ADR-012):
//! `api::serve` on a real socket, stopped through its shutdown future as
//! `main.rs` stops it on SIGTERM or Ctrl-C.

use std::time::{Duration, Instant};

use axum::{Router, routing::get};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use eventManagement_api::api;
use eventManagement_api::config::HttpConfig;

/// The production middleware around `/slow`, which answers after 300 ms.
fn slow_router() -> Router {
    api::layers(
        Router::new().route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                "done"
            }),
        ),
        &HttpConfig {
            request_timeout: Duration::from_secs(10),
            retry_after_seconds: 2,
            public_base_path: String::new(),
        },
    )
}

/// A running server: its address, the trigger that stops it, and its task.
struct Server {
    url: String,
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}

async fn start() -> Server {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(api::serve(listener, slow_router(), async {
        let _ = stopped.await;
    }));
    Server { url, stop, task }
}

/// A client that never reuses a connection, so each request connects anew.
fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

#[tokio::test]
async fn request_in_progress_finishes_before_the_server_stops() {
    let server = start().await;
    let url = format!("{}/slow", server.url);
    let in_progress = tokio::spawn(async move { client().get(url).send().await });

    // Let the request reach the handler, then ask the server to stop.
    tokio::time::sleep(Duration::from_millis(100)).await;
    server.stop.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !server.task.is_finished(),
        "the server stopped with a request in progress"
    );

    // No new connections once it is stopping.
    let refused = client().get(format!("{}/slow", server.url)).send().await;
    assert!(refused.is_err(), "a new request was accepted: {refused:?}");

    let response = in_progress.await.unwrap().expect("the request was cut");
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.unwrap(), "done");

    tokio::time::timeout(Duration::from_secs(1), server.task)
        .await
        .expect("the server did not stop after the request")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn idle_server_stops_at_once() {
    let server = start().await;

    let started = Instant::now();
    server.stop.send(()).unwrap();
    server.task.await.unwrap().unwrap();

    assert!(
        started.elapsed() < Duration::from_millis(200),
        "{:?}",
        started.elapsed()
    );
}
