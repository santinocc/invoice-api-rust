use axum::{
    Json,
    extract::rejection::BytesRejection,
    http::StatusCode,
    response::{IntoResponse, Response},
};

use crate::{invoice::ValidationError, store::StoreError};

pub enum ApiError {
    BadBody,
    Invalid(ValidationError),
    Internal,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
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
        };
        (status, Json(serde_json::json!({ "error": message}))).into_response()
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
        eprintln!("{error}"); // the real cause goes to the log, never to the client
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
}
