//! Watching the service from outside: an id and a log span for every request,
//! the numbers behind `/metrics`, and the small server that shows them.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::{MatchedPath, Request};
use axum::http::{HeaderValue, header};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::get;
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};
use sqlx::PgPool;
use tower_http::request_id::{MakeRequestId, RequestId};
use tracing::Span;

/// The sizes of the buckets of the latency histogram, in seconds: 1 ms up to 5 s.
const LATENCY_BUCKETS: [f64; 11] = [
    0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 5.0,
];

/// Starts collecting metrics for the whole program. Can be done once per process.
pub fn install_metrics() -> Result<PrometheusHandle, String> {
    PrometheusBuilder::new()
        .set_buckets_for_metric(
            Matcher::Full(String::from("http_request_duration_seconds")),
            &LATENCY_BUCKETS,
        )
        .map_err(|error| error.to_string())?
        .install_recorder()
        .map_err(|error| error.to_string())
}

/// Lets the exporter tidy its memory now and then. Runs until the program ends.
pub async fn upkeep(handle: PrometheusHandle) {
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        handle.run_upkeep();
    }
}

/// How many database connections are in use and how many are waiting for work.
/// Read when the page is asked for, so the numbers are never older than the scrape.
fn pool_gauges(pool: &PgPool) {
    let idle = pool.num_idle();
    let used = (pool.size() as usize).saturating_sub(idle);
    metrics::gauge!("db_pool_connections", "state" => "idle").set(idle as f64);
    metrics::gauge!("db_pool_connections", "state" => "used").set(used as f64);
}

/// The page Prometheus reads: `GET /metrics`, in the Prometheus text format.
pub fn metrics_app(handle: PrometheusHandle, pool: PgPool) -> Router {
    Router::new().route(
        "/metrics",
        get(move || {
            let handle = handle.clone();
            let pool = pool.clone();
            async move {
                pool_gauges(&pool);
                (
                    [(
                        header::CONTENT_TYPE,
                        "text/plain; version=0.0.4; charset=utf-8",
                    )],
                    handle.render(),
                )
            }
        }),
    )
}

/// Makes the ids that name a request in the logs and in the `x-request-id` header.
/// An id is the start time of the process and a counter, so two requests never share one.
#[derive(Clone)]
pub struct RequestIds {
    started: u64,
    next: Arc<AtomicU64>,
}

impl RequestIds {
    pub fn new() -> RequestIds {
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|since| since.as_millis() as u64)
            .unwrap_or(0);
        RequestIds {
            started,
            next: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl Default for RequestIds {
    fn default() -> RequestIds {
        RequestIds::new()
    }
}

impl MakeRequestId for RequestIds {
    fn make_request_id<B>(&mut self, _request: &axum::http::Request<B>) -> Option<RequestId> {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let id = format!("{:x}-{number:06x}", self.started);
        HeaderValue::from_str(&id).ok().map(RequestId::new)
    }
}

/// The route as written in the code (`/invoices/{id}`), never the real path: a label
/// with one value per invoice id would grow without end. A path no route matched is `unmatched`.
fn route_of(request: &Request) -> String {
    request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| matched.as_str().to_owned())
        .unwrap_or_else(|| String::from("unmatched"))
}

/// The label for a method. A client may send any word as a method, so only the
/// usual ones keep their name.
fn method_label(request: &Request) -> &'static str {
    match request.method().as_str() {
        "GET" => "GET",
        "POST" => "POST",
        "PUT" => "PUT",
        "PATCH" => "PATCH",
        "DELETE" => "DELETE",
        "HEAD" => "HEAD",
        "OPTIONS" => "OPTIONS",
        _ => "OTHER",
    }
}

/// The span that every log line of a request is written inside.
pub fn request_span(request: &axum::http::Request<Body>) -> Span {
    let id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("-");
    tracing::info_span!(
        "request",
        method = %request.method(),
        route = %route_of(request),
        request_id = %id,
        status = tracing::field::Empty,
    )
}

/// One line when a request is done. It is `debug`, so a busy service does not log
/// every request by default: the metrics count them instead.
pub fn request_done(response: &Response, latency: Duration, span: &Span) {
    span.record("status", response.status().as_u16());
    tracing::debug!(
        status = response.status().as_u16(),
        latency_ms = latency.as_millis() as u64,
        "request finished"
    );
}

/// Counts the requests in flight. A request that is dropped half way (the caller hung up)
/// still counts down, because `Drop` runs when the future is thrown away.
struct InFlight;

impl InFlight {
    fn start() -> InFlight {
        metrics::gauge!("http_requests_in_flight").increment(1.0);
        InFlight
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        metrics::gauge!("http_requests_in_flight").decrement(1.0);
    }
}

/// The layer that measures every request: how many, how long, how many at once.
pub async fn track(request: Request, next: Next) -> Response {
    let method = method_label(&request);
    let route = route_of(&request);
    let _in_flight = InFlight::start();
    let started = Instant::now();

    let response = next.run(request).await;

    let status = response.status().as_u16().to_string();
    metrics::counter!(
        "http_requests_total",
        "method" => method,
        "route" => route.clone(),
        "status" => status,
    )
    .increment(1);
    metrics::histogram!(
        "http_request_duration_seconds",
        "method" => method,
        "route" => route,
    )
    .record(started.elapsed().as_secs_f64());
    response
}
