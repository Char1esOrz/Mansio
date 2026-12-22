//! The application's localizer, stored as a GPUI global.

use gpui_kit::{App, Global};
use mansio_i18n::{LanguageIdentifier, LocalePreference, Localizer};

/// The active [`Localizer`]. Replace it with [`set_locale`] to switch languages at runtime.
pub struct L10n(pub Localizer);

impl Global for L10n {}

/// Installs the localizer. `MANSIO_LOCALE` (e.g. `zh-CN`, or `en-XA` in debug builds)
/// overrides the language chosen in settings, which in turn overrides the system language.
pub fn init(cx: &mut App) {
    let tag = std::env::var("MANSIO_LOCALE")
        .ok()
        .or_else(|| crate::settings::get(cx).language.clone());
    set_language(tag.as_deref(), cx);
}

/// Switches the interface language. `None` follows the system.
pub fn set_language(tag: Option<&str>, cx: &mut App) {
    let preference = tag
        .and_then(|tag| tag.parse::<LanguageIdentifier>().ok())
        .map_or(LocalePreference::System, LocalePreference::Explicit);
    let localizer = Localizer::new(&preference);
    log::info!(
        "locale chain: {:?}",
        localizer
            .chain()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    );
    cx.set_global(L10n(localizer));
}

/// The active localizer.
pub fn l10n(cx: &App) -> &Localizer {
    &cx.global::<L10n>().0
}

/// Formats a localized message from a GPUI context.
///
/// `t!(cx, "menu-quit")` or `t!(cx, "terminal-exited", code = 1)`.
macro_rules! t {
    ($cx:expr, $id:expr $(, $name:ident = $value:expr)* $(,)?) => {
        mansio_i18n::tr!($crate::l10n::l10n($cx), $id $(, $name = $value)*)
    };
}
pub(crate) use t;
