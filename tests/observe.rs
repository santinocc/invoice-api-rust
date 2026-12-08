use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::middleware;
use axum::routing::get;
use http_body_util::BodyExt;
use invoice_api_rust::http::{AppState, app};
use invoice_api_rust::observe::{self, metrics_app};
use invoice_api_rust::worker::{Events, Stats};
use metrics_exporter_prometheus::PrometheusHandle;
use sqlx::PgPool;
use tower::ServiceExt;

/// The metrics recorder belongs to the whole process and can be installed once,
/// so every test here shares it, and the tests take turns.
fn metrics() -> &'static PrometheusHandle {
    static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();
    HANDLE.get_or_init(|| observe::install_metrics().unwrap())
}

static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn router(pool: PgPool) -> Router {
    let stats = Arc::new(Stats::default());
    let (events, _receiver) = Events::channel(stats.clone(), 8);
    app(AppState {
        pool,
        events,
        stats,
        tokens: None,
        cache: None,
        limiter: None,
    })
}

/// A pool that never connects: fine for the routes that do not use the database.
fn dead_pool() -> PgPool {
    PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap()
}

async fn send(app: &Router, method: &str, uri: &str, id: Option<&str>) -> (StatusCode, HeaderMap) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(id) = id {
        request = request.header("x-request-id", id);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    (response.status(), response.headers().clone())
}

/// The value of the first line of the metrics text that starts with `name`
/// and contains every one of `labels`.
fn value(name: &str, labels: &[&str]) -> Option<f64> {
    metrics()
        .render()
        .lines()
        .find(|line| line.starts_with(name) && labels.iter().all(|label| line.contains(label)))
        .and_then(|line| line.rsplit(' ').next())
        .and_then(|number| number.parse().ok())
}

#[tokio::test]
async fn every_answer_carries_a_request_id() {
    let _turn = TURN.lock().await;
    let app = router(dead_pool());

    let (_, first) = send(&app, "GET", "/healthz", None).await;
    let (_, second) = send(&app, "GET", "/healthz", None).await;

    assert!(!first["x-request-id"].is_empty());
    assert_ne!(first["x-request-id"], second["x-request-id"]);
}

#[tokio::test]
async fn an_id_sent_by_the_caller_is_kept() {
    let _turn = TURN.lock().await;
    let app = router(dead_pool());

    let (_, headers) = send(&app, "GET", "/healthz", Some("from-the-caller-7")).await;

    assert_eq!(headers["x-request-id"], "from-the-caller-7");
}

#[sqlx::test]
async fn requests_are_counted_by_route_and_not_by_path(pool: PgPool) {
    let _turn = TURN.lock().await;
    metrics();
    let app = router(pool);
    let labels = [
        r#"method="GET""#,
        r#"route="/invoices/{id}""#,
        r#"status="404""#,
    ];
    let before = value("http_requests_total", &labels).unwrap_or(0.0);

    for n in 0..3 {
        let uri = format!("/invoices/00000000-0000-0000-0000-00000000000{n}");
        assert_eq!(send(&app, "GET", &uri, None).await.0, StatusCode::NOT_FOUND);
    }

    assert_eq!(value("http_requests_total", &labels).unwrap() - before, 3.0);
    assert!(!metrics().render().contains("00000000-0000"));
}

#[tokio::test]
async fn a_path_no_route_matches_is_one_series_called_unmatched() {
    let _turn = TURN.lock().await;
    metrics();
    let app = router(dead_pool());

    for n in 0..3 {
        let uri = format!("/no/such/place-{n}");
        assert_eq!(send(&app, "GET", &uri, None).await.0, StatusCode::NOT_FOUND);
    }

    let labels = [r#"route="unmatched""#, r#"status="404""#];
    assert!(value("http_requests_total", &labels).unwrap() >= 3.0);
    assert!(!metrics().render().contains("place-"));
}

#[tokio::test]
async fn an_unusual_method_is_filed_under_other() {
    let _turn = TURN.lock().await;
    metrics();
    let app = router(dead_pool());

    send(&app, "BREW", "/healthz", None).await;

    assert!(value("http_requests_total", &[r#"method="OTHER""#]).is_some());
    assert!(!metrics().render().contains("BREW"));
}

#[tokio::test]
async fn how_long_requests_take_is_kept_in_buckets() {
    let _turn = TURN.lock().await;
    metrics();
    let app = router(dead_pool());

    send(&app, "GET", "/healthz", None).await;

    let route = r#"route="/healthz""#;
    assert!(
        value(
            "http_request_duration_seconds_bucket",
            &[route, r#"le="5""#]
        )
        .unwrap()
            >= 1.0
    );
    assert!(value("http_request_duration_seconds_count", &[route]).unwrap() >= 1.0);
}

#[tokio::test]
async fn a_request_that_is_dropped_is_not_left_in_flight() {
    let _turn = TURN.lock().await;
    metrics();
    let slow = Router::new()
        .route(
            "/slow",
            get(|| async { tokio::time::sleep(Duration::from_secs(30)).await }),
        )
        .layer(middleware::from_fn(observe::track));
    let before = value("http_requests_in_flight", &[]).unwrap_or(0.0);

    let running = tokio::spawn({
        let slow = slow.clone();
        async move {
            let request = Request::builder().uri("/slow").body(Body::empty()).unwrap();
            slow.oneshot(request).await
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let during = value("http_requests_in_flight", &[]).unwrap();
    running.abort();
    let _ = running.await;

    assert_eq!(during - before, 1.0);
    assert_eq!(value("http_requests_in_flight", &[]).unwrap(), before);
}

#[tokio::test]
async fn the_metrics_page_is_prometheus_text() {
    let _turn = TURN.lock().await;
    let handle = metrics().clone();
    send(&router(dead_pool()), "GET", "/healthz", None).await;

    let request = Request::builder()
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let response = metrics_app(handle, dead_pool())
        .oneshot(request)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert!(
        text.contains("# TYPE http_requests_total counter"),
        "{text}"
    );
}
