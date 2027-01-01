//! The limits and validators of the fields a service's records share: name, description, icon and colour.
//!
//! One limit per field, used by the database, the API and the form: a column's `CHECK` counts characters, as
//! `char_length` does, and a service's guard test compares its columns with these constants. The checks apply to a
//! value being written; stored values are not looked at.

use std::fmt;

use unicode_normalization::UnicodeNormalization;

/// The characters of a name, a title and a display name, at most.
pub const NAME_MAX: usize = 200;
/// The characters of a description, at most.
pub const DESCRIPTION_MAX: usize = 2000;
/// The characters of the name in `static:<name>`, at most.
pub const ICON_NAME_MAX: usize = 50;

/// Why a value was refused; the text repeats no input, so it can go into an answer and a log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid(pub &'static str);

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Invalid {}

/// A character that is not seen but changes what is seen: a direction control, a line separator, a zero-width space.
/// The two joiners (U+200C, U+200D) are not among them: some scripts and emoji need them.
const fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{061c}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
    )
}

/// One line of 1 to [`NAME_MAX`] characters.
///
/// # Errors
///
/// [`Invalid`] when the name is empty or only spaces, is longer, or has a control or hidden character.
pub fn check_name(name: &str) -> Result<(), Invalid> {
    if name.trim().is_empty() || name.chars().count() > NAME_MAX {
        return Err(Invalid("a name has 1 to 200 characters"));
    }
    if name.chars().any(|c| c.is_control() || hidden(c)) {
        return Err(Invalid("a name has no control characters"));
    }
    Ok(())
}

/// A name that is also offered as a file name: a name without slashes.
///
/// # Errors
///
/// [`Invalid`] when [`check_name`] refuses it or it has `/` or `\`.
pub fn check_document_name(name: &str) -> Result<(), Invalid> {
    if check_name(name).is_err() || name.contains(['/', '\\']) {
        return Err(Invalid(
            "a document name has 1 to 200 characters, without slashes or control characters",
        ));
    }
    Ok(())
}

/// What two names are compared by, so that names that differ only in case, width or spacing count as the same.
///
/// Compatibility forms are unfolded (NFKC), case is folded, the joiners are dropped and runs of spaces become one.
/// Store it beside the name under a unique index; show the name, never the key. It is not a check: validate the
/// name with [`check_name`]. A newer Unicode version can change the key of a rare character, so a service's guard
/// test rebuilds stored keys from their names.
#[must_use]
pub fn name_key(name: &str) -> String {
    let folded: String = name
        .chars()
        .filter(|c| !matches!(c, '\u{200c}' | '\u{200d}'))
        .nfkc()
        // Lower, upper, lower: the full folding of `ß`, `ẞ` and the final sigma without a table of our own.
        .flat_map(char::to_lowercase)
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .nfkc()
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The description as it is kept: line ends as LF, no trailing spaces, runs of blank lines as one, trimmed, so that
/// equal texts compare equal. Of the control characters only line ends and tabs stay.
///
/// # Errors
///
/// [`Invalid`] when what would be kept is longer than [`DESCRIPTION_MAX`] or has another control character.
pub fn description(text: &str) -> Result<String, Invalid> {
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    lines.dedup_by(|next, last| next.is_empty() && last.is_empty());
    let kept = lines.join("\n").trim().to_owned();
    if kept.chars().count() > DESCRIPTION_MAX {
        return Err(Invalid("a description has at most 2000 characters"));
    }
    if kept
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(Invalid("a description has no control characters"));
    }
    Ok(kept)
}

/// `static:<name>` with a name of `a-z 0-9 -`, or empty for none.
///
/// # Errors
///
/// [`Invalid`] for any other text.
pub fn check_icon(icon: &str) -> Result<(), Invalid> {
    let named = |name: &str| {
        (1..=ICON_NAME_MAX).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    if icon.is_empty() || icon.strip_prefix("static:").is_some_and(named) {
        return Ok(());
    }
    Err(Invalid("an icon is static:<name>"))
}

/// The colour as it is kept: `#rrggbb` in lower case, or empty for none.
///
/// # Errors
///
/// [`Invalid`] for any other text.
pub fn colour(text: &str) -> Result<String, Invalid> {
    let hex = |digits: &str| digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    if text.is_empty() || text.strip_prefix('#').is_some_and(hex) {
        return Ok(text.to_ascii_lowercase());
    }
    Err(Invalid("a colour is #rrggbb"))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn names() {
        let longest = "é".repeat(NAME_MAX);
        let too_long = "é".repeat(NAME_MAX + 1);
        for (name, kept) in [
            ("a", true),
            ("Склад №1 👩\u{200d}🔧", true),
            (longest.as_str(), true),
            (too_long.as_str(), false),
            ("", false),
            ("   ", false),
            ("a\nb", false),
            ("a\tb", false),
            ("a\0", false),
            ("a\u{9b}b", false),
            ("a\u{202e}b", false),
            ("a\u{2066}b", false),
            ("a\u{2028}b", false),
            ("a\u{200b}b", false),
        ] {
            assert_eq!(check_name(name).is_ok(), kept, "{name:?}");
        }
    }

    #[test]
    fn refusals_name_the_limit() {
        for (refused, limit) in [
            (check_name(""), NAME_MAX),
            (check_document_name(""), NAME_MAX),
            (
                description(&"a".repeat(DESCRIPTION_MAX + 1)).map(drop),
                DESCRIPTION_MAX,
            ),
        ] {
            let said = refused.map_err(|e| e.to_string());
            assert!(
                said.as_ref().is_err_and(|e| e.contains(&limit.to_string())),
                "{said:?}"
            );
        }
    }

    #[test]
    fn document_names() {
        for (name, kept) in [
            ("act.pdf", true),
            ("a/b", false),
            (r"a\b", false),
            ("a\nb", false),
            ("", false),
        ] {
            assert_eq!(check_document_name(name).is_ok(), kept, "{name:?}");
        }
    }

    #[test]
    fn keys() {
        for (one, other) in [
            ("Alpha", "alpha"),
            ("Alpha", "ａlpha"),
            ("STRASSE", "Straße"),
            ("STRAẞE", "strasse"),
            ("ΟΔΟΣ", "οδος"),
            ("Склад", "СКЛАД"),
            ("  a \u{a0} b ", "a b"),
            ("ab", "a\u{200d}b"),
            ("é", "e\u{301}"),
        ] {
            assert_eq!(name_key(one), name_key(other), "{one:?} {other:?}");
        }
        assert_ne!(name_key("a b"), name_key("ab"));
        assert_ne!(name_key("e"), name_key("é"));
    }

    proptest! {
        #[test]
        fn a_key_is_its_own_key(name in any::<String>()) {
            let key = name_key(&name);
            prop_assert_eq!(name_key(&key), key);
        }
    }

    #[test]
    fn descriptions() {
        let longest = "é".repeat(DESCRIPTION_MAX);
        let too_long = "é".repeat(DESCRIPTION_MAX + 1);
        for (text, kept) in [
            ("", Some("")),
            (" a \r\n\r\n\r\nb  \n", Some("a\n\nb")),
            ("a\tb", Some("a\tb")),
            (longest.as_str(), Some(longest.as_str())),
            (too_long.as_str(), None),
            ("a\0b", None),
            ("a\u{1b}[2J", None),
        ] {
            assert_eq!(description(text).ok().as_deref(), kept, "{text:?}");
        }
    }

    #[test]
    fn icons() {
        let longest = format!("static:{}", "a".repeat(ICON_NAME_MAX));
        let too_long = format!("static:{}", "a".repeat(ICON_NAME_MAX + 1));
        for (icon, kept) in [
            ("", true),
            ("static:star-2", true),
            (longest.as_str(), true),
            (too_long.as_str(), false),
            ("star", false),
            ("static:", false),
            ("static:Star", false),
            ("media:1", false),
        ] {
            assert_eq!(check_icon(icon).is_ok(), kept, "{icon:?}");
        }
    }

    #[test]
    fn colours() {
        for (text, kept) in [
            ("", Some("")),
            ("#AbCdEf", Some("#abcdef")),
            ("#012345", Some("#012345")),
            ("red", None),
            ("#fff", None),
            ("#+12345", None),
            ("#12345678", None),
            ("123456", None),
        ] {
            assert_eq!(colour(text).ok().as_deref(), kept, "{text:?}");
        }
    }
}
