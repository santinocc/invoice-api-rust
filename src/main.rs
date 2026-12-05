use std::env;

use invoice_api_rust::http::{AppState, app, serve};
use sqlx::postgres::PgPoolOptions;
use tokio::signal::{self, unix::SignalKind};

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

    serve(
        listener,
        app(AppState { pool: pool.clone() }),
        shutdown_signal(),
    )
    .await
    .expect("server error");

    pool.close().await;
    println!("stopped");
}
