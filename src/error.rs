//! The JSON error body of every failed API request: `{"code": "...", "detail": "...", "fields": {...}, "request_id": "..."}`.

use std::collections::BTreeMap;

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

/// The text a 500 answers with; the cause goes to the log only.
pub const INTERNAL_DETAIL: &str = "internal error";

/// The body of an error response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// A stable machine-readable code (`not_found`, `validation_failed`, ...); clients branch on it.
    pub code: String,
    /// A short human-readable sentence, safe to show.
    pub detail: String,
    /// Field name to message, for validation errors.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    /// The request id for correlating this error with server logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// A failed request: a status, a body and an optional `Retry-After`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    status: StatusCode,
    body: ErrorBody,
    retry_after_secs: Option<u64>,
}

impl ApiError {
    /// An error with `status`, `code` and a message that is safe to show.
    #[must_use]
    pub fn new(status: StatusCode, code: &str, detail: &str) -> Self {
        Self {
            status,
            body: ErrorBody {
                code: code.to_owned(),
                detail: detail.to_owned(),
                fields: BTreeMap::new(),
                request_id: None,
            },
            retry_after_secs: None,
        }
    }

    /// 422 `validation_failed` with one message per field.
    #[must_use]
    pub fn validation<I, K, V>(fields: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        let mut err = Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
            "validation failed",
        );
        err.body.fields = fields
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
        err
    }

    /// 429 `too_many_requests` with a `Retry-After` of `secs`.
    #[must_use]
    pub fn too_many_requests(secs: u64) -> Self {
        let mut err = Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_requests",
            "too many requests",
        );
        err.retry_after_secs = Some(secs);
        err
    }

    /// 500 `internal`: logs `cause` and answers with a fixed text, so no detail reaches the client.
    #[must_use]
    pub fn internal(cause: &dyn std::fmt::Display) -> Self {
        tracing::error!(%cause, "request failed");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            INTERNAL_DETAIL,
        )
    }

    /// Set the `Retry-After` header (seconds).
    #[must_use]
    pub fn with_retry_after(mut self, secs: u64) -> Self {
        self.retry_after_secs = Some(secs);
        self
    }

    /// Attach a request id to the error body (an empty id is ignored).
    #[must_use]
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        let id = request_id.into();
        if !id.is_empty() {
            self.body.request_id = Some(id);
        }
        self
    }

    /// The status the response will carry.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The body the response will carry.
    #[must_use]
    pub fn body(&self) -> &ErrorBody {
        &self.body
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (self.status, Json(self.body)).into_response();
        if let Some(secs) = self.retry_after_secs
            && let Ok(value) = HeaderValue::from_str(&secs.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        response
    }
}
