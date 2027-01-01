//! Configuration helpers: secrets that never print, `NAME` / `NAME_FILE` loading, deprecated-name fallback and
//! URL validation.
//!
//! Nothing here reads the process environment or the clock: every loader takes a lookup closure
//! (`&dyn Fn(&str) -> Option<String>`), so a test passes a map and production passes `|n| std::env::var(n).ok()`.

use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;

/// A configuration error. The message names the setting and never contains a secret value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    name: String,
    reason: String,
}

impl ConfigError {
    /// An error about the setting `name`; `reason` must be safe to log.
    #[must_use]
    pub fn new(name: &str, reason: &str) -> Self {
        Self {
            name: name.to_owned(),
            reason: reason.to_owned(),
        }
    }

    /// The setting the error is about.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name, self.reason)
    }
}

impl std::error::Error for ConfigError {}

/// A value that must never reach a log: `Debug` and `Display` print `Secret(..)`.
///
/// Put it in a config struct and `#[derive(Debug)]` on the struct stays safe.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret<T>(T);

impl<T> Secret<T> {
    /// Wrap `value`.
    #[must_use]
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// The wrapped value; the caller takes care not to print it.
    #[must_use]
    pub fn expose(&self) -> &T {
        &self.0
    }

    /// Unwrap the value.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// A secret from `NAME` or from the file named by `NAME_FILE`.
///
/// - Neither set: `Ok(None)`. Both set: an error (ambiguous). A file's contents are trimmed.
/// - An unreadable file is an error that names the setting, not the file contents.
/// - With `strict_perms` on unix, a key file readable by group or others (mode `& 0o077 != 0`) is refused.
///   On other platforms the flag has no effect.
///
/// # Errors
///
/// [`ConfigError`] in the cases above.
pub fn env_or_file(
    get: &dyn Fn(&str) -> Option<String>,
    name: &str,
    strict_perms: bool,
) -> Result<Option<Secret<String>>, ConfigError> {
    let file_name = format!("{name}_FILE");
    match (get(name), get(&file_name)) {
        (Some(_), Some(_)) => Err(ConfigError::new(
            name,
            "set both as a value and as a _FILE, use one",
        )),
        (Some(value), None) => Ok(Some(Secret::new(value))),
        (None, Some(path)) => read_secret_file(Path::new(&path), strict_perms)
            .map(|value| Some(Secret::new(value)))
            .map_err(|reason| ConfigError::new(&file_name, reason)),
        (None, None) => Ok(None),
    }
}

fn read_secret_file(path: &Path, strict_perms: bool) -> Result<String, &'static str> {
    // Opened once: the mode checked is the one of the file that is read.
    let mut file = File::open(path).map_err(|_| "cannot read the file")?;
    #[cfg(unix)]
    if strict_perms {
        use std::os::unix::fs::PermissionsExt;
        let meta = file.metadata().map_err(|_| "cannot read the file")?;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err("the file is readable by group or others (use mode 0600)");
        }
    }
    #[cfg(not(unix))]
    let _ = strict_perms;
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|_| "cannot read the file")?;
    Ok(text.trim().to_owned())
}

/// The first of `names` that is set, with the name used: `(name, value)`.
///
/// List the current name first and the deprecated ones after it; when the returned name is not the first, the
/// caller warns that it is deprecated.
#[must_use]
pub fn first_set(get: &dyn Fn(&str) -> Option<String>, names: &[&str]) -> Option<(String, String)> {
    names
        .iter()
        .find_map(|name| get(name).map(|value| ((*name).to_owned(), value)))
}

/// An absolute `http` or `https` URL without credentials, query or fragment.
///
/// Checked textually (no URL parser dependency): the scheme, a non-empty host with an optional port and no
/// whitespace. A trailing `/` is dropped so `as_str()` joins cleanly with a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpUrl {
    text: String,
    https: bool,
    host: String,
}

impl HttpUrl {
    /// The URL without a trailing slash.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Is the scheme `https`?
    #[must_use]
    pub fn is_https(&self) -> bool {
        self.https
    }

    /// The host (with its port when one is given), as written.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }
}

impl fmt::Display for HttpUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Validate `text` as an [`HttpUrl`].
///
/// # Errors
///
/// A message (safe to show: it never repeats the input, which could hold credentials) when the URL is not
/// absolute `http(s)`, has no host, contains whitespace or credentials (`user:pass@`), or has a query or fragment.
pub fn validated_url(text: &str) -> Result<HttpUrl, &'static str> {
    let text = text.trim();
    let (https, rest) = if let Some(rest) = strip_scheme(text, "https://") {
        (true, rest)
    } else if let Some(rest) = strip_scheme(text, "http://") {
        (false, rest)
    } else {
        return Err("must be an absolute http or https URL");
    };
    if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("must not contain whitespace");
    }
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() {
        return Err("must have a host");
    }
    if authority.contains('@') {
        return Err("must not contain credentials");
    }
    if !is_host_and_port(authority) {
        return Err("must have a host name and, when given, a port from 0 to 65535");
    }
    if rest.contains(['?', '#']) {
        return Err("must not contain a query or a fragment");
    }
    Ok(HttpUrl {
        text: text.trim_end_matches('/').to_owned(),
        https,
        host: authority.to_owned(),
    })
}

/// `host`, `host:port` or `[ipv6]:port`. An empty port is allowed, as in the URL standard.
fn is_host_and_port(authority: &str) -> bool {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return false;
        };
        match after.strip_prefix(':') {
            Some(port) => (host, port),
            None if after.is_empty() => (host, ""),
            None => return false,
        }
    } else {
        let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
        (host, port)
    };
    // A browser reads a backslash as `/`, so the host would be another one.
    !host.is_empty()
        && !authority.contains('\\')
        && port.bytes().all(|b| b.is_ascii_digit())
        && (port.is_empty() || port.parse::<u16>().is_ok())
}

fn strip_scheme<'a>(text: &'a str, scheme: &str) -> Option<&'a str> {
    let head = text.get(..scheme.len())?;
    head.eq_ignore_ascii_case(scheme)
        .then(|| &text[scheme.len()..])
}
