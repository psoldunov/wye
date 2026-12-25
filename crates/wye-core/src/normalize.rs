//! The normalised link that rules match against (RUL-15).
//!
//! Wye removes the scheme and a leading `www.` before matching, so users
//! write `github.com/org` rather than `https://www.github.com/org`. Host
//! comparison ignores case; the path, query and fragment keep theirs.
//! Patterns are normalised the way the `url` crate normalises links, so an
//! internationalised host, or a path or query written with characters the
//! crate encodes (`{`, `}`, `'`, non-ASCII), matches the link.

use url::Url;

/// A link prepared for matching: `host[:port]/path[?query][#fragment]`,
/// lowercase ASCII host without a trailing dot, no scheme, no leading
/// `www.`, no user info.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchUrl {
    text: String,
    host_len: usize,
}

impl MatchUrl {
    #[must_use]
    pub fn new(url: &Url) -> Self {
        let host = url.host_str().unwrap_or_default();
        // `github.com.` is the same host as `github.com`.
        let host = host.strip_suffix('.').unwrap_or(host);
        let host = strip_www(host);
        let mut text = String::with_capacity(url.as_str().len());
        text.push_str(host);
        if let Some(port) = url.port() {
            text.push(':');
            text.push_str(&port.to_string());
        }
        let host_len = text.len();
        text.push_str(url.path());
        if let Some(query) = url.query() {
            text.push('?');
            text.push_str(query);
        }
        if let Some(fragment) = url.fragment() {
            text.push('#');
            text.push_str(fragment);
        }
        Self { text, host_len }
    }

    /// The whole normalised link.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The path, query and fragment, as they follow the host and port.
    fn tail(&self) -> &str {
        self.text.get(self.host_len..).unwrap_or_default()
    }

    /// The host without port, lowercase, without `www.`.
    #[must_use]
    pub fn host(&self) -> &str {
        let host_and_port = self.text.get(..self.host_len).unwrap_or(&self.text);
        split_port(host_and_port).0
    }
}

/// Normalises a user-written pattern the same way as links: drops a scheme;
/// when the pattern starts with a host, converts that host to lowercase
/// ASCII (punycode) and drops a leading `www.`; the path, query and
/// fragment go through the `url` crate like a link's, so they encode the
/// same. A pattern that does not start with a host, such as `/pull/` or
/// `*ABC-*`, keeps its case.
///
/// A port is dropped only when it is the default of the scheme the pattern
/// names (`http://host:80`); without a scheme it stays as written.
#[must_use]
pub fn normalize_pattern(pattern: &str) -> String {
    let rest = strip_scheme(pattern.trim());
    let (host, tail) = split_host(rest);
    if starts_with_host(rest, host, tail) {
        let host = normalize_host(host, default_port(pattern));
        format!("{host}{}", normalize_tail(tail))
    } else {
        encode(rest)
    }
}

/// Normalises a "Contains" pattern: drops a scheme and a leading `www.`,
/// which links never carry (RUL-11), and percent-encodes like the `url`
/// crate for the characters that every part of a link encodes. Returns the
/// needle.
///
/// The needle may span the host and the path (`github.com/Org`), and it is
/// matched case-sensitively against the normalised link, whose host is
/// lowercase. A pattern with a scheme names its host, so that host is
/// lowercased (RUL-15); without a scheme the pattern may be any fragment and
/// keeps its case. The path always keeps its case.
///
/// # Remarks
///
/// A host that nothing follows may be cut short (`http://192.168`), so only
/// its case and its port are converted: the `url` crate would read it as a
/// whole address.
#[must_use]
pub fn normalize_contains(pattern: &str) -> String {
    let trimmed = pattern.trim();
    let rest = strip_scheme(trimmed);
    if rest == trimmed {
        return encode(strip_www(rest));
    }
    let (host, tail) = split_host(rest);
    if tail.is_empty() {
        let host = open_host(&host.to_ascii_lowercase(), default_port(trimmed));
        return encode(strip_www(&host));
    }
    let host = normalize_host(host, default_port(trimmed));
    format!("{host}{}", encode(tail))
}

/// Writes the port of `host`, a `host[:port]` that nothing follows, as a link
/// carries it (RUL-15): dropped when it equals `default_port`. An empty port
/// stays, because the text may be cut short before the number. Returns the
/// `host[:port]`.
fn open_host(host: &str, default_port: Option<u16>) -> String {
    match split_port(host) {
        (name, Some(port)) if !port.is_empty() => normalize_port(port, default_port)
            .map_or_else(|| name.to_owned(), |port| format!("{name}:{port}")),
        _ => host.to_owned(),
    }
}

/// The port links of the web scheme that `pattern` names never carry: 80 for
/// `http`, 443 for `https`. `None` for another scheme or none.
fn default_port(pattern: &str) -> Option<u16> {
    let (scheme, _) = pattern.trim().split_once("://")?;
    match scheme.to_ascii_lowercase().as_str() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

/// Splits a pattern after its scheme into the host part (up to the first
/// `/`, `?` or `#`) and the rest.
pub(crate) fn split_host(pattern: &str) -> (&str, &str) {
    pattern
        .find(['/', '?', '#'])
        .map_or((pattern, ""), |i| pattern.split_at(i))
}

/// Splits `host[:port]` into the host and the port, if any. IPv6 literals
/// keep their brackets, so a colon inside them is not a port separator.
pub(crate) fn split_port(host_and_port: &str) -> (&str, Option<&str>) {
    match host_and_port.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, Some(port)),
        _ => (host_and_port, None),
    }
}

/// Drops a leading `scheme://`.
#[must_use]
pub fn strip_scheme(pattern: &str) -> &str {
    pattern
        .split_once("://")
        .filter(|(scheme, _)| is_scheme(scheme))
        .map_or(pattern, |(_, rest)| rest)
}

/// Converts a host pattern (`host`, optionally with a port and `*`
/// wildcards) the way the `url` crate converts a link's host: IDNA to ASCII,
/// lowercase, no trailing dot, no leading `www.`. A port equal to
/// `default_port` is dropped; any other stays (RUL-15). Returns the converted
/// `host[:port]`.
pub(crate) fn normalize_host(host: &str, default_port: Option<u16>) -> String {
    let (name, port) = split_port(host);
    let ascii = if name.contains('*') {
        wildcard_name(name)
    } else {
        parsed_host(name).unwrap_or_else(|| name.to_lowercase())
    };
    let name = strip_www(ascii.strip_suffix('.').unwrap_or(&ascii));
    match port.and_then(|port| normalize_port(port, default_port)) {
        Some(port) => format!("{name}:{port}"),
        None => name.to_owned(),
    }
}

/// Converts a host `name` with `*` wildcards, which cannot go through the URL
/// parser: the labels without one are converted on their own (IDNA works
/// label by label). Returns the converted name.
fn wildcard_name(name: &str) -> String {
    name.split('.')
        .map(|label| {
            if label.contains('*') || label.is_ascii() {
                label.to_ascii_lowercase()
            } else {
                parsed_host(label).unwrap_or_else(|| label.to_lowercase())
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// Writes the typed `port` as a link carries it. Returns `None` for an empty
/// port or one equal to `default_port`; text that is not a port number, such
/// as `80*`, is kept.
fn normalize_port(port: &str, default_port: Option<u16>) -> Option<String> {
    match port.parse::<u16>() {
        Ok(number) => (Some(number) != default_port).then(|| number.to_string()),
        Err(_) => (!port.is_empty()).then(|| port.to_ascii_lowercase()),
    }
}

/// The host the `url` crate makes of `name`, a host without a port. `None`
/// when it is not a valid host.
fn parsed_host(name: &str) -> Option<String> {
    let url = Url::parse(&format!("https://{name}/")).ok()?;
    url.host_str().map(str::to_owned)
}

/// A pattern starts with a host when its first segment is followed by a
/// path, contains a dot or is an IPv6 literal. A first segment that starts
/// with `*` in a pattern without a `/` is a name fragment such as
/// `*README.md`, not a host.
fn starts_with_host(pattern: &str, host: &str, tail: &str) -> bool {
    !host.is_empty()
        && !is_wildcard_fragment(pattern, host)
        && (tail.starts_with('/') || host.contains('.') || host.starts_with('['))
}

/// Whether the first segment starts with `*` in a pattern without a `/`, so
/// it is either a name fragment (`*README.md`) or a host (`*.Example.com*`).
fn is_wildcard_fragment(pattern: &str, host: &str) -> bool {
    host.starts_with('*') && !pattern.contains('/')
}

/// For a `*.`-leading pattern without a `/`, such as `*.Example.com*`, the
/// pattern as it reads when the first segment is a host: lowercase ASCII
/// (punycode) and no leading `www.`. [`normalize_pattern`] keeps the case of
/// a name fragment like `*README.md`, so a wildcard matcher accepts the link
/// against both forms. `None` for any other pattern, including a fragment
/// whose `*` does not stand for whole labels (`*README.md`).
pub(crate) fn wildcard_host_form(pattern: &str) -> Option<String> {
    let rest = strip_scheme(pattern.trim());
    let (host, tail) = split_host(rest);
    (is_wildcard_fragment(rest, host) && host.starts_with("*.")).then(|| {
        let host = normalize_host(host, default_port(pattern));
        format!("{host}{}", normalize_tail(tail))
    })
}

/// Encodes the path, query and fragment of a pattern by making a link of
/// them and normalising it, so `{`, `}` and `'` encode exactly as in the
/// links they are matched against. `*` is kept by the parser in each part.
fn normalize_tail(tail: &str) -> String {
    if tail.is_empty() {
        return String::new();
    }
    Url::parse(&format!("https://placeholder.invalid{tail}")).map_or_else(
        |_| encode(tail),
        |url| MatchUrl::new(&url).tail().to_owned(),
    )
}

/// Percent-encodes what the `url` crate encodes in every part of a link:
/// non-ASCII characters, controls, space, `"`, `<` and `>`.
fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_graphic() && !matches!(c, '"' | '<' | '>') {
            encoded.push(c);
        } else {
            let mut buffer = [0; 4];
            for byte in c.encode_utf8(&mut buffer).bytes() {
                encoded.push('%');
                for nibble in [byte >> 4, byte & 0xF] {
                    let digit = char::from_digit(u32::from(nibble), 16);
                    encoded.extend(digit.map(|d| d.to_ascii_uppercase()));
                }
            }
        }
    }
    encoded
}

fn is_scheme(candidate: &str) -> bool {
    let mut chars = candidate.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Drops a leading `www.`, unless that would leave a single label
/// (`www.com` stays as it is).
fn strip_www(host: &str) -> &str {
    host.strip_prefix("www.")
        .filter(|rest| rest.contains('.'))
        .unwrap_or(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn norm(link: &str) -> MatchUrl {
        MatchUrl::new(&Url::parse(link).unwrap())
    }

    #[test]
    fn strips_scheme_and_www() {
        let m = norm("https://www.GitHub.com/Org/Repo?x=1#Top");
        assert_eq!(m.as_str(), "github.com/Org/Repo?x=1#Top");
        assert_eq!(m.host(), "github.com");
    }

    #[test]
    fn keeps_www_when_it_is_the_whole_name() {
        assert_eq!(norm("https://www.com/a").host(), "www.com");
        assert_eq!(normalize_pattern("www.com/a"), "www.com/a");
        assert_eq!(normalize_contains("www.com"), "www.com");
        assert_eq!(normalize_contains("www.github.com/x"), "github.com/x");
    }

    #[test]
    fn drops_a_trailing_dot_from_the_host() {
        let m = norm("https://github.com./x");
        assert_eq!(m.as_str(), "github.com/x");
        assert_eq!(m.host(), "github.com");
        assert_eq!(normalize_pattern("github.com./x"), "github.com/x");
    }

    #[test]
    fn keeps_explicit_port_and_drops_userinfo() {
        let m = norm("http://user:pw@localhost:8080/a");
        assert_eq!(m.as_str(), "localhost:8080/a");
        assert_eq!(m.host(), "localhost");
    }

    #[test]
    fn ipv6_host() {
        let m = norm("http://[::1]:3000/");
        assert_eq!(m.host(), "[::1]");
        assert_eq!(norm("http://[::1]/").host(), "[::1]");
    }

    #[test]
    fn pattern_normalisation() {
        assert_eq!(
            normalize_pattern("https://www.GitHub.com/Org"),
            "github.com/Org"
        );
        assert_eq!(
            normalize_pattern("Docs.Google.com/spreadsheets"),
            "docs.google.com/spreadsheets"
        );
        assert_eq!(normalize_pattern("/pull/"), "/pull/");
        assert_eq!(
            normalize_pattern("*.Atlassian.net/browse/*"),
            "*.atlassian.net/browse/*"
        );
        assert_eq!(normalize_pattern("*ABC-*"), "*ABC-*");
        assert_eq!(normalize_pattern("LocalHost:8080/x"), "localhost:8080/x");
    }

    #[test]
    fn a_wildcard_name_fragment_is_not_a_host() {
        assert_eq!(normalize_pattern("*README.md"), "*README.md");
        assert_eq!(normalize_pattern("*.Atlassian.net"), "*.Atlassian.net");
        assert_eq!(
            normalize_pattern("*.Atlassian.net/Browse/*"),
            "*.atlassian.net/Browse/*"
        );
    }

    #[test]
    fn a_wildcard_host_form_exists_only_for_a_star_dot_fragment() {
        assert_eq!(
            wildcard_host_form("*.Example.com*").as_deref(),
            Some("*.example.com*")
        );
        assert_eq!(
            wildcard_host_form("*.bücher.de*").as_deref(),
            Some("*.xn--bcher-kva.de*")
        );
        assert_eq!(wildcard_host_form("*README.md"), None);
        assert_eq!(wildcard_host_form("*ABC-*"), None);
        assert_eq!(wildcard_host_form("*.Example.com/*"), None);
        assert_eq!(wildcard_host_form("Example.com*"), None);
    }

    #[test]
    fn patterns_encode_like_links() {
        for link in [
            "https://a.example/x{1}",
            "https://a.example/?q=it's",
            "https://a.example/a`b?c=d#e{f}",
            "https://a.example/x y?z=1 2",
        ] {
            assert_eq!(normalize_pattern(link), norm(link).as_str(), "{link}");
        }
        assert_eq!(normalize_pattern("a.example/x{1}"), "a.example/x%7B1%7D");
        assert_eq!(normalize_pattern("a.example/*{1}"), "a.example/*%7B1%7D");
    }

    #[test]
    fn rul_15_a_port_is_dropped_only_as_the_default_of_the_named_scheme() {
        for link in [
            "http://example.test:443/tools",
            "https://example.test:80/tools",
            "http://example.test:80/tools",
            "https://example.test:443/tools",
        ] {
            assert_eq!(normalize_pattern(link), norm(link).as_str(), "{link}");
        }
        assert_eq!(
            normalize_pattern("example.test:443/tools"),
            "example.test:443/tools"
        );
        assert_eq!(
            normalize_pattern("http://*.example.test:80/"),
            "*.example.test/"
        );
    }

    #[test]
    fn rul_15_contains_lowercases_the_host_only_after_a_scheme() {
        assert_eq!(
            normalize_contains("https://WWW.GitHub.com/Org"),
            "github.com/Org"
        );
        assert_eq!(normalize_contains("https://GitHub.com"), "github.com");
        assert_eq!(normalize_contains("http://192.168"), "192.168");
        assert_eq!(
            normalize_contains("https://example.test:443"),
            "example.test"
        );
        assert_eq!(
            normalize_contains("http://example.test:443"),
            "example.test:443"
        );
        assert_eq!(
            normalize_contains("https://example.test:00443"),
            "example.test"
        );
        assert_eq!(
            normalize_contains("https://example.test:0081"),
            "example.test:81"
        );
        assert_eq!(normalize_contains("https://example.test:"), "example.test:");
        assert_eq!(normalize_contains("GitHub.com/Org"), "GitHub.com/Org");
    }

    #[test]
    fn a_pattern_without_a_path_gets_no_slash() {
        assert_eq!(normalize_pattern("github.com"), "github.com");
        assert_eq!(normalize_pattern("localhost:8080"), "localhost:8080");
    }

    #[test]
    fn patterns_convert_like_links() {
        let link = norm("https://bücher.de/wiki/Zürich");
        assert_eq!(normalize_pattern("Bücher.de/wiki/Zürich"), link.as_str());
        assert_eq!(normalize_pattern("*.bücher.de/*"), "*.xn--bcher-kva.de/*");
        assert_eq!(normalize_contains("/wiki/Zürich"), "/wiki/Z%C3%BCrich");
    }
}
