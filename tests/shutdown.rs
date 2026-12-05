use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use invoice_api_rust::http::serve;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};

/// A bare HTTP/1.1 GET over a TCP socket, so the test needs no HTTP client crate.
async fn get_text(address: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

/// A server with one slow route, and the button that asks it to stop.
async fn start() -> (
    SocketAddr,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let app = Router::new().route(
        "/slow",
        get(|| async {
            sleep(Duration::from_millis(300)).await;
            "done"
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve(listener, app, async move {
        stopped.await.ok();
    }));
    (address, stop, server)
}

#[tokio::test]
async fn a_request_in_flight_finishes_before_the_server_stops() {
    let (address, stop, server) = start().await;
    let in_flight = tokio::spawn(get_text(address, "/slow"));
    sleep(Duration::from_millis(100)).await; // by now the request has arrived and is sleeping

    stop.send(()).unwrap();

    let answer = in_flight.await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "answer: {answer}");
    assert!(answer.ends_with("done"), "answer: {answer}");
    timeout(Duration::from_secs(2), server)
        .await
        .expect("the server did not stop")
        .unwrap()
        .unwrap();
    assert!(
        TcpStream::connect(address).await.is_err(),
        "still listening"
    );
}

#[tokio::test]
async fn an_idle_server_stops_at_once() {
    let (address, stop, server) = start().await;

    stop.send(()).unwrap();

    timeout(Duration::from_secs(2), server)
        .await
        .expect("the server did not stop")
        .unwrap()
        .unwrap();
    assert!(
        TcpStream::connect(address).await.is_err(),
        "still listening"
    );
}
