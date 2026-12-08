use axum::{
    Json,
    extract::rejection::BytesRejection,
    http::{
        HeaderValue, StatusCode,
        header::{RETRY_AFTER, WWW_AUTHENTICATE},
    },
    response::{IntoResponse, Response},
};

use crate::{
    api::ListQueryError, auth::Denied, invoice::ValidationError, reconcile::TransactionError,
    store::StoreError,
};

pub enum ApiError {
    BadBody,
    Invalid(ValidationError),
    Internal,
    NotFound,
    LoadFailed,
    BadRequest(String),
    ListFailed,
    BadReconcileBody,
    InvoicesFailed,
    Unauthorized(&'static str),
    Forbidden,
    /// Too many requests: try again after this many seconds.
    TooManyRequests(u64),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let unauthorized = matches!(self, ApiError::Unauthorized(_));
        let retry_after = match self {
            ApiError::TooManyRequests(seconds) => Some(seconds),
            _ => None,
        };
        let (status, message) = match self {
            ApiError::BadBody => (
                StatusCode::BAD_REQUEST,
                String::from("request body must be a valid invoice in JSON"),
            ),
            ApiError::Invalid(error) => {
                (StatusCode::BAD_REQUEST, format!("invalid invoice: {error}"))
            }
            ApiError::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                String::from("could not save the invoice"),
            ),
            ApiError::NotFound => (StatusCode::NOT_FOUND, String::from("invoice not found")),
            ApiError::LoadFailed => (
                StatusCode::INTERNAL_SERVER_ERROR,
                String::from("could not load the invoice"),
            ),
            ApiError::BadRequest(message) => (StatusCode::BAD_REQUEST, message),
            ApiError::ListFailed => (
                StatusCode::INTERNAL_SERVER_ERROR,
                String::from("could not list invoices"),
            ),
            ApiError::BadReconcileBody => (
                StatusCode::BAD_REQUEST,
                String::from("request body must be JSON with a transactions list"),
            ),
            ApiError::InvoicesFailed => (
                StatusCode::INTERNAL_SERVER_ERROR,
                String::from("could not load invoices"),
            ),
            ApiError::Unauthorized(message) => (StatusCode::UNAUTHORIZED, String::from(message)),
            ApiError::Forbidden => (
                StatusCode::FORBIDDEN,
                String::from("your role may not use this route"),
            ),
            ApiError::TooManyRequests(_) => (
                StatusCode::TOO_MANY_REQUESTS,
                String::from("too many requests, slow down"),
            ),
        };
        let mut response = (status, Json(serde_json::json!({ "error": message}))).into_response();
        if unauthorized {
            response
                .headers_mut()
                .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if let Some(seconds) = retry_after {
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from(seconds));
        }
        response
    }
}

impl ApiError {
    pub fn from_load(error: StoreError) -> ApiError {
        match error {
            StoreError::NotFound => ApiError::NotFound,
            other => {
                tracing::error!(error = %other, "could not load an invoice");
                ApiError::LoadFailed
            }
        }
    }
}

impl ApiError {
    /// The error of a failed list: a cursor Postgres cannot read is the client's mistake (400),
    /// anything else is ours (500).
    pub fn from_list(error: StoreError) -> ApiError {
        match error {
            StoreError::BadCursor => ApiError::BadRequest(ListQueryError::BadCursor.to_string()),
            other => {
                // the real cause goes to the log, never to the client
                tracing::error!(error = %other, "could not list invoices");
                ApiError::ListFailed
            }
        }
    }
}

impl From<TransactionError> for ApiError {
    fn from(error: TransactionError) -> ApiError {
        // Go wraps every one of these errors in "invalid transactions"; the same words come first here.
        ApiError::BadRequest(format!("invalid transactions: {error}"))
    }
}

impl ApiError {
    /// The error of a failed read of the invoices for a reconcile: always ours (500).
    pub fn from_invoices(error: StoreError) -> ApiError {
        // the real cause goes to the log, never to the client
        tracing::error!(%error, "could not load the invoices for a reconcile");
        ApiError::InvoicesFailed
    }
}

impl From<Denied> for ApiError {
    fn from(denied: Denied) -> ApiError {
        match denied {
            Denied::Forbidden => ApiError::Forbidden,
            other => ApiError::Unauthorized(other.message()),
        }
    }
}

impl From<ListQueryError> for ApiError {
    fn from(error: ListQueryError) -> ApiError {
        ApiError::BadRequest(error.to_string())
    }
}

impl From<ValidationError> for ApiError {
    fn from(error: ValidationError) -> ApiError {
        ApiError::Invalid(error)
    }
}
impl From<BytesRejection> for ApiError {
    fn from(_: BytesRejection) -> ApiError {
        ApiError::BadBody
    }
}
impl From<serde_json::Error> for ApiError {
    fn from(_: serde_json::Error) -> ApiError {
        ApiError::BadBody
    }
}
impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> ApiError {
        // the real cause goes to the log, never to the client
        tracing::error!(%error, "could not save an invoice");
        ApiError::Internal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    async fn parts(error: ApiError) -> (StatusCode, serde_json::Value) {
        let response = error.into_response();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn a_bad_body_is_400() {
        let (status, body) = parts(ApiError::BadBody).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            serde_json::json!({ "error": "request body must be a valid invoice in JSON"})
        );
    }

    #[tokio::test]
    async fn a_validation_error() {
        let (status, body) = parts(ApiError::from(ValidationError::InvalidTaxRate)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            serde_json::json!({ "error": "invalid invoice: item tax_rate must be 8 or 10"})
        );
    }

    #[tokio::test]
    async fn a_store_error() {
        let (status, body) = parts(ApiError::from(StoreError::Database(
            sqlx::Error::PoolTimedOut,
        )))
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body,
            serde_json::json!({ "error": "could not save the invoice"})
        );
    }

    #[tokio::test]
    async fn a_missing_invoice_is_404() {
        let (status, body) = parts(ApiError::from_load(StoreError::NotFound)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, serde_json::json!({ "error": "invoice not found" }));
    }

    #[tokio::test]
    async fn a_load_failure_is_500() {
        let (status, body) = parts(ApiError::from_load(StoreError::Database(
            sqlx::Error::PoolTimedOut,
        )))
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body,
            serde_json::json!({ "error": "could not load the invoice"})
        );
    }

    #[tokio::test]
    async fn a_bad_list_query_is_400_with_its_own_message() {
        let (status, body) = parts(ApiError::from(ListQueryError::LimitNotANumber)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            serde_json::json!({ "error": "limit must be a whole number"})
        );
    }

    #[tokio::test]
    async fn a_cursor_postgres_cannot_read_is_400() {
        let (status, body) = parts(ApiError::from_list(StoreError::BadCursor)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            serde_json::json!({ "error": "invalid filter: bad cursor"})
        );
    }

    #[tokio::test]
    async fn a_list_failure_is_500() {
        let (status, body) = parts(ApiError::from_list(StoreError::Database(
            sqlx::Error::PoolTimedOut,
        )))
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body,
            serde_json::json!({ "error": "could not list invoices"})
        );
    }

    #[tokio::test]
    async fn a_bad_transaction_is_400_with_its_own_message() {
        let (status, body) = parts(ApiError::from(TransactionError::AmountNotPositive {
            index: 2,
        }))
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            serde_json::json!({"error": "invalid transactions: transaction 2: amount must be above 0"})
        );
    }

    #[tokio::test]
    async fn a_bad_reconcile_body_is_400() {
        let (status, body) = parts(ApiError::BadReconcileBody).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            serde_json::json!({ "error": "request body must be JSON with a transactions list"})
        );
    }

    #[tokio::test]
    async fn a_failed_read_of_the_invoices_is_500() {
        let (status, body) = parts(ApiError::from_invoices(StoreError::Database(
            sqlx::Error::PoolTimedOut,
        )))
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body,
            serde_json::json!({ "error": "could not load invoices"})
        );
    }

    #[tokio::test]
    async fn an_unauthorized_error_is_401_and_names_the_scheme() {
        let response = ApiError::Unauthorized("token expired").into_response();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()["www-authenticate"], "Bearer");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body, serde_json::json!({ "error": "token expired"}));
    }

    #[tokio::test]
    async fn a_forbidden_error_is_403_without_the_scheme() {
        let response = ApiError::Forbidden.into_response();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(response.headers().get("www-authenticate").is_none());
    }

    #[tokio::test]
    async fn too_many_requests_is_429_and_says_when_to_come_back() {
        let response = ApiError::TooManyRequests(17).into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()["retry-after"], "17");
        assert!(response.headers().get("www-authenticate").is_none());
    }
}
