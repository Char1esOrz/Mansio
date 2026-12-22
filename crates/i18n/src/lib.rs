//! Localization for Mansio, built on [Project Fluent](https://projectfluent.org/).
//!
//! See `docs/en/i18n.md` for the conventions this crate implements:
//!
//! - `en-US` is the source language and the last entry of every fallback chain.
//! - Resources live in `locales/<BCP 47 tag>/*.ftl` and are embedded at compile time.
//!   A locale is available as soon as its folder exists; no registration is needed.
//! - Each locale names itself through the `locale-native-name` message.
//! - Debug builds also offer the `en-XA` pseudo-locale, generated from `en-US`, which
//!   makes hard-coded strings and truncation easy to spot.
//!
//! This crate has no GUI dependency and can be unit-tested on its own.

use std::borrow::Cow;

use fluent_bundle::FluentResource;
use fluent_bundle::concurrent::FluentBundle;
use fluent_langneg::{NegotiationStrategy, negotiate_languages};

pub use fluent_bundle::{FluentArgs, FluentValue};
pub use unic_langid::{LanguageIdentifier, langid};

include!(concat!(env!("OUT_DIR"), "/resources.rs"));

/// The source language. Always available, always last in the fallback chain.
pub const SOURCE_LOCALE: LanguageIdentifier = langid!("en-US");

/// The pseudo-locale generated from `en-US` in debug builds.
pub const PSEUDO_LOCALE: LanguageIdentifier = langid!("en-XA");

/// Message every locale defines with its own name, written in that language.
const NATIVE_NAME_ID: &str = "locale-native-name";

/// Which language the user asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LocalePreference {
    /// Follow the macOS preferred languages.
    #[default]
    System,
    /// A language chosen explicitly in Settings.
    Explicit(LanguageIdentifier),
}

/// A language the application can display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocaleInfo {
    pub id: LanguageIdentifier,
    /// The language's own name for itself, e.g. `简体中文`.
    pub native_name: String,
}

/// Formats messages for a negotiated chain of locales.
pub struct Localizer {
    chain: Vec<LanguageIdentifier>,
    bundles: Vec<FluentBundle<FluentResource>>,
}

impl Localizer {
    /// Builds a localizer for the given preference.
    pub fn new(preference: &LocalePreference) -> Self {
        match preference {
            LocalePreference::System => Self::for_requested(&system_locales()),
            LocalePreference::Explicit(id) => Self::for_requested(std::slice::from_ref(id)),
        }
    }

    /// Builds a localizer from a list of requested locales, most preferred first.
    pub fn for_requested(requested: &[LanguageIdentifier]) -> Self {
        let chain = negotiate(requested);
        let bundles = chain.iter().map(build_bundle).collect();
        Self { chain, bundles }
    }

    /// The locale used for display: the first entry of the fallback chain.
    pub fn locale(&self) -> &LanguageIdentifier {
        &self.chain[0]
    }

    /// The full fallback chain, ending with [`SOURCE_LOCALE`].
    pub fn chain(&self) -> &[LanguageIdentifier] {
        &self.chain
    }

    /// Formats a message without arguments.
    pub fn tr(&self, id: &str) -> String {
        self.format(id, None)
    }

    /// Formats a message with arguments.
    pub fn tr_args(&self, id: &str, args: &FluentArgs) -> String {
        self.format(id, Some(args))
    }

    /// Whether any locale in the chain defines `id`.
    pub fn has_message(&self, id: &str) -> bool {
        self.bundles.iter().any(|bundle| bundle.has_message(id))
    }

    fn format(&self, id: &str, args: Option<&FluentArgs>) -> String {
        for (bundle, locale) in self.bundles.iter().zip(&self.chain) {
            let Some(pattern) = bundle.get_message(id).and_then(|message| message.value()) else {
                continue;
            };
            let mut errors = Vec::new();
            let text = bundle.format_pattern(pattern, args, &mut errors);
            if !errors.is_empty() {
                log::warn!("i18n: errors formatting `{id}` in {locale}: {errors:?}");
            }
            return text.into_owned();
        }
        missing(id)
    }
}

impl Default for Localizer {
    fn default() -> Self {
        Self::new(&LocalePreference::System)
    }
}

/// Formats a localized message.
///
/// ```
/// use mansio_i18n::{Localizer, langid, tr};
///
/// let l10n = Localizer::for_requested(&[langid!("en-US")]);
/// assert_eq!(tr!(l10n, "session-list-title"), "Sessions");
/// assert_eq!(tr!(l10n, "session-count", count = 2), "2 sessions");
/// ```
#[macro_export]
macro_rules! tr {
    ($l10n:expr, $id:expr $(,)?) => {
        $l10n.tr($id)
    };
    ($l10n:expr, $id:expr, $($name:ident = $value:expr),+ $(,)?) => {{
        let mut args = $crate::FluentArgs::new();
        $( args.set(stringify!($name), $value); )+
        $l10n.tr_args($id, &args)
    }};
}

/// Locale tags that have embedded resources, with [`SOURCE_LOCALE`] first.
pub fn available_locale_ids() -> Vec<LanguageIdentifier> {
    let mut ids: Vec<LanguageIdentifier> = Vec::new();
    for (tag, _, _) in RESOURCES {
        match tag.parse::<LanguageIdentifier>() {
            Ok(id) if !ids.contains(&id) => ids.push(id),
            Ok(_) => {}
            Err(e) => log::error!("i18n: invalid locale folder name `{tag}`: {e}"),
        }
    }
    ids.sort_by_key(|id| (*id != SOURCE_LOCALE, id.to_string()));
    if cfg!(debug_assertions) {
        ids.push(PSEUDO_LOCALE);
    }
    ids
}

/// Every locale the application can display, with its native name.
pub fn available_locales() -> Vec<LocaleInfo> {
    available_locale_ids()
        .into_iter()
        .map(|id| {
            let native_name =
                Localizer::for_requested(std::slice::from_ref(&id)).tr(NATIVE_NAME_ID);
            LocaleInfo { id, native_name }
        })
        .collect()
}

/// The macOS preferred languages, most preferred first.
pub fn system_locales() -> Vec<LanguageIdentifier> {
    sys_locale::get_locales()
        .filter_map(|tag| tag.parse().ok())
        .collect()
}

/// Negotiates the fallback chain for `requested`. The result is never empty and always
/// ends with [`SOURCE_LOCALE`].
pub fn negotiate(requested: &[LanguageIdentifier]) -> Vec<LanguageIdentifier> {
    // The pseudo-locale is only used when asked for explicitly, never as a match for `en-*`.
    if cfg!(debug_assertions) && requested.first() == Some(&PSEUDO_LOCALE) {
        return vec![PSEUDO_LOCALE, SOURCE_LOCALE];
    }
    let mut available = available_locale_ids();
    available.retain(|id| *id != PSEUDO_LOCALE);
    // macOS may specify only a Chinese script. Fluent's region fallback can
    // otherwise choose the first Chinese bundle even for Traditional Chinese.
    let requested: Vec<_> = requested
        .iter()
        .map(|id| {
            if id.language.as_str() == "zh" && !available.contains(id) {
                let traditional = match id.script.as_ref().map(|s| s.as_str()) {
                    Some("Hant") => true,
                    Some("Hans") => false,
                    _ => matches!(
                        id.region.as_ref().map(|r| r.as_str()),
                        Some("TW" | "HK" | "MO")
                    ),
                };
                if traditional {
                    langid!("zh-TW")
                } else {
                    langid!("zh-CN")
                }
            } else {
                id.clone()
            }
        })
        .collect();
    let mut chain: Vec<LanguageIdentifier> = negotiate_languages(
        &requested,
        &available,
        Some(&SOURCE_LOCALE),
        NegotiationStrategy::Filtering,
    )
    .into_iter()
    .cloned()
    .collect();
    if let Some(index) = chain.iter().position(|id| *id == SOURCE_LOCALE) {
        chain.truncate(index);
    }
    chain.push(SOURCE_LOCALE);
    chain
}

fn build_bundle(locale: &LanguageIdentifier) -> FluentBundle<FluentResource> {
    let pseudo = *locale == PSEUDO_LOCALE;
    let source_tag = if pseudo {
        SOURCE_LOCALE.to_string()
    } else {
        locale.to_string()
    };

    let mut bundle = FluentBundle::new_concurrent(vec![locale.clone()]);
    // GPUI renders Unicode isolation marks as visible glyphs; UI text does not need them.
    bundle.set_use_isolating(false);
    if pseudo {
        bundle.set_transform(Some(pseudo_transform));
    }

    for (tag, file, source) in RESOURCES.iter().filter(|(tag, _, _)| *tag == source_tag) {
        let resource = match FluentResource::try_new((*source).to_owned()) {
            Ok(resource) => resource,
            Err((resource, errors)) => {
                log::error!("i18n: syntax errors in {tag}/{file}: {errors:?}");
                resource
            }
        };
        if let Err(errors) = bundle.add_resource(resource) {
            log::error!("i18n: errors adding {tag}/{file}: {errors:?}");
        }
    }
    bundle
}

fn missing(id: &str) -> String {
    if cfg!(debug_assertions) {
        log::warn!("i18n: missing message `{id}`");
        format!("⟦{id}⟧")
    } else {
        log::warn!("i18n: missing message `{id}`");
        id.to_owned()
    }
}

/// Accents ASCII letters and pads the text by about 40%, so untranslated strings and
/// layouts that cannot grow stand out.
fn pseudo_transform(text: &str) -> Cow<'_, str> {
    const FROM: &str = "aceinosuyACEINOSUY";
    const TO: [char; 18] = [
        'á', 'ç', 'é', 'î', 'ñ', 'ö', 'š', 'û', 'ý', 'Å', 'Ç', 'É', 'Î', 'Ñ', 'Ö', 'Š', 'Û', 'Ý',
    ];
    let mut out: String = text
        .chars()
        .map(|c| FROM.find(c).map_or(c, |i| TO[i]))
        .collect();
    let letters = text.chars().filter(|c| c.is_alphanumeric()).count();
    let pad = (letters * 2).div_ceil(5);
    if pad > 0 {
        out.push(' ');
        out.extend(std::iter::repeat_n('·', pad));
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluent_bundle::FluentResource;
    use std::collections::BTreeSet;

    fn ids(tags: &[&str]) -> Vec<LanguageIdentifier> {
        tags.iter().map(|t| t.parse().unwrap()).collect()
    }

    #[test]
    fn source_locale_is_available_and_first() {
        let available = available_locale_ids();
        assert_eq!(available[0], SOURCE_LOCALE);
        assert!(available.contains(&langid!("zh-CN")));
    }

    #[test]
    fn negotiation_maps_regional_and_script_variants() {
        assert_eq!(negotiate(&ids(&["zh-Hans-CN"]))[0], langid!("zh-CN"));
        for tag in ["zh-Hant-TW", "zh-Hant", "zh-HK", "zh-TW", "zh-MO"] {
            assert_eq!(negotiate(&ids(&[tag]))[0], langid!("zh-TW"), "{tag}");
        }
        assert_eq!(negotiate(&ids(&["ja-JP"]))[0], langid!("ja"));
        assert_eq!(negotiate(&ids(&["zh-Hans-HK"]))[0], langid!("zh-CN"));
        assert_eq!(negotiate(&ids(&["en-GB", "ja"]))[0], SOURCE_LOCALE);
        assert_eq!(negotiate(&ids(&["fr-FR", "zh-CN"]))[0], langid!("zh-CN"));
    }

    #[test]
    fn chain_always_ends_with_source_locale() {
        for requested in [ids(&[]), ids(&["xx"]), ids(&["zh-CN"]), ids(&["en-US"])] {
            let chain = negotiate(&requested);
            assert_eq!(
                chain.last(),
                Some(&SOURCE_LOCALE),
                "requested {requested:?}"
            );
            assert_eq!(chain.iter().filter(|id| **id == SOURCE_LOCALE).count(), 1);
        }
    }

    #[test]
    fn formats_plurals_per_locale() {
        let en = Localizer::for_requested(&ids(&["en-US"]));
        assert_eq!(tr!(en, "session-count", count = 1), "1 session");
        assert_eq!(tr!(en, "session-count", count = 3), "3 sessions");

        let zh = Localizer::for_requested(&ids(&["zh-CN"]));
        assert_eq!(tr!(zh, "session-count", count = 1), "1 个会话");
        assert_eq!(tr!(zh, "session-list-title"), "会话");
    }

    #[test]
    fn new_locales_format_counts_and_exit_codes() {
        for (tag, name, sessions, exit) in [
            (
                "ja-JP",
                "日本語",
                "2 件のセッション",
                "プログラムが終了しました。",
            ),
            ("zh-Hant-TW", "繁體中文", "2 個工作階段", "程式已結束。"),
        ] {
            let l = Localizer::for_requested(&ids(&[tag]));
            assert_eq!(l.tr(NATIVE_NAME_ID), name);
            assert_eq!(tr!(l, "session-count", count = 2), sessions);
            assert_eq!(tr!(l, "terminal-exited", code = "unknown"), exit);
            assert!(tr!(l, "terminal-exited", code = 27).contains("27"));
        }
    }

    #[test]
    fn missing_messages_are_marked() {
        let zh = Localizer::for_requested(&ids(&["zh-CN"]));
        assert!(!zh.has_message("no-such-message"));
        assert_eq!(zh.tr("no-such-message"), "⟦no-such-message⟧");
    }

    #[test]
    fn every_locale_has_a_native_name() {
        for info in available_locales() {
            assert!(
                !info.native_name.starts_with('⟦'),
                "{} has no {NATIVE_NAME_ID}",
                info.id
            );
        }
    }

    #[test]
    fn pseudo_locale_transforms_source_text() {
        let pseudo = Localizer::for_requested(std::slice::from_ref(&PSEUDO_LOCALE));
        let text = pseudo.tr("session-list-title");
        assert!(text.starts_with("Šéššîöñš"), "{text}");
    }

    /// Every resource parses, and no locale defines a message that `en-US` lacks.
    #[test]
    fn resources_are_consistent_with_source() {
        let message_ids = |tag: &str| -> BTreeSet<String> {
            let mut ids = BTreeSet::new();
            for (_, file, source) in RESOURCES.iter().filter(|(t, _, _)| *t == tag) {
                let resource = FluentResource::try_new((*source).to_owned())
                    .unwrap_or_else(|(_, e)| panic!("{tag}/{file} has syntax errors: {e:?}"));
                for entry in resource.entries() {
                    if let fluent_syntax::ast::Entry::Message(m) = entry {
                        ids.insert(m.id.name.to_owned());
                    }
                }
            }
            ids
        };
        let source = message_ids(&SOURCE_LOCALE.to_string());
        for id in available_locale_ids()
            .iter()
            .filter(|id| **id != PSEUDO_LOCALE)
        {
            let extra: Vec<_> = message_ids(&id.to_string())
                .difference(&source)
                .cloned()
                .collect();
            assert!(
                extra.is_empty(),
                "{id} defines messages missing from en-US: {extra:?}"
            );
        }
    }
}
