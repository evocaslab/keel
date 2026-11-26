//! Graceful shutdown: one future that completes on ctrl-c or SIGTERM, and a bounded drain.
//!
//! systemd and Docker stop a service with SIGTERM; a process that only listens for ctrl-c is killed
//! mid-request after the stop timeout.

use std::future::Future;
use std::time::Duration;

/// Completes when the process is asked to stop: ctrl-c everywhere, plus SIGTERM on Unix.
///
/// If a signal handler cannot be installed the failure is logged to stderr and the other signal still works;
/// when neither can be installed the future never completes (the process then ends only by being killed).
#[expect(
    clippy::print_stderr,
    reason = "this module has no logging dependency; stderr is the only channel"
)]
pub async fn signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            eprintln!("keel::shutdown: cannot listen for ctrl-c");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut stream) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            stream.recv().await;
        } else {
            eprintln!("keel::shutdown: cannot listen for SIGTERM");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

/// Wait for `work` (the server finishing its in-flight requests) at most `limit`.
///
/// Returns `true` when it finished in time, `false` when the limit passed first and the caller should
/// exit anyway.
pub async fn drain<F: Future>(work: F, limit: Duration) -> bool {
    tokio::time::timeout(limit, work).await.is_ok()
}
