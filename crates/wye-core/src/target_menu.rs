//! The target menu (TGT-02, TGT-05): the picker's "Open In" submenu (PICK-08)
//! as data. Sections, headers, order and icons are decided here; the
//! interface only draws them.

use crate::target::Target;

mod adopt;
mod catalog;

pub use adopt::{Adoption, adopt_new_browsers};
pub use catalog::{
    AppEntry, Badge, CustomEntry, HandlerEntry, ProfileEntry, ShownTarget, TargetCaps,
    TargetCatalog, TargetInfo, shown_targets,
};

/// Whether the badge's packed `rgb` fill needs dark ink (PICK-06).
#[must_use]
pub fn badge_needs_dark_ink(rgb: u32) -> bool {
    let channel = |shift| {
        let value = f64::from((rgb >> shift) & 0xff_u32) / 255.0;
        if value <= 0.039_28 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0) > 0.35
}

/// The Picker item's label (TGT-02 b).
pub const PICKER_LABEL: &str = "Picker";
/// The header of the private-window section (TGT-02 e).
pub const PRIVATE_HEADER: &str = "Private Browsing";
/// The last item, which opens the app chooser (TGT-02 g, TGT-06).
pub const OTHER_LABEL: &str = "Other…";

/// What choosing an item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuChoice {
    /// Set this target.
    Target(Target),
    /// Open the app chooser (TGT-06).
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub choice: MenuChoice,
    pub label: String,
    /// An icon-theme name or an absolute path.
    pub icon: Option<String>,
    /// The profile badge for profile items (TGT-03).
    pub badge: Option<Badge>,
}

impl MenuItem {
    /// The item that chooses the target `info` describes, under its short name.
    fn for_target(info: TargetInfo) -> Self {
        Self {
            choice: MenuChoice::Target(info.target),
            label: info.name,
            icon: info.icon,
            badge: info.badge,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuSection {
    /// A dimmed header such as "Private Browsing", when the section has one.
    pub header: Option<String>,
    pub items: Vec<MenuItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetMenu {
    pub sections: Vec<MenuSection>,
}

impl TargetMenu {
    /// Builds the menu over `catalog` without the targets in `exclude`, such
    /// as the picker's tiles, in the order of TGT-02: (d) every web-link
    /// handler and added app, (e) private windows, (f) one section per browser
    /// with profiles, (g) Other…. Empty sections are left out.
    #[must_use]
    pub fn build(catalog: &TargetCatalog, exclude: &[Target]) -> Self {
        let builder = Builder { catalog, exclude };
        let mut sections = vec![builder.apps_section(), builder.private_section()];
        sections.extend(builder.profile_sections());
        sections.push(Self::other_section());
        sections.retain(|section| !section.items.is_empty());
        Self { sections }
    }

    /// The section with "Other…" (TGT-02 g).
    fn other_section() -> MenuSection {
        MenuSection {
            header: None,
            items: vec![MenuItem {
                choice: MenuChoice::Other,
                label: OTHER_LABEL.to_owned(),
                icon: None,
                badge: None,
            }],
        }
    }
}

struct Builder<'a> {
    catalog: &'a TargetCatalog,
    exclude: &'a [Target],
}

impl Builder<'_> {
    /// The items for those of `targets` that are installed and not excluded,
    /// in the same order.
    fn items(&self, targets: impl IntoIterator<Item = Target>) -> Vec<MenuItem> {
        targets
            .into_iter()
            .filter(|target| !self.exclude.contains(target))
            .filter_map(|target| self.catalog.describe(&target))
            .map(MenuItem::for_target)
            .collect()
    }

    /// The apps, alphabetical (TGT-02 d, TGT-05).
    fn apps_section(&self) -> MenuSection {
        MenuSection {
            header: None,
            items: self.items(self.catalog.app_targets()),
        }
    }

    /// The private windows (TGT-02 e).
    fn private_section(&self) -> MenuSection {
        let handlers = self.catalog.sorted_handlers().into_iter();
        MenuSection {
            header: Some(PRIVATE_HEADER.to_owned()),
            items: self.items(
                handlers
                    .filter(|handler| handler.private)
                    .map(|handler| Target::Private(handler.app.clone())),
            ),
        }
    }

    /// The profile names of each browser, under "Profiles: <Browser>"
    /// (TGT-02 f).
    fn profile_sections(&self) -> Vec<MenuSection> {
        self.catalog
            .sorted_handlers()
            .into_iter()
            .map(|handler| MenuSection {
                header: Some(format!("Profiles: {}", handler.name)),
                items: self.items(handler.profiles.iter().map(|profile| Target::Profile {
                    app: handler.app.clone(),
                    id: profile.id.clone(),
                })),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
