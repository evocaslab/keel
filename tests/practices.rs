//! Built-in practice tests: what every consumer gets by upgrading (HQ practices/shared-libraries.md, rule 8).

use std::time::Duration;

use axum::body::to_bytes;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use keel::clock::{Clock, FixedClock, SystemClock};
use keel::error::{ApiError, ErrorBody, INTERNAL_DETAIL};
use keel::health::{Check, liveness, readiness};
use keel::telemetry::{self, REQUEST_ID_MAX, Style};
use time::{Duration as Span, OffsetDateTime};

#[test]
fn demo_ids_survive_upgrades() {
    assert_eq!(
        keel::demo_data::stable_id("tour", "first"),
        "5fda4f52cd1f02f0ea0a94048a019cf2a5edef49bc91f09733fd4457b72f8835"
    );
}

async fn json(
    response: axum::response::Response,
) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 1 << 20).await.expect("body");
    (
        parts.status,
        parts.headers,
        serde_json::from_slice(&bytes).expect("json body"),
    )
}

// ids

mod id_practices {
    use keel::ids::{IdError, Uuid, new_id, parse_id};

    const V7: &str = "01920f7a-1b2c-7def-8abc-0123456789ab";

    #[test]
    fn new_ids_are_version_7_and_increase_in_the_order_they_were_made() {
        let ids: Vec<Uuid> = (0..10_000).map(|_| new_id()).collect();
        assert!(ids.iter().all(|id| id.get_version_num() == 7));
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        // The text sorts the same way, for stores that keep it.
        assert!(
            ids.windows(2)
                .all(|pair| pair[0].to_string() < pair[1].to_string())
        );
    }

    #[test]
    fn the_hyphenated_form_reads_in_either_case() {
        let id = parse_id(V7).expect("a v7");
        assert_eq!(id.to_string(), V7);
        assert_eq!(parse_id(&V7.to_ascii_uppercase()), Ok(id));
    }

    #[test]
    fn every_other_shape_is_malformed() {
        let simple = V7.replace('-', "");
        let braced = format!("{{{V7}}}");
        let urn = format!("urn:uuid:{V7}");
        let spaced = format!(" {V7}");
        let not_hex = V7.replace('a', "g");
        for text in ["", "not-a-uuid", &simple, &braced, &urn, &spaced, &not_hex] {
            assert_eq!(parse_id(text), Err(IdError::Malformed), "{text:?}");
        }
    }

    #[test]
    fn another_kind_of_uuid_is_not_an_id() {
        for text in [
            "00000000-0000-0000-0000-000000000000",
            "ffffffff-ffff-ffff-ffff-ffffffffffff",
            // Version 4.
            "01920f7a-1b2c-4def-8abc-0123456789ab",
            // Version 7 nibble, another variant.
            "01920f7a-1b2c-7def-cabc-0123456789ab",
        ] {
            assert_eq!(parse_id(text), Err(IdError::NotVersion7), "{text:?}");
        }
    }
}

// clock

#[test]
fn a_fixed_clock_stands_still_until_advanced_and_clones_share_it() {
    let start = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
    let clock = FixedClock::new(start);
    let other = clock.clone();
    assert_eq!(clock.now(), start);
    other.advance(Span::seconds(90));
    assert_eq!(clock.now(), start + Span::seconds(90));
    assert_eq!(clock.unix_seconds(), 1_700_000_090);
    clock.set(start);
    assert_eq!(other.now(), start);
}

#[test]
fn the_system_clock_moves_with_real_time() {
    let before = OffsetDateTime::now_utc();
    let now = SystemClock.now();
    assert!(now >= before && now - before < Span::seconds(5));
}

// fixed windows

mod window_practices {
    use std::sync::Arc;

    use keel::clock::FixedClock;
    use keel::window::FixedWindows;
    use time::{Duration, OffsetDateTime};

    fn windows(length: Duration) -> (FixedClock, FixedWindows<&'static str>) {
        let clock = FixedClock::new(OffsetDateTime::UNIX_EPOCH);
        let windows = FixedWindows::new(length, Arc::new(clock.clone()));
        (clock, windows)
    }

    #[test]
    fn hits_are_counted_per_key_and_start_again_when_the_window_ends() {
        let (clock, windows) = windows(Duration::minutes(1));
        assert_eq!(windows.hit("a"), 1);
        clock.advance(Duration::seconds(59));
        assert_eq!(windows.hit("a"), 2);
        assert_eq!(windows.hit("b"), 1);
        // A minute after the first hit of `a`, not after its last.
        clock.advance(Duration::seconds(1));
        assert_eq!(windows.hit("a"), 1);
        assert_eq!(windows.hit("b"), 2);
    }

    #[test]
    fn a_full_window_refuses_with_the_time_left_and_refusals_do_not_extend_it() {
        let (clock, windows) = windows(Duration::minutes(1));
        assert_eq!(windows.within("a", 2), Ok(()));
        assert_eq!(windows.within("a", 2), Ok(()));
        clock.advance(Duration::seconds(20));
        assert_eq!(windows.within("a", 2), Err(Duration::seconds(40)));
        assert_eq!(windows.within("b", 2), Ok(()));
        clock.advance(Duration::seconds(40));
        assert_eq!(windows.within("a", 2), Ok(()));
    }

    #[test]
    fn a_limit_of_zero_refuses_everything() {
        let (_clock, windows) = windows(Duration::minutes(1));
        assert_eq!(windows.within("a", 0), Err(Duration::minutes(1)));
    }

    #[test]
    fn the_longest_window_and_a_clock_set_back_never_panic() {
        let (clock, windows) = windows(Duration::MAX);
        assert_eq!(windows.within("a", 1), Ok(()));
        clock.advance(Duration::seconds(-60));
        assert_eq!(windows.within("a", 1), Err(Duration::MAX));
    }

    #[test]
    fn debug_output_never_shows_a_key() {
        let (_clock, windows) = windows(Duration::minutes(1));
        windows.hit("private-key");
        assert!(!format!("{windows:?}").contains("private-key"));
    }
}

// error body

#[tokio::test]
async fn the_error_body_is_code_detail_and_fields() {
    let (status, _, body) =
        json(ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such run").into_response())
            .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        serde_json::json!({"code": "not_found", "detail": "no such run"})
    );
}

#[tokio::test]
async fn validation_errors_list_each_field() {
    let (status, _, body) =
        json(ApiError::validation([("email", "invalid"), ("name", "required")]).into_response())
            .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "validation_failed");
    assert_eq!(
        body["fields"],
        serde_json::json!({"email": "invalid", "name": "required"})
    );
}

#[tokio::test]
async fn throttled_responses_say_when_to_retry() {
    let (status, headers, body) = json(ApiError::too_many_requests(30).into_response()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers[header::RETRY_AFTER], "30");
    assert_eq!(body["code"], "too_many_requests");
}

#[tokio::test]
async fn an_internal_error_never_leaks_its_cause() {
    let secret = "connection to postgres://user:hunter2@db failed";
    let (status, _, body) = json(ApiError::internal(&secret).into_response()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["detail"], INTERNAL_DETAIL);
    assert!(!body.to_string().contains("hunter2"));
}

#[tokio::test]
async fn an_error_body_carries_a_request_id_when_set() {
    let (_, _, body) = json(
        ApiError::new(StatusCode::BAD_REQUEST, "bad_request", "missing field")
            .with_request_id("req-42")
            .into_response(),
    )
    .await;
    assert_eq!(
        body,
        serde_json::json!({
            "code": "bad_request",
            "detail": "missing field",
            "request_id": "req-42"
        })
    );

    let (_, _, empty) = json(
        ApiError::new(StatusCode::BAD_REQUEST, "bad_request", "missing field")
            .with_request_id("")
            .into_response(),
    )
    .await;
    assert!(empty.get("request_id").is_none());

    let parsed: ErrorBody =
        serde_json::from_str(r#"{"code":"not_found","detail":"no such run"}"#).unwrap();
    assert_eq!(parsed.request_id, None);
}

#[tokio::test]
async fn an_empty_request_id_keeps_an_existing_one() {
    let (_, _, body) = json(
        ApiError::new(StatusCode::BAD_REQUEST, "bad_request", "missing field")
            .with_request_id("req-42")
            .with_request_id("")
            .into_response(),
    )
    .await;
    assert_eq!(body["request_id"], "req-42");
}

// health

#[tokio::test]
async fn liveness_is_ok_uncached_and_checks_nothing() {
    let (status, headers, body) = json(liveness()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body, serde_json::json!({"status": "ok"}));
}

#[tokio::test]
async fn readiness_with_no_checks_still_lists_them() {
    let (status, _, body) = json(readiness(&[])).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, serde_json::json!({"status": "ok", "checks": []}));
}

#[tokio::test]
async fn readiness_is_503_when_any_check_fails_and_names_it() {
    let (ok_status, _, _) = json(readiness(&[Check::new("database", true)])).await;
    assert_eq!(ok_status, StatusCode::OK);
    let (status, headers, body) = json(readiness(&[
        Check::new("database", false),
        Check::new("queue", true),
    ]))
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body["status"], "unavailable");
    assert_eq!(
        body["checks"][0],
        serde_json::json!({"name": "database", "ok": false})
    );
}

// telemetry

#[test]
fn a_broken_rust_log_falls_back_to_the_default() {
    assert_eq!(telemetry::filter(Some("warn"), "info").to_string(), "warn");
    assert_eq!(telemetry::filter(None, "info").to_string(), "info");
    assert_eq!(telemetry::filter(Some("  "), "info").to_string(), "info");
    assert_eq!(telemetry::filter(Some("[[bad"), "info").to_string(), "info");
}

#[test]
fn journald_is_detected_from_the_environment_value() {
    assert_eq!(Style::detect(Some("8:12345")), Style::Journald);
    assert_eq!(Style::detect(Some("")), Style::Plain);
    assert_eq!(Style::detect(None), Style::Plain);
}

#[test]
fn a_plain_client_request_id_is_kept() {
    assert_eq!(telemetry::request_id(Some("abc-123_X.y")), "abc-123_X.y");
}

#[test]
fn an_unsafe_or_missing_request_id_is_replaced_by_a_random_one() {
    for bad in [
        Some("a b"),
        Some("line\nbreak"),
        Some(""),
        Some("é"),
        Some(&"x".repeat(REQUEST_ID_MAX + 1)[..]),
        None,
    ] {
        let id = telemetry::request_id(bad);
        assert_eq!(id.len(), 32, "{bad:?}");
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    assert_ne!(telemetry::request_id(None), telemetry::request_id(None));
}

#[test]
fn request_id_from_prefers_valid_x_request_id_then_traceparent() {
    let valid_tp = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    let trace_id = "4bf92f3577b34da6a3ce929d0e0e4736";

    assert_eq!(
        telemetry::request_id_from(Some("client-id"), Some(valid_tp)),
        "client-id"
    );
    assert_eq!(telemetry::request_id_from(None, Some(valid_tp)), trace_id);
    assert_eq!(
        telemetry::request_id_from(Some("bad id"), Some(valid_tp)),
        trace_id
    );
    assert_eq!(
        telemetry::request_id_from(
            None,
            Some("  00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-00  ")
        ),
        "0af7651916cd43dd8448eb211c80319c"
    );
}

#[test]
fn an_invalid_traceparent_is_replaced_by_a_random_request_id() {
    for bad in [
        "",
        // Non-00 version and forbidden version ff.
        "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        // All-zero trace-id and all-zero parent-id.
        "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
        // Upper-case hex.
        "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00F067AA0BA902B7-01",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-0A",
        // Wrong number of fields or wrong field lengths.
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-extra",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7",
        "00-4bf92f3577b34da6a3ce929d0e0e473-00f067aa0ba902b7-01",
        "00-4bf92f3577b34da6a3ce929d0e0e47360-00f067aa0ba902b7-01",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b-01",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-1",
        // Non-hex character and inner whitespace.
        "00-4bf92f3577b34da6a3ce929d0e0e473g-00f067aa0ba902b7-01",
        "00-4bf92f3577b34da6a3ce929d0e0e4736 -00f067aa0ba902b7-01",
    ] {
        let id = telemetry::request_id_from(None, Some(bad));
        assert_eq!(id.len(), 32, "{bad:?}");
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()), "{bad:?}");
        assert_ne!(id, "00000000000000000000000000000000", "{bad:?}");
        // Echoing the trace id of a malformed header would make two calls agree.
        assert_ne!(id, telemetry::request_id_from(None, Some(bad)), "{bad:?}");
    }
}

// span export
//
// `init_with_otlp` reads the environment and installs a global subscriber, so each case runs `child`
// in a process of its own with its own variables.

#[cfg(feature = "otlp")]
mod otlp_practices {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use keel::telemetry::init_with_otlp;

    const CHILD: &str = "KEEL_OTLP_CHILD";
    const EVENT: &str = "event-text-that-stays-here";

    #[cfg(target_os = "linux")]
    fn threads() -> usize {
        std::fs::read_dir("/proc/self/task").unwrap().count()
    }

    fn emit() {
        let span = tracing::info_span!("exported-span", job = "nightly");
        let _entered = span.enter();
        tracing::info!("{EVENT}");
        tracing::debug_span!("debug-only-span").in_scope(|| {});
    }

    #[test]
    fn child() {
        let Ok(mode) = std::env::var(CHILD) else {
            return;
        };
        #[cfg(target_os = "linux")]
        let before = threads();
        let run = |mode: &str| {
            let guard = init_with_otlp("info", "keel-test").unwrap();
            println!("exporting={}", guard.is_exporting());
            #[cfg(target_os = "linux")]
            if mode == "off" {
                assert_eq!(threads(), before, "no thread without an endpoint");
            }
            emit();
            drop(guard);
        };
        if mode == "tokio" {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async { run(&mode) });
        } else {
            run(&mode);
        }
    }

    /// Runs `child` with `env` and returns what it printed.
    fn run_child(mode: &str, env: &[(&str, &str)]) -> String {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "otlp_practices::child", "--nocapture"])
            .env_clear()
            .env(CHILD, mode)
            .env("NO_COLOR", "1")
            .envs(env.iter().copied());
        let output = command.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{text}");
        text
    }

    /// A collector that accepts one request: its address, then the request head and body.
    fn collector() -> (String, mpsc::Receiver<(String, Vec<u8>)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 4096];
            loop {
                let n = stream.read(&mut chunk).unwrap();
                assert!(n > 0, "the request ended early");
                request.extend_from_slice(&chunk[..n]);
                let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&request[..end]).into_owned();
                let length: usize = head
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .map(|(_, value)| value.trim().parse().unwrap())
                    .unwrap();
                if request.len() >= end + 4 + length {
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        )
                        .unwrap();
                    sender.send((head, request[end + 4..].to_vec())).unwrap();
                    break;
                }
            }
        });
        (address, receiver)
    }

    fn contains(body: &[u8], text: &str) -> bool {
        body.windows(text.len()).any(|w| w == text.as_bytes())
    }

    fn assert_exported(head: &str, body: &[u8]) {
        assert!(
            head.starts_with("POST /api/default/v1/traces HTTP/1.1\r\n"),
            "{head}"
        );
        assert!(
            head.to_lowercase()
                .contains("\r\nauthorization: basic dxnlcjpwdw=="),
            "{head}"
        );
        assert!(head.contains("application/x-protobuf"), "{head}");
        for sent in ["exported-span", "nightly", "keel-test"] {
            assert!(contains(body, sent), "{sent} is missing");
        }
        assert!(!contains(body, EVENT), "an event left the process");
        assert!(!contains(body, "debug-only-span"));
    }

    #[test]
    fn spans_and_no_events_are_posted_with_the_authorization_header() {
        let (address, request) = collector();
        let base = format!("{address}/api/default");
        let printed = run_child(
            "sync",
            &[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", &base),
                (
                    "OTEL_EXPORTER_OTLP_HEADERS",
                    "authorization=Basic dXNlcjpwdw==",
                ),
            ],
        );
        let (head, body) = request.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_exported(&head, &body);
        assert!(printed.contains("exporting=true"), "{printed}");
        assert!(printed.contains(EVENT), "the log line is still written");
    }

    #[test]
    fn export_works_in_a_tokio_runtime_whatever_rust_log_says() {
        let (address, request) = collector();
        let full = format!("{address}/api/default/v1/traces");
        let printed = run_child(
            "tokio",
            &[
                ("RUST_LOG", "error"),
                ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", &full),
                ("OTEL_EXPORTER_OTLP_TRACES_HEADERS", ""),
                (
                    "OTEL_EXPORTER_OTLP_HEADERS",
                    "authorization=Basic%20dXNlcjpwdw==",
                ),
            ],
        );
        let (head, body) = request.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_exported(&head, &body);
        assert!(!printed.contains(EVENT), "RUST_LOG filters the log lines");
    }

    #[test]
    fn without_an_endpoint_it_is_init_and_starts_no_thread() {
        for env in [
            &[][..],
            &[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", ""),
                ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", ""),
                ("OTEL_EXPORTER_OTLP_HEADERS", ""),
            ],
        ] {
            let printed = run_child("off", env);
            assert!(printed.contains("exporting=false"), "{printed}");
            assert!(printed.contains(EVENT), "{printed}");
            assert!(!printed.contains("OTLP"), "{printed}");
        }
    }

    #[test]
    fn a_bad_configuration_is_one_warning_without_the_values() {
        let printed = run_child(
            "off",
            &[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:1"),
                ("OTEL_EXPORTER_OTLP_HEADERS", "Basic hunter2"),
            ],
        );
        assert!(printed.contains("exporting=false"), "{printed}");
        assert_eq!(printed.matches("OTLP span export is off").count(), 1);
        assert!(!printed.contains("hunter2"), "{printed}");
    }

    #[test]
    fn a_collector_that_is_down_never_fails_or_hangs_the_service() {
        let started = Instant::now();
        let printed = run_child(
            "sync",
            &[
                // Port 1 on loopback refuses the connection.
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:1"),
                ("OTEL_EXPORTER_OTLP_HEADERS", "authorization=hunter2"),
            ],
        );
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(printed.contains(EVENT), "{printed}");
        assert!(
            printed.contains("opentelemetry_sdk"),
            "the operator sees the failed export: {printed}"
        );
        assert!(!printed.contains("hunter2"), "{printed}");
    }
}

// shutdown

#[tokio::test]
async fn drain_waits_for_work_but_not_forever() {
    assert!(keel::shutdown::drain(async {}, Duration::from_secs(1)).await);
    assert!(!keel::shutdown::drain(std::future::pending::<()>(), Duration::from_millis(20)).await);
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_ends_the_shutdown_future() {
    let waiting = tokio::spawn(keel::shutdown::signal());
    tokio::time::sleep(Duration::from_millis(200)).await;
    let status = std::process::Command::new("kill")
        .args(["-TERM", &std::process::id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("stopped on SIGTERM")
        .unwrap();
}

// guard

mod guard_practices {
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode, header};
    use axum::middleware::from_fn_with_state;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use keel::guard::{self, CsrfGuard, SecurityHeaders};
    use tower::ServiceExt;

    fn app(csrf_guard: CsrfGuard) -> Router {
        Router::new()
            .route(
                "/",
                get(|| async { "ok" })
                    .post(|| async { "done" })
                    .put(|| async { "done" })
                    .delete(|| async { "done" }),
            )
            .route(
                "/own",
                post(|| async { ([(header::REFERRER_POLICY, "origin")], "x").into_response() }),
            )
            .layer(from_fn_with_state(
                SecurityHeaders::new(),
                guard::security_headers,
            ))
            .layer(from_fn_with_state(csrf_guard, guard::csrf))
    }

    async fn send(
        app: Router,
        method: Method,
        headers: &[(&str, &str)],
    ) -> axum::response::Response {
        let mut builder = Request::builder()
            .method(method)
            .uri("/")
            .header("host", "app.test");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        app.oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    fn with_header() -> CsrfGuard {
        CsrfGuard::new().require_header("x-requested-with", "keel")
    }

    #[tokio::test]
    async fn a_safe_method_is_never_blocked() {
        let r = send(
            app(with_header()),
            Method::GET,
            &[("origin", "https://evil.test")],
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_cross_origin_post_is_refused_with_the_error_body() {
        let r = send(
            app(with_header()),
            Method::POST,
            &[
                ("origin", "https://evil.test"),
                ("x-requested-with", "keel"),
            ],
        )
        .await;
        let (status, _, body) = super::json(r).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["code"], "csrf_rejected");
    }

    #[tokio::test]
    async fn a_same_origin_post_passes_whatever_the_scheme() {
        for origin in ["https://app.test", "http://APP.test"] {
            let r = send(
                app(with_header()),
                Method::POST,
                &[("origin", origin), ("x-requested-with", "keel")],
            )
            .await;
            assert_eq!(r.status(), StatusCode::OK, "{origin}");
        }
    }

    #[tokio::test]
    async fn the_header_alone_passes_without_origin_and_its_absence_refuses() {
        let ok = send(
            app(with_header()),
            Method::DELETE,
            &[("x-requested-with", "keel")],
        )
        .await;
        assert_eq!(ok.status(), StatusCode::OK);
        let missing = send(
            app(with_header()),
            Method::PUT,
            &[("origin", "https://app.test")],
        )
        .await;
        assert_eq!(missing.status(), StatusCode::FORBIDDEN);
        let wrong = send(
            app(with_header()),
            Method::POST,
            &[("x-requested-with", "no")],
        )
        .await;
        assert_eq!(wrong.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn sec_fetch_site_cross_site_is_refused_and_origin_only_mode_needs_a_signal() {
        let cross = send(
            app(with_header()),
            Method::POST,
            &[
                ("sec-fetch-site", "cross-site"),
                ("x-requested-with", "keel"),
            ],
        )
        .await;
        assert_eq!(cross.status(), StatusCode::FORBIDDEN);
        let bare = send(app(CsrfGuard::new()), Method::POST, &[]).await;
        assert_eq!(bare.status(), StatusCode::FORBIDDEN);
        let same = send(
            app(CsrfGuard::new()),
            Method::POST,
            &[("sec-fetch-site", "same-origin")],
        )
        .await;
        assert_eq!(same.status(), StatusCode::OK);
        let null = send(app(CsrfGuard::new()), Method::POST, &[("origin", "null")]).await;
        assert_eq!(null.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn an_allowed_origin_passes_behind_a_proxy_that_rewrites_host() {
        // The proxy rewrote Host to app.test; the browser's Origin is the public name.
        let guard = || CsrfGuard::new().allow_origins(["https://public.example"]);
        let ok = send(
            app(guard()),
            Method::POST,
            &[("origin", "https://public.example")],
        )
        .await;
        assert_eq!(ok.status(), StatusCode::OK);
        let case = send(
            app(guard()),
            Method::POST,
            &[("origin", "https://PUBLIC.example")],
        )
        .await;
        assert_eq!(case.status(), StatusCode::OK);
        // Another scheme is another origin; a foreign origin is still refused.
        let scheme = send(
            app(guard()),
            Method::POST,
            &[("origin", "http://public.example")],
        )
        .await;
        assert_eq!(scheme.status(), StatusCode::FORBIDDEN);
        let foreign = send(
            app(guard()),
            Method::POST,
            &[("origin", "https://evil.test")],
        )
        .await;
        assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
        // Sec-Fetch-Site cross-site is refused even for an allowed origin.
        let cross = send(
            app(guard()),
            Method::POST,
            &[
                ("origin", "https://public.example"),
                ("sec-fetch-site", "cross-site"),
            ],
        )
        .await;
        assert_eq!(cross.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn a_same_origin_post_passes_on_http2_without_a_host_header() {
        // HTTP/2 sends `:authority`, which arrives as the URI authority.
        let request = |origin: &str| {
            Request::builder()
                .method(Method::POST)
                .uri("https://app.test/")
                .header("origin", origin)
                .body(Body::empty())
                .unwrap()
        };
        let same = app(CsrfGuard::new())
            .oneshot(request("https://app.test"))
            .await
            .unwrap();
        assert_eq!(same.status(), StatusCode::OK);
        let foreign = app(CsrfGuard::new())
            .oneshot(request("https://evil.test"))
            .await
            .unwrap();
        assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn security_headers_are_present_and_never_overwrite() {
        let r = send(app(with_header()), Method::GET, &[]).await;
        let h = r.headers();
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(h[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(h[header::REFERRER_POLICY], "no-referrer");
        assert!(
            h[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'")
        );
        assert!(!h.contains_key(header::STRICT_TRANSPORT_SECURITY));

        let own = Request::builder()
            .method(Method::POST)
            .uri("/own")
            .header("host", "app.test")
            .header("x-requested-with", "keel")
            .body(Body::empty())
            .unwrap();
        let r = app(with_header()).oneshot(own).await.unwrap();
        assert_eq!(r.headers()[header::REFERRER_POLICY], "origin");
    }

    #[tokio::test]
    async fn hsts_is_opt_in() {
        let app = Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(from_fn_with_state(
                SecurityHeaders::new().with_hsts(63_072_000),
                guard::security_headers,
            ));
        let r = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            r.headers()[header::STRICT_TRANSPORT_SECURITY],
            "max-age=63072000; includeSubDomains"
        );
    }
}

// allowed hosts

mod allowed_hosts_practices {
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::middleware::from_fn_with_state;
    use axum::routing::get;
    use keel::guard::{self, AllowedHosts};
    use tower::ServiceExt;

    async fn status_for(
        hosts: AllowedHosts,
        host: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        let app = Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(from_fn_with_state(hosts, guard::allowed_hosts));
        let mut builder = Request::builder().uri("/");
        if let Some(host) = host {
            builder = builder.header("host", host);
        }
        let response = app
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (status, _, body) = if response.status() == StatusCode::OK {
            (
                StatusCode::OK,
                axum::http::HeaderMap::default(),
                serde_json::Value::Null,
            )
        } else {
            super::json(response).await
        };
        (status, body)
    }

    #[tokio::test]
    async fn an_empty_list_allows_any_host() {
        let (status, _) = status_for(AllowedHosts::new(Vec::<String>::new()), Some("x.test")).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn another_host_gets_421_with_the_error_body() {
        let (status, body) = status_for(AllowedHosts::new(["app.test"]), Some("evil.test")).await;
        assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
        assert_eq!(body["code"], "host_not_allowed");
        let (status, _) = status_for(AllowedHosts::new(["app.test"]), None).await;
        assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    }

    #[tokio::test]
    async fn hosts_match_case_insensitively_and_the_port_counts_unless_ignored() {
        let list = || AllowedHosts::new(["App.Test"]);
        assert_eq!(status_for(list(), Some("APP.test")).await.0, StatusCode::OK);
        assert_eq!(
            status_for(list(), Some("app.test:8080")).await.0,
            StatusCode::MISDIRECTED_REQUEST
        );
        assert_eq!(
            status_for(list().ignore_port(), Some("app.test:8080"))
                .await
                .0,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn the_status_is_configurable() {
        let hosts = AllowedHosts::new(["app.test"]).with_status(StatusCode::BAD_REQUEST);
        assert_eq!(
            status_for(hosts, Some("x.test")).await.0,
            StatusCode::BAD_REQUEST
        );
    }
}

// config

mod config_practices {
    use std::collections::HashMap;
    use std::fs;
    use std::path::Path;

    use keel::config::{Secret, env_or_file, first_set, validated_url};

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("keel-test-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_secret_never_prints() {
        #[derive(Debug)]
        struct Config {
            #[expect(dead_code, reason = "read through Debug only")]
            key: Secret<String>,
        }
        let secret = Secret::new("hunter2".to_owned());
        assert_eq!(format!("{secret:?}"), "Secret(..)");
        assert_eq!(format!("{secret}"), "Secret(..)");
        assert!(
            !format!(
                "{:?}",
                Config {
                    key: secret.clone()
                }
            )
            .contains("hunter2")
        );
        assert_eq!(secret.expose(), "hunter2");
    }

    #[test]
    fn a_secret_comes_from_the_value_or_a_trimmed_file() {
        let get = lookup(&[("KEY", "abc")]);
        assert_eq!(
            env_or_file(&get, "KEY", false).unwrap().unwrap().expose(),
            "abc"
        );
        assert!(env_or_file(&get, "OTHER", false).unwrap().is_none());

        let dir = scratch("file");
        let file = dir.join("key");
        fs::write(&file, "  from-file\n").unwrap();
        let path = file.to_str().unwrap();
        let get = lookup(&[("KEY_FILE", path)]);
        assert_eq!(
            env_or_file(&get, "KEY", false).unwrap().unwrap().expose(),
            "from-file"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn both_forms_or_an_unreadable_file_is_an_error_that_leaks_nothing() {
        let both = lookup(&[("KEY", "super-secret"), ("KEY_FILE", "/x")]);
        let err = env_or_file(&both, "KEY", false).unwrap_err();
        assert!(!err.to_string().contains("super-secret"));
        let missing = lookup(&[("KEY_FILE", "/nonexistent/keel/key")]);
        let err = env_or_file(&missing, "KEY", false).unwrap_err();
        assert_eq!(err.name(), "KEY_FILE");
    }

    #[cfg(unix)]
    #[test]
    fn strict_permissions_refuse_a_key_file_others_can_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("perms");
        let file = dir.join("key");
        fs::write(&file, "k").unwrap();
        let path = file.to_str().unwrap();
        let get = lookup(&[("KEY_FILE", path)]);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(env_or_file(&get, "KEY", true).is_err());
        assert!(env_or_file(&get, "KEY", false).is_ok());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(env_or_file(&get, "KEY", true).is_ok());
        fs::remove_dir_all(Path::new(&dir)).unwrap();
    }

    #[test]
    fn the_first_set_name_is_reported_so_a_deprecated_one_can_warn() {
        let get = lookup(&[("OLD_PORT", "80")]);
        assert_eq!(
            first_set(&get, &["NEW_PORT", "OLD_PORT"]),
            Some(("OLD_PORT".to_owned(), "80".to_owned()))
        );
        let both = lookup(&[("NEW_PORT", "81"), ("OLD_PORT", "80")]);
        assert_eq!(
            first_set(&both, &["NEW_PORT", "OLD_PORT"]).unwrap().0,
            "NEW_PORT"
        );
        assert!(first_set(&lookup(&[]), &["NEW_PORT"]).is_none());
    }

    #[test]
    fn a_url_must_be_absolute_http_without_credentials_query_or_fragment() {
        let ok = validated_url("https://api.example.com:8443/base/").unwrap();
        assert_eq!(ok.as_str(), "https://api.example.com:8443/base");
        assert!(ok.is_https());
        assert_eq!(ok.host(), "api.example.com:8443");
        assert!(!validated_url("HTTP://localhost:5000").unwrap().is_https());
        for bad in [
            "ftp://x.test",
            "x.test",
            "/relative",
            "http://",
            "http:///path",
            "https://user:pw@example.com",
            "https://x.test/?a=1",
            "https://x.test/#frag",
            "https://x .test",
        ] {
            let message = validated_url(bad).unwrap_err();
            assert!(!message.contains("pw"), "{bad}");
        }
    }

    #[test]
    fn a_url_needs_a_host_name_and_a_port_that_is_a_number() {
        for bad in [
            "https://:8080",
            "http://:80/api",
            "https://example.com:notaport",
            "https://example.com:70000",
            "https://a:1:2",
            "https://\\",
            "https://good.example\\@evil.example",
            "https://[]",
            "https://[::1",
            "https://[::1]x",
        ] {
            assert!(validated_url(bad).is_err(), "{bad}");
        }
        for good in [
            "http://[::1]",
            "http://[::1]:8080/api",
            "https://example.com:443",
        ] {
            assert!(validated_url(good).is_ok(), "{good}");
        }
    }
}

// fs

mod fs_practices {
    use std::fs;

    use keel::fs::{Mode, atomic_write};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("keel-test-{name}-{}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        dir
    }

    fn entries(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_write_creates_folders_and_replaces_the_old_content() {
        let dir = scratch("replace");
        let path = dir.join("sub/data.bin");
        atomic_write(&path, b"one", Mode::private()).unwrap();
        atomic_write(&path, b"two", Mode::private()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(
            entries(&dir.join("sub")),
            ["data.bin"],
            "no temp file stays"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_path_without_a_file_name_is_invalid_input() {
        for path in ["", "/", "dir/.."] {
            let error =
                atomic_write(std::path::Path::new(path), b"x", Mode::private()).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{path:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_private_write_is_0600_in_a_0700_folder() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("modes");
        let path = dir.join("keys/secret");
        atomic_write(&path, b"k", Mode::private()).unwrap();
        let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&dir.join("keys")), 0o700);
        // An overwrite keeps the mode of the new file, not of the old one.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        atomic_write(&path, b"k2", Mode::private()).unwrap();
        assert_eq!(mode(&path), 0o600);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_write_leaves_the_old_file_and_no_temp_file() {
        let dir = scratch("fail");
        let path = dir.join("target");
        // The target is a non-empty directory, so the final rename fails after the temp file was written.
        fs::create_dir_all(path.join("inner")).unwrap();
        let mode = Mode {
            file: None,
            dir: None,
            fsync: false,
        };
        assert!(atomic_write(&path, b"x", mode).is_err());
        assert_eq!(entries(&dir), ["target"], "the temp file was removed");
        assert!(path.join("inner").is_dir());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_at_the_target_is_replaced_not_followed() {
        let dir = scratch("symlink");
        fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim");
        fs::write(&victim, "safe").unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        atomic_write(&link, b"new", Mode::private()).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"safe");
        assert_eq!(fs::read(&link).unwrap(), b"new");
        fs::remove_dir_all(dir).unwrap();
    }
}

// http client

#[cfg(feature = "client")]
mod http_practices {
    use std::time::Duration;

    use axum::Router;
    use axum::extract::Path;
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use keel::http::{BodyError, ClientConfig, DEFAULT_USER_AGENT, client, read_capped, strip_url};
    #[cfg(feature = "cloudflare-access")]
    use keel::proxy_identity::{HttpJwks, JwksSource};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn config() -> ClientConfig {
        ClientConfig::new(Duration::from_secs(2), Duration::from_secs(5)).no_proxy()
    }

    /// A server whose `/same` redirects to its own `/next`, and `/away` to another origin.
    async fn redirecting_server() -> String {
        let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let away = format!("http://{}/next", other.local_addr().unwrap());
        let app = Router::new()
            .route(
                "/same",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/next")]) }),
            )
            .route(
                "/away",
                get(move || async move { (StatusCode::FOUND, [(header::LOCATION, away)]) }),
            )
            .route(
                "/loop",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/loop")]) }),
            )
            .route("/next", get(|| async { "followed" }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let elsewhere = Router::new().route("/next", get(|| async { "elsewhere" }));
        tokio::spawn(async move { axum::serve(other, elsewhere).await.unwrap() });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    /// Answers one request with `response`, then keeps the connection open.
    async fn raw_server(response: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/?token=abc", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0_u8; 4096];
            let _ = stream.read(&mut buf).await.unwrap();
            stream.write_all(response.as_bytes()).await.unwrap();
            std::future::pending::<()>().await;
        });
        url
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed_by_default() {
        let base = redirecting_server().await;
        let answer = client(&config())
            .unwrap()
            .get(format!("{base}/same"))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status().as_u16(), 302);
    }

    #[tokio::test]
    async fn allowed_redirects_stay_on_the_same_origin() {
        let base = redirecting_server().await;
        let client = client(&config().same_origin_redirects()).unwrap();
        for (path, status) in [("same", 200), ("away", 302), ("loop", 302)] {
            let answer = client.get(format!("{base}/{path}")).send().await.unwrap();
            assert_eq!(answer.status().as_u16(), status, "{path}");
        }
    }

    /// `/hop/{n}` redirects `n` times on its own origin; the other routes leave it, each in one way.
    async fn hopping_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let found = |to: String| (StatusCode::FOUND, [(header::LOCATION, to)]);
        let app = Router::new()
            .route(
                "/hop/{n}",
                get(move |Path(n): Path<u8>| async move {
                    if n == 0 {
                        "arrived".into_response()
                    } else {
                        found(format!("/hop/{}", n - 1)).into_response()
                    }
                }),
            )
            .route(
                "/scheme",
                get(move || async move { found(format!("https://127.0.0.1:{port}/hop/0")) }),
            )
            .route(
                "/host",
                get(move || async move { found(format!("http://localhost:{port}/hop/0")) }),
            )
            .route(
                "/then-host",
                get(move || async move { found("/host".to_owned()) }),
            );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://127.0.0.1:{port}")
    }

    #[tokio::test]
    async fn redirects_keep_scheme_and_host_on_every_hop_up_to_five() {
        let base = hopping_server().await;
        let client = client(&config().same_origin_redirects()).unwrap();
        for (path, status) in [
            ("scheme", 302),
            ("host", 302),
            ("then-host", 302),
            ("hop/2", 200),
            ("hop/5", 200),
            ("hop/6", 302),
        ] {
            let answer = client.get(format!("{base}/{path}")).send().await.unwrap();
            assert_eq!(answer.status().as_u16(), status, "{path}");
        }
    }

    #[tokio::test]
    async fn an_https_only_client_refuses_plain_http() {
        let base = redirecting_server().await;
        let error = client(&config().https_only())
            .unwrap()
            .get(format!("{base}/next"))
            .send()
            .await
            .unwrap_err();
        assert!(error.is_builder());
    }

    #[tokio::test]
    async fn a_body_within_the_limit_is_read_whole() {
        let url = raw_server("HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello").await;
        let response = client(&config()).unwrap().get(&url).send().await.unwrap();
        assert_eq!(read_capped(response, 5).await.unwrap(), b"hello");
    }

    #[tokio::test]
    async fn an_oversized_body_is_refused() {
        // Declared too long (no byte of it is sent), and chunked with no declared length.
        for head in [
            "HTTP/1.1 200 OK\r\ncontent-length: 1000000\r\n\r\n",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n6\r\nhello!\r\n",
        ] {
            let url = raw_server(head).await;
            let response = client(&config()).unwrap().get(&url).send().await.unwrap();
            let error = read_capped(response, 5).await.unwrap_err();
            assert!(matches!(error, BodyError::TooLarge { limit: 5 }), "{error}");
        }
    }

    #[tokio::test]
    async fn a_stalled_body_ends_at_the_total_timeout_without_its_url() {
        let url = raw_server("HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhe").await;
        let cfg = ClientConfig::new(Duration::from_secs(1), Duration::from_millis(150)).no_proxy();
        let response = client(&cfg).unwrap().get(&url).send().await.unwrap();
        let error = read_capped(response, 5).await.unwrap_err();
        assert!(matches!(&error, BodyError::Read(e) if e.is_timeout() && e.url().is_none()));
    }

    #[tokio::test]
    async fn a_streaming_client_outlives_its_idle_limit_while_bytes_arrive() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0_u8; 4096];
            let _ = stream.read(&mut buf).await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n")
                .await
                .unwrap();
            // 1.5 s in all, three times the idle limit.
            for _ in 0..15 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                stream.write_all(b"1\r\nx\r\n").await.unwrap();
            }
            stream.write_all(b"0\r\n\r\n").await.unwrap();
        });
        let cfg = ClientConfig::streaming(Duration::from_secs(1), Duration::from_millis(500));
        let response = client(&cfg.no_proxy())
            .unwrap()
            .get(&url)
            .send()
            .await
            .unwrap();
        assert_eq!(read_capped(response, 100).await.unwrap().len(), 15);
    }

    #[tokio::test]
    async fn a_silent_stream_ends_at_the_idle_limit() {
        // No answer at all, and an answer that stops after its first chunk.
        for head in [
            "",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n1\r\nx\r\n",
        ] {
            let url = raw_server(head).await;
            let cfg = ClientConfig::streaming(Duration::from_secs(1), Duration::from_millis(150));
            let outcome = tokio::time::timeout(Duration::from_secs(5), async {
                match client(&cfg.no_proxy()).unwrap().get(&url).send().await {
                    Err(error) => error.is_timeout(),
                    Ok(response) => matches!(
                        read_capped(response, 100).await,
                        Err(BodyError::Read(error)) if error.is_timeout()
                    ),
                }
            })
            .await;
            assert_eq!(outcome, Ok(true), "{head:?}");
        }
    }

    #[cfg(feature = "cloudflare-access")]
    #[tokio::test]
    async fn an_oversized_key_set_is_refused() {
        let url = raw_server("HTTP/1.1 200 OK\r\ncontent-length: 2000000\r\n\r\n").await;
        let source = HttpJwks::new(client(&config()).unwrap(), url);
        let error = source.fetch().await.unwrap_err();
        assert!(error.contains("over 1048576 bytes"), "{error}");
    }

    #[cfg(feature = "cloudflare-access")]
    #[tokio::test]
    async fn a_failing_key_set_answer_is_refused_without_its_url() {
        let url =
            raw_server("HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\n\r\n").await;
        let source = HttpJwks::new(client(&config()).unwrap(), url);
        let error = source.fetch().await.unwrap_err();
        assert!(
            error.starts_with("jwks request failed") && error.contains("500"),
            "{error}"
        );
        assert!(!error.contains("token=abc"), "{error}");
    }

    async fn echo_user_agent() -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/secret-path?token=abc",
            listener.local_addr().unwrap()
        );
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0_u8; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await
                .unwrap();
            String::from_utf8_lossy(&buf[..n]).to_lowercase()
        });
        (url, task)
    }

    #[tokio::test]
    async fn the_client_sends_the_default_or_a_given_user_agent() {
        let cfg = ClientConfig::new(Duration::from_secs(2), Duration::from_secs(5));
        let (url, seen) = echo_user_agent().await;
        client(&cfg).unwrap().get(&url).send().await.unwrap();
        assert!(seen.await.unwrap().contains(&format!(
            "user-agent: {}",
            DEFAULT_USER_AGENT.to_lowercase()
        )));

        let (url, seen) = echo_user_agent().await;
        client(&cfg.clone().user_agent("Probe/1").no_proxy())
            .unwrap()
            .get(&url)
            .send()
            .await
            .unwrap();
        assert!(seen.await.unwrap().contains("user-agent: probe/1"));
    }

    #[tokio::test]
    async fn the_total_timeout_is_enforced() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let hold = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let cfg = ClientConfig::new(Duration::from_secs(1), Duration::from_millis(150)).no_proxy();
        let error = client(&cfg).unwrap().get(&url).send().await.unwrap_err();
        assert!(error.is_timeout());
        hold.abort();
    }

    #[tokio::test]
    async fn a_logged_error_carries_no_url() {
        let cfg = ClientConfig::new(Duration::from_secs(1), Duration::from_secs(1)).no_proxy();
        // Port 1 on loopback refuses the connection.
        let error = client(&cfg)
            .unwrap()
            .get("http://127.0.0.1:1/secret-path?token=abc")
            .send()
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("token=abc"),
            "reqwest puts the URL in the message"
        );
        let stripped = strip_url(error);
        assert!(!stripped.to_string().contains("token=abc"));
        assert!(stripped.url().is_none());
    }
}

// proxy identity

mod proxy_identity_practices {
    use std::net::SocketAddr;

    use axum::Router;
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::{HeaderName, HeaderValue, Request, StatusCode};
    use axum::routing::get;
    use keel::proxy_identity::{
        IdentityKind, ProxyIdentityLayer, SPOOFABLE_IDENTITY_HEADERS, StripIdentityHeadersLayer,
        TAILSCALE_USER_LOGIN, TAILSCALE_USER_NAME, TailscaleServe, Verdict, VerifiedProxyIdentity,
    };
    use tower::ServiceExt;

    async fn echo_headers_and_verdict(req: Request<Body>) -> (StatusCode, String) {
        let verdict = req.extensions().get::<Verdict>().cloned();
        let has_spoofable = SPOOFABLE_IDENTITY_HEADERS
            .iter()
            .any(|name| req.headers().contains_key(*name));
        let has_auth = req.headers().contains_key("authorization");
        let summary = match verdict {
            Some(Verdict::Verified(id)) => format!(
                "verified:{}:{}:{has_spoofable}:{has_auth}",
                id.provider, id.subject
            ),
            Some(Verdict::Absent) => format!("absent:{has_spoofable}:{has_auth}"),
            Some(Verdict::Denied(_)) => format!("denied:{has_spoofable}:{has_auth}"),
            None => format!("none:{has_spoofable}:{has_auth}"),
        };
        (StatusCode::OK, summary)
    }

    #[tokio::test]
    async fn strip_layer_removes_every_spoofable_identity_header() {
        let app = Router::new()
            .route("/check", get(echo_headers_and_verdict))
            .layer(StripIdentityHeadersLayer::new());

        let mut builder = Request::builder()
            .uri("/check")
            .header("authorization", "Bearer ok");
        for name in SPOOFABLE_IDENTITY_HEADERS {
            builder = builder.header(*name, "forged");
        }
        let req = builder.body(Body::empty()).unwrap();
        let res = app.oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 16)
            .await
            .unwrap();
        assert_eq!(std::str::from_utf8(&bytes).unwrap(), "none:false:true");
    }

    #[tokio::test]
    async fn strip_layer_also_removes_custom_extra_headers() {
        let custom = HeaderName::from_static("x-custom-proxy-user");
        let app = Router::new()
            .route(
                "/check",
                get(|req: Request<Body>| async move {
                    let present = req.headers().contains_key("x-custom-proxy-user");
                    if present { "present" } else { "stripped" }
                }),
            )
            .layer(StripIdentityHeadersLayer::new().with_headers([custom.clone()]));

        let req = Request::builder()
            .uri("/check")
            .header(custom, "forged")
            .body(Body::empty())
            .unwrap();
        let res = app.oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 16)
            .await
            .unwrap();
        assert_eq!(std::str::from_utf8(&bytes).unwrap(), "stripped");
    }

    #[tokio::test]
    async fn tailscale_serve_accepts_loopback_peer_on_loopback_listener_and_strips_headers() {
        let listen: SocketAddr = "127.0.0.1:8080".parse().unwrap();
        let peer: SocketAddr = "127.0.0.1:54321".parse().unwrap();
        let app = Router::new()
            .route("/check", get(echo_headers_and_verdict))
            .layer(ProxyIdentityLayer::new(TailscaleServe::from_listen_addr(
                listen,
            )));

        let mut req = Request::builder()
            .uri("/check")
            .header(TAILSCALE_USER_LOGIN, "alice@example.com")
            .header(TAILSCALE_USER_NAME, "Alice")
            .header("authorization", "Bearer ok")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));

        let res = app.oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 16)
            .await
            .unwrap();
        assert_eq!(
            std::str::from_utf8(&bytes).unwrap(),
            "verified:tailscale-serve:alice@example.com:false:true"
        );
    }

    #[tokio::test]
    async fn tailscale_serve_drops_forged_headers_from_non_loopback_or_missing_peer() {
        let listen: SocketAddr = "127.0.0.1:8080".parse().unwrap();
        let cases: &[(&str, Option<SocketAddr>)] = &[
            ("public ipv4", Some("203.0.113.5:40000".parse().unwrap())),
            ("lan ipv4", Some("192.168.1.10:40000".parse().unwrap())),
            ("unknown peer", None),
        ];

        for (label, peer) in cases {
            let app = Router::new()
                .route("/check", get(echo_headers_and_verdict))
                .layer(ProxyIdentityLayer::new(TailscaleServe::from_listen_addr(
                    listen,
                )));
            let mut req = Request::builder()
                .uri("/check")
                .header(TAILSCALE_USER_LOGIN, "admin@example.com")
                .header("cf-access-jwt-assertion", "forged")
                .body(Body::empty())
                .unwrap();
            if let Some(addr) = peer {
                req.extensions_mut().insert(ConnectInfo(*addr));
            }
            let res = app.oneshot(req).await.unwrap();
            let bytes = axum::body::to_bytes(res.into_body(), 1 << 16)
                .await
                .unwrap();
            assert_eq!(
                std::str::from_utf8(&bytes).unwrap(),
                "denied:false:false",
                "case {label}"
            );
        }
    }

    #[tokio::test]
    async fn tailscale_serve_denies_when_listener_is_not_loopback_only() {
        let listen: SocketAddr = "0.0.0.0:8080".parse().unwrap();
        let peer: SocketAddr = "127.0.0.1:54321".parse().unwrap();
        let app = Router::new()
            .route("/check", get(echo_headers_and_verdict))
            .layer(ProxyIdentityLayer::new(TailscaleServe::from_listen_addr(
                listen,
            )));

        let mut req = Request::builder()
            .uri("/check")
            .header(TAILSCALE_USER_LOGIN, "alice@example.com")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));

        let res = app.oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 16)
            .await
            .unwrap();
        assert_eq!(std::str::from_utf8(&bytes).unwrap(), "denied:false:false");
    }

    #[tokio::test]
    async fn tailscale_serve_denies_missing_blank_or_invalid_login_on_loopback() {
        async fn check(req: Request<Body>) -> String {
            let has_spoofable = SPOOFABLE_IDENTITY_HEADERS
                .iter()
                .any(|name| req.headers().contains_key(*name));
            assert!(!has_spoofable, "spoofable headers were not stripped");
            match req.extensions().get::<Verdict>() {
                Some(Verdict::Denied(reason)) => reason.clone(),
                other => panic!("expected Denied, got {other:?}"),
            }
        }

        let listen: SocketAddr = "127.0.0.1:8080".parse().unwrap();
        let peer: SocketAddr = "127.0.0.1:54321".parse().unwrap();
        let provider = TailscaleServe::from_listen_addr(listen);
        let alice = HeaderValue::from_static("Alice");
        let blank = HeaderValue::from_static("   ");
        let non_utf8 = HeaderValue::from_bytes(b"\xff").unwrap();
        let cases = [
            ("missing login", TAILSCALE_USER_NAME, alice),
            ("blank login", TAILSCALE_USER_LOGIN, blank),
            ("non-utf8 login", TAILSCALE_USER_LOGIN, non_utf8),
        ];

        for (label, name, value) in cases {
            let app = Router::new()
                .route("/check", get(check))
                .layer(ProxyIdentityLayer::new(provider));
            let mut req = Request::builder()
                .uri("/check")
                .header(name, value)
                .header("cf-access-jwt-assertion", "forged")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(peer));

            let res = app.oneshot(req).await.unwrap();
            let bytes = axum::body::to_bytes(res.into_body(), 1 << 16)
                .await
                .unwrap();
            let reason = std::str::from_utf8(&bytes).unwrap();
            let expected = "tailscale-user-login";
            assert!(reason.contains(expected), "{label}: {reason}");
        }
    }

    #[test]
    fn matches_is_exact_whole_address_lowercase_only() {
        let id = VerifiedProxyIdentity {
            provider: "tailscale-serve".to_owned(),
            kind: IdentityKind::User,
            subject: "Alice@Example.COM".to_owned(),
            email: Some("Alice@Example.COM".to_owned()),
            name: Some("Alice".to_owned()),
        };

        let cases = [
            ("alice@example.com", true),
            ("ALICE@EXAMPLE.COM", true),
            ("alice+tag@example.com", false),
            ("a.lice@example.com", false),
            ("alice@example.org", false),
            (" alice@example.com", false),
            ("", false),
        ];
        for (candidate, expected) in cases {
            assert_eq!(id.matches(candidate), expected, "candidate {candidate:?}");
        }

        let no_email = VerifiedProxyIdentity { email: None, ..id };
        assert!(!no_email.matches("alice@example.com"));
    }
}
