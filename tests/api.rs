use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use invoice_api_rust::cursor::{self, Cursor};
use invoice_api_rust::http::{AppState, app};
use invoice_api_rust::worker::{Event, Events, Stats, run};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

const VALID_BODY: &str = r#"{"vendor":"Example Supplies","issue_date":"2026-11-01","due_date":"2026-11-30","items":[{"description":"Rice","quantity":2,"unit_price":540,"tax_rate":8},{"description":"Paper","quantity":1,"unit_price":1000,"tax_rate":10}]}"#;

fn router(pool: PgPool) -> Router {
    // The receiver is dropped at once, so every event sent from here on counts as dropped.
    router_with_events(pool, 8).0
}

/// A router plus what the worker would hold: the receiving end of the channel and the stats.
fn router_with_events(
    pool: PgPool,
    capacity: usize,
) -> (Router, tokio::sync::mpsc::Receiver<Event>, Arc<Stats>) {
    let stats = Arc::new(Stats::default());
    let (events, receiver) = Events::channel(stats.clone(), capacity);
    (
        app(AppState {
            pool,
            events,
            stats: stats.clone(),
            tokens: None,
            cache: None,
            limiter: None,
        }),
        receiver,
        stats,
    )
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

async fn list(app: Router, query: &str) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .uri(format!("/invoices?{query}"))
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn reconcile(app: Router, body: &str) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method("POST")
        .uri("/reconcile")
        .body(Body::from(body.to_owned()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn invoice_json(vendor: &str, due_date: &str) -> String {
    format!(
        r#"{{"vendor":"{vendor}","issue_date":"2026-11-01","due_date":"{due_date}","items":[{{"description":"Rice","quantity":1,"unit_price":100,"tax_rate":8}}]}}"#
    )
}

fn ids(body: &serde_json::Value) -> Vec<String> {
    body["invoices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|invoice| invoice["id"].as_str().unwrap().to_string())
        .collect()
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

#[sqlx::test]
async fn following_next_cursor_gives_every_invoice_once_in_order(pool: PgPool) {
    let data = [
        ("Acme", "2026-11-30"),
        ("Zed", "2026-11-30"),
        ("Acme", "2026-11-30"),
        ("Acme", "2026-12-01"),
        ("Zed", "2026-12-02"),
    ];
    let mut created = Vec::new();
    for (vendor, due_date) in data {
        let (_, body) = post_invoice(router(pool.clone()), &invoice_json(vendor, due_date)).await;
        created.push((
            due_date.to_string(),
            body["id"].as_str().unwrap().to_string(),
        ));
    }
    created.sort();

    let mut pages = Vec::new();
    let mut query = String::from("limit=2");
    for _ in 0..10 {
        let (status, body) = list(router(pool.clone()), &query).await;
        assert_eq!(status, StatusCode::OK);
        pages.push(ids(&body));
        match body["next_cursor"].as_str() {
            Some(next) => query = format!("limit=2&cursor={next}"),
            None => break,
        }
    }

    let sizes: Vec<usize> = pages.iter().map(|page| page.len()).collect();
    assert_eq!(sizes, [2, 2, 1]);
    let seen: Vec<String> = pages.into_iter().flatten().collect();
    let want: Vec<String> = created.into_iter().map(|(_, id)| id).collect();
    assert_eq!(seen, want);
}

#[sqlx::test]
async fn filters_narrow_the_list_and_no_match_is_an_empty_list(pool: PgPool) {
    for (vendor, due_date) in [
        ("Acme", "2026-11-30"),
        ("Zed", "2026-11-30"),
        ("Acme", "2026-12-05"),
    ] {
        post_invoice(router(pool.clone()), &invoice_json(vendor, due_date)).await;
    }

    let (_, body) = list(router(pool.clone()), "vendor=Acme&due_before=2026-12-01").await;

    assert_eq!(ids(&body).len(), 1);
    assert_eq!(body["invoices"][0]["vendor"], "Acme");
    assert_eq!(body["invoices"][0]["due_date"], "2026-11-30");
    assert!(body["invoices"][0].get("items").is_none());
    assert!(body.get("next_cursor").is_none());

    let (status, nothing) = list(router(pool), "vendor=Nobody").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(nothing, serde_json::json!({ "invoices": [] }));
}

#[sqlx::test]
async fn bad_list_requests_are_400_with_the_go_messages(pool: PgPool) {
    let someday = cursor::encode(&Cursor {
        due_date: String::from("someday"),
        id: String::from("inv_1"),
    });
    let not_a_uuid = cursor::encode(&Cursor {
        due_date: String::from("2026-11-30"),
        id: String::from("inv_1"),
    });
    let cases = [
        (String::from("limit=abc"), "limit must be a whole number"),
        (
            String::from("limit=0"),
            "invalid filter: limit must be between 1 and 100",
        ),
        (
            String::from("limit=101"),
            "invalid filter: limit must be between 1 and 100",
        ),
        (
            String::from("due_before=next-week"),
            "invalid filter: due_before must be a date like 2026-12-31",
        ),
        (String::from("cursor=%21%21%21"), "invalid cursor"),
        (format!("cursor={someday}"), "invalid filter: bad cursor"),
        (format!("cursor={not_a_uuid}"), "invalid filter: bad cursor"),
    ];

    for (query, message) in cases {
        let (status, body) = list(router(pool.clone()), &query).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "query: {query}");
        assert_eq!(body["error"], message, "query: {query}");
    }
}

#[sqlx::test]
async fn reconcile_matches_flags_and_leaves_unmatched(pool: PgPool) {
    // VALID_BODY totals 2266; two invoices of 108 (Acme due first, then Zed) are a tie unless the payer decides
    let (_, big) = post_invoice(router(pool.clone()), VALID_BODY).await;
    let (_, acme) = post_invoice(router(pool.clone()), &invoice_json("Acme", "2026-11-29")).await;
    let (_, zed) = post_invoice(router(pool.clone()), &invoice_json("Zed", "2026-11-30")).await;
    let (big, acme, zed) = (&big["id"], &acme["id"], &zed["id"]);
    let body = r#"{"transactions":[
        {"id":"tx_1","date":"2026-11-28","amount":2266,"payer":"Example Supplies"},
        {"id":"tx_2","date":"2026-11-28","amount":108,"payer":"Acme"},
        {"id":"tx_3","date":"2026-11-28","amount":108,"payer":"Nobody"},
        {"id":"tx_4","date":"2026-11-28","amount":999,"payer":"Nobody"}
    ]}"#;

    let (status, answer) = reconcile(router(pool), body).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        answer,
        serde_json::json!({
            "matched": [
                { "transaction_id": "tx_1", "invoice_id": big },
                { "transaction_id": "tx_2", "invoice_id": acme }
            ],
            "ambiguous": [
                { "transaction_id": "tx_3", "invoice_ids": [acme, zed] }
            ],
            "unmatched": ["tx_4"]
        })
    );
}

#[sqlx::test]
async fn reconcile_with_no_invoices_leaves_everything_unmatched(pool: PgPool) {
    let body = r#"{"transactions":[{"id":"tx_1","date":"2026-11-28","amount":500,"payer":"X"}]}"#;

    let (status, answer) = reconcile(router(pool), body).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        answer,
        serde_json::json!({ "matched": [], "ambiguous": [], "unmatched": ["tx_1"] })
    );
}

#[sqlx::test]
async fn bad_reconcile_requests_are_400_with_the_go_messages(pool: PgPool) {
    let wrong_body = "request body must be JSON with a transactions list";
    let wrong_count = "invalid transactions: send between 1 and 1000 transactions";
    let cases = [
        ("nope", wrong_body),
        (r#"{"transactions":[],"extra":1}"#, wrong_body),
        (r#"{"transactions":[{"id":"a","extra":1}]}"#, wrong_body),
        (r#"{"transactions":[{"id":"a","amount":1.5}]}"#, wrong_body),
        (r#"{"transactions":[]}"#, wrong_count),
        ("{}", wrong_count),
        (
            r#"{"transactions":[{"date":"2026-11-28","amount":1}]}"#,
            "invalid transactions: transaction 0: id is required",
        ),
        (
            r#"{"transactions":[{"id":"tx_1","date":"2026-11-28","amount":0}]}"#,
            "invalid transactions: transaction 0: amount must be above 0",
        ),
        (
            r#"{"transactions":[{"id":"tx_1","date":"2026-11-28","amount":1},{"id":"tx_1","date":"2026-11-28","amount":2}]}"#,
            "invalid transactions: transaction 1: duplicate id \"tx_1\"",
        ),
        (
            r#"{"transactions":[{"id":"tx_1","date":"yesterday","amount":1}]}"#,
            "invalid transactions: transaction 0: date must look like 2026-11-28",
        ),
    ];

    for (body, message) in cases {
        let (status, answer) = reconcile(router(pool.clone()), body).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
        assert_eq!(answer["error"], message, "body: {body}");
    }
}

#[sqlx::test]
async fn a_created_invoice_tells_the_worker(pool: PgPool) {
    let (app, mut receiver, stats) = router_with_events(pool, 8);

    let (status, _) = post_invoice(app.clone(), VALID_BODY).await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(receiver.try_recv(), Ok(Event::InvoiceCreated));
    assert_eq!(stats.events_dropped(), 0);
}

#[sqlx::test]
async fn a_rejected_invoice_tells_the_worker_nothing(pool: PgPool) {
    let (app, mut receiver, stats) = router_with_events(pool, 8);

    let (status, _) = post_invoice(app.clone(), "{}").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(receiver.try_recv().is_err());
    assert_eq!(stats.events_dropped(), 0);
}

#[sqlx::test]
async fn a_full_channel_never_slows_a_request_and_the_drops_are_counted(pool: PgPool) {
    // Room for one event and nobody reading: the 2nd and 3rd are dropped.
    let (app, mut receiver, stats) = router_with_events(pool, 1);

    let all_created = tokio::time::timeout(Duration::from_secs(5), async {
        for _ in 0..3 {
            let (status, _) = post_invoice(app.clone(), VALID_BODY).await;
            assert_eq!(status, StatusCode::CREATED);
        }
    })
    .await;

    assert!(all_created.is_ok(), "a request waited for the worker");
    assert_eq!(stats.events_dropped(), 2);
    assert_eq!(receiver.try_recv(), Ok(Event::InvoiceCreated));
    assert!(receiver.try_recv().is_err());
}

async fn get_stats(app: Router) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .uri("/stats")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[sqlx::test]
async fn stats_start_at_zero(pool: PgPool) {
    let (app, _receiver, _stats) = router_with_events(pool, 8);

    let (status, body) = get_stats(app).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        serde_json::json!({
            "overdue_count": 0,
            "overdue_total": 0,
            "invoices_created_since_start": 0,
            "events_dropped": 0
        })
    );
}

#[sqlx::test]
async fn stats_report_the_dropped_events(pool: PgPool) {
    // Room for one event and nobody reading: the second one is dropped.
    let (app, _receiver, _stats) = router_with_events(pool, 1);
    post_invoice(app.clone(), VALID_BODY).await;
    post_invoice(app.clone(), VALID_BODY).await;

    let (_, body) = get_stats(app).await;

    assert_eq!(body["events_dropped"], 1);
}

#[sqlx::test]
async fn stats_follow_a_real_worker(pool: PgPool) {
    let (app, receiver, stats) = router_with_events(pool.clone(), 8);
    let stop = CancellationToken::new();
    let worker = tokio::spawn(run(
        pool,
        stats,
        receiver,
        Duration::from_millis(20),
        stop.clone(),
    ));
    // VALID_BODY is due on 2026-11-30: past due by now.
    let (_, created) = post_invoice(app.clone(), VALID_BODY).await;

    let seen = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (_, body) = get_stats(app.clone()).await;
            if body["overdue_count"] == 1 && body["invoices_created_since_start"] == 1 {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the stats never showed the new invoice");

    assert_eq!(seen["overdue_total"], created["total"]);
    assert_eq!(seen["events_dropped"], 0);
    stop.cancel();
    worker.await.unwrap();
}
