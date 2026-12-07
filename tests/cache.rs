use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use invoice_api_rust::cache::Cache;
use invoice_api_rust::http::{AppState, app};
use invoice_api_rust::worker::{Events, Stats};
use sqlx::PgPool;
use tower::ServiceExt;

const VALID_BODY: &str = r#"{"vendor":"Example Supplies","issue_date":"2026-11-01","due_date":"2026-11-30","items":[{"description":"Rice","quantity":2,"unit_price":540,"tax_rate":8}]}"#;
const NOBODY: &str = "00000000-0000-0000-0000-000000000000";

fn redis_url() -> String {
    std::env::var("REDIS_URL").unwrap_or_else(|_| String::from("redis://127.0.0.1:6380"))
}

fn cache_for(ttl: Duration) -> Cache {
    Cache::new(&redis_url(), ttl, Duration::from_millis(500)).unwrap()
}

fn router(pool: PgPool, cache: Option<Cache>) -> Router {
    let stats = Arc::new(Stats::default());
    let (events, _receiver) = Events::channel(stats.clone(), 8);
    app(AppState {
        pool,
        events,
        stats,
        tokens: None,
        cache,
        limiter: None,
    })
}

/// A pool that cannot reach any database: a request that needs it fails with 500.
fn dead_pool() -> PgPool {
    PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap()
}

async fn call(app: Router, method: &str, uri: &str, body: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::from(body.to_owned()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn create(pool: &PgPool) -> String {
    let (_, body) = call(router(pool.clone(), None), "POST", "/invoices", VALID_BODY).await;
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    json["id"].as_str().unwrap().to_string()
}

#[sqlx::test]
async fn the_second_read_comes_from_the_cache(pool: PgPool) {
    let id = create(&pool).await;
    let cache = cache_for(Duration::from_secs(60));
    let uri = format!("/invoices/{id}");

    let (first_status, first) =
        call(router(pool.clone(), Some(cache.clone())), "GET", &uri, "").await;
    // The database is gone for the second call: only the cache can answer.
    let (second_status, second) =
        call(router(dead_pool(), Some(cache.clone())), "GET", &uri, "").await;

    assert_eq!(
        (first_status, second_status),
        (StatusCode::OK, StatusCode::OK)
    );
    assert_eq!(first, second);
    assert_eq!((cache.misses(), cache.hits(), cache.errors()), (1, 1, 0));
}

#[sqlx::test]
async fn a_cached_answer_is_the_same_as_an_uncached_one(pool: PgPool) {
    let id = create(&pool).await;
    let uri = format!("/invoices/{id}");

    let (_, plain) = call(router(pool.clone(), None), "GET", &uri, "").await;
    let cache = cache_for(Duration::from_secs(60));
    let (_, on_miss) = call(router(pool.clone(), Some(cache.clone())), "GET", &uri, "").await;
    let (_, on_hit) = call(router(pool.clone(), Some(cache)), "GET", &uri, "").await;

    let value = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
    assert_eq!(value(&plain), value(&on_miss));
    assert_eq!(value(&plain), value(&on_hit));
}

#[sqlx::test]
async fn an_invoice_that_does_not_exist_is_never_cached(pool: PgPool) {
    let cache = cache_for(Duration::from_secs(60));
    let uri = format!("/invoices/{NOBODY}");

    for _ in 0..2 {
        let (status, _) = call(router(pool.clone(), Some(cache.clone())), "GET", &uri, "").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    assert_eq!((cache.misses(), cache.hits()), (2, 0));
}

#[sqlx::test]
async fn an_entry_expires_after_its_time_to_live(pool: PgPool) {
    let id = create(&pool).await;
    let cache = cache_for(Duration::from_millis(100));
    let uri = format!("/invoices/{id}");

    call(router(pool.clone(), Some(cache.clone())), "GET", &uri, "").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (status, _) = call(router(pool.clone(), Some(cache.clone())), "GET", &uri, "").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!((cache.misses(), cache.hits()), (2, 0));
}

#[sqlx::test]
async fn with_redis_down_the_answer_is_still_right(pool: PgPool) {
    let id = create(&pool).await;
    let cache = Cache::new(
        "redis://127.0.0.1:1",
        Duration::from_secs(60),
        Duration::from_millis(50),
    )
    .unwrap();
    let uri = format!("/invoices/{id}");
    let (_, plain) = call(router(pool.clone(), None), "GET", &uri, "").await;

    let started = Instant::now();
    let (status, body) = call(router(pool.clone(), Some(cache.clone())), "GET", &uri, "").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap(),
        serde_json::from_str::<serde_json::Value>(&plain).unwrap()
    );
    assert!(cache.errors() >= 1, "the failure must be counted");
    assert_eq!(cache.hits(), 0);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a dead Redis must not make the request wait"
    );
}

#[sqlx::test]
async fn a_cached_answer_says_it_is_json(pool: PgPool) {
    let id = create(&pool).await;
    let cache = cache_for(Duration::from_secs(60));
    let uri = format!("/invoices/{id}");
    call(router(pool.clone(), Some(cache.clone())), "GET", &uri, "").await;

    let request = Request::builder().uri(&uri).body(Body::empty()).unwrap();
    let response = router(dead_pool(), Some(cache))
        .oneshot(request)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "application/json");
}

#[sqlx::test]
async fn a_wrong_kind_of_value_in_redis_is_an_error_and_then_heals(pool: PgPool) {
    use redis::AsyncTypedCommands;
    let id = create(&pool).await;
    let uri = format!("/invoices/{id}");
    // A list where a string should be: GET on it makes Redis answer WRONGTYPE.
    let client = redis::Client::open(redis_url()).unwrap();
    let mut direct = client.get_multiplexed_async_connection().await.unwrap();
    direct.lpush(format!("invoice:{id}"), "x").await.unwrap();
    let cache = cache_for(Duration::from_secs(60));

    let (status, body) = call(router(pool.clone(), Some(cache.clone())), "GET", &uri, "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((cache.errors(), cache.hits(), cache.misses()), (1, 0, 0));

    // The answer was written back, so the entry is a string now and the next read hits.
    let (status, _) = call(router(dead_pool(), Some(cache.clone())), "GET", &uri, "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cache.hits(), 1);
}
