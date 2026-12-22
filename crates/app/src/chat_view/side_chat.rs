//! Questions about the conversation that do not become part of it.

use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextViewState;
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_acp::{Error, Event, Hub, Launch, Route, SessionUpdate};
use mansio_agents::AgentKind;

use super::{ChatEvent, ChatView, icon};
use crate::l10n::t;
use crate::theme;
use crate::ui::with_scrollbar;

/// Goes before the first question to a copy of the conversation.
const SIDE_NOTE: &str = "This is a side question from the user. Answer it briefly from the \
    conversation and what you can read. Do not go on with the task, do not write a plan and \
    do not change anything.";
/// agy's mode in which it changes nothing.
const READ_ONLY_MODE: (&str, &str) = ("mode", "plan");

struct Exchange {
    question: String,
    /// `None` while the agent answers.
    answer: Option<Result<Answer, String>>,
}

struct Answer {
    source: String,
    text: Entity<TextViewState>,
}

/// A copy of the conversation that answers, for agents that have no other way.
struct SideCopy {
    /// Runs the copy: a server of the agent's own, beside its command line interface.
    hub: Arc<Hub>,
    session_id: String,
    /// What it said since the last question or tool call.
    said: Arc<Mutex<String>>,
    _route: Route,
}

pub(super) struct SideChat {
    input: Entity<TextareaState>,
    exchanges: Vec<Exchange>,
    copy: Option<Arc<SideCopy>>,
    scroll: ScrollHandle,
    /// Dropping it gives up on the answer.
    answering: Option<Task<()>>,
    _subscription: Subscription,
}

impl SideChat {
    pub fn new(window: &mut Window, cx: &mut Context<ChatView>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .placeholder(t!(cx, "side-chat-placeholder"))
        });
        input.update(cx, |state, cx| state.set_submit_on_enter(true, cx));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.ask_aside(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        Self {
            input,
            exchanges: Vec::new(),
            copy: None,
            scroll: ScrollHandle::new(),
            answering: None,
            _subscription: subscription,
        }
    }

    /// The agent stopped, and its copy of the conversation with it.
    pub fn forget_copy(&mut self) {
        self.copy = None;
        if self.answering.take().is_some() {
            self.exchanges.pop();
        }
    }

    /// Forgets the questions and their answers.
    pub fn clear(&mut self) {
        self.exchanges.clear();
        self.copy = None;
        self.answering = None;
    }
}

/// Has a copy of the session answer; makes the copy if there is none yet.
async fn ask_copy(
    launch: &Launch,
    session_id: &str,
    copy: Option<Arc<SideCopy>>,
    question: &str,
) -> Result<(Arc<SideCopy>, String), Error> {
    let (copy, note) = match copy.filter(|copy| !copy.hub.is_closed()) {
        Some(copy) => (copy, None),
        None => {
            let hub = Hub::spawn(launch).map_err(|error| Error::new(&error.to_string()))?;
            hub.initialize().await?;
            let client = hub.client().clone();
            let cwd: &Path = &launch.working_directory;
            let setup = client.fork_session(session_id, None, cwd).await?;
            let session_id = setup
                .session_id
                .ok_or_else(|| Error::new("the agent did not name the copy"))?;
            let (mode, read_only) = READ_ONLY_MODE;
            client
                .set_config_option(&session_id, mode, read_only)
                .await?;
            let said = Arc::new(Mutex::new(String::new()));
            let route = hub.subscribe(&session_id, {
                let (said, client) = (said.clone(), Arc::downgrade(&client));
                move |event| match event {
                    Event::Update { update, .. } => match update {
                        SessionUpdate::AgentMessageChunk { content, .. } => {
                            said.lock().unwrap().push_str(&content.text());
                        }
                        // What came before it only said what the agent is doing.
                        SessionUpdate::ToolCall(_) => said.lock().unwrap().clear(),
                        _ => {}
                    },
                    Event::Permission(request) => {
                        if let Some(client) = client.upgrade() {
                            client.answer_permission(&request, None);
                        }
                    }
                    Event::Withdrawn { .. } | Event::Closed { .. } => {}
                }
            });
            let copy = SideCopy {
                hub,
                session_id,
                said,
                _route: route,
            };
            (Arc::new(copy), Some(SIDE_NOTE))
        }
    };
    copy.said.lock().unwrap().clear();
    let prompt = note
        .into_iter()
        .chain([question])
        .map(|text| serde_json::json!({"type": "text", "text": text}))
        .collect();
    let client = copy.hub.client();
    client.prompt(&copy.session_id, prompt, None).await?;
    let answer = std::mem::take(&mut *copy.said.lock().unwrap());
    Ok((copy, answer))
}

impl ChatView {
    /// The side chat's input, to give it the focus.
    pub(crate) fn side_chat_focus(&self, cx: &App) -> FocusHandle {
        self.side.input.read(cx).focus_handle(cx)
    }

    fn can_ask_aside(&self) -> bool {
        self.session_id.is_some()
            && !self.unnamed
            && !self.exited
            && self.side.answering.is_none()
            && (self.can_fork || self.agent.is_some_and(AgentKind::served_by_mansio))
    }

    fn ask_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let question = self.side.input.read(cx).value().trim().to_owned();
        let (Some(hub), Some(session_id)) = (self.hub.clone(), self.session_id.clone()) else {
            return;
        };
        if question.is_empty() || !self.can_ask_aside() {
            return;
        }
        self.side
            .input
            .update(cx, |state, cx| state.set_value("", window, cx));
        let earlier: Vec<(String, String)> = self
            .side
            .exchanges
            .iter()
            .filter_map(|exchange| match &exchange.answer {
                Some(Ok(answer)) => Some((exchange.question.clone(), answer.source.clone())),
                _ => None,
            })
            .collect();
        self.side.exchanges.push(Exchange {
            question: question.clone(),
            answer: None,
        });
        self.side.scroll.scroll_to_bottom();
        let launch = self.launch.clone();
        let copy = self.side.copy.clone();
        let own_server = self.agent.is_some_and(AgentKind::served_by_mansio);
        self.side.answering = Some(cx.spawn(async move |this, cx| {
            let result = if own_server {
                hub.client()
                    .side_question(&session_id, &question, &earlier)
                    .await
                    .map(|answer| (None, answer))
            } else {
                ask_copy(&launch, &session_id, copy, &question)
                    .await
                    .map(|(copy, answer)| (Some(copy), answer))
            };
            let _ = this.update(cx, |view, cx| view.answered_aside(result, cx));
        }));
        cx.notify();
    }

    fn answered_aside(
        &mut self,
        result: Result<(Option<Arc<SideCopy>>, String), Error>,
        cx: &mut Context<Self>,
    ) {
        self.side.answering = None;
        let answer = match result {
            Ok((copy, answer)) => {
                if let Some(copy) = copy
                    && self
                        .side
                        .copy
                        .as_ref()
                        .is_none_or(|known| known.session_id != copy.session_id)
                {
                    cx.emit(ChatEvent::SideCopy(copy.session_id.clone()));
                    self.side.copy = Some(copy);
                }
                if answer.trim().is_empty() {
                    Err(t!(cx, "side-chat-no-answer"))
                } else {
                    Ok(Answer {
                        text: cx.new(|cx| TextViewState::markdown(answer.trim(), cx)),
                        source: answer.trim().to_owned(),
                    })
                }
            }
            Err(error) => Err(error.message),
        };
        if let Some(last) = self.side.exchanges.last_mut() {
            last.answer = Some(answer);
        }
        self.side.scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(crate) fn render_side_chat(&self, cx: &mut Context<Self>) -> AnyElement {
        let side = &self.side;
        let typed = !side.input.read(cx).value().trim().is_empty();
        let can_send = typed && self.can_ask_aside();
        let copies = !self.agent.is_some_and(AgentKind::served_by_mansio);
        let body: AnyElement = if side.exchanges.is_empty() {
            div()
                .flex_1()
                .min_h_0()
                .px(px(24.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .text_center()
                .text_size(theme::body())
                .text_color(theme::faint())
                .child(icon("icons/messages-square.svg", 22., theme::faint()))
                .child(t!(cx, "side-chat-about"))
                .when(copies, |note| {
                    note.child(
                        div()
                            .text_size(theme::small())
                            .child(t!(cx, "side-chat-copies")),
                    )
                })
                .into_any_element()
        } else {
            with_scrollbar(
                div()
                    .id("side-chat")
                    .flex_1()
                    .min_h_0()
                    .track_scroll(&side.scroll)
                    .overflow_y_scroll()
                    .px(px(14.))
                    .py(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .text_size(theme::body())
                    .children(
                        side.exchanges
                            .iter()
                            .enumerate()
                            .map(|(index, exchange)| render_exchange(index, exchange, cx)),
                    ),
                &side.scroll,
            )
            .flex_1()
            .into_any_element()
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when(!side.exchanges.is_empty(), |page| {
                page.child(div().px(px(10.)).pt(px(6.)).flex().justify_end().child(
                    crate::ui::button("side-chat-clear", t!(cx, "side-chat-clear")).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.side.clear();
                            cx.notify();
                        }),
                    ),
                ))
            })
            .child(body)
            .child(
                div()
                    .m(px(10.))
                    .p(px(6.))
                    .flex_none()
                    .flex()
                    .items_end()
                    .gap(px(6.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::surface())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme::body())
                            .child(Textarea::new(&side.input).appearance(false)),
                    )
                    .child(
                        div()
                            .id("side-chat-send")
                            .flex_none()
                            .size(px(26.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(if can_send {
                                theme::accent()
                            } else {
                                theme::hover()
                            })
                            .when(can_send, |button| button.cursor_pointer())
                            .child(icon(
                                "icons/arrow-up.svg",
                                14.,
                                if can_send {
                                    theme::base()
                                } else {
                                    theme::faint()
                                },
                            ))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.ask_aside(window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }
}

fn render_exchange(index: usize, exchange: &Exchange, cx: &App) -> AnyElement {
    let answer: AnyElement = match &exchange.answer {
        None => div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_color(theme::faint())
            .child(Spinner::new().with_size(gpui_kit::component::Size::XSmall))
            .child(t!(cx, "side-chat-answering"))
            .into_any_element(),
        Some(Err(error)) => div()
            .text_color(theme::danger())
            .child(error.clone())
            .into_any_element(),
        Some(Ok(answer)) => div()
            .text_color(theme::text())
            .child(crate::markdown::view(&answer.text))
            .child(
                div()
                    .ml(px(-4.))
                    .pt(px(4.))
                    .flex()
                    .child(crate::markdown::copy_button(
                        ("copy-side-answer", index),
                        answer.source.clone().into(),
                        t!(cx, "copy-answer"),
                        cx,
                    )),
            )
            .into_any_element(),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div().flex().justify_end().child(
                div()
                    .max_w(relative(0.9))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(10.))
                    .bg(theme::hover())
                    .text_color(theme::text())
                    .child(exchange.question.clone()),
            ),
        )
        .child(answer)
        .into_any_element()
}
