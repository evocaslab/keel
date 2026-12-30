# User stories: keel

Reviewed against the code on 2026-12-23.

One entry per goal a service developer reaches with keel, the Given/When/Then lines that confirm it, and the test in
`tests/practices.rs` that proves it. Status: `built` (every line names a test that exists), `partial`, `planned`, `gap`.
The short table of the same goals, with the module and cargo feature of each, is [use-cases.md](use-cases.md).

## Index

| Id   | Goal                                                | Actor                   | Status |
| ---- | --------------------------------------------------- | ----------------------- | ------ |
| US-1 | inject the current time                             | service developer       | built  |
| US-2 | load a secret and validate a base URL               | service developer       | built  |
| US-3 | write a file a crash never leaves half written      | service developer       | built  |
| US-4 | stop cleanly on a signal with a bounded drain       | service developer       | built  |
| US-5 | set up logging and carry a safe request id          | service developer       | built  |
| US-6 | answer every error with one JSON body               | service developer       | built  |
| US-7 | expose liveness and readiness routes                | service developer       | built  |
| US-8 | refuse unknown hosts and cross-site writes          | service developer       | built  |
| US-9 | call another HTTP service with required timeouts    | service developer       | built  |
| US-10 | bound what traffic without a session can write     | service developer       | built  |
| US-11 | verify proxy-terminated identity and strip headers  | service developer       | built  |
| US-12 | keep uploads behind one store, within their cap     | service developer       | built  |

## US-1: inject the current time

```yaml
schema: 1
id: US-1
actor: service developer
goal: inject the current time
why: so that tests can set and advance time instead of reading the system clock
status: built
accept:
  - gwt: Given a fixed clock, when time is read twice, then it stands still until advanced and clones share it.
    test: a_fixed_clock_stands_still_until_advanced_and_clones_share_it
  - gwt: Given the system clock, when real time passes, then the clock moves with it.
    test: the_system_clock_moves_with_real_time
proof:
  cmd: cargo test --all-features
```

## US-2: load a secret and validate a base URL

```yaml
schema: 1
id: US-2
actor: service developer
goal: load a secret and validate a base URL
why: so that a secret never shows in a log and a bad URL fails at start
status: built
accept:
  - gwt: Given a secret, when it is printed or debug-formatted, then its value does not appear.
    test: a_secret_never_prints
  - gwt: Given NAME or NAME_FILE, when the secret is loaded, then it comes from the value or the trimmed file.
    test: a_secret_comes_from_the_value_or_a_trimmed_file
  - gwt: Given a key file others can read, when strict permissions are on, then loading is refused.
    test: strict_permissions_refuse_a_key_file_others_can_read
  - gwt: Given a base URL with credentials, a query or a fragment, when it is validated, then it is refused.
    test: a_url_must_be_absolute_http_without_credentials_query_or_fragment
proof:
  cmd: cargo test --all-features
```

## US-3: write a file a crash never leaves half written

```yaml
schema: 1
id: US-3
actor: service developer
goal: write a file a crash never leaves half written
why: so that readers see the old or the new content, never a mix
status: built
accept:
  - gwt: Given a target in a missing folder, when it is written, then the folders are created and the content replaced.
    test: a_write_creates_folders_and_replaces_the_old_content
  - gwt: Given a write that fails, when it ends, then the old file is kept and no temporary file is left.
    test: a_failed_write_leaves_the_old_file_and_no_temp_file
  - gwt: Given a private write, when it ends, then the file is 0600 in a 0700 folder.
    test: a_private_write_is_0600_in_a_0700_folder
proof:
  cmd: cargo test --all-features
```

## US-4: stop cleanly on a signal with a bounded drain

```yaml
schema: 1
id: US-4
actor: service developer
goal: stop cleanly on a signal with a bounded drain
why: so that a deploy or restart drops no request and never hangs
status: built
accept:
  - gwt: Given a running service, when SIGTERM arrives, then the shutdown future ends.
    test: sigterm_ends_the_shutdown_future
  - gwt: Given running work and a limit, when the drain runs, then it waits for the work but not past the limit.
    test: drain_waits_for_work_but_not_forever
proof:
  cmd: cargo test --all-features
```

## US-5: set up logging and carry a safe request id

```yaml
schema: 1
id: US-5
actor: service developer
goal: set up logging and carry a safe request id
why: so that logs are filtered by RUST_LOG and a request can be traced safely
status: built
accept:
  - gwt: Given a broken RUST_LOG, when logging starts, then the default filter is used.
    test: a_broken_rust_log_falls_back_to_the_default
  - gwt: Given a plain request id from the client, when it is read, then it is kept.
    test: a_plain_client_request_id_is_kept
  - gwt: Given an unsafe or missing request id, when it is read, then a random one replaces it.
    test: an_unsafe_or_missing_request_id_is_replaced_by_a_random_one
proof:
  cmd: cargo test --all-features
```

## US-6: answer every error with one JSON body

```yaml
schema: 1
id: US-6
actor: service developer
goal: answer every error with one JSON body
why: so that clients parse code, detail and fields and a 500 leaks nothing
status: built
accept:
  - gwt: Given an API error, when it is answered, then the body is code, detail and fields.
    test: the_error_body_is_code_detail_and_fields
  - gwt: Given an internal error, when it is answered, then its cause is not in the body.
    test: an_internal_error_never_leaks_its_cause
proof:
  cmd: cargo test --all-features
```

## US-7: expose liveness and readiness routes

```yaml
schema: 1
id: US-7
actor: service developer
goal: expose liveness and readiness routes
why: so that the orchestrator restarts a dead process and waits for a ready one
status: built
accept:
  - gwt: Given the liveness route, when it is called, then it answers ok, uncached, and checks nothing.
    test: liveness_is_ok_uncached_and_checks_nothing
  - gwt: Given a failing readiness check, when readiness is called, then it answers 503 and names the check.
    test: readiness_is_503_when_any_check_fails_and_names_it
proof:
  cmd: cargo test --all-features
```

## US-8: refuse unknown hosts and cross-site writes

```yaml
schema: 1
id: US-8
actor: service developer
goal: refuse unknown hosts and cross-site writes
why: so that the service is safe behind a proxy and in a browser
status: built
accept:
  - gwt: Given a host not in the allowed list, when a request arrives, then it gets 421 with the error body.
    test: another_host_gets_421_with_the_error_body
  - gwt: Given a cross-origin POST, when the CSRF guard runs, then it is refused with the error body.
    test: a_cross_origin_post_is_refused_with_the_error_body
  - gwt: Given a response, when the security headers layer runs, then the headers are present and never overwrite.
    test: security_headers_are_present_and_never_overwrite
proof:
  cmd: cargo test --all-features
```

## US-9: call another HTTP service with required timeouts

```yaml
schema: 1
id: US-9
actor: service developer
goal: call another HTTP service with required timeouts
why: so that one slow upstream never blocks the service
status: built
accept:
  - gwt: Given a client with a total timeout, when the upstream is slow, then the timeout is enforced.
    test: the_total_timeout_is_enforced
  - gwt: Given a failed request, when its error is logged, then it carries no URL.
    test: a_logged_error_carries_no_url
  - gwt: Given a default client, when the upstream redirects, then the redirect is not followed.
    test: a_redirect_is_not_followed_by_default
  - gwt: Given same-origin redirects allowed, when the upstream redirects elsewhere, then only the same origin is followed.
    test: allowed_redirects_stay_on_the_same_origin
  - gwt: Given a body limit, when the body is longer, then it is refused.
    test: an_oversized_body_is_refused
proof:
  cmd: cargo test --all-features
```

## US-10: bound what traffic without a session can write

```yaml
schema: 1
id: US-10
actor: service developer
goal: bound what traffic without a session can write
why: so that a flood of requests fills neither the database nor the log
status: built
accept:
  - gwt: Given a window, when a key is counted, then the count is per key and starts again after the window.
    test: hits_are_counted_per_key_and_start_again_when_the_window_ends
  - gwt: Given a full window, when another call arrives, then it is refused with the time left.
    test: a_full_window_refuses_with_the_time_left_and_refusals_do_not_extend_it
proof:
  cmd: cargo test --all-features
```

## US-11: verify proxy-terminated identity and strip spoofable headers

```yaml
schema: 1
id: US-11
actor: service developer
goal: verify proxy-terminated identity and strip spoofable headers
why: so that forged headers from untrusted peers are dropped before handlers read them
status: built
accept:
  - gwt: Given a request with spoofable identity headers, when StripIdentityHeadersLayer runs, then every spoofable header is removed.
    test: strip_layer_removes_every_spoofable_identity_header
  - gwt: Given Tailscale Serve headers from a loopback peer on a loopback listener, when ProxyIdentityLayer runs, then the identity is verified and the headers are stripped.
    test: tailscale_serve_accepts_loopback_peer_on_loopback_listener_and_strips_headers
  - gwt: Given Tailscale Serve headers from a non-loopback or missing peer, when ProxyIdentityLayer runs, then the verdict is Denied and forged headers are dropped.
    test: tailscale_serve_drops_forged_headers_from_non_loopback_or_missing_peer
  - gwt: Given a VerifiedProxyIdentity, when matches() is called, then only an exact whole-address lowercase match succeeds.
    test: matches_is_exact_whole_address_lowercase_only
proof:
  cmd: cargo test --all-features
```

## US-12: keep uploads behind one store, within their cap

```yaml
schema: 1
id: US-12
actor: service developer
goal: keep uploads behind one store, within their cap
why: so that the store can change without the callers and an upload cannot fill the disk
status: built
accept:
  - gwt: Given a name that would leave its area, when a key is built from it, then it is refused.
    test: a_key_cannot_leave_its_area
  - gwt: Given a body over its cap, when it is stored, then the put fails and nothing is stored.
    test: an_upload_over_the_cap_stores_nothing
proof:
  cmd: cargo test --all-features
```

## Retired

None.
