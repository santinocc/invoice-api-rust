use std::sync::{Arc, Once};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use invoice_api_rust::cache::Cache;
use invoice_api_rust::grpc::InvoiceGrpc;
use invoice_api_rust::grpc::proto::GetInvoiceRequest;
use invoice_api_rust::grpc::proto::invoice_service_server::InvoiceService;
use invoice_api_rust::http::{AppState, app};
use invoice_api_rust::limiter::RateLimiter;
use invoice_api_rust::telemetry::sampler;
use invoice_api_rust::worker::{self, Events, Stats};
use opentelemetry::trace::{SpanId, TracerProvider as _};
use opentelemetry::{KeyValue, Value};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::layer::SubscriberExt;

const NOBODY: &str = "00000000-0000-0000-0000-000000000000";

fn redis_url() -> String {
    std::env::var("REDIS_URL").unwrap_or_else(|_| String::from("redis://127.0.0.1:6380"))
}

/// Sends the traces of this test, and only this test, into memory. The guard must stay alive.
fn recording(ratio: f64) -> (InMemorySpanExporter, SdkTracerProvider, DefaultGuard) {
    // Every log call remembers whether anyone was listening the first time it ran.
    // A global subscriber keeps them all switched on while the tests take their own.
    static GLOBAL: Once = Once::new();
    GLOBAL.call_once(|| {
        let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry());
    });
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .with_sampler(sampler(ratio))
        .build();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
    (
        exporter,
        provider,
        tracing::subscriber::set_default(subscriber),
    )
}

fn named<'a>(spans: &'a [SpanData], name: &str) -> &'a SpanData {
    spans
        .iter()
        .find(|span| span.name == name)
        .unwrap_or_else(|| {
            let names: Vec<_> = spans.iter().map(|span| span.name.to_string()).collect();
            panic!("no span called {name}, only {names:?}")
        })
}

fn attribute<'a>(span: &'a SpanData, key: &str) -> Option<&'a Value> {
    span.attributes
        .iter()
        .find(|pair: &&KeyValue| pair.key.as_str() == key)
        .map(|pair| &pair.value)
}

fn router(pool: PgPool, cache: Option<Cache>, limiter: Option<RateLimiter>) -> Router {
    let stats = Arc::new(Stats::default());
    let (events, _receiver) = Events::channel(stats.clone(), 8);
    app(AppState {
        pool,
        events,
        stats,
        tokens: None,
        cache,
        limiter,
    })
}

async fn get(app: Router, uri: &str) -> StatusCode {
    let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
    app.oneshot(request).await.unwrap().status()
}

#[sqlx::test]
async fn a_request_is_a_trace_with_the_database_call_inside_it(pool: PgPool) {
    let (exporter, provider, _guard) = recording(1.0);

    let status = get(router(pool, None, None), &format!("/invoices/{NOBODY}")).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    provider.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    let request = named(&spans, "request");
    let store = named(&spans, "store.get_invoice");
    assert_eq!(
        request.parent_span_id,
        SpanId::INVALID,
        "the request is the root"
    );
    assert_eq!(store.parent_span_id, request.span_context.span_id());
    assert_eq!(
        store.span_context.trace_id(),
        request.span_context.trace_id()
    );
    assert_eq!(
        attribute(request, "route"),
        Some(&Value::from("/invoices/{id}"))
    );
    assert_eq!(attribute(request, "status"), Some(&Value::from("404")));
    assert_eq!(attribute(request, "method"), Some(&Value::from("GET")));
}

#[sqlx::test]
async fn the_cache_and_the_limiter_are_steps_of_the_request(pool: PgPool) {
    let (exporter, provider, _guard) = recording(1.0);
    let cache = Cache::new(
        &redis_url(),
        Duration::from_secs(60),
        Duration::from_millis(500),
    )
    .unwrap();
    let limiter = RateLimiter::new(
        &redis_url(),
        100,
        Duration::from_secs(60),
        Duration::from_millis(500),
    )
    .unwrap();

    get(
        router(pool, Some(cache), Some(limiter)),
        &format!("/invoices/{NOBODY}"),
    )
    .await;

    provider.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    let request = named(&spans, "request").span_context.span_id();
    assert_eq!(named(&spans, "rate_limit.check").parent_span_id, request);
    assert_eq!(named(&spans, "cache.get").parent_span_id, request);
    assert_eq!(named(&spans, "store.get_invoice").parent_span_id, request);
}

#[sqlx::test]
async fn a_grpc_call_is_a_trace_with_the_database_call_inside_it(pool: PgPool) {
    let (exporter, provider, _guard) = recording(1.0);

    InvoiceGrpc::new(pool)
        .get_invoice(tonic::Request::new(GetInvoiceRequest {
            id: String::from(NOBODY),
        }))
        .await
        .unwrap_err();

    provider.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    let call = named(&spans, "grpc.get_invoice");
    assert_eq!(call.parent_span_id, SpanId::INVALID);
    assert_eq!(
        named(&spans, "store.get_invoice").parent_span_id,
        call.span_context.span_id()
    );
}

#[sqlx::test]
async fn each_refresh_of_the_worker_is_a_trace_of_its_own(pool: PgPool) {
    let (exporter, provider, _guard) = recording(1.0);
    let stats = Arc::new(Stats::default());
    let (_events, receiver) = Events::channel(stats.clone(), 8);
    let stop = CancellationToken::new();
    let worker = tokio::spawn(worker::run(
        pool,
        stats,
        receiver,
        Duration::from_millis(20),
        stop.clone(),
    ));

    tokio::time::sleep(Duration::from_millis(200)).await;
    stop.cancel();
    worker.await.unwrap();

    provider.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    let refreshes = spans
        .iter()
        .filter(|span| span.name == "worker.refresh")
        .count();
    assert!(refreshes >= 2, "only {refreshes} refreshes were traced");
    assert!(
        spans
            .iter()
            .filter(|span| span.name == "worker.refresh")
            .all(|span| span.parent_span_id == SpanId::INVALID)
    );
    assert!(spans.iter().any(|span| span.name == "store.overdue_totals"));
}

#[tokio::test]
async fn a_ratio_of_zero_keeps_no_trace_and_a_ratio_of_one_keeps_all() {
    for (ratio, expected) in [(0.0, 0), (1.0, 10)] {
        let (exporter, provider, _guard) = recording(ratio);

        for _ in 0..10 {
            tracing::info_span!("work").in_scope(|| {});
        }

        provider.force_flush().unwrap();
        let kept = exporter.get_finished_spans().unwrap().len();
        assert_eq!(kept, expected, "ratio {ratio}");
    }
}
