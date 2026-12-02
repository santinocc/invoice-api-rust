use std::env;

#[tokio::main]
async fn main() {
    let port = env::var("PORT").unwrap_or_else(|_| String::from("8080"));
    let address = format!("0.0.0.0:{port}");

    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .expect("could not bind the port");
    println!("listening on {address}");

    axum::serve(listener, invoice_api_rust::http::app())
        .await
        .expect("server error");
}
