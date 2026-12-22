//! What can be done with a message the user sent: see when that was, fork the conversation
//! there, go back to it, change it, or copy it.

use gpui_kit::component::input::{Escape, InputEvent, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::AgentKind;
use mansio_agy::Target;

use super::{ChatEvent, ChatView, Draft, ForkFrom, Item, Status, UserMessage};
use crate::l10n::t;
use crate::theme;
use crate::ui::{button, tip};

/// A message being changed in place.
pub(super) struct Editing {
    pub index: usize,
    text: Entity<TextareaState>,
    _subscription: Subscription,
}

/// How to get the conversation back to just before a message.
enum Way {
    /// It is the first one, so what is left is a new conversation.
    StartOver,
    /// The agent's server takes this cursor.
    Cursor(String),
    /// Through agy's own list of messages, which has no cursors.
    Listed(Target),
}

/// What happens to the message once the conversation is back before it.
pub(super) enum Then {
    Write(Draft),
    Send(Draft),
}

impl ChatView {
    fn message(&self, index: usize) -> Option<&UserMessage> {
        match self.items.get(index) {
            Some(Item::User(message)) => Some(message),
            _ => None,
        }
    }

    fn is_first(&self, index: usize) -> bool {
        !self.items[..index]
            .iter()
            .any(|item| matches!(item, Item::User(_)))
    }

    /// Whether the conversation can go back to just before a message, and be forked there.
    fn abilities_at(&self, index: usize, message: &UserMessage) -> (bool, bool) {
        if self.status != Status::Ready || self.session_id.is_none() {
            (false, false)
        } else if self.is_first(index) {
            (true, true)
        } else if self.agent == Some(AgentKind::Antigravity) {
            (true, self.can_fork)
        } else {
            message
                .cursor
                .as_ref()
                .map_or((false, false), |cursor| (cursor.rewind, cursor.fork))
        }
    }

    fn way_back(&self, index: usize) -> Option<Way> {
        let message = self.message(index)?;
        if self.is_first(index) {
            return Some(Way::StartOver);
        }
        if self.agent == Some(AgentKind::Antigravity) {
            return Some(Way::Listed(Target {
                text: message.text.clone(),
                later: self.items[index + 1..]
                    .iter()
                    .filter_map(|item| match item {
                        Item::User(message) => Some(message.text.clone()),
                        _ => None,
                    })
                    .collect(),
            }));
        }
        message
            .cursor
            .as_ref()
            .map(|cursor| Way::Cursor(cursor.id.clone()))
    }

    /// Copies the conversation before the message at `index` into a new tab, with the
    /// message in its composer to change and send.
    fn fork_at(&mut self, index: usize, cx: &mut Context<Self>) {
        let (Some(message), Some(way)) = (self.message(index), self.way_back(index)) else {
            return;
        };
        let history = match way {
            Way::StartOver => Vec::new(),
            _ => self.history[..message.history_at.min(self.history.len())].to_vec(),
        };
        let mut fork = ForkFrom {
            session_id: self.session_id.clone(),
            cursor: None,
            back_to: None,
            history,
            text: message.text.clone(),
            images: message.images.clone(),
        };
        match way {
            Way::StartOver => fork.session_id = None,
            Way::Cursor(cursor) => fork.cursor = Some(cursor),
            Way::Listed(target) => fork.back_to = Some(target),
        }
        cx.emit(ChatEvent::Fork(fork));
    }

    /// Takes the conversation back to just before the message at `index`; the message goes
    /// back into the composer.
    fn rewind(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(message) = self.message(index) {
            let draft = Draft {
                text: message.text.clone(),
                images: message.images.clone(),
            };
            self.go_back(index, Then::Write(draft), window, cx);
        }
    }

    fn go_back(&mut self, index: usize, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        if self.status != Status::Ready {
            return;
        }
        let (Some(way), Some(session_id)) = (self.way_back(index), self.session_id.clone()) else {
            return;
        };
        self.stop_editing(cx);
        match way {
            Way::StartOver => self.start_over(then, window, cx),
            way => {
                let Some(client) = self.client.clone() else {
                    return;
                };
                self.status = Status::Starting;
                self.going_back = true;
                let task = cx.spawn_in(window, async move |this, cx| {
                    let result = match way {
                        Way::Cursor(cursor) => client.rewind_session(&session_id, &cursor).await,
                        Way::Listed(Target { text, later }) => {
                            client.rewind_to(&session_id, &text, &later).await
                        }
                        Way::StartOver => Ok(()),
                    };
                    let _ = this.update_in(cx, |view, window, cx| {
                        view.status = Status::Ready;
                        view.going_back = false;
                        match result {
                            Ok(()) => {
                                view.cut_at(index, cx);
                                view.follow(then, window, cx);
                            }
                            Err(error) => {
                                view.keep_edit(then, window, cx);
                                view.complain(error, cx);
                                view.ready(cx);
                            }
                        }
                        cx.notify();
                    });
                });
                self._tasks.push(task);
            }
        }
        cx.notify();
    }

    /// Forgets the message at `index` and what follows it.
    fn cut_at(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(history_at) = self.message(index).map(|message| message.history_at) else {
            return;
        };
        self.items.truncate(index);
        self.history.truncate(history_at);
        self.permissions.clear();
        self.turn_usage = None;
        let count = self.items.len();
        self.scroller.update(cx, |scroller, cx| {
            scroller.reset(count, cx);
            scroller.scroll_to_end(cx);
        });
        self.save_copy();
        cx.emit(ChatEvent::Rewound);
    }

    fn follow(&mut self, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        match then {
            Then::Write(draft) => {
                // Before what was being written meanwhile.
                self.put_back(draft, window, cx);
                self.focus(window, cx);
                if self.status == Status::Ready {
                    self.ready(cx);
                }
            }
            Then::Send(draft) => {
                let waiting = self.queued.take();
                self.queue(draft);
                if let Some(waiting) = waiting {
                    self.queue(waiting);
                }
                if self.status == Status::Ready {
                    self.ready(cx);
                }
            }
        }
    }

    /// The conversation did not go back: a changed message must not get lost.
    fn keep_edit(&mut self, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        if let Then::Send(draft) = then {
            self.put_back(draft, window, cx);
        }
    }

    /// Leaves the session to whoever opens it next.
    fn let_go(&mut self) {
        if let (Some(client), Some(session_id)) = (self.client.take(), &self.session_id)
            && !self.shows_cli()
        {
            if self.agent.is_some_and(AgentKind::served_by_mansio) {
                client.close_session(session_id);
            } else if self.abilities.close {
                client.request_close(session_id);
            }
        }
        self.route = None;
        self.hub = None;
    }

    /// Begins a new conversation in this tab. The one so far stays in the list.
    fn start_over(&mut self, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        // Held until the new session is there, so that the agent's process goes on.
        let hub = self.hub.clone();
        self.let_go();
        self.resume = None;
        self.session_id = None;
        self.usage = None;
        self.turn_usage = None;
        self.categories = None;
        self.total_usage = None;
        cx.emit(ChatEvent::StartedOver);
        self.restart(window, cx);
        self.follow(then, window, cx);
        drop(hub);
    }

    /// Takes the copy this tab was started for back to where it was forked.
    pub(super) fn go_back_in_copy(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(client), Some(session_id)) = (self.client.clone(), self.session_id.clone())
        else {
            return;
        };
        self.going_back = true;
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = client
                .rewind_to(&session_id, &target.text, &target.later)
                .await;
            let _ = this.update(cx, |view, cx| {
                view.going_back = false;
                if let Err(error) = result {
                    view.complain(error, cx);
                }
                // What agy has now takes the place of what is shown.
                view.open_again(cx);
            });
        });
        self._tasks.push(task);
        cx.notify();
    }

    fn answer_trust(&mut self, yes: bool, cx: &mut Context<Self>) {
        self.trust = false;
        cx.notify();
        let Some(client) = self.client.clone().filter(|_| yes) else {
            self.failed(t!(cx, "agy-problem-not-trusted"), cx);
            return;
        };
        self._tasks.push(cx.spawn(async move |this, cx| {
            let result = client.trust_folder().await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => view.open_again(cx),
                Err(error) => view.failed(error.message, cx),
            });
        }));
    }

    /// agy's question whether the user trusts the folder, which only the user can answer.
    pub(super) fn render_trust(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.trust {
            return None;
        }
        let answer = |yes: bool| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| this.answer_trust(yes, cx))
        };
        Some(
            div()
                .w_full()
                .rounded(px(12.))
                .border_1()
                .border_color(theme::accent())
                .bg(theme::elevated())
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .text_size(theme::body())
                .child(
                    div()
                        .text_color(theme::text())
                        .child(t!(cx, "chat-trust-title")),
                )
                .child(
                    div()
                        .text_color(theme::muted())
                        .child(self.launch.working_directory.display().to_string()),
                )
                .child(
                    div()
                        .text_color(theme::muted())
                        .child(t!(cx, "chat-trust-detail")),
                )
                .child(
                    div()
                        .pt(px(4.))
                        .flex()
                        .justify_end()
                        .gap(px(6.))
                        .child(button("trust-no", t!(cx, "action-cancel")).on_click(answer(false)))
                        .child(
                            button("trust-yes", t!(cx, "chat-trust-yes")).on_click(answer(true)),
                        ),
                ),
        )
    }

    /// Learns when the messages were sent from agy's index of them, for conversations whose
    /// record does not tell.
    pub(super) fn load_times(&mut self, cx: &mut Context<Self>) {
        let id = self.session_id.clone().or_else(|| self.resume.clone());
        let (Some(AgentKind::Antigravity), Some(id)) = (self.agent, id) else {
            return;
        };
        let known = |item: &Item| !matches!(item, Item::User(message) if message.sent_at.is_none());
        if self.items.iter().all(known) {
            return;
        }
        let read = cx.background_spawn(async move { mansio_agents::agy_prompts(&id) });
        self._tasks.push(cx.spawn(async move |this, cx| {
            let recorded = read.await;
            let _ = this.update(cx, |view, cx| {
                let mut recorded = recorded.into_iter();
                for item in &mut view.items {
                    let Item::User(message) = item else {
                        continue;
                    };
                    // Both are in order; the record may have messages the chat does not.
                    let mut rest = recorded.clone();
                    if let Some(found) = rest.find(|prompt| {
                        let (sent, shown) = (prompt.text.trim(), message.text.trim());
                        // Messages sent without an answer between them are shown as one.
                        sent == shown || (!sent.is_empty() && shown.starts_with(sent))
                    }) {
                        message.sent_at = message.sent_at.or(found.timestamp);
                        recorded = rest;
                    }
                }
                cx.notify();
            });
        }));
    }

    // ----- Changing a message ----------------------------------------------------------

    pub(super) fn is_editing(&self, index: usize) -> bool {
        self.editing
            .as_ref()
            .is_some_and(|editing| editing.index == index)
    }

    fn edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(message) = self.message(index) else {
            return;
        };
        let value = message.text.clone();
        self.stop_editing(cx);
        let text = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).auto_grow(1, 16);
            state.set_submit_on_enter(true, cx);
            state.set_value(value, window, cx);
            state
        });
        text.update(cx, |state, cx| state.focus(window, cx));
        let subscription = cx.subscribe_in(
            &text,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.send_edit(window, cx),
                InputEvent::Change => {
                    if let Some(index) = this.editing.as_ref().map(|editing| editing.index) {
                        this.changed(index, cx);
                    }
                    cx.notify();
                }
                _ => {}
            },
        );
        self.editing = Some(Editing {
            index,
            text,
            _subscription: subscription,
        });
        self.changed(index, cx);
        cx.notify();
    }

    pub(super) fn stop_editing(&mut self, cx: &mut Context<Self>) {
        if let Some(editing) = self.editing.take() {
            if editing.index < self.items.len() {
                self.changed(editing.index, cx);
            }
            cx.notify();
        }
    }

    /// Sends the changed message in place of the one it was.
    fn send_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = &self.editing else {
            return;
        };
        let index = editing.index;
        let text = editing.text.read(cx).value().trim().to_owned();
        let images = self
            .message(index)
            .map(|message| message.images.clone())
            .unwrap_or_default();
        if text.is_empty() && images.is_empty() {
            return;
        }
        self.go_back(index, Then::Send(Draft { text, images }), window, cx);
    }

    // ----- Rendering -------------------------------------------------------------------

    /// The message being changed, in place of its bubble.
    pub(super) fn render_edit(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let editing = self
            .editing
            .as_ref()
            .filter(|editing| editing.index == index)?;
        let can_send = self.status == Status::Ready;
        Some(
            div()
                .w_full()
                .rounded(px(14.))
                .border_1()
                .border_color(theme::accent())
                .bg(theme::bubble())
                .p(px(6.))
                .flex()
                .flex_col()
                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    this.stop_editing(cx);
                    this.focus(window, cx);
                    cx.stop_propagation();
                }))
                .child(Textarea::new(&editing.text).appearance(false))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .pl(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(theme::small())
                                .text_color(theme::faint())
                                .child(t!(cx, "chat-edit-note")),
                        )
                        .child(button("edit-cancel", t!(cx, "action-cancel")).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.stop_editing(cx);
                                this.focus(window, cx);
                            }),
                        ))
                        .child(
                            button("edit-send", t!(cx, "chat-send"))
                                .when(can_send, |button| {
                                    button
                                        .bg(theme::accent().opacity(0.9))
                                        .text_color(theme::base())
                                        .hover(|style| {
                                            style.bg(theme::accent()).text_color(theme::base())
                                        })
                                })
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.send_edit(window, cx)),
                                ),
                        ),
                ),
        )
    }

    /// When a message was sent and what can be done with it, shown under it while the
    /// pointer is on `group`.
    pub(super) fn render_message_actions(
        &self,
        index: usize,
        message: &UserMessage,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (rewind, fork) = self.abilities_at(index, message);
        let time = message.sent_at.map(|at| {
            div()
                .id(("sent-at", index))
                .pr(px(4.))
                .text_size(theme::small())
                .text_color(theme::faint())
                .tooltip(tip(crate::time::full(at), ""))
                .child(format!(
                    "{} · {}",
                    crate::time::clock(at, cx),
                    crate::time::ago(at, cx)
                ))
        });
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(2.))
            .pt(px(3.))
            .invisible()
            .group_hover(group, |style| style.visible())
            .children(time)
            .when(fork, |row| {
                row.child(action(
                    ("fork", index),
                    "icons/git-branch.svg",
                    t!(cx, "chat-fork-here"),
                    cx.listener(move |this, _, _, cx| this.fork_at(index, cx)),
                ))
            })
            .when(rewind, |row| {
                row.child(action(
                    ("rewind", index),
                    "icons/rotate-ccw.svg",
                    t!(cx, "chat-rewind-here"),
                    cx.listener(move |this, _, window, cx| this.rewind(index, window, cx)),
                ))
                .child(action(
                    ("edit", index),
                    "icons/pencil.svg",
                    t!(cx, "chat-edit-message"),
                    cx.listener(move |this, _, window, cx| this.edit(index, window, cx)),
                ))
            })
            .when(!message.text.is_empty(), |row| {
                row.child(crate::markdown::copy_button(
                    ("copy-message", index),
                    message.text.clone().into(),
                    t!(cx, "copy-message"),
                    cx,
                ))
            })
    }
}

/// A small button that shows only an icon, like the one that copies.
fn action(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: String,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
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
        .tooltip(tip(label, ""))
        .child(svg().path(icon).size(px(13.)).text_color(theme::muted()))
        .on_click(on_click)
}
