use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use invoice_api_rust::auth::Tokens;
use invoice_api_rust::cache::Cache;
use invoice_api_rust::grpc::proto::GetInvoiceRequest;
use invoice_api_rust::grpc::proto::invoice_service_client::InvoiceServiceClient;
use invoice_api_rust::grpc::proto::invoice_service_server::InvoiceService;
use invoice_api_rust::grpc::{InvoiceGrpc, serve};
use invoice_api_rust::invoice::{Invoice, LineItem, TaxRate, calculate_totals};
use invoice_api_rust::limiter::RateLimiter;
use invoice_api_rust::observe::{self, metrics_app};
use invoice_api_rust::store::create_invoice;
use invoice_api_rust::worker::{self, Events, Stats};
use metrics_exporter_prometheus::PrometheusHandle;
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tonic::{Code, Request as GrpcRequest};
use tower::ServiceExt;

/// The metrics recorder belongs to the whole process and can be installed once,
/// so every test here shares it, and the tests take turns.
fn metrics() -> &'static PrometheusHandle {
    static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();
    HANDLE.get_or_init(|| observe::install_metrics().unwrap())
}

static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn redis_url() -> String {
    std::env::var("REDIS_URL").unwrap_or_else(|_| String::from("redis://127.0.0.1:6380"))
}

/// The value of the first line of the metrics text that starts with `name`
/// and contains every one of `labels`. A series that was never touched is 0.
fn value(name: &str, labels: &[&str]) -> f64 {
    metrics()
        .render()
        .lines()
        .find(|line| is_series(line, name) && labels.iter().all(|label| line.contains(label)))
        .and_then(|line| line.rsplit(' ').next())
        .and_then(|number| number.parse().ok())
        .unwrap_or(0.0)
}

/// Whether `line` is a value of the metric called exactly `name`: after the name comes
/// the labels or the value, so `invoices_overdue` is not `invoices_overdue_amount`.
fn is_series(line: &str, name: &str) -> bool {
    line.strip_prefix(name)
        .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with('{'))
}

fn unique() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

#[tokio::test]
async fn the_cache_counts_misses_hits_and_errors() {
    let _turn = TURN.lock().await;
    metrics();
    let (hit, miss, error) = (
        [r#"result="hit""#],
        [r#"result="miss""#],
        [r#"result="error""#],
    );
    let before = (
        value("cache_requests_total", &hit),
        value("cache_requests_total", &miss),
        value("cache_requests_total", &error),
    );
    let cache = Cache::new(
        &redis_url(),
        Duration::from_secs(60),
        Duration::from_millis(500),
    )
    .unwrap();
    let id = format!("metrics-{}", unique());

    assert_eq!(cache.get(&id).await, None);
    cache.put(&id, "{}").await;
    assert_eq!(cache.get(&id).await, Some(String::from("{}")));
    let down = Cache::new(
        "redis://127.0.0.1:1",
        Duration::from_secs(60),
        Duration::from_millis(50),
    )
    .unwrap();
    assert_eq!(down.get(&id).await, None);

    assert_eq!(value("cache_requests_total", &hit) - before.0, 1.0);
    assert_eq!(value("cache_requests_total", &miss) - before.1, 1.0);
    assert_eq!(value("cache_requests_total", &error) - before.2, 1.0);
}

#[tokio::test]
async fn the_rate_limiter_counts_allowed_limited_and_errors() {
    let _turn = TURN.lock().await;
    metrics();
    let (allowed, limited, error) = (
        [r#"result="allowed""#],
        [r#"result="limited""#],
        [r#"result="error""#],
    );
    let before = (
        value("rate_limit_requests_total", &allowed),
        value("rate_limit_requests_total", &limited),
        value("rate_limit_requests_total", &error),
    );
    let limiter = RateLimiter::new(
        &redis_url(),
        2,
        Duration::from_secs(60),
        Duration::from_millis(500),
    )
    .unwrap();
    let who = format!("metrics-{}", unique());

    for _ in 0..3 {
        limiter.check(&who).await;
    }
    let down = RateLimiter::new(
        "redis://127.0.0.1:1",
        2,
        Duration::from_secs(60),
        Duration::from_millis(50),
    )
    .unwrap();
    down.check(&who).await;

    assert_eq!(value("rate_limit_requests_total", &allowed) - before.0, 2.0);
    assert_eq!(value("rate_limit_requests_total", &limited) - before.1, 1.0);
    assert_eq!(value("rate_limit_requests_total", &error) - before.2, 1.0);
}

fn ask(id: &str) -> GrpcRequest<GetInvoiceRequest> {
    GrpcRequest::new(GetInvoiceRequest {
        id: String::from(id),
    })
}

const NOBODY: &str = "00000000-0000-0000-0000-000000000000";

#[sqlx::test]
async fn grpc_calls_are_counted_by_the_code_they_answer_with(pool: PgPool) {
    let _turn = TURN.lock().await;
    metrics();
    let code = |label: &str| value("grpc_requests_total", &[&format!(r#"code="{label}""#)]);
    let before = (
        code("OK"),
        code("NOT_FOUND"),
        code("INTERNAL"),
        code("UNAUTHENTICATED"),
    );
    let invoice = Invoice {
        vendor: String::from("Acme"),
        issue_date: String::from("2026-11-01"),
        due_date: String::from("2026-11-30"),
        items: vec![LineItem {
            tax_rate: TaxRate::Standard,
            description: String::from("paper"),
            quantity: 1,
            unit_price: 1000,
        }],
    };
    let totals = calculate_totals(&invoice.items);
    let id = create_invoice(&pool, &invoice, &totals).await.unwrap();
    let service = InvoiceGrpc::new(pool.clone());

    service.get_invoice(ask(&id)).await.unwrap();
    service.get_invoice(ask(NOBODY)).await.unwrap_err();
    service.get_invoice(ask(NOBODY)).await.unwrap_err();
    pool.close().await;
    service.get_invoice(ask(NOBODY)).await.unwrap_err();

    assert_eq!(code("OK") - before.0, 1.0);
    assert_eq!(code("NOT_FOUND") - before.1, 2.0);
    assert_eq!(code("INTERNAL") - before.2, 1.0);
    assert_eq!(code("UNAUTHENTICATED") - before.3, 0.0);
}

#[sqlx::test]
async fn a_call_turned_away_by_the_token_check_is_counted_too(pool: PgPool) {
    let _turn = TURN.lock().await;
    metrics();
    let label = [r#"code="UNAUTHENTICATED""#];
    let before = value("grpc_requests_total", &label);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let tokens = Tokens::new("0123456789abcdef0123456789abcdef").unwrap();
    let server = tokio::spawn(serve(
        listener,
        InvoiceGrpc::new(pool),
        Some(tokens),
        async move {
            stopped.await.ok();
        },
    ));

    let mut client = InvoiceServiceClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let status = client.get_invoice(ask(NOBODY)).await.unwrap_err();
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();

    assert_eq!(status.code(), Code::Unauthenticated);
    assert_eq!(value("grpc_requests_total", &label) - before, 1.0);
}

#[tokio::test]
async fn events_that_do_not_fit_in_the_channel_are_counted() {
    let _turn = TURN.lock().await;
    metrics();
    let before = value("events_dropped_total", &[]);
    let stats = Arc::new(Stats::default());
    // Room for one event and nobody reading: the other two are dropped.
    let (events, _receiver) = Events::channel(stats.clone(), 1);

    for _ in 0..3 {
        events.invoice_created();
    }

    assert_eq!(stats.events_dropped(), 2);
    assert_eq!(value("events_dropped_total", &[]) - before, 2.0);
}

#[sqlx::test]
async fn the_worker_publishes_the_overdue_figures(pool: PgPool) {
    let _turn = TURN.lock().await;
    metrics();
    for _ in 0..2 {
        let invoice = Invoice {
            vendor: String::from("Acme"),
            issue_date: String::from("2019-12-01"),
            due_date: String::from("2020-01-10"),
            items: vec![LineItem {
                tax_rate: TaxRate::Standard,
                description: String::from("pens"),
                quantity: 1,
                unit_price: 150,
            }],
        };
        let totals = calculate_totals(&invoice.items);
        create_invoice(&pool, &invoice, &totals).await.unwrap();
    }
    let stats = Arc::new(Stats::default());
    let (_events, receiver) = Events::channel(stats.clone(), 16);
    let stop = CancellationToken::new();
    let worker = tokio::spawn(worker::run(
        pool.clone(),
        stats.clone(),
        receiver,
        Duration::from_millis(20),
        stop.clone(),
    ));

    tokio::time::timeout(Duration::from_secs(5), async {
        while stats.get().overdue_count != 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the worker never saw the two invoices");
    stop.cancel();
    worker.await.unwrap();

    assert_eq!(value("invoices_overdue", &[]), 2.0);
    // 150 plus 10% tax is 165 for each invoice.
    assert_eq!(value("invoices_overdue_amount", &[]), 330.0);
}

#[sqlx::test]
async fn the_metrics_page_tells_how_many_connections_are_in_use(pool: PgPool) {
    let _turn = TURN.lock().await;
    let handle = metrics().clone();
    let held = pool.acquire().await.unwrap();

    let request = Request::builder()
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let response = metrics_app(handle, pool.clone())
        .oneshot(request)
        .await
        .unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(body.to_vec()).unwrap();
    drop(held);

    assert!(
        text.contains(r#"db_pool_connections{state="used"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(r#"db_pool_connections{state="idle"}"#),
        "{text}"
    );
}
