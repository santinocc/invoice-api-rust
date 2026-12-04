use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use invoice_api_rust::http::{AppState, app};
use sqlx::PgPool;
use tower::ServiceExt;

const VALID_BODY: &str = r#"{"vendor":"Example Supplies","issue_date":"2026-11-01","due_date":"2026-11-30","items":[{"description":"Rice","quantity":2,"unit_price":540,"tax_rate":8},{"description":"Paper","quantity":1,"unit_price":1000,"tax_rate":10}]}"#;

fn router(pool: PgPool) -> Router {
    app(AppState { pool })
}

async fn post_invoice(app: Router, body: &str) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method("POST")
        .uri("/invoices")
        .body(Body::from(body.to_owned()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn get_invoice(app: Router, id: &str) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .uri(format!("/invoices/{id}"))
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[sqlx::test]
async fn a_valid_invoice_is_created(pool: PgPool) {
    let (status, body) = post_invoice(router(pool.clone()), VALID_BODY).await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["subtotal"], 2080);
    assert_eq!(body["tax"], 186);
    assert_eq!(body["total"], 2266);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);
    let id = body["id"].as_str().unwrap();
    let saved: i64 = sqlx::query_scalar("SELECT count(*) FROM invoices WHERE id = $1::uuid")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved, 1);
}

#[sqlx::test]
async fn bad_requests_are_400_with_the_go_messages(pool: PgPool) {
    let cases = [
        ("not json", "request body must be a valid invoice in JSON"),
        ("", "request body must be a valid invoice in JSON"),
        (
            r#"{"vendr":"Example"}"#,
            "request body must be a valid invoice in JSON",
        ),
        (r#"{"vendor":""}"#, "invalid invoice: vendor is required"),
        (
            r#"{"vendor":"A","issue_date":"2026-11-01","due_date":"2026-11-30","items":[{"description":"x","quantity":1,"unit_price":1,"tax_rate":12}]}"#,
            "invalid invoice: item tax_rate must be 8 or 10",
        ),
    ];

    for (body, message) in cases {
        let (status, json) = post_invoice(router(pool.clone()), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
        assert_eq!(json["error"], message, "body: {body}");
    }

    let saved: i64 = sqlx::query_scalar("SELECT count(*) FROM invoices")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved, 0);
}

#[sqlx::test]
async fn a_saved_invoice_can_be_read_back(pool: PgPool) {
    let (_, created) = post_invoice(router(pool.clone()), VALID_BODY).await;
    let id = created["id"].as_str().unwrap();

    let (status, body) = get_invoice(router(pool), id).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, created);
}

#[sqlx::test]
async fn an_unknown_or_malformed_id_is_404(pool: PgPool) {
    for id in ["7b0d1f5e-3c1a-4a52-9a43-0c2f6a5d8e11", "inv_999"] {
        let (status, body) = get_invoice(router(pool.clone()), id).await;

        assert_eq!(status, StatusCode::NOT_FOUND, "id: {id}");
        assert_eq!(body["error"], "invoice not found", "id: {id}");
    }
}
