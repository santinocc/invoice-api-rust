use std::env;

use invoice_api_rust::http::{AppState, app};
use sqlx::postgres::PgPoolOptions;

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

    axum::serve(listener, app(AppState { pool }))
        .await
        .expect("server error");
}
