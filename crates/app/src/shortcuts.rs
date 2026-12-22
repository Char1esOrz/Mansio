//! The keyboard shortcut sheet (⌘/).

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::keymap;
use crate::l10n::t;
use crate::theme;
use crate::workspace::{Overlay, Workspace};

/// A shortcut's key combinations, each a list of key caps, and its description.
type Shortcut = (&'static [&'static [&'static str]], &'static str);

/// Groups of shortcuts: the heading's message ID and the rows. Message IDs are those of
/// the menu bar where the action is in it, so both say the same.
const GROUPS: &[(&str, &[Shortcut])] = &[
    (
        "shortcuts-sessions",
        &[
            (&[&["⌘", "T"]], "menu-new-session"),
            (&[&["⌘", "K"]], "menu-quick-switch"),
            (&[&["⌘", "P"]], "menu-open-file"),
            (&[&["⌘", "I"]], "menu-next-waiting"),
            (&[&["⌘", "⇧", "D"]], "menu-fork"),
            (&[&["⌘", "⇧", "R"]], "menu-rewind"),
            (&[&["⌘", "R"]], "menu-refresh"),
        ],
    ),
    (
        "shortcuts-tabs",
        &[
            (&[&["⌘", "1"], &["⌘", "9"]], "shortcuts-select-tab"),
            (&[&["⌘", "⇧", "]"], &["⌃", "⇥"]], "menu-next-tab"),
            (&[&["⌘", "⇧", "["], &["⌃", "⇧", "⇥"]], "menu-previous-tab"),
            (&[&["⌘", "⇧", "M"]], "menu-toggle-cli"),
            (&[&["⌘", "\\"]], "menu-split"),
            (&[&["⌥", "click"]], "shortcuts-open-beside"),
            (&[&["⌘", "W"]], "menu-close-tab"),
            (&[&["⌘", "⇧", "T"]], "menu-reopen-tab"),
            (&[&["⌘", "F"]], "menu-find"),
            (&[&["⌘", "click"]], "shortcuts-open-link"),
            (&[&["⌘", "G"]], "menu-find-next"),
            (&[&["⌘", "⇧", "G"]], "menu-find-previous"),
        ],
    ),
    (
        "shortcuts-message",
        &[
            (&[&["↩"]], "shortcuts-send"),
            (&[&["⇧", "↩"]], "shortcuts-new-line"),
            (&[&["/"]], "shortcuts-commands"),
            (&[&["@"]], "shortcuts-mention"),
            (&[&["⌘", "L"]], "menu-focus-composer"),
            (&[&["⌘", "E"]], "menu-toggle-composer"),
        ],
    ),
    (
        "shortcuts-window",
        &[
            (&[&["⌘", "B"]], "menu-toggle-sidebar"),
            (&[&["⌘", "J"]], "menu-toggle-timeline"),
            (&[&["⌘", ";"]], "menu-side-chat"),
            (&[&["⌘", "⇧", "S"]], "menu-tasks"),
            (&[&["⌘", "⇧", "U"]], "menu-usage"),
            (&[&["⌘", "+"]], "menu-larger-text"),
            (&[&["⌘", "−"]], "menu-smaller-text"),
            (&[&["⌘", "0"]], "menu-usual-text"),
            (&[&["⌘", ","]], "menu-settings"),
            (&[&["⌘", "/"]], "menu-shortcuts"),
        ],
    ),
];

impl Workspace {
    /// Opens the sheet, or closes it if it is open.
    pub(crate) fn toggle_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Shortcuts)) {
            self.dismiss_overlay(window, cx);
            return;
        }
        self.overlay = Some(Overlay::Shortcuts);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(crate) fn render_shortcuts(&self, cx: &mut Context<Self>) -> AnyElement {
        let changes = cx.global::<keymap::Changes>();
        let error = changes.error.clone();
        let mut columns = [column(), column()];
        for (index, (heading, rows)) in GROUPS.iter().enumerate() {
            let mut group = div().flex().flex_col().child(
                div()
                    .pb(px(6.))
                    .text_size(theme::small())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::muted())
                    .child(t!(cx, heading)),
            );
            for (combinations, label) in *rows {
                // What the user chose instead, if anything.
                let chosen = label
                    .strip_prefix("menu-")
                    .and_then(|action| changes.keys.get(action));
                let combinations: Vec<Vec<String>> = match chosen {
                    Some(keys) => keys.as_deref().map(keymap::caps).into_iter().collect(),
                    None => combinations
                        .iter()
                        .map(|caps| caps.iter().map(|cap| (*cap).to_owned()).collect())
                        .collect(),
                };
                let mut keys = div().flex_none().flex().items_center().gap(px(8.));
                for combination in &combinations {
                    let mut caps = div().flex().gap(px(3.));
                    for key in combination {
                        caps = caps.child(key_cap(key, cx));
                    }
                    keys = keys.child(caps);
                }
                let label = t!(cx, label);
                group = group.child(
                    div()
                        .h(theme::scaled(30.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::body())
                                .text_color(theme::text())
                                .child(label.trim_end_matches(['…', '.']).to_owned()),
                        )
                        .child(keys),
                );
            }
            let side = index % 2;
            columns[side] = std::mem::replace(&mut columns[side], div()).child(group);
        }
        let [left, right] = columns;
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .child(
                div()
                    .px(px(20.))
                    .pt(px(18.))
                    .text_size(theme::title())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(t!(cx, "menu-shortcuts")),
            )
            .child(
                div()
                    .id("shortcuts")
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(20.))
                    .flex()
                    .gap(px(36.))
                    .child(left)
                    .child(right),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(20.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div().flex_1().min_w_0().text_size(theme::small()).map(
                            |line| match error {
                                Some(error) => line.text_color(theme::danger()).child(t!(
                                    cx,
                                    "shortcuts-error",
                                    error = error
                                )),
                                None => line
                                    .text_color(theme::faint())
                                    .child(t!(cx, "shortcuts-note")),
                            },
                        ),
                    )
                    .child(
                        crate::ui::button("edit-shortcuts", t!(cx, "action-edit-quick-actions"))
                            .text_color(theme::accent())
                            .on_click(cx.listener(|this, _, _, cx| this.edit_shortcuts(cx))),
                    ),
            )
            .into_any_element()
    }
}

fn column() -> Div {
    div().flex_1().min_w_0().flex().flex_col().gap(px(20.))
}

fn key_cap(key: &str, cx: &App) -> Div {
    div()
        .min_w(px(20.))
        .h(theme::scaled(20.))
        .px(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::base())
        .text_size(theme::small())
        .text_color(theme::muted())
        .child(if key == "click" {
            t!(cx, "shortcuts-click")
        } else {
            key.to_owned()
        })
}
