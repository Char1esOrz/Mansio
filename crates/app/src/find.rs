//! Find in the current tab (⌘F): a chat's messages, or a terminal's screen and history.

use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_term::{Found, Step};

use crate::l10n::t;
use crate::theme;
use crate::ui::icon_button;
use crate::workspace::Workspace;

/// The find bar, open over one tab.
pub(crate) struct Find {
    pub(crate) tab_id: u64,
    input: Entity<InputState>,
    found: Found,
    _subscription: Subscription,
}

/// Where a list of matches ends up after `step`, starting from the match in view, if any.
/// `matches` is in reading order. A new search starts at the latest match, since what one
/// looks for in a conversation is usually near its end.
pub(crate) fn step_through(matches: &[usize], current: Option<usize>, step: Step) -> Option<usize> {
    let last = matches.len().checked_sub(1)?;
    let Some(current) = current else {
        return Some(last);
    };
    Some(match step {
        Step::Stay => matches
            .iter()
            .rposition(|&found| found <= current)
            .unwrap_or(0),
        Step::Next => matches
            .iter()
            .position(|&found| found > current)
            .unwrap_or(0),
        Step::Previous => matches
            .iter()
            .rposition(|&found| found < current)
            .unwrap_or(last),
    })
}

impl Workspace {
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|index| self.tabs.get(index)) else {
            return;
        };
        if !tab.is_live() {
            return;
        }
        let tab_id = tab.id;
        if let Some(find) = &self.find
            && find.tab_id == tab_id
        {
            find.input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        self.close_find(window, cx);
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!(cx, "find-placeholder")));
        let subscription =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => this.find(Step::Stay, cx),
                    InputEvent::PressEnter { shift, .. } => {
                        this.find(if *shift { Step::Next } else { Step::Previous }, cx)
                    }
                    _ => {}
                },
            );
        input.update(cx, |input, cx| input.focus(window, cx));
        self.find = Some(Find {
            tab_id,
            input,
            found: Found::default(),
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.take() else {
            return;
        };
        self.find_in(find.tab_id, "", Step::Stay, cx);
        self.focus_terminal(window, cx);
        cx.notify();
    }

    /// Closes the bar when its tab is no longer the active one.
    pub(crate) fn drop_stale_find(&mut self, cx: &mut Context<Self>) {
        let active = self
            .active
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.id);
        if let Some(find) = self.find.take_if(|find| Some(find.tab_id) != active) {
            self.find_in(find.tab_id, "", Step::Stay, cx);
        }
    }

    pub(crate) fn find(&mut self, step: Step, cx: &mut Context<Self>) {
        let Some(find) = &self.find else {
            return;
        };
        let query = find.input.read(cx).value().to_string();
        let found = self.find_in(find.tab_id, &query, step, cx);
        if let Some(find) = &mut self.find {
            find.found = found;
        }
        cx.notify();
    }

    pub(crate) fn find_in(
        &self,
        tab_id: u64,
        query: &str,
        step: Step,
        cx: &mut Context<Self>,
    ) -> Found {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return Found::default();
        };
        if let Some(chat) = tab.shown_chat() {
            chat.update(cx, |chat, cx| chat.find(query, step, cx))
        } else if let Some(view) = tab.shown_terminal() {
            view.update(cx, |view, cx| view.find(query, step, cx))
        } else {
            Found::default()
        }
    }

    pub(crate) fn render_find(&self, tab_id: u64, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref().filter(|find| find.tab_id == tab_id)?;
        let searching = !find.input.read(cx).value().is_empty();
        let Found { current, total } = find.found;
        Some(
            div()
                .absolute()
                .top(px(8.))
                .right(px(16.))
                .w(px(320.))
                .max_w(relative(0.9))
                .occlude()
                .p(px(4.))
                .flex()
                .items_center()
                .gap(px(2.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::base())
                .shadow_lg()
                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    this.close_find(window, cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&find.input).appearance(false)),
                )
                .when(searching, |bar| {
                    bar.child(
                        div()
                            .flex_none()
                            .px(px(4.))
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(if total == 0 {
                                t!(cx, "find-none")
                            } else {
                                format!("{current}/{total}")
                            }),
                    )
                })
                .child(
                    icon_button("find-previous", "icons/chevron-up.svg")
                        .on_click(cx.listener(|this, _, _, cx| this.find(Step::Previous, cx))),
                )
                .child(
                    icon_button("find-next", "icons/chevron-down.svg")
                        .on_click(cx.listener(|this, _, _, cx| this.find(Step::Next, cx))),
                )
                .child(
                    icon_button("find-close", "icons/x.svg")
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Step, step_through};

    #[test]
    fn steps_through_matches_and_wraps() {
        let matches = [2, 5, 9];
        assert_eq!(step_through(&[], None, Step::Next), None);
        assert_eq!(step_through(&matches, None, Step::Stay), Some(2));
        assert_eq!(step_through(&matches, Some(9), Step::Previous), Some(1));
        assert_eq!(step_through(&matches, Some(2), Step::Previous), Some(2));
        assert_eq!(step_through(&matches, Some(9), Step::Next), Some(0));
        // The query changed: stay close to where the reader is.
        assert_eq!(step_through(&matches, Some(6), Step::Stay), Some(1));
        assert_eq!(step_through(&matches, Some(1), Step::Stay), Some(0));
    }
}
