//! Colors for Mansio's own chrome, in a dark and a light variant. The terminal palette
//! lives in `mansio-term`.

use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};

use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, Pixels, SharedString, Window, WindowAppearance, px, rgb};
use mansio_agents::AgentKind;
use mansio_term::Palette;

use crate::settings::{self, Appearance};

/// Text sizes of the chrome, at the size the user chose. Nothing else should be needed
/// besides the welcome title and the usage totals. This one is for overlay titles.
pub fn title() -> Pixels {
    scaled(15.)
}
/// Headings inside a page.
pub fn heading() -> Pixels {
    scaled(13.)
}
/// Labels, rows and buttons.
pub fn body() -> Pixels {
    scaled(12.5)
}
/// Section headings, descriptions and other secondary text.
pub fn small() -> Pixels {
    scaled(11.5)
}
/// Badges, times and counts.
pub fn caption() -> Pixels {
    scaled(10.5)
}

/// A length that grows with the text, such as the height of a row.
pub fn scaled(length: f32) -> Pixels {
    px(length * TEXT_PERCENT.load(Ordering::Relaxed) as f32 / 100.)
}

/// The size of the kit's own text and of formatted messages, before scaling.
const KIT_TEXT: f32 = 16.;
const KIT_CODE: f32 = 13.;

static TEXT_PERCENT: AtomicU16 = AtomicU16::new(100);
static LIGHT: AtomicBool = AtomicBool::new(false);

/// Whether the light variant is in use.
pub fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// Picks the variant from the appearance setting (and, for "system", the window's
/// appearance), takes over the fonts and the text size, then redraws.
pub fn apply(window: &Window, cx: &mut App) {
    let light = match settings::get(cx).appearance {
        Appearance::Light => true,
        Appearance::Dark => false,
        Appearance::System => matches!(
            window.appearance(),
            WindowAppearance::Light | WindowAppearance::VibrantLight
        ),
    };
    let current = settings::get(cx);
    let wanted = Applied {
        light,
        text_percent: current.text_percent(),
        interface_font: (current.interface_font.clone())
            .map_or_else(|| SYSTEM_FONT.into(), SharedString::from),
        code_font: current.font_family.clone().into(),
    };
    if cx.try_global::<Applied>() != Some(&wanted) {
        LIGHT.store(light, Ordering::Relaxed);
        TEXT_PERCENT.store(wanted.text_percent, Ordering::Relaxed);
        let mode = if light {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        Theme::change(mode, None, cx);
        let auto_hide = cx.should_auto_hide_scrollbars();
        // The kit's own grays are neutral; these match the rest of the window.
        Theme::update(cx, |kit| {
            kit.font_family = wanted.interface_font.clone();
            kit.font_size = scaled(KIT_TEXT);
            kit.mono_font_family = wanted.code_font.clone();
            kit.mono_font_size = scaled(KIT_CODE);
            kit.background = surface();
            kit.muted = code();
            kit.accent = hover();
            kit.border = border();
            kit.popover = elevated();
            kit.popover_foreground = text();
            kit.table_head = elevated();
            // As the rest of macOS: always there with a mouse, else when pointed at.
            kit.scrollbar_mode = if auto_hide {
                ScrollbarMode::Hover
            } else {
                ScrollbarMode::Always
            };
        });
        cx.set_global(wanted);
        cx.refresh_windows();
    }
}

/// Makes the text of the interface larger or smaller by one step.
pub fn step_text(steps: i16, window: &Window, cx: &mut App) {
    let now = settings::get(cx).text_percent() as i16;
    let percent = now + steps * settings::TEXT_PERCENT_STEP as i16;
    set_text_percent(percent.max(0) as u16, window, cx);
}

pub fn set_text_percent(percent: u16, window: &Window, cx: &mut App) {
    settings::update(cx, |settings| {
        settings.text_percent = percent;
        settings.text_percent = settings.text_percent();
    });
    apply(window, cx);
}

/// GPUI's name for the font of macOS's own interface.
const SYSTEM_FONT: &str = ".SystemUIFont";

/// What was last taken over from the settings.
#[derive(PartialEq)]
struct Applied {
    light: bool,
    text_percent: u16,
    interface_font: SharedString,
    code_font: SharedString,
}
impl gpui_kit::Global for Applied {}

/// The terminal palette for the current variant, from the scheme chosen for it.
pub fn terminal_palette(cx: &App) -> Palette {
    let current = settings::get(cx);
    let (id, fallback) = if is_light() {
        (&current.terminal_theme_light, Palette::light())
    } else {
        (&current.terminal_theme_dark, Palette::dark())
    };
    mansio_term::theme(id).map_or(fallback, |theme| theme.palette.clone())
}

pub fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn pick(dark: u32, light: u32) -> Hsla {
    color(if is_light() { light } else { dark })
}

/// Window and sidebar background.
pub fn base() -> Hsla {
    pick(0x101216, 0xf3f4f6)
}
/// Terminal and timeline background.
pub fn surface() -> Hsla {
    pick(0x16181d, 0xfbfbfc)
}
/// The user's messages in a chat.
pub fn bubble() -> Hsla {
    pick(0x232730, 0xe9ecf2)
}
/// Code blocks in formatted text.
pub fn code() -> Hsla {
    pick(0x1b1e25, 0xf2f3f6)
}
/// Overlays and menus.
pub fn elevated() -> Hsla {
    pick(0x1d2027, 0xffffff)
}
pub fn border() -> Hsla {
    pick(0x272b34, 0xdcdfe5)
}
pub fn hover() -> Hsla {
    pick(0x1f232b, 0xe8eaee)
}
pub fn selected() -> Hsla {
    pick(0x2a303c, 0xdde3ee)
}
pub fn text() -> Hsla {
    pick(0xd7dae0, 0x23262d)
}
pub fn muted() -> Hsla {
    pick(0x8b919d, 0x5b616c)
}
pub fn faint() -> Hsla {
    pick(0x6f7683, 0x727985)
}
pub fn accent() -> Hsla {
    pick(0x61afef, 0x3b6fd8)
}
pub fn success() -> Hsla {
    pick(0x98c379, 0x3a8a3c)
}
pub fn warning() -> Hsla {
    pick(0xe5c07b, 0xa87400)
}
pub fn danger() -> Hsla {
    pick(0xe06c75, 0xc8323f)
}

pub fn agent(kind: AgentKind) -> Hsla {
    match kind {
        AgentKind::Claude => pick(0xd19a66, 0xb8692c),
        AgentKind::Codex => pick(0x98c379, 0x3a8a3c),
        AgentKind::Antigravity => pick(0x61afef, 0x3b6fd8),
        AgentKind::Pi => pick(0xc678dd, 0x9b3aa8),
        AgentKind::Shell => pick(0x8b919d, 0x6b717c),
    }
}
