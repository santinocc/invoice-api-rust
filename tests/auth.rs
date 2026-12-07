use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use invoice_api_rust::auth::{Role, Tokens};
use invoice_api_rust::http::{AppState, app};
use invoice_api_rust::worker::{Events, Stats};
use sqlx::PgPool;
use tower::ServiceExt;

const SECRET: &str = "0123456789abcdef0123456789abcdef";
const VALID_BODY: &str = r#"{"vendor":"Example Supplies","issue_date":"2026-11-01","due_date":"2026-11-30","items":[{"description":"Rice","quantity":2,"unit_price":540,"tax_rate":8}]}"#;

fn tokens() -> Tokens {
    Tokens::new(SECRET).unwrap()
}

fn router(pool: PgPool, tokens: Option<Tokens>) -> Router {
    let stats = Arc::new(Stats::default());
    let (events, _receiver) = Events::channel(stats.clone(), 8);
    app(AppState {
        pool,
        events,
        stats,
        tokens,
        cache: None,
        limiter: None,
    })
}

/// A router whose pool never connects: fine for every request the guard stops.
fn guarded() -> Router {
    let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
    router(pool, Some(tokens()))
}

fn bearer(role: Role) -> String {
    format!("Bearer {}", tokens().issue("ana", role, 60))
}

async fn send(
    app: Router,
    method: &str,
    uri: &str,
    authorization: Option<&str>,
    body: &str,
) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(value) = authorization {
        request = request.header("authorization", value);
    }
    let response = app
        .oneshot(request.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, headers, json)
}

#[tokio::test]
async fn healthz_needs_no_token() {
    let (status, _, _) = send(guarded(), "GET", "/healthz", None, "").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn every_other_route_refuses_a_missing_token() {
    for (method, uri) in [
        ("GET", "/invoices"),
        ("GET", "/invoices/abc"),
        ("POST", "/invoices"),
        ("POST", "/reconcile"),
        ("GET", "/stats"),
    ] {
        let (status, _, _) = send(guarded(), method, uri, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
}

#[tokio::test]
async fn a_refusal_comes_before_the_body_is_read() {
    let (status, _, _) = send(guarded(), "POST", "/invoices", None, "not json").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_401_says_which_scheme_to_use() {
    let (_, headers, body) = send(guarded(), "GET", "/stats", None, "").await;
    assert_eq!(headers["www-authenticate"], "Bearer");
    assert_eq!(body["error"], "missing bearer token");
}

#[tokio::test]
async fn bad_tokens_are_refused_with_401() {
    let expired = format!("Bearer {}", tokens().issue_until("ana", Role::Admin, 1));
    let other = Tokens::new("ffffffffffffffffffffffffffffffff").unwrap();
    let forged = format!("Bearer {}", other.issue("ana", Role::Admin, 60));
    let cases = [
        (expired, "token expired"),
        (forged, "invalid token"),
        (String::from("Bearer nonsense"), "invalid token"),
        (
            format!("Basic {}", tokens().issue("ana", Role::Admin, 60)),
            "missing bearer token",
        ),
    ];
    for (header, message) in cases {
        let (status, _, body) = send(guarded(), "GET", "/stats", Some(&header), "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{message}");
        assert_eq!(body["error"], message);
    }
}

#[tokio::test]
async fn a_role_that_is_too_low_gets_403() {
    let reader = bearer(Role::Reader);
    let writer = bearer(Role::Writer);
    for (method, uri, header) in [
        ("POST", "/invoices", &reader),
        ("POST", "/reconcile", &reader),
        ("GET", "/stats", &reader),
        ("GET", "/stats", &writer),
    ] {
        let (status, headers, _) = send(guarded(), method, uri, Some(header), "").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
        assert!(headers.get("www-authenticate").is_none());
    }
}

#[tokio::test]
async fn an_admin_may_read_the_stats() {
    let (status, _, body) = send(guarded(), "GET", "/stats", Some(&bearer(Role::Admin)), "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["invoices_created_since_start"].is_u64());
}

#[tokio::test]
async fn with_auth_off_every_route_is_open() {
    let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
    let (status, _, _) = send(router(pool, None), "GET", "/stats", None, "").await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test]
async fn a_writer_creates_and_a_reader_reads(pool: PgPool) {
    let writer = bearer(Role::Writer);
    let (status, _, created) = send(
        router(pool.clone(), Some(tokens())),
        "POST",
        "/invoices",
        Some(&writer),
        VALID_BODY,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().unwrap().to_string();

    let reader = bearer(Role::Reader);
    let (status, _, found) = send(
        router(pool.clone(), Some(tokens())),
        "GET",
        &format!("/invoices/{id}"),
        Some(&reader),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found["id"], created["id"]);

    let (status, _, _) = send(
        router(pool, Some(tokens())),
        "GET",
        "/invoices",
        Some(&reader),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}
