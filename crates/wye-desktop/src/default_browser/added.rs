//! `[Added Associations]` for the HTML types (DEF-07).
//!
//! `KService` (Plasma) only honours a `[Default Applications]` entry for an
//! app associated with the type: one whose desktop entry lists it, or one
//! the user added under `[Added Associations]`. Wye's entry does not claim
//! HTML files, so opting in adds Wye there too, first in the list, and
//! stopping removes it again. The `[Default Applications]` lists Wye heads or
//! leaves are rewritten here too.

use wye_core::DesktopId;

use super::{DEFAULTS_GROUP, remove_key, set_keys};
use crate::keyfile;

const ADDED_GROUP: &str = "Added Associations";

/// `text` with `id` first in the `[Added Associations]` list of each of
/// `mimes`, once. Every other line is kept.
pub(super) fn associate(text: &str, mimes: &[&str], id: &DesktopId) -> String {
    let lists: Vec<(&str, String)> = mimes
        .iter()
        .map(|mime| {
            let rest = entries(text, mime).filter(|entry| *entry != id.as_str());
            let list = joined(std::iter::once(id.as_str()).chain(rest));
            (*mime, list)
        })
        .collect();
    let pairs: Vec<(&str, &str)> = lists
        .iter()
        .map(|(mime, list)| (*mime, list.as_str()))
        .collect();
    set_keys(text, ADDED_GROUP, &pairs)
}

/// `text` without `id` in the `[Added Associations]` lists of `mimes`; a
/// list left empty is removed.
pub(super) fn dissociate(text: &str, mimes: &[&str], id: &DesktopId) -> String {
    mimes.iter().fold(text.to_owned(), |text, mime| {
        if !entries(&text, mime).any(|entry| entry == id.as_str()) {
            return text;
        }
        let rest = joined(entries(&text, mime).filter(|entry| *entry != id.as_str()));
        if rest.is_empty() {
            remove_key(&text, ADDED_GROUP, mime)
        } else {
            set_keys(&text, ADDED_GROUP, &[(mime, &rest)])
        }
    })
}

/// A desktop-entry list value: each entry followed by `;`.
fn joined<'a>(entries: impl Iterator<Item = &'a str>) -> String {
    entries.fold(String::new(), |mut list, entry| {
        list.push_str(entry);
        list.push(';');
        list
    })
}

/// The apps `[Added Associations]` lists for `mime` in `text`.
fn entries<'a>(text: &'a str, mime: &str) -> impl Iterator<Item = &'a str> {
    let list = text
        .lines()
        .scan(false, |in_group, line| {
            let trimmed = line.trim();
            if let Some(name) = keyfile::group_header(trimmed) {
                *in_group = name == ADDED_GROUP;
                return Some(None);
            }
            Some(
                trimmed
                    .split_once('=')
                    .filter(|(key, _)| *in_group && key.trim_end() == mime)
                    .map(|(_, value)| value),
            )
        })
        .flatten()
        .last()
        .unwrap_or_default();
    list.split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
}

/// The apps `[Default Applications]` lists for `mime` in `text`.
fn defaults(text: &str, mime: &str) -> Option<Vec<String>> {
    keyfile::parse(text)
        .iter()
        .filter(|group| group.name == DEFAULTS_GROUP)
        .find_map(|group| group.get(mime).map(keyfile::unescape_list))
}

/// True when the list entry `entry` names `id`.
fn names(entry: &str, id: &DesktopId) -> bool {
    DesktopId::new(entry).is_ok_and(|entry| entry == *id)
}

/// A `[Default Applications]` value for `handlers`: one app is written bare.
fn value(handlers: &[&str]) -> String {
    match handlers {
        [only] => (*only).to_owned(),
        several => joined(several.iter().copied()),
    }
}

/// The value that puts `id` first for `mime`, ahead of the other apps `text`
/// already lists for it.
pub(super) fn headed(text: &str, mime: &str, id: &DesktopId) -> String {
    let listed = defaults(text, mime).unwrap_or_default();
    let rest = listed
        .iter()
        .map(String::as_str)
        .filter(|entry| !names(entry, id));
    let handlers: Vec<&str> = std::iter::once(id.as_str()).chain(rest).collect();
    value(&handlers)
}

/// `text` with `wye` taken out of each `[Default Applications]` list of
/// `mimes` that hands the type to it: `wye` comes before every `installed`
/// app. The other apps keep their order; `to` goes ahead of them, once, only
/// when none is `usable`. A list left empty is removed.
pub(super) fn hand_over(
    text: &str,
    wye: &DesktopId,
    mimes: &[&str],
    to: Option<&DesktopId>,
    installed: &impl Fn(&DesktopId) -> bool,
    usable: &impl Fn(&DesktopId) -> bool,
) -> String {
    let heads = |list: &[String]| {
        list.iter()
            .filter_map(|entry| DesktopId::new(entry.as_str()).ok())
            .find(|id| id == wye || installed(id))
            .is_some_and(|id| id == *wye)
    };
    mimes.iter().fold(text.to_owned(), |updated, mime| {
        let Some(list) = defaults(text, mime).filter(|list| heads(list)) else {
            return updated;
        };
        let rest: Vec<&str> = list
            .iter()
            .map(String::as_str)
            .filter(|entry| !names(entry, wye))
            .collect();
        let enough = rest
            .iter()
            .any(|entry| DesktopId::new(*entry).is_ok_and(|id| usable(&id)));
        let handlers: Vec<&str> = match to.filter(|_| !enough) {
            Some(to) => std::iter::once(to.as_str())
                .chain(rest.iter().copied().filter(|entry| !names(entry, to)))
                .collect(),
            None => rest,
        };
        if handlers.is_empty() {
            remove_key(&updated, DEFAULTS_GROUP, mime)
        } else {
            set_keys(&updated, DEFAULTS_GROUP, &[(mime, &value(&handlers))])
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::default_browser::HTML_TYPES;
    use crate::default_browser::registration::release_html;
    use crate::test_support::Fixture;

    fn wye() -> DesktopId {
        DesktopId::new("dev.soldunov.wye.desktop").expect("id")
    }

    #[test]
    fn def_07_wye_is_added_first_once() {
        let text = "[Added Associations]\ntext/html=firefox.desktop;\n";
        let added = associate(text, &HTML_TYPES, &wye());
        assert_eq!(
            added,
            "[Added Associations]\ntext/html=dev.soldunov.wye.desktop;firefox.desktop;\n\
             application/xhtml+xml=dev.soldunov.wye.desktop;\n"
        );
        assert_eq!(associate(&added, &HTML_TYPES, &wye()), added, "once");
    }

    #[test]
    fn def_07_removing_wye_keeps_the_other_apps() {
        let text = "[Default Applications]\ntext/html=firefox.desktop\n\n\
                    [Added Associations]\ntext/html=dev.soldunov.wye.desktop;firefox.desktop;\n\
                    application/xhtml+xml=dev.soldunov.wye.desktop;\n";
        assert_eq!(
            dissociate(text, &HTML_TYPES, &wye()),
            "[Default Applications]\ntext/html=firefox.desktop\n\n\
             [Added Associations]\ntext/html=firefox.desktop;\n"
        );
    }

    fn id(value: &str) -> DesktopId {
        DesktopId::new(value).expect("id")
    }

    fn read(fx: &Fixture) -> String {
        std::fs::read_to_string(fx.path("home/.config/mimeapps.list")).expect("mimeapps.list")
    }

    const WYE_WITH_HTML: &str = "[Default Applications]\n\
        x-scheme-handler/http=dev.soldunov.wye.desktop\n\
        x-scheme-handler/https=dev.soldunov.wye.desktop\n\
        text/html=dev.soldunov.wye.desktop\n\
        application/xhtml+xml=dev.soldunov.wye.desktop\n\n\
        [Added Associations]\n\
        text/html=dev.soldunov.wye.desktop;firefox.desktop;\n\
        application/xhtml+xml=dev.soldunov.wye.desktop;\n";

    /// Releases Wye's HTML types from a user `mimeapps.list` holding `text`,
    /// handing them to `previous`; returns the list afterwards.
    fn released(text: &str, previous: Option<&str>) -> String {
        let fx = Fixture::new();
        fx.write("home/.config/mimeapps.list", text);
        release_html(&fx.xdg, &id("dev.soldunov.wye"), previous.map(id).as_ref())
            .expect("released");
        read(&fx)
    }

    /// DEF-07: the previous browser takes the HTML types back.
    #[test]
    fn def_07_html_goes_to_the_previous_browser() {
        assert_eq!(
            released(WYE_WITH_HTML, Some("firefox")),
            "[Default Applications]\n\
             x-scheme-handler/http=dev.soldunov.wye.desktop\n\
             x-scheme-handler/https=dev.soldunov.wye.desktop\n\
             text/html=firefox.desktop\n\
             application/xhtml+xml=firefox.desktop\n\n\
             [Added Associations]\n\
             text/html=firefox.desktop;\n"
        );
    }

    /// DEF-07: with nobody to hand them to, the HTML keys are removed.
    #[test]
    fn def_07_without_a_previous_browser_the_keys_go() {
        let text = released(WYE_WITH_HTML, None);
        assert!(!text.contains("dev.soldunov.wye.desktop;"), "{text}");
        assert!(!text.contains("text/html=dev"), "{text}");
        assert!(text.contains("x-scheme-handler/https=dev.soldunov.wye.desktop"));
    }

    const WYE_FIRST: &str = "[Default Applications]\n\
        x-scheme-handler/https=dev.soldunov.wye.desktop\n\
        text/html=dev.soldunov.wye.desktop;firefox.desktop;brave.desktop;\n\
        application/xhtml+xml=dev.soldunov.wye.desktop\n\
        image/png=dev.soldunov.wye.desktop\n";

    /// [`hand_over`] of the HTML types when every other app is usable.
    fn html(text: &str, to: Option<&DesktopId>) -> String {
        hand_over(text, &wye(), &HTML_TYPES, to, &|_| true, &|_| true)
    }

    #[test]
    fn def_07_hand_over_with_wye_only() {
        let text = "[Default Applications]\ntext/html=dev.soldunov.wye.desktop\n";
        assert_eq!(
            html(text, Some(&id("firefox"))),
            "[Default Applications]\ntext/html=firefox.desktop\n"
        );
        assert_eq!(html(text, None), "[Default Applications]\n");
    }

    #[test]
    fn def_05_hand_over_keeps_the_users_own_order() {
        assert_eq!(
            html(WYE_FIRST, Some(&id("chromium"))),
            "[Default Applications]\n\
             x-scheme-handler/https=dev.soldunov.wye.desktop\n\
             text/html=firefox.desktop;brave.desktop;\n\
             application/xhtml+xml=chromium.desktop\n\
             image/png=dev.soldunov.wye.desktop\n",
            "HTTP and other types are left alone"
        );
    }

    #[test]
    fn def_07_hand_over_names_the_fallback_once_when_nothing_listed_is_usable() {
        assert_eq!(
            hand_over(
                WYE_FIRST,
                &wye(),
                &HTML_TYPES,
                Some(&id("brave")),
                &|_| true,
                &|_| false
            ),
            "[Default Applications]\n\
             x-scheme-handler/https=dev.soldunov.wye.desktop\n\
             text/html=brave.desktop;firefox.desktop;\n\
             application/xhtml+xml=brave.desktop\n\
             image/png=dev.soldunov.wye.desktop\n"
        );
    }

    #[test]
    fn def_07_hand_over_to_nobody_leaves_the_fallbacks() {
        assert_eq!(
            html(WYE_FIRST, None),
            "[Default Applications]\n\
             x-scheme-handler/https=dev.soldunov.wye.desktop\n\
             text/html=firefox.desktop;brave.desktop;\n\
             image/png=dev.soldunov.wye.desktop\n"
        );
    }

    #[test]
    fn def_07_hand_over_leaves_a_list_wye_does_not_head() {
        let text = "[Default Applications]\n\
                    text/html=brave.desktop;dev.soldunov.wye.desktop;\n";
        assert_eq!(html(text, Some(&id("firefox"))), text);
    }

    #[test]
    fn def_05_a_removed_app_ahead_of_wye_does_not_hide_it() {
        let text = "[Default Applications]\n\
                    text/html=removed.desktop;dev.soldunov.wye.desktop;firefox.desktop;\n";
        let installed = |app: &DesktopId| *app != id("removed");
        assert_eq!(
            hand_over(text, &wye(), &HTML_TYPES, None, &installed, &installed),
            "[Default Applications]\ntext/html=removed.desktop;firefox.desktop;\n"
        );
    }

    /// DEF-07: an HTML default Wye never held is left alone.
    #[test]
    fn def_07_another_apps_html_default_stays() {
        let text = "[Default Applications]\ntext/html=brave.desktop\n";
        assert_eq!(released(text, Some("firefox")), text);
    }
}
