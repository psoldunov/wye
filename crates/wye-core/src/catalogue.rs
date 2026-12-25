//! The web app catalogue behind the Apps page and the pipeline's built-in
//! rules (APP-07, PIPE-08).

use serde::Deserialize;
use url::Url;

use crate::host::{host_is, host_matches};
use crate::sign_in::is_sign_in_page;
use crate::target::DesktopId;

const SHIPPED: &str = include_str!("../../../data/services.toml");

/// How a link is handed to the service's own desktop app (LAUNCH-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HandOver {
    /// Pass the `https` link unchanged.
    #[default]
    PassThrough,
    /// `open.spotify.com/track/<id>` becomes `spotify:track:<id>`.
    SpotifyUri,
    /// `steam://openurl/<link>`.
    SteamOpenurl,
}

impl HandOver {
    /// The link to give the desktop app.
    #[must_use]
    pub fn apply(self, url: &Url) -> String {
        match self {
            Self::PassThrough => url.to_string(),
            Self::SpotifyUri => spotify_uri(url).unwrap_or_else(|| url.to_string()),
            Self::SteamOpenurl => format!("steam://openurl/{url}"),
        }
    }
}

fn spotify_uri(url: &Url) -> Option<String> {
    const KINDS: [&str; 6] = ["track", "album", "artist", "playlist", "episode", "show"];
    let mut segments = url.path_segments()?.filter(|s| !s.is_empty()).peekable();
    // Localised links carry a leading "intl-de" style segment.
    if segments.peek().is_some_and(|s| s.starts_with("intl-")) {
        segments.next();
    }
    let kind = segments.next().filter(|k| KINDS.contains(k))?;
    let id = segments
        .next()
        .filter(|id| id.chars().all(|c| c.is_ascii_alphanumeric()))?;
    Some(format!("spotify:{kind}:{id}"))
}

/// One service in the catalogue.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct ServiceDefinition {
    pub id: String,
    pub name: String,
    hosts: Vec<String>,
    /// Path prefixes the entry is limited to; empty means every path.
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    app_hosts: Vec<String>,
    #[serde(default)]
    sign_in_paths: Vec<String>,
    #[serde(default)]
    web_paths: Vec<String>,
    #[serde(default)]
    web_root: bool,
    #[serde(default)]
    pub desktop_apps: Vec<DesktopId>,
    #[serde(default)]
    pub hand_over: HandOver,
}

impl ServiceDefinition {
    /// True when the host of `url` is one of the service's `hosts` or a
    /// subdomain of one and, when the entry lists `paths`, its path is under
    /// one of them (APP-07).
    #[must_use]
    pub fn matches(&self, url: &Url) -> bool {
        let host = url.host_str().unwrap_or_default();
        self.hosts.iter().any(|h| host_matches(host, h))
            && (self.paths.is_empty()
                || self
                    .paths
                    .iter()
                    .any(|prefix| has_path_prefix(url.path(), prefix)))
    }

    /// True when the service's desktop app opens links on the host of `url`
    /// (APP-13): every host when the entry lists no `app-hosts`, otherwise
    /// only the hosts listed there, each compared exactly, so `notion.so`
    /// does not take `mail.notion.so`.
    #[must_use]
    pub fn app_opens_host(&self, url: &Url) -> bool {
        let host = url.host_str().unwrap_or_default();
        self.app_hosts.is_empty() || self.app_hosts.iter().any(|h| host_is(host, h))
    }

    /// True when `url` is a page of the service's website that its desktop
    /// app does not open (APP-14). `web-root` covers the exact path `/`,
    /// while `web-paths` covers prefixes, matched as `sign-in-paths` are.
    #[must_use]
    pub fn is_web_page(&self, url: &Url) -> bool {
        (self.web_root && url.path() == "/")
            || self
                .web_paths
                .iter()
                .any(|prefix| has_path_prefix(url.path(), prefix))
    }

    /// True when `url` is a sign-in or authorisation page of this service
    /// (DEF-09): one the generic detector [`is_sign_in_page`] recognises, or
    /// one under a `sign-in-paths` prefix. The catalogue lists only the
    /// routes the generic words miss, such as `ClickUp`'s `/api`. A prefix
    /// matches at a path segment boundary, ignoring ASCII case: `/api`
    /// matches `/api` and `/api/x` but not `/apis`; a prefix that ends in
    /// `/` is a plain prefix.
    #[must_use]
    pub fn is_sign_in(&self, url: &Url) -> bool {
        is_sign_in_page(url)
            || self
                .sign_in_paths
                .iter()
                .any(|prefix| has_path_prefix(url.path(), prefix))
    }

    /// True when `app` is this service's own desktop app.
    #[must_use]
    pub fn is_own_app(&self, app: &DesktopId) -> bool {
        self.desktop_apps.contains(app)
    }

    /// True when an installed app called `app_name` is this service's own
    /// desktop app by name (APP-12). The comparison ignores case and runs of
    /// spaces; a bracketed qualifier at the end of the service name may be
    /// left out, and one trailing "for Linux", "Desktop" or "Linux" on the
    /// app's name is ignored. A service with a translated hand-over never
    /// matches: only the apps the catalogue lists accept its links.
    #[must_use]
    pub fn owns_app_named(&self, app_name: &str) -> bool {
        if self.hand_over != HandOver::PassThrough {
            return false;
        }
        let service = normalise_name(&self.name);
        let service_candidates = [
            Some(service.as_str()),
            strip_bracketed_suffix(&service).filter(|short| !short.is_empty()),
        ];
        let app = normalise_name(app_name);
        let app_candidates = [Some(app.as_str()), strip_platform_suffix(&app)];
        app_candidates
            .into_iter()
            .flatten()
            .filter(|candidate| !candidate.is_empty())
            .any(|candidate| {
                service_candidates
                    .into_iter()
                    .flatten()
                    .any(|s| s == candidate)
            })
    }
}

/// Trimmed, lower-cased, with runs of whitespace collapsed to one space.
fn normalise_name(name: &str) -> String {
    name.split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// `"element (matrix)"` becomes `"element"`; `None` without a trailing
/// bracketed group.
fn strip_bracketed_suffix(name: &str) -> Option<&str> {
    let body = name.strip_suffix(')')?;
    let open = body.rfind('(')?;
    name.get(..open).map(str::trim)
}

/// The name without one trailing whole-word platform suffix (APP-12); the
/// suffix needs a leading space, so "Desktop" alone stays as it is.
fn strip_platform_suffix(name: &str) -> Option<&str> {
    const SUFFIXES: [&str; 3] = [" for linux", " desktop", " linux"];
    SUFFIXES
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .map(str::trim)
}

/// True when `path` starts with `prefix`, ignoring ASCII case, and the match
/// ends at a segment boundary unless `prefix` itself ends in `/`.
fn has_path_prefix(path: &str, prefix: &str) -> bool {
    let Some(head) = path.get(..prefix.len()) else {
        return false;
    };
    head.eq_ignore_ascii_case(prefix)
        && (prefix.ends_with('/')
            || path.len() == prefix.len()
            || path.as_bytes().get(prefix.len()) == Some(&b'/'))
}

/// The catalogue, sorted by service name (APP-03).
#[derive(Debug, Clone)]
pub struct ServiceCatalogue {
    services: Vec<ServiceDefinition>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogueFile {
    service: Vec<ServiceDefinition>,
}

impl ServiceCatalogue {
    /// The catalogue that ships with Wye.
    ///
    /// # Panics
    ///
    /// Panics if the embedded data file is malformed, which the unit tests
    /// rule out.
    #[must_use]
    #[expect(
        clippy::expect_used,
        reason = "embedded data is validated by unit tests"
    )]
    pub fn shipped() -> Self {
        let file: CatalogueFile = toml::from_str(SHIPPED).expect("data/services.toml is valid");
        let mut services = file.service;
        services.sort_by_cached_key(|s| s.name.to_lowercase());
        Self { services }
    }

    #[must_use]
    pub fn services(&self) -> &[ServiceDefinition] {
        &self.services
    }

    /// The ID of every service, in catalogue order, for checking the
    /// configuration's mappings against.
    #[must_use]
    pub fn ids(&self) -> Vec<&str> {
        self.services.iter().map(|s| s.id.as_str()).collect()
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&ServiceDefinition> {
        self.services.iter().find(|s| s.id == id)
    }

    /// Services whose URL patterns match the link, in catalogue order.
    pub fn matching<'a>(&'a self, url: &'a Url) -> impl Iterator<Item = &'a ServiceDefinition> {
        self.services.iter().filter(move |s| s.matches(url))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn url(link: &str) -> Url {
        Url::parse(link).unwrap()
    }

    #[test]
    fn shipped_catalogue_is_sorted_with_unique_ids() {
        let catalogue = ServiceCatalogue::shipped();
        let names: Vec<_> = catalogue
            .services()
            .iter()
            .map(|s| s.name.to_lowercase())
            .collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        let ids: HashSet<_> = catalogue.services().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids.len(), catalogue.services().len());
        // The services visible in the design (06-apps.md).
        for id in [
            "airtable",
            "amazon-chime",
            "around",
            "asana",
            "claude",
            "clickup",
            "discord",
            "figma",
            "front",
            "google-meet",
            "jitsi-meet",
            "linear",
        ] {
            assert!(catalogue.get(id).is_some(), "{id}");
        }
    }

    #[test]
    fn matching_by_host() {
        let catalogue = ServiceCatalogue::shipped();
        let ids = |link: &str| {
            let u = url(link);
            catalogue
                .matching(&u)
                .map(|s| s.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("https://meet.google.com/abc-defg-hij"), ["google-meet"]);
        assert_eq!(ids("https://us02web.zoom.us/j/123"), ["zoom"]);
        assert_eq!(ids("https://discord.gg/invite"), ["discord"]);
        assert_eq!(ids("https://google.com/"), [] as [String; 0]);
    }

    #[test]
    fn hand_over() {
        assert_eq!(
            HandOver::SpotifyUri.apply(&url(
                "https://open.spotify.com/intl-de/track/4uLU6hMCjMI75M1A2tKUQC?si=x"
            )),
            "spotify:track:4uLU6hMCjMI75M1A2tKUQC"
        );
        assert_eq!(
            HandOver::SpotifyUri.apply(&url("https://open.spotify.com/genre/x")),
            "https://open.spotify.com/genre/x"
        );
        assert_eq!(
            HandOver::SteamOpenurl.apply(&url("https://store.steampowered.com/app/1/")),
            "steam://openurl/https://store.steampowered.com/app/1/"
        );
        assert_eq!(
            HandOver::PassThrough.apply(&url("https://a.example/")),
            "https://a.example/"
        );
    }

    fn owns(service: &str, app_name: &str) -> bool {
        ServiceCatalogue::shipped()
            .get(service)
            .unwrap()
            .owns_app_named(app_name)
    }

    // APP-12
    #[test]
    fn app12_an_app_named_after_the_service_is_its_own_app() {
        for name in [
            "Claude",
            "claude",
            "  Claude ",
            "Claude Desktop",
            "Claude for Linux",
            "Claude Linux",
        ] {
            assert!(owns("claude", name), "{name:?}");
        }
        for name in ["Claude Code", "Clauder", "Desktop", ""] {
            assert!(!owns("claude", name), "{name:?}");
        }
    }

    // APP-12
    #[test]
    fn app12_a_bracketed_qualifier_of_the_service_name_may_be_left_out() {
        for name in ["Element", "Element (Matrix)", "Element Desktop"] {
            assert!(owns("element", name), "{name:?}");
        }
        assert!(!owns("linear", "Linear Algebra"));
    }

    // APP-12
    #[test]
    fn app12_a_translated_hand_over_finds_no_app_by_name() {
        assert!(!owns("spotify", "Spotify"));
        assert!(!owns("steam", "Steam"));
    }

    #[test]
    fn app_07_path_prefixes_limit_an_entry() {
        let entry = "id = \"x\"\nname = \"X\"\nhosts = [\"x.test\"]\npaths = [\"/work\"]\n";
        let service: ServiceDefinition = toml::from_str(entry).unwrap();
        for (path, inside) in [("/work/1", true), ("/workshop", false), ("/", false)] {
            let link = url(&format!("https://x.test{path}"));
            assert_eq!(service.matches(&link), inside, "{path}");
        }
    }

    fn service_with_sign_in_paths(paths: &[&str]) -> ServiceDefinition {
        let listed: Vec<String> = paths.iter().map(|p| format!("{p:?}")).collect();
        toml::from_str(&format!(
            "id = \"x\"\nname = \"X\"\nhosts = [\"x.test\"]\nsign-in-paths = [{}]\n",
            listed.join(", ")
        ))
        .unwrap()
    }

    // DEF-09
    #[test]
    fn sign_in_paths_match_at_a_segment_boundary_ignoring_case() {
        let service = service_with_sign_in_paths(&["/api", "/connect/"]);
        for link in [
            "https://x.test/api",
            "https://x.test/api/x",
            "https://x.test/API?client_id=x",
            "https://x.test/Api/",
            "https://x.test/connect/google",
            "https://x.test/login",
        ] {
            assert!(service.is_sign_in(&url(link)), "{link}");
        }
        for link in [
            "https://x.test/apis",
            "https://x.test/apiary/x",
            "https://x.test/v1/api",
            "https://x.test/connect",
            "https://x.test/",
        ] {
            assert!(!service.is_sign_in(&url(link)), "{link}");
        }
    }

    #[test]
    fn a_service_without_sign_in_paths_knows_only_the_generic_words() {
        let service = service_with_sign_in_paths(&[]);
        assert!(service.is_sign_in(&url("https://x.test/oauth/authorize")));
        assert!(!service.is_sign_in(&url("https://x.test/api")));
    }

    // DEF-09: each shipped service recognises its own sign-in pages.
    #[test]
    fn every_service_knows_its_sign_in_pages() {
        const PAGES: &[(&str, &str)] = &[
            (
                "figma",
                "https://www.figma.com/app_auth/6f4c/grant?desktop_protocol=figma",
            ),
            ("figma", "https://www.figma.com/login"),
            ("figma", "https://www.figma.com/oauth?client_id=x"),
            ("linear", "https://linear.app/login"),
            ("linear", "https://linear.app/oauth/authorize?client_id=x"),
            ("linear", "https://linear.app/auth/desktop-redirect"),
            ("slack", "https://slack.com/signin"),
            ("slack", "https://slack.com/oauth/v2/authorize?client_id=x"),
            ("slack", "https://slack.com/openid/connect/authorize"),
            ("slack", "https://acme.slack.com/sso/saml/start"),
            ("discord", "https://discord.com/login"),
            (
                "discord",
                "https://discord.com/oauth2/authorize?client_id=x",
            ),
            ("discord", "https://discord.com/api/oauth2/authorize"),
            ("zoom", "https://zoom.us/signin"),
            ("zoom", "https://zoom.us/oauth/authorize?client_id=x"),
            ("zoom", "https://acme.zoom.us/saml/login"),
            ("notion", "https://www.notion.so/login"),
            ("notion", "https://api.notion.com/v1/oauth/authorize"),
            ("asana", "https://app.asana.com/-/login"),
            ("asana", "https://app.asana.com/-/oauth_authorize"),
            ("airtable", "https://airtable.com/login"),
            ("airtable", "https://airtable.com/oauth2/v1/authorize"),
            ("claude", "https://claude.ai/login"),
            ("claude", "https://claude.ai/oauth/authorize?client_id=x"),
            ("clickup", "https://app.clickup.com/login"),
            (
                "clickup",
                "https://app.clickup.com/api?client_id=x&redirect_uri=y",
            ),
            ("front", "https://app.frontapp.com/signin"),
            ("front", "https://app.frontapp.com/oauth/authorize"),
            ("steam", "https://store.steampowered.com/login/"),
            ("steam", "https://steamcommunity.com/openid/login"),
            ("steam", "https://steamcommunity.com/login/home/"),
            ("webex", "https://signin.webex.com/collabs/auth"),
            (
                "webex",
                "https://idbroker.webex.com/idb/oauth2/v1/authorize",
            ),
            ("zulip", "https://zulipchat.com/login/"),
            ("zulip", "https://acme.zulipchat.com/accounts/login/"),
        ];
        let catalogue = ServiceCatalogue::shipped();
        for (id, link) in PAGES {
            let service = catalogue.get(id).unwrap_or_else(|| panic!("{id}"));
            let link = url(link);
            assert!(service.matches(&link), "{id} does not match {link}");
            assert!(service.is_sign_in(&link), "{id}: {link}");
        }
    }

    // APP-13
    #[test]
    fn app_hosts_are_compared_exactly() {
        let service: ServiceDefinition = toml::from_str(
            "id = \"x\"\nname = \"X\"\nhosts = [\"x.test\"]\n\
             app-hosts = [\"x.test\", \"www.x.test\"]\n",
        )
        .unwrap();
        for link in ["https://x.test/a", "https://WWW.x.test/a"] {
            assert!(service.app_opens_host(&url(link)), "{link}");
        }
        for link in ["https://api.x.test/a", "https://a.www.x.test/"] {
            assert!(service.matches(&url(link)), "{link}");
            assert!(!service.app_opens_host(&url(link)), "{link}");
        }
        let every_host = service_with_sign_in_paths(&[]);
        assert!(every_host.app_opens_host(&url("https://api.x.test/a")));
    }

    // APP-13: an app host outside the service's hosts would never apply.
    #[test]
    fn every_app_host_is_a_host_of_its_service() {
        for service in ServiceCatalogue::shipped().services() {
            for app_host in &service.app_hosts {
                assert!(
                    service.hosts.iter().any(|h| host_matches(app_host, h)),
                    "{}: {app_host}",
                    service.id
                );
            }
        }
    }

    // APP-13, DEF-09: a mapping to the Notion app takes only the pages the
    // app opens; the rest of Notion stays with the service, so a mapping to
    // a browser profile still takes it.
    #[test]
    fn the_notion_app_gets_only_notion_pages() {
        let catalogue = ServiceCatalogue::shipped();
        let notion = catalogue.get("notion").unwrap();
        let app_takes = |link: &str| {
            let link = url(link);
            notion.matches(&link) && notion.app_opens_host(&link) && !notion.is_sign_in(&link)
        };
        for link in [
            "https://www.notion.so/acme/Page-0123456789abcdef0123456789abcdef",
            "https://www.notion.so/0123456789abcdef0123456789abcdef",
            "https://notion.so/0123456789abcdef0123456789abcdef",
            "https://app.notion.com/p/acme/Page-0123456789abcdef0123456789abcdef",
            "https://www.notion.so/acme/Login-0123456789abcdef0123456789abcdef",
        ] {
            assert!(app_takes(link), "{link}");
        }
        for link in [
            "https://mcp.notion.com/authorize",
            "https://api.notion.com/v1/oauth/authorize",
            "https://www.notion.com/pricing",
            "https://developers.notion.com/",
            "https://calendar.notion.so/",
            "https://mail.notion.so/",
            "https://identity.notion.so/",
            "https://www.notion.so/install-integration?client_id=x",
            "https://www.notion.so/browser-session-handoff-to-desktop?x=1",
            "https://www.notion.so/loginwithemail?token=x",
            "https://www.notion.so/login",
            "https://www.notion.so/signup",
            "https://www.notion.so/logout",
            "https://www.notion.so/loginpasswordreset?token=x",
            "https://www.notion.so/native/oauth2callback",
        ] {
            assert!(notion.matches(&url(link)), "{link}");
            assert!(!app_takes(link), "{link}");
        }
    }

    // APP-14
    #[test]
    fn web_paths_match_at_a_segment_boundary_ignoring_case() {
        let service: ServiceDefinition = toml::from_str(
            "id = \"x\"\nname = \"X\"\nhosts = [\"x.test\"]\nweb-paths = [\"/docs\"]\n",
        )
        .unwrap();
        for link in [
            "https://x.test/docs",
            "https://x.test/docs/board-layout",
            "https://x.test/Docs/x#y",
        ] {
            assert!(service.is_web_page(&url(link)), "{link}");
        }
        for link in [
            "https://x.test/docsy",
            "https://x.test/acme/docs",
            "https://x.test/",
        ] {
            assert!(!service.is_web_page(&url(link)), "{link}");
        }
        assert!(!service_with_sign_in_paths(&[]).is_web_page(&url("https://x.test/docs")));
    }

    /// APP-14: the Linear app opens workspace pages and leaves the website to browsers.
    #[test]
    fn the_linear_app_gets_only_workspace_pages() {
        let catalogue = ServiceCatalogue::shipped();
        let linear = catalogue.get("linear").unwrap();
        for link in [
            "https://linear.app/docs/board-layout",
            "https://linear.app/docs/delete-archive-issues",
            "https://linear.app/changelog/2026-11-12-x",
            "https://linear.app/integrations/github",
            "https://linear.app/now/x",
            "https://linear.app/pricing",
            "https://linear.app/",
            "https://linear.app/?from=home#top",
        ] {
            let link = url(link);
            assert!(linear.matches(&link), "{link}");
            assert!(linear.is_web_page(&link), "{link}");
        }
        for link in [
            "https://linear.app/almost-always/issue/AA-137/login",
            "https://linear.app/acme/project/x-0123456789ab/overview",
            "https://linear.app/acme/view/x",
        ] {
            assert!(!linear.is_web_page(&url(link)), "{link}");
        }
    }

    // DEF-09: pages with content stay with the service's app.
    #[test]
    fn content_links_are_not_sign_in_pages() {
        let catalogue = ServiceCatalogue::shipped();
        for link in [
            "https://www.figma.com/design/YmWx/Artian?node-id=1",
            "https://www.figma.com/design/abc/Login",
            "https://linear.app/almost-always/issue/AA-137/login",
            "https://app.slack.com/client/T1/C2",
            "https://discord.com/channels/1/2",
            "https://discord.gg/abcdef",
            "https://us02web.zoom.us/j/123",
            "https://www.notion.so/acme/Login-0123456789abcdef",
            "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC",
            "https://store.steampowered.com/app/1/",
            "https://meet.google.com/abc-defg-hij",
            "https://app.clickup.com/9012/v/l/2",
        ] {
            let link = url(link);
            let services: Vec<_> = catalogue.matching(&link).collect();
            assert!(!services.is_empty(), "no service matches {link}");
            for service in services {
                assert!(!service.is_sign_in(&link), "{}: {link}", service.id);
            }
        }
    }
}
