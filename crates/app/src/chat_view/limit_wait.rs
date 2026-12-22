//! What a chat does once a usage limit is used up: it waits for the limit to be reset, and
//! then has the agent go on, if the user wants that.

use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_acp::UsageLimit;
use mansio_agents::limits::{Error, Limits, Query};

use super::{ChatEvent, ChatView, Draft, Status};
use crate::l10n::t;
use crate::settings::{self, SavedWait};
use crate::theme;
use crate::ui::{button, switch};
use crate::workspace::now_secs;

/// How often it is looked at whether it is time. The clock is compared each time, as timers
/// stand still while the Mac sleeps.
const LOOK_EVERY: Duration = Duration::from_secs(15);
/// How long after the reset the agent goes on, in seconds: clocks differ a little.
const MARGIN: i64 = 45;
/// How long to wait before asking again when the limit resets, in seconds.
const ASK_EVERY: i64 = 10 * 60;
/// The same when it should have been reset, as the network may just be coming back.
const RETRY_EVERY: i64 = 30;
/// How long after the reset to go on without an answer, in seconds.
const GO_ANYWAY: i64 = 10 * 60;
/// How many times in a row to go on just to be stopped again.
const MAX_ATTEMPTS: u8 = 5;
/// A limit that was reset longer ago than this when Mansio opens is left to the user, in
/// seconds.
const FORGET_AFTER: i64 = 24 * 60 * 60;

#[derive(Default)]
pub(super) struct Waiting {
    pub state: Option<SavedWait>,
    /// When the limit stopped the agent, and when the account was last asked about.
    since: i64,
    asked_at: Option<i64>,
    /// How often the agent went on without getting anywhere.
    attempts: u8,
    task: Option<Task<()>>,
}

#[derive(Debug, PartialEq)]
enum Step {
    Rest,
    Ask,
    GoOn,
}

/// What to do now. `ready` tells whether the agent can take a message.
fn next_step(state: SavedWait, since: i64, asked_at: Option<i64>, ready: bool, now: i64) -> Step {
    let ask = |every: i64| {
        if asked_at.is_none_or(|at| now - at >= every || at > now) {
            Step::Ask
        } else {
            Step::Rest
        }
    };
    match state.resets_at {
        None => ask(ASK_EVERY),
        Some(at) if now < at + MARGIN => Step::Rest,
        Some(_) if !state.continues || !ready => Step::Rest,
        // Not before the account was asked once more, if that is possible.
        Some(at) if now >= at.max(since) + MARGIN + GO_ANYWAY => Step::GoOn,
        Some(_) => ask(RETRY_EVERY),
    }
}

impl ChatView {
    /// What is saved with the tab.
    pub fn waits(&self) -> Option<SavedWait> {
        self.waiting.state
    }

    /// Goes on waiting after Mansio was opened again.
    pub fn restore_wait(&mut self, mut state: SavedWait, cx: &mut Context<Self>) {
        let now = now_secs();
        if state.resets_at.is_some_and(|at| now - at > FORGET_AFTER) {
            state.continues = false;
        }
        self.waiting.state = Some(state);
        self.waiting.since = now;
        self.keep_waiting(cx);
    }

    /// A limit ended the agent's turn.
    pub(super) fn limit_reached(&mut self, limit: UsageLimit, cx: &mut Context<Self>) {
        let now = now_secs();
        let resets_at = limit.resets_at.filter(|at| *at > now);
        // Nothing was sent since, so it is the same limit, and the user may have chosen
        // whether to go on.
        if let Some(state) = &mut self.waiting.state {
            state.resets_at = resets_at.or(state.resets_at);
            cx.emit(ChatEvent::Waits);
            cx.notify();
            return;
        }
        self.waiting.state = Some(SavedWait {
            resets_at,
            continues: settings::get(cx).continue_after_limit
                && self.waiting.attempts < MAX_ATTEMPTS,
        });
        self.waiting.since = now;
        self.waiting.asked_at = None;
        self.keep_waiting(cx);
        cx.emit(ChatEvent::Waits);
        cx.notify();
    }

    /// The user went on by themselves.
    pub(super) fn stop_waiting(&mut self, cx: &mut Context<Self>) {
        if self.waiting.state.take().is_some() {
            self.waiting.task = None;
            cx.emit(ChatEvent::Waits);
        }
    }

    /// The agent did something with a message: the limit is not in the way.
    pub(super) fn got_through(&mut self) {
        self.waiting.attempts = 0;
    }

    fn keep_waiting(&mut self, cx: &mut Context<Self>) {
        self.waiting.task = Some(cx.spawn(async move |this, cx| {
            loop {
                let step = this.update(cx, |view, cx| {
                    let waiting = &view.waiting;
                    let state = waiting.state?;
                    let ready = view.status == Status::Ready;
                    cx.notify();
                    Some(next_step(
                        state,
                        waiting.since,
                        waiting.asked_at,
                        ready,
                        now_secs(),
                    ))
                });
                match step {
                    Ok(Some(Step::Rest)) => cx.background_executor().timer(LOOK_EVERY).await,
                    Ok(Some(Step::Ask)) => {
                        let query = this.update(cx, |view, cx| {
                            view.waiting.asked_at = Some(now_secs());
                            crate::limits_view::query(view.agent?, cx)
                        });
                        let Ok(query) = query else { break };
                        let answer = cx
                            .background_spawn(async move {
                                query.as_ref().map_or(Err(Error::Unavailable), Query::run)
                            })
                            .await;
                        let goes_on = this
                            .update(cx, |view, cx| view.limits_told(answer, cx))
                            .unwrap_or(false);
                        if goes_on {
                            let _ = this.update(cx, |view, cx| view.go_on(cx));
                            break;
                        }
                    }
                    Ok(Some(Step::GoOn)) => {
                        let _ = this.update(cx, |view, cx| view.go_on(cx));
                        break;
                    }
                    Ok(None) | Err(_) => break,
                }
            }
        }));
    }

    /// The account's limits as they are now. Returns whether the agent can go on.
    fn limits_told(&mut self, answer: Result<Limits, Error>, cx: &mut Context<Self>) -> bool {
        let model = self.model_in_use();
        let ready = self.status == Status::Ready;
        let Some(state) = &mut self.waiting.state else {
            return false;
        };
        let now = now_secs();
        match answer {
            Ok(limits) => match limits.used_up(&model, now) {
                Some(resets_at) => {
                    if state.resets_at != resets_at {
                        state.resets_at = resets_at;
                        cx.emit(ChatEvent::Waits);
                    }
                    cx.notify();
                    false
                }
                // Right after the limit stopped the agent this may not be known yet.
                None => {
                    let due = match state.resets_at {
                        Some(at) => now >= at,
                        None => now - self.waiting.since >= ASK_EVERY - 1,
                    };
                    due && state.continues && ready
                }
            },
            Err(_) => false,
        }
    }

    /// Has the agent go on where the limit stopped it.
    fn go_on(&mut self, cx: &mut Context<Self>) {
        let attempts = self.waiting.attempts + 1;
        let text = t!(cx, "chat-limit-continue-message");
        self.send(Draft::text(text), cx);
        self.waiting.attempts = attempts;
        cx.emit(ChatEvent::WentOn);
    }

    fn model_in_use(&self) -> String {
        let model = self.config.iter().find(|option| option.id == "model");
        model
            .and_then(|option| option.current_name())
            .unwrap_or_default()
            .to_owned()
    }

    /// Says that the limit is used up, and what happens then.
    pub(super) fn render_limit_wait(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.waiting.state?;
        let now = now_secs();
        let is_over = state.resets_at.is_some_and(|at| at <= now);
        let title = if is_over {
            t!(cx, "chat-limit-over")
        } else {
            t!(cx, "chat-limit-title")
        };
        let when = match state.resets_at {
            Some(_) if is_over => None,
            Some(at) => Some(crate::limits_view::reset_text(at, now, cx)),
            None => Some(t!(cx, "chat-limit-unknown")),
        };
        let row = div()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(10.))
            .gap_y(px(4.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme::warning())
            .bg(theme::elevated())
            .text_size(theme::body())
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .child(div().text_color(theme::text()).child(title))
                    .children(when.map(|when| {
                        div()
                            .text_size(theme::small())
                            .text_color(theme::muted())
                            .child(when)
                    })),
            )
            .child(
                switch(
                    "limit-continues",
                    t!(cx, "chat-limit-continues"),
                    state.continues,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(state) = &mut this.waiting.state {
                        state.continues = !state.continues;
                        this.waiting.attempts = 0;
                        cx.emit(ChatEvent::Waits);
                        cx.notify();
                    }
                })),
            )
            .when(self.status == Status::Ready, |row| {
                row.child(
                    button("limit-go-on", t!(cx, "chat-limit-go-on"))
                        .on_click(cx.listener(|this, _, _, cx| this.go_on(cx))),
                )
            });
        Some(row.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{ASK_EVERY, GO_ANYWAY, MARGIN, RETRY_EVERY, Step, next_step};
    use crate::settings::SavedWait;

    fn step(resets_at: Option<i64>, asked_at: Option<i64>, now: i64) -> Step {
        let state = SavedWait {
            resets_at,
            continues: true,
        };
        next_step(state, 0, asked_at, true, now)
    }

    #[test]
    fn asks_when_the_limit_resets() {
        assert_eq!(step(None, None, 1), Step::Ask);
        assert_eq!(step(None, Some(1), 2), Step::Rest);
        assert_eq!(step(None, Some(1), 1 + ASK_EVERY), Step::Ask);
    }

    #[test]
    fn goes_on_after_the_reset_once_the_account_was_asked() {
        let at = 10_000;
        assert_eq!(step(Some(at), Some(5), at), Step::Rest);
        assert_eq!(step(Some(at), Some(5), at + MARGIN), Step::Ask);
        let now = at + MARGIN;
        assert_eq!(step(Some(at), Some(now), now + 1), Step::Rest);
        assert_eq!(step(Some(at), Some(now), now + RETRY_EVERY), Step::Ask);
        // Without an answer it is tried anyway.
        assert_eq!(step(Some(at), Some(now), now + GO_ANYWAY), Step::GoOn);
    }

    #[test]
    fn stays_when_the_user_does_not_want_it_or_the_agent_is_not_there() {
        let state = |continues| SavedWait {
            resets_at: Some(10),
            continues,
        };
        assert_eq!(next_step(state(false), 0, None, true, 99_999), Step::Rest);
        assert_eq!(next_step(state(true), 0, None, false, 99_999), Step::Rest);
        // Opened long after the reset, the account is asked first.
        assert_eq!(
            next_step(state(true), 99_990, None, true, 99_999),
            Step::Ask
        );
    }
}
