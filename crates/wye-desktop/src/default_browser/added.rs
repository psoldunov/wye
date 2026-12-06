//! `[Added Associations]` for the HTML types (DEF-07).
//!
//! Opting in registers an explicit association because Wye's desktop entry
//! does not claim HTML. Stopping removes the association and rewrites the
//! default lists Wye heads.

use wye_core::DesktopId;

use super::{DEFAULTS_GROUP, remove_key, set_keys};
use crate::keyfile;

const ADDED_GROUP: &str = "Added Associations";
const REMOVED_GROUP: &str = "Removed Associations";

/// Returns the explicit association for `id` and `mime` in generic MIME
/// list `text`, or no decision when neither association group mentions it.
pub(super) fn association(text: &str, mime: &str, id: &DesktopId) -> Option<bool> {
    let contains = |group| {
        listed(text, group, mime).is_some_and(|ids| ids.iter().any(|entry| names(entry, id)))
    };
    if contains(REMOVED_GROUP) {
        Some(false)
    } else {
        contains(ADDED_GROUP).then_some(true)
    }
}

/// Returns the first desktop ID allowed by `accept` among the explicit
/// additions for `mime` in the generic MIME list `text`.
pub(super) fn first_added(
    text: &str,
    mime: &str,
    accept: &impl Fn(&DesktopId) -> bool,
) -> Option<DesktopId> {
    listed(text, ADDED_GROUP, mime)?
        .into_iter()
        .filter_map(|entry| DesktopId::new(entry).ok())
        .find(accept)
}

/// `text` with `id` first in the `[Added Associations]` list of each of
/// `mimes`, once. Every other line is kept.
pub(super) fn associate(text: &str, mimes: &[&str], id: &DesktopId) -> String {
    let lists: Vec<(&str, String)> = mimes
        .iter()
        .map(|mime| {
            let entries = listed(text, ADDED_GROUP, mime).unwrap_or_default();
            let rest = entries
                .iter()
                .map(String::as_str)
                .filter(|entry| !names(entry, id));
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
        let entries = listed(&text, ADDED_GROUP, mime).unwrap_or_default();
        let rest = entries
            .iter()
            .map(String::as_str)
            .filter(|entry| !names(entry, id));
        let kept: Vec<_> = rest.collect();
        if kept.len() == entries.len() {
            text
        } else if kept.is_empty() {
            remove_key(&text, ADDED_GROUP, mime)
        } else {
            set_keys(&text, ADDED_GROUP, &[(mime, &joined(kept.into_iter()))])
        }
    })
}

/// A desktop-entry list value: each decoded entry is escaped and followed by `;`.
fn joined<'a>(entries: impl Iterator<Item = &'a str>) -> String {
    entries.fold(String::new(), |mut list, entry| {
        list.push_str(&escaped(entry));
        list.push(';');
        list
    })
}

/// Escapes a decoded desktop-entry list item so delimiters and whitespace
/// survive writing it as part of a list.
fn escaped(entry: &str) -> String {
    let mut result = String::new();
    for ch in entry.chars() {
        match ch {
            '\\' => result.push_str(r"\\"),
            ';' => result.push_str(r"\;"),
            ' ' => result.push_str(r"\s"),
            '\n' => result.push_str(r"\n"),
            '\t' => result.push_str(r"\t"),
            '\r' => result.push_str(r"\r"),
            _ => result.push(ch),
        }
    }
    result
}

/// Decodes the entries for `mime` in a `group` of `text`, if present.
fn listed(text: &str, group: &str, mime: &str) -> Option<Vec<String>> {
    keyfile::parse(text)
        .iter()
        .find(|section| section.name == group)?
        .get(mime)
        .map(keyfile::unescape_list)
}

/// True when the list entry `entry` names `id`.
fn names(entry: &str, id: &DesktopId) -> bool {
    DesktopId::new(entry).is_ok_and(|entry| entry == *id)
}

/// A `[Default Applications]` value for `handlers`: one app is written bare.
fn value(handlers: &[&str]) -> String {
    match handlers {
        [only] => escaped(only),
        several => joined(several.iter().copied()),
    }
}

/// The value that puts `id` first for `mime`, ahead of the other apps `text`
/// already lists for it.
pub(super) fn headed(text: &str, mime: &str, id: &DesktopId) -> String {
    let listed = listed(text, DEFAULTS_GROUP, mime).unwrap_or_default();
    let rest = listed
        .iter()
        .map(String::as_str)
        .filter(|entry| !names(entry, id));
    let handlers: Vec<&str> = std::iter::once(id.as_str()).chain(rest).collect();
    value(&handlers)
}

/// `text` with `wye` taken out of each `[Default Applications]` list of
/// `mimes` that hands the type to it: `wye` comes before every app eligible
/// for that type. The other apps keep their order. A list left empty is removed.
pub(super) fn hand_over(
    text: &str,
    wye: &DesktopId,
    mimes: &[&str],
    eligible: &impl Fn(&str, &DesktopId) -> bool,
) -> String {
    let heads = |mime, list: &[String]| {
        list.iter()
            .filter_map(|entry| DesktopId::new(entry.as_str()).ok())
            .find(|id| id == wye || eligible(mime, id))
            .is_some_and(|id| id == *wye)
    };
    mimes.iter().fold(text.to_owned(), |updated, mime| {
        let Some(list) = listed(text, DEFAULTS_GROUP, mime).filter(|list| heads(*mime, list))
        else {
            return updated;
        };
        let rest: Vec<&str> = list
            .iter()
            .map(String::as_str)
            .filter(|entry| !names(entry, wye))
            .collect();
        if rest.is_empty() {
            remove_key(&updated, DEFAULTS_GROUP, mime)
        } else {
            set_keys(&updated, DEFAULTS_GROUP, &[(mime, &value(&rest))])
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
        fx.system_entry(
            "firefox.desktop",
            "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\nMimeType=text/html;application/xhtml+xml;\n",
        );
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

    #[test]
    fn def_05_hand_over_keeps_the_users_own_order() {
        assert_eq!(
            hand_over(WYE_FIRST, &wye(), &HTML_TYPES, &|_, _| true),
            "[Default Applications]\nx-scheme-handler/https=dev.soldunov.wye.desktop\ntext/html=firefox.desktop;brave.desktop;\nimage/png=dev.soldunov.wye.desktop\n"
        );
    }

    #[test]
    fn def_07_hand_over_leaves_a_list_wye_does_not_head() {
        let text = "[Default Applications]\n\
                    text/html=brave.desktop;dev.soldunov.wye.desktop;\n";
        assert_eq!(hand_over(text, &wye(), &HTML_TYPES, &|_, _| true), text);
    }

    #[test]
    fn def_05_a_removed_app_ahead_of_wye_does_not_hide_it() {
        let text = "[Default Applications]\n\
                    text/html=removed.desktop;dev.soldunov.wye.desktop;firefox.desktop;\n";
        let installed = |_: &str, app: &DesktopId| *app != id("removed");
        assert_eq!(
            hand_over(text, &wye(), &HTML_TYPES, &installed),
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
