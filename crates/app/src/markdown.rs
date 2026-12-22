//! Formatted Markdown with a copy button on every code block.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use gpui_kit::component::text::{TextView, TextViewState, TextViewStyle};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::l10n::t;
use crate::theme;

/// How long a copy button shows a check mark after a click.
const CONFIRM_FOR: Duration = Duration::from_millis(1500);

/// The text a copy button was last pressed for, while the button confirms it.
struct Copied(u64);
impl Global for Copied {}

fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// A small icon that copies `text` and briefly turns into a check mark.
pub(crate) fn copy_button(
    id: impl Into<ElementId>,
    text: SharedString,
    label: String,
    cx: &App,
) -> Stateful<Div> {
    let key = hash(&text);
    let copied = cx.try_global::<Copied>().is_some_and(|last| last.0 == key);
    let (icon, color) = if copied {
        ("icons/check.svg", theme::success())
    } else {
        ("icons/copy.svg", theme::muted())
    };
    div()
        .id(id)
        .flex_none()
        .size(px(22.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.bg(theme::selected()))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(window, cx)
        })
        .child(svg().path(icon).size(px(13.)).text_color(color))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            cx.set_global(Copied(key));
            cx.refresh_windows();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(CONFIRM_FOR).await;
                cx.update(|cx| {
                    // Another button may have been pressed meanwhile.
                    if cx.try_global::<Copied>().is_some_and(|last| last.0 == key) {
                        cx.remove_global::<Copied>();
                        cx.refresh_windows();
                    }
                })
            })
            .detach();
        })
}

/// Opens a link: in Mansio's browser if it leads to a program on this computer, or else in
/// the user's.
pub(crate) fn open_link(url: &str, window: &mut Window, cx: &mut App) {
    if crate::browser::is_local(url) {
        window.dispatch_action(Box::new(crate::browser::Browse(url.to_owned())), cx);
    } else {
        cx.open_url(url);
    }
}

/// Selectable formatted text. Code blocks show their language and a copy button.
pub(crate) fn view(text: &Entity<TextViewState>) -> TextView {
    TextView::new(text)
        .selectable(true)
        .on_link_click(|url, _, window, cx| open_link(url, window, cx))
        .style(
            TextViewStyle::default()
                // Room for the language and the button above the first line.
                .code_block(StyleRefinement::default().pt(px(32.))),
        )
        .code_block_actions(|block, _, cx| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(theme::small())
                .text_color(theme::faint())
                .children(block.lang().filter(|lang| !lang.is_empty()))
                .child(copy_button("copy", block.code(), t!(cx, "copy-code"), cx))
        })
}
