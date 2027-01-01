//! Health responses: liveness says the process answers; readiness says its dependencies work.
//!
//! Liveness never touches a dependency (a restart cannot fix a down database). Readiness reports each check by
//! name and result only, never the failure text.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

/// The outcome of one readiness check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// What was checked (`database`, `queue`).
    pub name: String,
    /// Whether it worked.
    pub ok: bool,
}

impl Check {
    /// A check result.
    #[must_use]
    pub fn new(name: &str, ok: bool) -> Self {
        Self {
            name: name.to_owned(),
            ok,
        }
    }
}

#[derive(Serialize)]
struct Body<'a> {
    status: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    checks: Option<&'a [Check]>,
}

fn respond(status: StatusCode, body: &Body<'_>) -> Response {
    let mut response = (status, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// 200 `{"status":"ok"}`, uncached.
#[must_use]
pub fn liveness() -> Response {
    respond(
        StatusCode::OK,
        &Body {
            status: "ok",
            checks: None,
        },
    )
}

/// 200 `{"status":"ok","checks":[...]}` when every check passed, else 503 `{"status":"unavailable",...}`; uncached.
#[must_use]
pub fn readiness(checks: &[Check]) -> Response {
    if checks.iter().all(|c| c.ok) {
        respond(
            StatusCode::OK,
            &Body {
                status: "ok",
                checks: Some(checks),
            },
        )
    } else {
        respond(
            StatusCode::SERVICE_UNAVAILABLE,
            &Body {
                status: "unavailable",
                checks: Some(checks),
            },
        )
    }
}
