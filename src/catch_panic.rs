//! A panicking handler answers 500 `internal` in the [`crate::error`] body instead of dropping the connection.
//!
//! The panic message goes to the log only. Put a request-id layer outside this one (add it afterwards), so that the
//! 500 carries the id too. A panic while a response body is streaming is not caught: the status is already sent. A
//! build with `panic = "abort"` catches nothing.

use std::any::Any;

use axum::Router;
use axum::response::{IntoResponse, Response};
use tower_http::catch_panic::CatchPanicLayer;

use crate::error::ApiError;

/// Catch panics of the routes and the fallback that `router` has so far.
///
/// Call it after the routes are added and before the layers that must see the 500 (request id, request log).
pub fn apply<S>(router: Router<S>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router.layer(CatchPanicLayer::custom(answer))
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the signature tower-http asks of a panic handler"
)]
fn answer(panic: Box<dyn Any + Send>) -> Response {
    let cause = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("no message");
    ApiError::internal(&format_args!("panic: {cause}")).into_response()
}
