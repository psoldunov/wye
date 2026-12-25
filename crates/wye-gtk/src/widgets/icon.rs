//! Icons the service reports for targets and apps (TGT-03, SHOWN-03): a
//! theme name or an absolute path, with an optional profile badge (a coloured
//! initial, or a small picture) at the bottom end.
//!
//! API:
//! - [`image`]`(source, size)`: a `GtkImage` for a theme name or a file; an
//!   empty source gives an empty image of the same size, so rows line up.
//! - [`target_icon`]`(source, badge, size)`: the image with the badge over
//!   it, as the target menu draws a profile.
//! - [`picker_icon`]`(source, badge, size, badge_size, light)`: the same with the
//!   picker's own badge size (PICK-06, PICK-11), overlapping the icon's
//!   lower-start corner by [`picker_badge_overhang`].
//!
//! A path arrives over the session bus, so the file is read off the GTK
//! thread, only a regular file and only so much of it, and its picture is
//! decoded from the bytes of that read; it shows up a moment after its widget.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use adw::prelude::*;
use gtk::gdk_pixbuf::Pixbuf;
use gtk::{gdk, gio, glib, pango};
use serde_json::Value;

use crate::settings::icon;

/// The icon of an app whose own icon the theme does not have.
pub const FALLBACK_APP_ICON: &str = "application-x-executable";

/// The largest icon or badge picture read: app icons and profile pictures are
/// far smaller.
const MAX_ICON_BYTES: u64 = 8 * 1024 * 1024;

/// A `GtkImage` of `size` pixels for `source` (theme name or path). An app
/// icon the current theme lacks (a Flatpak whose icon is not exported, an
/// uninstalled app) shows the generic program icon instead of the "missing
/// image" glyph, and so does a file that cannot be loaded.
#[must_use]
pub fn image(source: &str, size: i32) -> gtk::Image {
    let image = if icon::is_file(source) {
        file_image(source, size)
    } else if source.is_empty() {
        gtk::Image::new()
    } else {
        gtk::Image::from_icon_name(themed(source))
    };
    image.set_pixel_size(size);
    image
}

/// An image of the file `path` shown at `size` pixels, empty until
/// [`when_read`] answers.
fn file_image(path: &str, size: i32) -> gtk::Image {
    let image = gtk::Image::new();
    let weak = image.downgrade();
    when_read(path, move |bytes| {
        let Some(image) = weak.upgrade() else { return };
        let pixels = size.saturating_mul(image.scale_factor());
        match bytes.and_then(|bytes| sized(&bytes, pixels)) {
            Some(picture) => image.set_paintable(Some(&picture)),
            None => image.set_icon_name(Some(FALLBACK_APP_ICON)),
        }
    });
    image
}

/// The bytes of the icon file `path`: `None` unless it is a regular file (a
/// pipe or a device blocks or never ends) of at most [`MAX_ICON_BYTES`]. No
/// more than that is read, however the file grows meanwhile.
fn read_icon(path: &Path) -> Option<Vec<u8>> {
    std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    let file = std::fs::File::open(path).ok()?;
    file.metadata().ok().filter(std::fs::Metadata::is_file)?;
    let mut bytes = Vec::new();
    file.take(MAX_ICON_BYTES + 1).read_to_end(&mut bytes).ok()?;
    u64::try_from(bytes.len())
        .is_ok_and(|length| length <= MAX_ICON_BYTES)
        .then_some(bytes)
}

/// Run [`read_icon`] for `path` on a worker thread, so a stalled mount never
/// holds the main loop, then `show` on the GTK thread with what it read.
fn when_read(path: &str, show: impl FnOnce(Option<glib::Bytes>) + 'static) {
    let path = PathBuf::from(path);
    glib::spawn_future_local(async move {
        let bytes = gio::spawn_blocking(move || read_icon(&path))
            .await
            .ok()
            .flatten();
        show(bytes.map(glib::Bytes::from_owned));
    });
}

/// The icon in `bytes` decoded to fit `side` device pixels square, so a
/// vector icon is sharp at the size it is shown. `None` when no loader reads
/// it.
fn sized(bytes: &glib::Bytes, side: i32) -> Option<gdk::Texture> {
    let stream = gio::MemoryInputStream::from_bytes(bytes);
    let pixbuf =
        Pixbuf::from_stream_at_scale(&stream, side, side, true, gio::Cancellable::NONE).ok()?;
    let format = if pixbuf.has_alpha() {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    let stride = usize::try_from(pixbuf.rowstride()).ok()?;
    Some(
        gdk::MemoryTexture::new(
            pixbuf.width(),
            pixbuf.height(),
            format,
            &pixbuf.read_pixel_bytes(),
            stride,
        )
        .upcast(),
    )
}

/// `name`, or [`FALLBACK_APP_ICON`] for a full-colour icon the theme does
/// not have. Symbolic icons (Wye's own come from the `GResource`) are left
/// alone.
fn themed(name: &str) -> &str {
    if name.ends_with("-symbolic") {
        return name;
    }
    // GTK also draws a name through its symbolic variant
    // (`utilities-terminal` as `utilities-terminal-symbolic`).
    let known = gdk::Display::default().is_none_or(|display| {
        let theme = gtk::IconTheme::for_display(&display);
        theme.has_icon(name) || theme.has_icon(&format!("{name}-symbolic"))
    });
    if known { name } else { FALLBACK_APP_ICON }
}

/// `source` with `badge` (`{"initial", "color"}` or `{"image"}`, the
/// service's `Badge`) over its lower-start corner, as the KDE picker draws it
/// (`PickerBadge.qml`). The widget is exactly `size` square: the badge
/// overhangs it a little instead of growing it.
#[must_use]
pub fn target_icon(source: &str, badge: Option<&Value>, size: i32) -> gtk::Widget {
    let badge_size = badge_size(size);
    badged(source, badge, size, badge_size, badge_size / 8, None)
}

/// A picker tile's icon (PICK-06): `source` at `size` with `badge` at the
/// picker's `badge_size` (PICK-11's metrics, 24 px on a 40 px icon), over
/// the icon's lower-start corner and reaching [`picker_badge_overhang`]
/// past it on both sides, as the Shell extension and the KDE picker draw
/// it. The widget stays `size` square; the tile keeps room for the part
/// below. `light` carries the service's choice of dark ink on the fill.
#[must_use]
pub fn picker_icon(
    source: &str,
    badge: Option<&Value>,
    size: i32,
    badge_size: i32,
    light: bool,
) -> gtk::Widget {
    badged(
        source,
        badge,
        size,
        badge_size,
        picker_badge_overhang(badge_size),
        Some(light),
    )
}

/// How far a picker badge of `badge_size` reaches past the icon's start
/// and bottom edges: a quarter of it, rounded (picker-view.js, KDE's
/// `PickerTile.qml`).
#[must_use]
pub const fn picker_badge_overhang(badge_size: i32) -> i32 {
    (badge_size + 2) / 4
}

/// `source` with `badge` of `badge_size` reaching `overhang` past the
/// lower-start corner. `light` overrides the ink colour for a known fill.
fn badged(
    source: &str,
    badge: Option<&Value>,
    size: i32,
    badge_size: i32,
    overhang: i32,
    light: Option<bool>,
) -> gtk::Widget {
    let base = image(source, size);
    let Some(badge) = badge.and_then(|badge| badge_widget(badge, badge_size, light)) else {
        return base.upcast();
    };
    let overlay = gtk::Overlay::builder()
        .child(&base)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    badge.set_halign(gtk::Align::Start);
    badge.set_valign(gtk::Align::End);
    badge.set_margin_start(-overhang);
    badge.set_margin_bottom(-overhang);
    overlay.add_overlay(&badge);
    overlay.upcast()
}

/// Smallest badge that still shows an initial.
const MIN_BADGE: i32 = 11;
/// Icons above this are picker-sized: the badge is a third of them.
const SMALL_ICON_MAX: i32 = 32;

/// The badge's diameter for an icon of `icon` pixels: about 55% of a small
/// icon (16 to 32 px), a third of a large one (KDE's 16 px on 48 px).
fn badge_size(icon: i32) -> i32 {
    if icon > SMALL_ICON_MAX {
        (icon + 1) / 3
    } else {
        ((icon * 11 + 10) / 20).max(MIN_BADGE)
    }
}

/// The ring cutting the badge out of the icon: `size / 16`, at least 1 px.
fn ring_width(size: i32) -> i32 {
    ((size + 8) / 16).max(1)
}

/// The badge of `size` pixels for the service's `badge`: its picture, else
/// its initial on its colour (the accent without one). `None` when it has
/// neither. `light` supplies the ink colour when the caller has resolved it.
///
/// A picture is clipped to the badge's round corners (CSS has no overflow). A
/// label sets a glyph on its line box (ascent and descent) and snaps it to
/// whole pixels, which pushes a capital off the middle, so
/// [`initial::Initial`] draws the glyph centred on its ink instead.
fn badge_widget(badge: &Value, size: i32, light: Option<bool>) -> Option<gtk::Widget> {
    let ring = ring_width(size).min(3);
    let ring_class = format!("wye-badge-ring-{ring}");
    if let Some(path) = badge
        .get("image")
        .and_then(Value::as_str)
        .filter(|path| icon::is_file(path))
    {
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Cover);
        picture.set_size_request(size, size);
        picture.set_overflow(gtk::Overflow::Hidden);
        picture.add_css_class("wye-badge");
        picture.add_css_class(&ring_class);
        let weak = picture.downgrade();
        when_read(path, move |bytes| {
            if let Some(picture) = weak.upgrade() {
                let texture = bytes.and_then(|bytes| gdk::Texture::from_bytes(&bytes).ok());
                picture.set_paintable(texture.as_ref());
            }
        });
        return Some(picture.upcast());
    }
    let initial = badge.get("initial").and_then(Value::as_str)?;
    let initial = initial.chars().next()?;
    let fill = badge
        .get("color")
        .and_then(Value::as_str)
        .and_then(|colour| badge_fill(colour, light));
    let circle = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    circle.set_size_request(size, size);
    circle.append(&initial::Initial::new(
        &initial.to_string(),
        size,
        fill.map(|(colour, _)| (colour, ring)),
    ));
    circle.add_css_class("wye-badge");
    circle.add_css_class(&ring_class);
    if let Some((_, light)) = fill {
        circle.add_css_class(if light {
            "wye-badge-on-light"
        } else {
            "wye-badge-on-dark"
        });
    }
    Some(circle.upcast())
}

/// The initial of a badge, drawn so the ink of the glyph is centred in the
/// widget on both axes, over the badge's own fill. The fill is painted by the
/// widget, not a style rule per colour, which the resident host would keep.
mod initial {
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{gdk, glib};

    mod imp {
        use std::cell::{Cell, RefCell};

        use gtk::prelude::*;
        use gtk::subclass::prelude::*;
        use gtk::{gdk, glib, graphene, gsk};

        #[derive(Default)]
        pub struct Initial {
            pub layout: RefCell<Option<gtk::pango::Layout>>,
            /// The fill and the width of the ring it stays inside; `None`
            /// leaves the style sheet's accent.
            pub fill: Cell<Option<(gdk::RGBA, i32)>>,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for Initial {
            const NAME: &'static str = "WyeBadgeInitial";
            type Type = super::Initial;
            type ParentType = gtk::Widget;
        }

        impl ObjectImpl for Initial {}

        impl WidgetImpl for Initial {
            /// Paint the fill, if any, inside the ring into `snapshot`, then
            /// the glyph centred on its ink.
            fn snapshot(&self, snapshot: &gtk::Snapshot) {
                if let Some((colour, ring)) = self.fill.get() {
                    let widget = self.obj();
                    #[expect(clippy::cast_precision_loss, reason = "a badge is a few dozen pixels")]
                    let (ring, width, height) =
                        (ring as f32, widget.width() as f32, widget.height() as f32);
                    let area =
                        || graphene::Rect::new(ring, ring, width - 2.0 * ring, height - 2.0 * ring);
                    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(
                        area(),
                        (width - 2.0 * ring) / 2.0,
                    ));
                    snapshot.append_color(&colour, &area());
                    snapshot.pop();
                }
                let Some(layout) = self.layout.borrow().clone() else {
                    return;
                };
                let widget = self.obj();
                let (ink, _) = layout.extents();
                let scale = f64::from(gtk::pango::SCALE);
                let x = f64::from(widget.width()) / 2.0
                    - (f64::from(ink.x()) + f64::from(ink.width()) / 2.0) / scale;
                let y = f64::from(widget.height()) / 2.0
                    - (f64::from(ink.y()) + f64::from(ink.height()) / 2.0) / scale;
                snapshot.save();
                #[expect(clippy::cast_possible_truncation, reason = "a sub-pixel offset")]
                snapshot.translate(&graphene::Point::new(x as f32, y as f32));
                snapshot.append_layout(&layout, &widget.color());
                snapshot.restore();
            }
        }
    }

    glib::wrapper! {
        pub struct Initial(ObjectSubclass<imp::Initial>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
    }

    impl Initial {
        /// `text` for a badge of `size` pixels, on `fill` (its colour and
        /// the ring's width) when the badge has a colour of its own.
        pub fn new(text: &str, size: i32, fill: Option<(gdk::RGBA, i32)>) -> Self {
            let widget: Self = glib::Object::new();
            widget.set_hexpand(true);
            widget.set_vexpand(true);
            let layout = widget.create_pango_layout(Some(text));
            layout.set_attributes(Some(&super::initial_attributes(size)));
            widget.imp().layout.replace(Some(layout));
            widget.imp().fill.set(fill);
            widget
        }
    }
}

/// The initial: bold, half the badge's size, in pixels so the badge scales
/// with the icon and not with the font setting.
fn initial_attributes(size: i32) -> pango::AttrList {
    let attributes = pango::AttrList::new();
    attributes.insert(pango::AttrSize::new_size_absolute(
        (size / 2).max(1) * pango::SCALE,
    ));
    attributes.insert(pango::AttrInt::new_weight(pango::Weight::Heavy));
    attributes
}

/// Whether `rgb` (`rrggbb` or `rgb`, any alpha already removed) is a light
/// fill, by relative luminance, so the initial goes dark on it.
fn is_light(hex: &str) -> bool {
    let channel = |i: usize| -> f64 {
        let digits = if hex.len() >= 6 {
            hex.get(2 * i..2 * i + 2).map(str::to_owned)
        } else {
            hex.get(i..=i).map(|digit| digit.repeat(2))
        };
        let value = digits
            .and_then(|digits| u8::from_str_radix(&digits, 16).ok())
            .unwrap_or(0);
        let value = f64::from(value) / 255.0;
        if value <= 0.039_28 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(0) + 0.7152 * channel(1) + 0.0722 * channel(2) > 0.35
}

/// `colour` (`#rgb`, `#rrggbb` or `#rrggbbaa`) as a badge fill, and whether
/// that fill is light. `None` for anything that is not a hex colour: the
/// value comes from the service. `light` specifies contrast when supplied.
fn badge_fill(colour: &str, light: Option<bool>) -> Option<(gdk::RGBA, bool)> {
    let hex = colour.strip_prefix('#')?;
    let valid = matches!(hex.len(), 3 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit());
    if !valid {
        return None;
    }
    Some((
        gdk::RGBA::parse(colour).ok()?,
        light.unwrap_or_else(|| is_light(hex)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pks_04_only_hex_colours_fill_a_badge() {
        assert!(badge_fill("red; } * { color: red", None).is_none());
        assert!(badge_fill("#12345", None).is_none());
        assert!(badge_fill("336699", None).is_none());
        assert!(badge_fill("#336699", None).is_some_and(|(_, light)| !light));
        assert!(badge_fill("#FFCC00", None).is_some_and(|(_, light)| light));
    }

    #[test]
    fn the_picker_uses_the_supplied_badge_contrast() {
        let request = wye_ui_model::test_support::picker::request();
        let tile = &request["tiles"][1];
        let fill = tile["badge"]["color"].as_str().expect("badge colour");
        let light = tile["badgeLight"].as_bool().expect("badge contrast");
        assert_eq!(fill, "#a0a0a0");
        assert!(badge_fill(fill, Some(light)).is_some_and(|(_, dark_ink)| dark_ink));
    }

    #[test]
    fn tgt_03_only_regular_files_of_icon_size_are_loaded() {
        let manifest = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
        assert_eq!(read_icon(manifest), std::fs::read(manifest).ok());
        assert_eq!(read_icon(Path::new(env!("CARGO_MANIFEST_DIR"))), None);
        assert_eq!(read_icon(Path::new("/dev/zero")), None);
        assert_eq!(read_icon(Path::new("/nonexistent/wye-icon.png")), None);
        let huge = std::env::temp_dir().join(format!("wye-gtk-icon-{}", std::process::id()));
        std::fs::File::create(&huge)
            .and_then(|file| file.set_len(MAX_ICON_BYTES + 1))
            .expect("a sparse file");
        let read = read_icon(&huge);
        std::fs::remove_file(&huge).expect("removed");
        assert_eq!(read, None);
    }

    #[test]
    fn badge_geometry_follows_the_icon() {
        assert_eq!(badge_size(16), 11);
        assert_eq!(badge_size(24), 13);
        assert_eq!(badge_size(32), 18);
        assert_eq!(badge_size(48), 16);
        assert_eq!(ring_width(11), 1);
        assert_eq!(ring_width(18), 1);
        assert_eq!(ring_width(32), 2);
    }

    #[test]
    fn picker_badges_overlap_the_icon_by_a_quarter() {
        // PICK-06, PICK-11: the badges of the three picker sizes reach a
        // quarter of their size past the icon, rounded as the Shell
        // extension rounds it (`Math.round(badge / 4)`).
        assert_eq!(picker_badge_overhang(14), 4);
        assert_eq!(picker_badge_overhang(18), 5);
        assert_eq!(picker_badge_overhang(24), 6);
        // The ring of a large picker's badge, as KDE's `PickerBadge.qml`.
        assert_eq!(ring_width(24), 2);
    }

    #[test]
    fn the_initial_goes_dark_on_light_fills() {
        assert!(is_light("ffcc00"));
        assert!(is_light("fff"));
        assert!(!is_light("336699"));
        assert!(!is_light("000"));
    }
}
