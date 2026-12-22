//! The fonts installed on this Mac and the menus that choose from them.

use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{IndexPath, Sizable, searchable_list::SearchableVec};
use gpui_kit::prelude::*;
use gpui_kit::*;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSFont, NSFontManager, NSFontTraitMask};
use objc2_foundation::NSString;

use crate::l10n::t;
use crate::settings;
use crate::theme;
use crate::workspace::{Overlay, Workspace};

/// Parts of the names of monospaced fonts that do not say that they are. Fonts with
/// Chinese characters often do not, since those are twice as wide.
const MONOSPACE_NAMES: &[&str] = &["mono", "code", "consol", "courier", "hack", "iosevka"];

/// A font family in a menu, shown in its own letters.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FontChoice {
    /// The name the family is found by, or none for the system's font.
    family: Option<SharedString>,
    /// Its name in the user's language.
    label: SharedString,
}

impl SelectItem for FontChoice {
    type Value = Option<SharedString>;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .when_some(self.family.clone(), |row, family| row.font_family(family))
            .child(self.label.clone())
    }

    fn value(&self) -> &Self::Value {
        &self.family
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.to_lowercase();
        self.label.to_lowercase().contains(&query)
            || (self.family.as_ref()).is_some_and(|family| family.to_lowercase().contains(&query))
    }
}

type FontMenu = Entity<SelectState<SearchableVec<FontChoice>>>;

/// The menus of the settings dialog, there while it is open.
pub(crate) struct FontMenus {
    interface: FontMenu,
    code: FontMenu,
    _changes: [Subscription; 2],
}

/// Every family, and those whose letters are all as wide.
fn installed() -> (Vec<FontChoice>, Vec<FontChoice>) {
    let Some(main_thread) = MainThreadMarker::new() else {
        return Default::default();
    };
    let manager = NSFontManager::sharedFontManager(main_thread);
    let fixed: Vec<String> = manager
        .availableFontNamesWithTraits(NSFontTraitMask::FixedPitchFontMask)
        .map(|names| {
            names
                .iter()
                .filter_map(|name| NSFont::fontWithName_size(&name, 12.)?.familyName())
                .map(|family| family.to_string())
                .collect()
        })
        .unwrap_or_default();
    let mut all: Vec<FontChoice> = manager
        .availableFontFamilies()
        .iter()
        .map(|family| FontChoice {
            label: label(&manager, &family).into(),
            family: Some(family.to_string().into()),
        })
        .collect();
    all.sort_by_key(|choice| choice.label.to_lowercase());
    let monospaced = all
        .iter()
        .filter(|choice| {
            choice.family.as_ref().is_some_and(|family| {
                fixed.iter().any(|name| *name == **family) || sounds_monospaced(family)
            })
        })
        .cloned()
        .collect();
    (all, monospaced)
}

fn label(manager: &NSFontManager, family: &NSString) -> String {
    manager
        .localizedNameForFamily_face(family, None)
        .to_string()
}

fn sounds_monospaced(family: &str) -> bool {
    let family = family.to_lowercase();
    MONOSPACE_NAMES.iter().any(|part| family.contains(part))
}

/// Puts the chosen font into the list if it is no longer installed, so the menu shows it.
fn with_chosen(mut fonts: Vec<FontChoice>, chosen: Option<&str>) -> Vec<FontChoice> {
    if let Some(chosen) = chosen
        && !(fonts.iter()).any(|choice| choice.family.as_deref() == Some(chosen))
    {
        fonts.insert(
            0,
            FontChoice {
                family: Some(chosen.to_owned().into()),
                label: chosen.to_owned().into(),
            },
        );
    }
    fonts
}

impl Workspace {
    /// Makes the menus when the settings dialog opens and forgets them when it closes.
    pub(crate) fn prepare_font_menus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Some(Overlay::Settings(_))) {
            self.font_menus = None;
            return;
        }
        if self.font_menus.is_some() {
            return;
        }
        let current = settings::get(cx);
        let (interface, code) = (current.interface_font.clone(), current.font_family.clone());
        let (all, monospaced) = installed();
        let mut all = with_chosen(all, interface.as_deref());
        all.insert(
            0,
            FontChoice {
                family: None,
                label: t!(cx, "settings-font-system").into(),
            },
        );
        let interface = menu(all, interface, window, cx);
        let code = menu(with_chosen(monospaced, Some(&code)), Some(code), window, cx);
        let changes = [
            cx.subscribe_in(&interface, window, |_, _, event, window, cx| {
                let SelectEvent::Confirm(Some(family)) = event else {
                    return;
                };
                let family = family.as_ref().map(ToString::to_string);
                settings::update(cx, |settings| settings.interface_font = family);
                theme::apply(window, cx);
            }),
            cx.subscribe_in(&code, window, |_, _, event, window, cx| {
                let SelectEvent::Confirm(Some(Some(family))) = event else {
                    return;
                };
                let family = family.to_string();
                settings::update(cx, |settings| settings.font_family = family);
                theme::apply(window, cx);
            }),
        ];
        self.font_menus = Some(FontMenus {
            interface,
            code,
            _changes: changes,
        });
    }

    /// The menu for the interface's font, or for that of the terminal and code.
    pub(crate) fn render_font_menu(&self, code: bool, cx: &App) -> Option<AnyElement> {
        let menus = self.font_menus.as_ref()?;
        let menu = if code { &menus.code } else { &menus.interface };
        Some(
            div()
                .w(theme::scaled(240.))
                .child(
                    Select::new(menu)
                        .small()
                        .search_placeholder(t!(cx, "settings-font-search"))
                        .menu_max_h(px(280.)),
                )
                .into_any_element(),
        )
    }
}

fn menu(
    fonts: Vec<FontChoice>,
    chosen: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> FontMenu {
    let index = fonts
        .iter()
        .position(|choice| choice.family.as_deref() == chosen.as_deref())
        .map(IndexPath::new);
    cx.new(|cx| SelectState::new(SearchableVec::new(fonts), index, window, cx).searchable(true))
}

#[cfg(test)]
mod tests {
    use super::{FontChoice, SelectItem as _, sounds_monospaced, with_chosen};

    fn font(family: &str, label: &str) -> FontChoice {
        FontChoice {
            family: Some(family.to_owned().into()),
            label: label.to_owned().into(),
        }
    }

    #[test]
    fn fonts_are_found_by_either_name() {
        let font = font("PingFang SC", "苹方-简");
        assert!(font.matches("苹方"));
        assert!(font.matches("pingfang"));
        assert!(!font.matches("menlo"));
    }

    #[test]
    fn monospaced_fonts_are_known_by_name() {
        assert!(sounds_monospaced("Maple Mono NF CN"));
        assert!(sounds_monospaced("Fira Code"));
        assert!(!sounds_monospaced("Helvetica Neue"));
    }

    #[test]
    fn a_font_that_was_removed_stays_chosen() {
        let fonts = vec![font("Menlo", "Menlo")];
        assert_eq!(with_chosen(fonts.clone(), Some("Menlo")).len(), 1);
        assert_eq!(with_chosen(fonts.clone(), None).len(), 1);
        let fonts = with_chosen(fonts, Some("Gone Mono"));
        assert_eq!(fonts[0], font("Gone Mono", "Gone Mono"));
    }
}
