use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use moolah_api::{ApiError, ErrorCode};

/// Every handler error becomes a JSON `ApiError` with a matching status code.
pub struct HttpError(pub ApiError);

impl HttpError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self(ApiError {
            code,
            message: message.into(),
        })
    }

    pub fn unauthorized() -> Self {
        Self::new(ErrorCode::Unauthorized, "missing or invalid bearer token")
    }

    pub fn internal(e: impl std::fmt::Display) -> Self {
        tracing::error!(error = %e, "internal error");
        Self::new(ErrorCode::Internal, "internal error")
    }
}

impl From<moolah_core::CoreError> for HttpError {
    fn from(e: moolah_core::CoreError) -> Self {
        let api = ApiError::from(&e);
        if api.code == ErrorCode::Internal {
            return Self::internal(e);
        }
        Self(api)
    }
}

impl From<moolah_control::ControlError> for HttpError {
    fn from(e: moolah_control::ControlError) -> Self {
        Self::internal(e)
    }
}

impl From<tokio::task::JoinError> for HttpError {
    fn from(e: tokio::task::JoinError) -> Self {
        Self::internal(e)
    }
}

impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        let status = match self.0.code {
            ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
            ErrorCode::NotFound => StatusCode::NOT_FOUND,
            ErrorCode::Invalid => StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(self.0)).into_response()
    }
}
