use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use sqlx::PgPool;
use tokio::net::TcpListener;

use crate::api::{
    InvoiceRequest, InvoiceResponse, ListQuery, ListResponse, ReconcileRequest, ReconcileResponse,
};
use crate::error::ApiError;
use crate::invoice::{Invoice, calculate_totals};
use crate::reconcile::{Transaction, distinct_amounts, suggest, validate_transactions};
use crate::store::{self, ListFilter};
use crate::worker::Events;

/// What every handler can reach: the database pool and the way to tell the worker.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub events: Events,
}

async fn healthz() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn post_invoice(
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

async fn get_invoice(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<InvoiceResponse>, ApiError> {
    let stored = store::get_invoice(&state.pool, &id)
        .await
        .map_err(ApiError::from_load)?;
    Ok(Json(InvoiceResponse::new(
        stored.id,
        &stored.invoice,
        &stored.totals,
    )))
}

async fn list_invoices(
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
        .route("/invoices", post(post_invoice).get(list_invoices))
        .route("/invoices/{id}", get(get_invoice))
        .route("/reconcile", post(post_reconcile))
        .layer(DefaultBodyLimit::max(1 << 20))
        .with_state(state)
}

/// Serves `app` until `shutdown` completes. Then it stops taking new connections
/// and waits for the requests already running to finish before it returns.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::Stats;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    /// An app whose pool never connects until a query runs, so these tests need no database.
    fn test_app() -> Router {
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
        let (events, _receiver) = Events::channel(Arc::new(Stats::default()), 8);
        app(AppState { pool, events })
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
}
