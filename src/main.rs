use std::env;
use std::sync::Arc;
use std::time::Duration;

use invoice_api_rust::http::{AppState, app, serve};
use invoice_api_rust::worker::{self, Events, Stats};
use sqlx::postgres::PgPoolOptions;
use tokio::signal::{self, unix::SignalKind};
use tokio_util::sync::CancellationToken;

/// Completes when the process is asked to stop: Ctrl-C, or SIGTERM (what Docker and Kubernetes send).
async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c().await.expect("could not listen for Ctrl-C");
    };
    let terminate = async {
        signal::unix::signal(SignalKind::terminate())
            .expect("could not listen for SIGTERM")
            .recv()
            .await;
    };
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    println!("shutting down: finishing the requests in flight");
}

#[tokio::main]
async fn main() {
    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&database_url)
        .await
        .expect("could not connect to PostgreSQL");
    sqlx::migrate!()
        .run(&pool)
        .await
        .expect("could not run the migrations");

    let port = env::var("PORT").unwrap_or_else(|_| String::from("8080"));
    let address = format!("0.0.0.0:{port}");
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .expect("could not bind the port");
    println!("listening on {address}");

    // One token for the whole program: cancelling it tells the server and the worker to stop.
    let stop = CancellationToken::new();
    tokio::spawn({
        let stop = stop.clone();
        async move {
            shutdown_signal().await;
            stop.cancel();
        }
    });

    let stats = Arc::new(Stats::default());
    let (events, receiver) = Events::channel(stats.clone(), 1024);
    let worker = tokio::spawn(worker::run(
        pool.clone(),
        stats.clone(),
        receiver,
        Duration::from_secs(30),
        stop.clone(),
    ));

    let served = serve(
        listener,
        app(AppState {
            pool: pool.clone(),
            events,
        }),
        stop.clone().cancelled_owned(),
    )
    .await;

    stop.cancel(); // also covers a server that failed on its own
    worker.await.expect("the stats worker panicked");
    pool.close().await;
    served.expect("server error");
    println!("stopped");
}
