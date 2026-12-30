//! Property tests for the public pure functions: each test states an invariant and checks it over many generated
//! inputs. `proptest` shrinks a failing input to a minimal case and records it in `proptest-regressions/`, so a
//! failure reproduces.

use std::collections::HashMap;
use std::sync::Arc;

use keel::blob::{Area, BlobDigest, BlobKey, ByteRange, resolve_range};
use keel::clock::{Clock, FixedClock};
use keel::config::{Secret, env_or_file, first_set, validated_url};
use keel::delivery::{Caller, VersionTag};
use keel::guard::AllowedHosts;
use keel::ids::{Uuid, parse_id};
use keel::proxy_identity::{IdentityKind, VerifiedProxyIdentity};
use keel::telemetry::{REQUEST_ID_MAX, request_id, request_id_from};
use keel::window::FixedWindows;
use proptest::prelude::*;
use time::{Duration, OffsetDateTime};

/// Characters that stress the URL and host parsers: delimiters, whitespace, controls, case, non-ASCII.
const NASTY: &str = "aBz09:/@?#.-_ \t\n\0é日[]htps";
/// A regex character class of plain host-like characters.
const PLAIN: &str = "[abZ07._xQ-]";

/// Up to `max` characters from the `NASTY` set.
fn nasty(max: usize) -> impl Strategy<Value = String> {
    proptest::collection::vec(
        proptest::sample::select(NASTY.chars().collect::<Vec<char>>()),
        0..=max,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

/// Up to `max` characters from the `PLAIN` set.
fn plain(max: usize) -> impl Strategy<Value = String> {
    proptest::string::string_regex(&format!("{PLAIN}{{0,{max}}}")).expect("valid regex")
}

fn lookup(map: HashMap<String, String>) -> impl Fn(&str) -> Option<String> {
    move |name| map.get(name).cloned()
}

proptest! {
    #[test]
    fn registry_round_trips_valid_names(name in nasty(20)) {
        use keel::demo_data::Registry;
        let set = name.as_str();
        prop_assert!(Registry::new([(set, 1), (set, 2)]).is_none());
        let registry = Registry::new([(set, 1)]);
        prop_assert_eq!(registry.is_some(), !set.trim().is_empty() && !set.contains('\0'));
        if let Some(registry) = registry {
            let (origin, value) = registry.get(set).expect("registered");
            prop_assert_eq!(origin.as_sql(), Some(set));
            prop_assert_eq!(*value, 1);
        }
    }

    #[test]
    fn demo_ids_preserve_the_set_key_boundary(name in nasty(20), key in nasty(20)) {
        use keel::demo_data::stable_id;
        prop_assert_ne!(stable_id(&format!("{name}a"), &key), stable_id(&name, &format!("a{key}")));
    }

    /// A blank id is no caller, and two ids share a tag only when they are the same.
    #[test]
    fn version_tags_keep_callers_apart(one in nasty(6), other in nasty(6), version in any::<u64>()) {
        let tag = |id| Caller::signed_in(id).map(|caller| VersionTag::new(caller, &[], version));
        prop_assert_eq!(tag(&one).is_none(), one.trim().is_empty());
        if let (Some(first), Some(second)) = (tag(&one), tag(&other)) {
            prop_assert_eq!(first == second, one == other);
            prop_assert_ne!(first, VersionTag::new(Caller::PUBLIC_SAME_FOR_EVERYONE, &[], version));
        }
    }

    /// Against a model without any sweeping: one window per key, starting with its first call.
    #[test]
    fn fixed_windows_count_like_one_window_per_key(
        limit in 0_usize..4,
        calls in proptest::collection::vec((0_u8..4, 0_i64..25), 1..60),
    ) {
        let length = Duration::seconds(60);
        let clock = FixedClock::new(OffsetDateTime::UNIX_EPOCH);
        let counted = FixedWindows::new(length, Arc::new(clock.clone()));
        let limited = FixedWindows::new(length, Arc::new(clock.clone()));
        let mut hits: HashMap<u8, (OffsetDateTime, usize)> = HashMap::new();
        let mut allowed: HashMap<u8, (OffsetDateTime, usize)> = HashMap::new();
        for (key, pause) in calls {
            clock.advance(Duration::seconds(pause));
            let now = clock.now();
            let hit = hits.entry(key).or_insert((now, 0));
            if now - hit.0 >= length {
                *hit = (now, 0);
            }
            hit.1 += 1;
            prop_assert_eq!(counted.hit(key), hit.1);

            let slot = allowed.entry(key).or_insert((now, 0));
            if now - slot.0 >= length {
                *slot = (now, 0);
            }
            let expected = if slot.1 < limit {
                slot.1 += 1;
                Ok(())
            } else {
                Err(slot.0 + length - now)
            };
            prop_assert_eq!(limited.within(key, limit), expected);
        }
    }

    #[test]
    fn every_version_7_uuid_reads_back_from_its_text(bits in any::<u128>()) {
        // Set the version nibble to 7 and the variant bits to `10`; the other 122 bits are free.
        let v7 = (bits & !(0xF_u128 << 76) & !(0b11_u128 << 62)) | (0x7_u128 << 76) | (0b10_u128 << 62);
        let id = Uuid::from_u128(v7);
        prop_assert_eq!(parse_id(&id.to_string()), Ok(id));
    }

    #[test]
    fn parse_id_never_panics_and_accepts_only_its_own_spelling(
        text in proptest::string::string_regex("[0-9a-fA-F{}g:é -]{34,38}").expect("valid regex"),
    ) {
        if let Ok(id) = parse_id(&text) {
            prop_assert_eq!(id.to_string(), text.to_ascii_lowercase());
        }
    }

    #[test]
    fn validated_url_never_panics_and_an_accepted_url_is_clean_and_stable(
        scheme in proptest::sample::select(vec!["https://", "http://", "HTTP://", "ftp://", ""]),
        rest in nasty(24),
    ) {
        let input = format!("{scheme}{rest}");
        let Ok(url) = validated_url(&input) else {
            return Ok(());
        };
        let text = url.as_str();
        prop_assert!(!text.ends_with('/'), "trailing slash kept: {text:?}");
        // An `@` in the path is legal; only the authority (the host) must be free of credentials.
        prop_assert!(!text.contains(['?', '#']) && !url.host().contains('@'), "{text:?}");
        prop_assert!(!text.chars().any(|c| c.is_whitespace() || c.is_control()), "{text:?}");
        prop_assert!(!url.host().is_empty(), "{text:?}");
        prop_assert!(text.contains(url.host()), "{text:?}");
        prop_assert_eq!(url.to_string(), text);
        // Idempotent: validating the normalised text gives the same value.
        let again = validated_url(text);
        prop_assert_eq!(again.as_ref(), Ok(&url), "not stable: {:?}", text);
    }

    #[test]
    fn validated_url_rejections_never_repeat_the_input(secret in plain(12)) {
        let input = format!("https://user:{secret}@{secret}.example/?token={secret}");
        let message = validated_url(&input).expect_err("credentials are refused");
        prop_assert!(secret.len() < 4 || !message.contains(&secret), "{message}");
    }

    #[test]
    fn request_id_is_always_safe_to_log_and_a_safe_client_value_is_kept(
        candidate in nasty(REQUEST_ID_MAX + 8),
        good in proptest::string::string_regex(&format!("[a-zA-Z0-9._-]{{1,{REQUEST_ID_MAX}}}"))
            .expect("valid regex"),
    ) {
        let id = request_id(Some(&candidate));
        prop_assert!((1..=REQUEST_ID_MAX).contains(&id.len()), "{id:?}");
        prop_assert!(
            id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')),
            "{id:?}"
        );
        prop_assert_eq!(request_id(Some(&good)), good);
    }

    #[test]
    fn request_id_from_never_panics_and_returns_a_safe_id(
        client_id in proptest::option::of(nasty(REQUEST_ID_MAX + 8)),
        traceparent in proptest::option::of(nasty(64)),
    ) {
        let id = request_id_from(client_id.as_deref(), traceparent.as_deref());
        prop_assert!((1..=REQUEST_ID_MAX).contains(&id.len()), "{id:?}");
        prop_assert!(
            id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')),
            "{id:?}"
        );
    }

    #[test]
    fn allowed_hosts_ignores_case_and_surrounding_space_and_an_empty_list_allows_all(
        name in proptest::string::string_regex(&format!("{PLAIN}{{1,12}}")).expect("valid regex"),
        flips in proptest::collection::vec(any::<bool>(), 12),
        port in 0_u32..65_536,
        anything in nasty(20),
    ) {
        let flip: String = name
            .chars()
            .zip(flips.iter().cycle())
            .map(|(c, up)| if *up { c.to_ascii_uppercase() } else { c })
            .collect();
        let padded = format!("  {flip}\t");
        let with_port = format!("{flip}:{port}");
        let prefixed = format!("x{flip}");
        let exact = AllowedHosts::new([name.as_str()]);
        prop_assert!(exact.allows(&flip), "{} vs {}", flip, name);
        prop_assert!(exact.allows(&padded));
        prop_assert!(!exact.allows(&with_port), "the port is part of the comparison");
        let by_name = AllowedHosts::new([name.as_str()]).ignore_port();
        prop_assert!(by_name.allows(&with_port));
        prop_assert!(by_name.allows(&flip));
        prop_assert!(!by_name.allows(&prefixed));
        prop_assert!(AllowedHosts::new(Vec::<String>::new()).allows(&anything));
    }

    #[test]
    fn first_set_returns_the_earliest_listed_name_that_is_set(present in proptest::collection::vec(any::<bool>(), 5)) {
        let all = ["A", "B", "C", "D", "E"];
        let set: HashMap<String, String> = all
            .iter()
            .zip(&present)
            .filter(|(_, on)| **on)
            .map(|(n, _)| ((*n).to_owned(), format!("v-{n}")))
            .collect();
        let get = lookup(set.clone());
        let expected = all.iter().find(|n| set.contains_key(**n));
        match (first_set(&get, &all), expected) {
            (Some((name, value)), Some(first)) => {
                prop_assert_eq!(name, *first);
                prop_assert_eq!(value, format!("v-{first}"));
            }
            (None, None) => {}
            (got, want) => prop_assert!(false, "{got:?} vs {want:?} for {set:?}"),
        }
    }

    #[test]
    fn env_or_file_value_cases_follow_the_truth_table_and_never_print_the_secret(
        value in plain(16),
        with_value in any::<bool>(),
        with_file in any::<bool>(),
    ) {
        let mut map = HashMap::new();
        if with_value {
            map.insert("KEY".to_owned(), value.clone());
        }
        if with_file {
            map.insert("KEY_FILE".to_owned(), "/nonexistent/keel-property-test".to_owned());
        }
        let got = env_or_file(&lookup(map), "KEY", false);
        match (with_value, with_file) {
            (false, false) => prop_assert!(got.expect("ok").is_none()),
            (true, false) => prop_assert_eq!(got.expect("ok").expect("some").into_inner(), value.clone()),
            (true, true) => {
                let err = got.expect_err("ambiguous");
                prop_assert_eq!(err.name(), "KEY");
            }
            (false, true) => {
                let err = got.expect_err("unreadable");
                prop_assert_eq!(err.name(), "KEY_FILE");
            }
        }
        let secret = Secret::new(value.clone());
        if value.len() >= 4 {
            let shown = format!("{secret:?}{secret}");
            prop_assert!(!shown.contains(&value));
        }
    }
}

#[test]
fn request_id_without_a_client_value_is_unique() {
    assert_ne!(
        request_id(None),
        request_id(None),
        "128 random bits collide"
    );
}

proptest! {
    #[test]
    fn verified_proxy_identity_matches_never_strips_plus_tags_or_dots(
        local in "[a-z0-9]{1,8}",
        tag in "[a-z0-9]{1,6}",
        domain in "[a-z0-9]{1,8}\\.[a-z]{2,4}",
    ) {
        let base = format!("{local}@{domain}");
        let with_tag = format!("{local}+{tag}@{domain}");
        let with_dot = format!("{local}.{tag}@{domain}");
        let id = VerifiedProxyIdentity {
            provider: "tailscale-serve".to_owned(),
            kind: IdentityKind::User,
            subject: base.clone(),
            email: Some(base.clone()),
            name: None,
        };
        prop_assert!(id.matches(&base));
        prop_assert!(id.matches(&base.to_ascii_uppercase()));
        prop_assert!(!id.matches(&with_tag));
        prop_assert!(!id.matches(&with_dot));
    }
}

proptest! {
    #[test]
    fn a_resolved_range_is_never_empty_and_stays_inside_the_blob(
        first: u64, last: u64, size: u64, kind in 0..3_u8,
    ) {
        let range = match kind {
            0 => ByteRange::From(first),
            1 => ByteRange::Inclusive { first, last },
            _ => ByteRange::Suffix(first),
        };
        if let Ok(got) = resolve_range(Some(range), size) {
            prop_assert!(got.start < got.end && got.end <= size);
        }
    }

    #[test]
    fn an_accepted_key_reads_back_and_never_leaves_its_area(text in "\\PC{0,40}|[a-z./_]{0,40}") {
        for area in Area::ALL {
            if let Ok(key) = BlobKey::new(area, &text) {
                prop_assert_eq!(key.area(), area);
                prop_assert!(key.as_str().split('/').all(|s| !matches!(s, "" | "." | "..")));
                prop_assert_eq!(&key.as_str().parse::<BlobKey>().expect("key"), &key);
            }
        }
    }

    #[test]
    fn a_digest_reads_back_from_its_text(bytes: Vec<u8>) {
        let digest = BlobDigest::of(&bytes);
        prop_assert_eq!(digest.to_string().parse::<BlobDigest>().expect("digest"), digest);
        prop_assert_eq!(BlobKey::published(&digest).area(), Area::Published);
    }
}
