//! One tile (PICK-04 to PICK-07), drawn as the GNOME Shell extension draws
//! it (frontends/gnome-shell/picker-view.js): the hotkey row, the icon with
//! its profile badge (PICK-06, the widget kit's `picker_icon`, BLK-04), the
//! name cut at the end, all tiles one width.

use adw::prelude::*;
use gtk::glib;
use serde_json::Value;
use wye_ui_model::picker::tiles::TileJson;

use crate::widgets::icon;

/// Padding inside a tile (02-picker.md, "At every size").
pub const PADDING: i32 = 6;

/// The tile name's font size relative to the panel's (`.wye-tile-name` in
/// style.css, KDE's small font).
const NAME_SCALE: f64 = 0.9;

/// What every tile of one request shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub icon: i32,
    /// The profile badge's size (PICK-11).
    pub badge: i32,
    /// Room under every icon for the part of a badge below it, when any
    /// tile has one, so the names stay in one line (PICK-06).
    pub badge_room: i32,
    /// Every tile's width (PICK-05).
    pub width: i32,
    pub show_names: bool,
    /// Whether any tile has a hotkey: then every tile keeps the row.
    pub hotkey_row: bool,
}

/// A tile's widgets the picker updates.
#[derive(Debug, Clone)]
pub struct Tile {
    pub root: gtk::Box,
}

impl Tile {
    /// The selected tile is tinted with the accent (PICK-07).
    pub fn set_selected(&self, selected: bool) {
        if selected {
            self.root.add_css_class("wye-selected");
        } else {
            self.root.remove_css_class("wye-selected");
        }
    }

    /// A tile that cannot open the held way is dimmed (PICK-14).
    pub fn set_dimmed(&self, dimmed: bool) {
        self.root.set_opacity(if dimmed { 0.35 } else { 1.0 });
    }
}

/// The width every tile gets (PICK-05): from the size's pitch up to twice
/// that, as wide as the longest name needs.
pub fn width(widest_name: i32, pitch: i32, show_names: bool) -> i32 {
    if !show_names {
        return pitch;
    }
    (widest_name + 2 * PADDING + 2).clamp(pitch, pitch * 2)
}

/// The natural width of `name` in the tile's name style, measured with the
/// font of `panel` (rooted, so its style applies).
pub fn name_width(panel: &impl IsA<gtk::Widget>, name: &str) -> i32 {
    let (width, _) = panel.as_ref().create_pango_layout(Some(name)).pixel_size();
    let scaled = (f64::from(width) * NAME_SCALE).ceil();
    #[allow(
        clippy::cast_possible_truncation,
        reason = "clamped to i32's range just before"
    )]
    let width = scaled.clamp(0.0, f64::from(i32::MAX)) as i32;
    width
}

/// The ellipsis a cut name ends with (PICK-05).
const ELLIPSIS: char = '…';

/// The characters of `text` as a reader sees them: a joined emoji or a letter
/// with its combining accents is one. `\X` is PCRE's grapheme cluster, and
/// the group makes the split return each.
fn graphemes(text: &str) -> Vec<String> {
    glib::Regex::split_simple(
        r"(\X)",
        text,
        glib::RegexCompileFlags::DEFAULT,
        glib::RegexMatchFlags::DEFAULT,
    )
    .iter()
    .filter(|part| !part.is_empty())
    .map(ToString::to_string)
    .collect()
}

/// PICK-05: `name` as it fits `room` pixels, by `width_of` (a text's width
/// in the name's style): whole, or the longest start of it that fits with
/// "…" right after its last whole character ([`graphemes`]). Pango's own cut
/// keeps a space before the ellipsis ("Work (Google …"); the Shell extension
/// and the KDE picker show "Work (Google…". With no room for any character,
/// "…" alone.
pub fn cut_name(name: &str, room: i32, width_of: impl Fn(&str) -> i32) -> String {
    if width_of(name) <= room {
        return name.to_owned();
    }
    let parts = graphemes(name);
    let cut = |kept: usize| {
        let start = parts[..kept].concat();
        format!("{}{ELLIPSIS}", start.trim_end())
    };
    let (mut low, mut high) = (0, parts.len());
    while low < high {
        let middle = (low + high).div_ceil(2);
        if width_of(&cut(middle)) <= room {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    cut(low)
}

/// The tile for `json`, its name shown as `name` (see [`cut_name`]), with
/// `badge` (`None` when PKS-04 is
/// off or the target has none). The name occupies one line within `layout`
/// and Pango elides it if it still exceeds the available width (PICK-05).
pub fn build(json: &TileJson, name: &str, badge: Option<&Value>, layout: &Layout) -> Tile {
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .width_request(layout.width)
        .build();
    root.add_css_class("wye-tile");
    root.update_property(&[gtk::accessible::Property::Label(&json.name)]);
    let hotkey = gtk::Label::builder()
        .label(if json.hotkey.is_empty() {
            " "
        } else {
            &json.hotkey
        })
        .visible(layout.hotkey_row)
        .build();
    hotkey.add_css_class("wye-tile-hotkey");
    root.append(&hotkey);
    let image = icon::picker_icon(&json.icon, badge, layout.icon, layout.badge);
    image.set_halign(gtk::Align::Center);
    image.set_margin_bottom(layout.badge_room);
    root.append(&image);
    let name = gtk::Label::builder()
        .label(name)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .single_line_mode(true)
        .build();
    name.add_css_class("wye-tile-name");
    let clamp = adw::Clamp::builder()
        .maximum_size(layout.width - 2 * PADDING)
        .tightening_threshold(layout.width - 2 * PADDING)
        .child(&name)
        .visible(layout.show_names)
        .build();
    root.append(&clamp);
    Tile { root }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_are_as_wide_as_the_longest_name_within_two_pitches() {
        // PICK-05.
        assert_eq!(width(10, 48, true), 48);
        assert_eq!(width(60, 48, true), 60 + 2 * PADDING + 2);
        assert_eq!(width(400, 48, true), 96);
        assert_eq!(width(400, 48, false), 48);
    }

    #[test]
    fn a_cut_name_ends_with_the_ellipsis_after_its_last_letter() {
        // PICK-05: one pixel per character, the ellipsis included.
        let width_of = |text: &str| i32::try_from(text.chars().count()).unwrap_or(i32::MAX);
        assert_eq!(cut_name("Firefox", 10, width_of), "Firefox");
        assert_eq!(
            cut_name("Work (Google Chrome)", 14, width_of),
            "Work (Google…"
        );
        assert_eq!(
            cut_name("Work (Google Chrome)", 13, width_of),
            "Work (Google…"
        );
        assert_eq!(cut_name("Brave Web Browser", 10, width_of), "Brave Web…");
        assert_eq!(cut_name("Zürich Ünïcode", 4, width_of), "Zür…");
        assert_eq!(cut_name("Long", 0, width_of), "…");
    }

    #[test]
    fn pick_05_a_cut_name_never_ends_inside_a_character() {
        let code_point_count = |text: &str| i32::try_from(text.chars().count()).unwrap_or(i32::MAX);
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        for room in 4..7 {
            assert_eq!(
                cut_name(&format!("Us{family}!"), room, code_point_count),
                "Us…"
            );
        }
        assert_eq!(
            cut_name(&format!("Us{family} home"), 8, code_point_count),
            format!("Us{family}…")
        );
        assert_eq!(cut_name("Cafe\u{301} Noir", 5, code_point_count), "Caf…");
        assert_eq!(
            cut_name("Cafe\u{301} Noir", 6, code_point_count),
            "Cafe\u{301}…"
        );
    }
}
