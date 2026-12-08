//! Error type shared by the service layer, REST API and MCP server.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

/// Result alias used across MyNutritionPal.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors surfaced to API and MCP clients.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The submitted data failed validation.
    #[error("{0}")]
    Validation(String),
    /// The requested record does not exist.
    #[error("{0} not found")]
    NotFound(String),
    /// The request conflicts with existing state.
    #[error("{0}")]
    Conflict(String),
    /// No valid credentials were supplied.
    #[error("authentication required")]
    Unauthorized,
    /// The credentials lack a required scope.
    #[error("missing required scope `{0}`")]
    Forbidden(String),
    /// A destructive operation needs an explicit confirmation step.
    #[error("confirmation required")]
    ConfirmationRequired {
        /// What will happen if the operation is confirmed.
        preview: serde_json::Value,
        /// Token to pass back to confirm the operation.
        confirmation_token: String,
    },
    /// An external food provider failed.
    #[error("food provider `{provider}` failed: {message}")]
    Upstream {
        /// Provider id.
        provider: String,
        /// Human-readable failure.
        message: String,
    },
    /// Database failure.
    #[error("database error")]
    Database(#[from] sqlx::Error),
    /// Any other internal failure.
    #[error("internal error: {0}")]
    Internal(String),
}

impl Error {
    pub(crate) fn validation(msg: impl Into<String>) -> Self {
        Self::Validation(msg.into())
    }

    pub(crate) fn not_found(what: impl Into<String>) -> Self {
        Self::NotFound(what.into())
    }

    /// Stable machine-readable code for the error.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Validation(_) => "validation_error",
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "conflict",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden(_) => "insufficient_scope",
            Self::ConfirmationRequired { .. } => "confirmation_required",
            Self::Upstream { .. } => "upstream_error",
            Self::Database(_) | Self::Internal(_) => "internal_error",
        }
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::Validation(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Conflict(_) | Self::ConfirmationRequired { .. } => StatusCode::CONFLICT,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::Upstream { .. } => StatusCode::BAD_GATEWAY,
            Self::Database(_) | Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// JSON body describing the error, without leaking internal details.
    pub fn to_json(&self) -> serde_json::Value {
        let mut body = json!({ "error": self.code(), "message": self.to_string() });
        if let Self::ConfirmationRequired {
            preview,
            confirmation_token,
        } = self
        {
            body["preview"] = preview.clone();
            body["confirmation_token"] = json!(confirmation_token);
            body["message"] = json!(
                "This operation is destructive. Show the preview to the user and repeat the call with confirmation_token only after they agree."
            );
        }
        body
    }
}

impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Self::Internal(format!("serialization: {err}"))
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        if let Self::Database(err) = &self {
            tracing::error!(error = %err, "database error");
        }
        if let Self::Internal(err) = &self {
            tracing::error!(error = %err, "internal error");
        }
        (self.status(), Json(self.to_json())).into_response()
    }
}
