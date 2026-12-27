//! A small service with health routes, security headers, CSRF protection and a clean stop on ctrl-c or SIGTERM:
//! `cargo run --example service --features axum,shutdown,telemetry`.

use axum::Router;
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use keel::guard::{self, CsrfGuard, SecurityHeaders};
use keel::health::{Check, liveness, readiness};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    keel::telemetry::init("info")?;

    let app = Router::new()
        .route("/live", get(|| async { liveness() }))
        // Ask your own database here; a failed check answers 503 with its name.
        .route(
            "/ready",
            get(|| async { readiness(&[Check::new("database", true)]) }),
        )
        .layer(from_fn_with_state(
            SecurityHeaders::new(),
            guard::security_headers,
        ))
        .layer(from_fn_with_state(CsrfGuard::new(), guard::csrf));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(keel::shutdown::signal())
        .await?;
    Ok(())
}
