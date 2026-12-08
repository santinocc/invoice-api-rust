use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use sqlx::PgPool;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower_http::request_id::{PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::trace::TraceLayer;

use crate::api::{
    InvoiceRequest, InvoiceResponse, ListQuery, ListResponse, ReconcileRequest, ReconcileResponse,
    StatsResponse,
};
use crate::auth::Tokens;
use crate::cache::Cache;
use crate::error::ApiError;
use crate::guard::{Admin, Auth, Reader, Writer};
use crate::invoice::{Invoice, calculate_totals};
use crate::limiter::{self, RateLimiter};
use crate::observe::{self, RequestIds};
use crate::reconcile::{Transaction, distinct_amounts, suggest, validate_transactions};
use crate::store::{self, ListFilter};
use crate::worker::{Events, Stats};

/// What every handler can reach: the database pool, the way to tell the worker,
/// and what the worker knows.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub events: Events,
    pub stats: Arc<Stats>,
    pub tokens: Option<Tokens>,
    /// `None` means no cache: every read goes to the database.
    pub cache: Option<Cache>,
    /// `None` means no limit on how many requests a caller may make.
    pub limiter: Option<RateLimiter>,
}

async fn healthz() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn get_stats(_auth: Auth<Admin>, State(state): State<AppState>) -> Json<StatsResponse> {
    Json(StatsResponse::from(&*state.stats))
}

async fn post_invoice(
    _auth: Auth<Writer>,
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<InvoiceResponse>), ApiError> {
    let request: InvoiceRequest = serde_json::from_slice(&body?)?;
    let invoice = Invoice::try_from(request)?;
    invoice.validate()?;
    let totals = calculate_totals(&invoice.items);
    let id = store::create_invoice(&state.pool, &invoice, &totals).await?;
    state.events.invoice_created();
    Ok((
        StatusCode::CREATED,
        Json(InvoiceResponse::new(id, &invoice, &totals)),
    ))
}

/// A body that is already JSON text, sent as it is.
fn json_text(body: String) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], body).into_response()
}

async fn get_invoice(
    _auth: Auth<Reader>,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    if let Some(cache) = &state.cache
        && let Some(json) = cache.get(&id).await
    {
        return Ok(json_text(json));
    }
    let stored = store::get_invoice(&state.pool, &id)
        .await
        .map_err(ApiError::from_load)?;
    let canonical_id = stored.id.clone();
    let response = InvoiceResponse::new(stored.id, &stored.invoice, &stored.totals);
    let Some(cache) = &state.cache else {
        return Ok(Json(response).into_response());
    };
    let json = serde_json::to_string(&response).map_err(|_| ApiError::LoadFailed)?;
    cache.put(&canonical_id, &json).await;
    Ok(json_text(json))
}

async fn list_invoices(
    _auth: Auth<Reader>,
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Json<ListResponse>, ApiError> {
    let mut filter = ListFilter::try_from(query)?;
    let page_size = filter.limit;
    filter.limit += 1; // one extra row tells us whether there is a next page
    let rows = store::list_invoices(&state.pool, &filter)
        .await
        .map_err(ApiError::from_list)?;
    Ok(Json(ListResponse::new(rows, page_size)))
}

async fn post_reconcile(
    _auth: Auth<Writer>,
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<ReconcileResponse>, ApiError> {
    let bytes = body.map_err(|_| ApiError::BadReconcileBody)?;
    let request: ReconcileRequest =
        serde_json::from_slice(&bytes).map_err(|_| ApiError::BadReconcileBody)?;
    let transactions: Vec<Transaction> = request
        .transactions
        .into_iter()
        .map(Transaction::from)
        .collect();
    validate_transactions(&transactions)?;

    let invoices = store::find_by_totals(&state.pool, &distinct_amounts(&transactions))
        .await
        .map_err(ApiError::from_invoices)?;
    Ok(Json(ReconcileResponse::from(suggest(
        &transactions,
        &invoices,
    ))))
}

pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/stats", get(get_stats))
        .route("/invoices", post(post_invoice).get(list_invoices))
        .route("/invoices/{id}", get(get_invoice))
        .route("/reconcile", post(post_reconcile))
        .layer(DefaultBodyLimit::max(1 << 20))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            limiter::limit,
        ))
        // From the inside out: count the request, copy its id to the answer, log it, give it an id.
        .layer(middleware::from_fn(observe::track))
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(observe::request_span)
                .on_request(())
                .on_response(observe::request_done),
        )
        .layer(SetRequestIdLayer::x_request_id(RequestIds::new()))
        .with_state(state)
}

/// Serves `app` until `shutdown` completes. Then it stops taking new connections
/// and waits for the requests already running to finish before it returns.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    // With the address of each connection, so the rate limiter can tell callers apart.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    /// An app whose pool never connects until a query runs, so these tests need no database.
    fn test_app() -> Router {
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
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

    #[tokio::test]
    async fn healthz_returns_ok_json() {
        let app = test_app();
        let request = Request::builder()
            .uri("/healthz")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/json");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value, serde_json::json!({ "status": "ok"}));
    }

    #[tokio::test]
    async fn unknown_path_is_404() {
        let app = test_app();
        let request = Request::builder().uri("/na").body(Body::empty()).unwrap();

        let response = app.oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_log_lines_of_a_request_name_the_request() {
        let app = test_app();
        let request = Request::builder()
            .uri("/healthz")
            .header("x-request-id", "trace-me-42")
            .body(Body::empty())
            .unwrap();

        let logged = crate::telemetry::capture_async(async {
            app.oneshot(request).await.unwrap();
        })
        .await;

        assert!(logged.contains("request_id=trace-me-42"), "{logged}");
        assert!(logged.contains("route=/healthz"), "{logged}");
        assert!(logged.contains("status=200"), "{logged}");
    }
}
