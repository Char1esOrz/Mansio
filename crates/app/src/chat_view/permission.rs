//! The question whether an agent may use a tool, and the names of tool calls.

use std::path::Path;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_acp::{PermissionOption, PermissionRequest, ToolCallUpdate};
use mansio_agents::AgentKind;
use serde_json::Value;

use super::{ChatView, Item, icon, merge};
use crate::l10n::t;
use crate::theme;
use crate::ui::{display_path, with_scrollbar};

/// How high a long command gets before it scrolls.
const MAX_COMMAND_HEIGHT: f32 = 220.;
/// Lines of a command that surely fit in that height, and characters in one of them.
const VISIBLE_LINES: usize = 10;
const LINE_LENGTH: usize = 60;
/// How many of the files a change touches are listed.
const MAX_FILES: usize = 12;

/// How the servers of Mansio begin the title of a tool call, and the message that says the
/// same in the user's language.
const VERBS: [(&str, &str); 10] = [
    ("Read ", "tool-read"),
    ("Write ", "tool-write"),
    ("Edit ", "tool-edit"),
    ("Glob ", "tool-find"),
    ("Grep ", "tool-grep"),
    ("Fetch ", "tool-fetch"),
    ("Search ", "tool-search"),
    ("View ", "tool-view"),
    ("Agent: ", "tool-agent"),
    ("Task: ", "tool-agent"),
];

/// The message for a title made that way, and what it is about.
fn named<'a>(kind: Option<&str>, title: &'a str) -> Option<(&'static str, &'a str)> {
    // A command is its own title, and can begin with any word.
    if matches!(kind, None | Some("execute" | "other")) {
        return None;
    }
    VERBS
        .iter()
        .find_map(|(verb, key)| Some((*key, title.strip_prefix(verb)?)))
}

pub(super) fn tool_title(call: &ToolCallUpdate, cx: &App) -> String {
    let title = call.title.as_deref().unwrap_or_default();
    if title.is_empty() {
        return t!(cx, "chat-tool");
    }
    match named(call.kind.as_deref(), title) {
        Some((key, object)) => t!(cx, key, object = object.to_owned()),
        None => title.to_owned(),
    }
}

/// What the user has to know to answer.
#[derive(Debug, PartialEq)]
struct Asked {
    /// The whole command, for a tool that runs one.
    command: Option<String>,
    /// Why the agent wants it, in its own words.
    reason: Option<String>,
    files: Vec<String>,
}

fn asked(call: &ToolCallUpdate) -> Asked {
    let input = |key: &str| {
        let text = call.raw_input.as_ref()?.get(key).and_then(Value::as_str)?;
        (!text.trim().is_empty()).then(|| text.trim().to_owned())
    };
    let mut files: Vec<String> = Vec::new();
    for location in call.locations.iter().flatten() {
        if !files.contains(&location.path) {
            files.push(location.path.clone());
        }
    }
    let runs = call.kind.as_deref() == Some("execute");
    Asked {
        command: input("command").filter(|_| runs),
        reason: input("description"),
        files,
    }
}

/// Whether a command may be too long to be seen as a whole. Then the user is told, so that
/// nobody allows what they have not seen.
fn is_long(command: &str) -> bool {
    let lines = command
        .lines()
        .map(|line| line.chars().count() / LINE_LENGTH + 1);
    lines.sum::<usize>() > VISIBLE_LINES
}

// Keep edits on the pending request. Answering or withdrawing it drops the
// draft, even when the next question uses exactly the same option IDs.
fn toggle(option: &mut PermissionOption) {
    option.kind = match option.kind.as_str() {
        "checked" => "unchecked",
        "unchecked" => "checked",
        _ => return,
    }
    .into();
}

fn selection(options: &[PermissionOption], text: &str) -> Option<String> {
    let keys: String = options
        .iter()
        .filter(|o| o.kind == "checked")
        .map(|o| o.option_id.as_str())
        .collect();
    let text = text.trim();
    if text.is_empty() {
        (!keys.is_empty()).then(|| format!("multi:{keys}"))
    } else {
        Some(format!("multi:{keys}:{text}"))
    }
}

pub(super) struct WriteIn {
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl ChatView {
    pub(super) fn prepare_write_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let offered = self.agent == Some(AgentKind::Antigravity)
            && self.permissions.front().is_some_and(|r| {
                r.tool_call.kind.as_deref() == Some("question")
                    && r.options.iter().any(|o| o.option_id == "write-in")
            });
        if !offered {
            self.write_in = None;
        } else if self.write_in.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder(t!(cx, "chat-write-in")));
            let subscription = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.write_in = Some(WriteIn {
                input,
                _subscription: subscription,
            });
        }
    }

    fn selected_answers(&self, request: &PermissionRequest, cx: &App) -> Option<String> {
        let text = self.write_in.as_ref().map(|w| w.input.read(cx).value());
        selection(&request.options, text.as_deref().unwrap_or_default())
    }

    /// The tool call a request is about: what the chat shows of it, with what the request
    /// adds.
    fn requested(&self, request: &PermissionRequest) -> ToolCallUpdate {
        let id = &request.tool_call.tool_call_id;
        let shown = self.items.iter().rev().find_map(|item| match item {
            Item::Tool { call, .. } if call.tool_call_id == *id => Some((**call).clone()),
            _ => None,
        });
        match shown {
            Some(mut call) => {
                merge(&mut call, request.tool_call.clone());
                call
            }
            None => request.tool_call.clone(),
        }
    }

    fn render_checkbox(
        &self,
        request: &PermissionRequest,
        number: usize,
        option: &PermissionOption,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let request_id = request.request_id.clone();
        let checked = option.kind == "checked";
        div()
            .id(("choice", number))
            .w_full()
            .min_w_0()
            .flex()
            .items_start()
            .gap(px(8.))
            .p(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(theme::hover()))
            .child(
                div()
                    .flex_none()
                    .size(px(16.))
                    .mt(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme::muted())
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(checked, |mark| {
                        mark.bg(theme::accent())
                            .border_color(theme::accent())
                            .child(icon("icons/check.svg", 13., theme::base()))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::body())
                    .text_color(theme::text())
                    .child(option.name.clone()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(option) = this
                    .permissions
                    .front_mut()
                    .filter(|r| r.request_id == request_id)
                    .and_then(|r| r.options.get_mut(number))
                {
                    toggle(option);
                    cx.notify();
                }
            }))
    }

    pub(super) fn render_permission(
        &self,
        request: &PermissionRequest,
        cx: &mut Context<Self>,
    ) -> Div {
        let call = self.requested(request);
        let asked = asked(&call);
        let heading = match call.kind.as_deref() {
            Some("question") => t!(cx, "chat-question"),
            Some("unclear") => t!(cx, "chat-question-unclear"),
            _ => t!(cx, "chat-permission"),
        };
        let monospace = crate::settings::get(cx).font_family.clone();
        // Wrapping the row moves whole buttons. Each label also needs a finite
        // width so a long command can wrap inside its own hit target.
        let mut buttons = div().w_full().flex_none().flex().flex_wrap().gap(px(6.));
        let questionnaire = self.agent == Some(AgentKind::Antigravity)
            && call.kind.as_deref() == Some("question")
            && request
                .options
                .iter()
                .any(|o| matches!(o.option_id.as_str(), "multi:" | "write-in"));
        let multiple = questionnaire
            && request
                .options
                .iter()
                .any(|o| matches!(o.kind.as_str(), "checked" | "unchecked"));
        let mut preset_buttons = None;
        let mut checks = div().w_full().flex_none().flex().flex_col().gap(px(4.));
        for (number, option) in request.options.iter().enumerate() {
            if multiple && matches!(option.kind.as_str(), "checked" | "unchecked") {
                checks = checks.child(self.render_checkbox(request, number, option, cx));
                continue;
            }
            let request_id = request.request_id.clone();
            let id = option.option_id.clone();
            let submit = questionnaire && matches!(id.as_str(), "multi:" | "write-in");
            if submit && !multiple {
                preset_buttons = Some(buttons);
                buttons = div().w_full().flex_none().flex().flex_wrap().gap(px(6.));
            }
            let disabled = submit && self.selected_answers(request, cx).is_none();
            let allows = submit || option.allows();
            let label = if submit {
                if option.kind == "next" {
                    t!(cx, "chat-next-question")
                } else {
                    t!(cx, "chat-submit-answers")
                }
            } else {
                self.answer_label(option, cx)
            };
            buttons = buttons.child(
                div()
                    .id(("permission", number))
                    .max_w_full()
                    .min_w_0()
                    .px(px(12.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .text_size(theme::body())
                    .cursor_pointer()
                    .when(allows, |button| {
                        button
                            .bg(theme::accent())
                            .text_color(theme::base())
                            .hover(|style| style.opacity(0.9))
                    })
                    .when(!allows, |button| {
                        button
                            .border_1()
                            .border_color(theme::border())
                            .text_color(theme::text())
                            .hover(|style| style.bg(theme::hover()))
                    })
                    .child(label)
                    .when(disabled, |button| button.opacity(0.5).cursor_default())
                    .when(!disabled, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            let Some(current) = this
                                .permissions
                                .front()
                                .filter(|r| r.request_id == request_id)
                            else {
                                return;
                            };
                            if submit {
                                if let Some(answer) = this.selected_answers(current, cx) {
                                    this.answer(Some(answer), cx);
                                }
                            } else {
                                this.answer(Some(id.clone()), cx);
                            }
                        }))
                    }),
            );
        }
        let (scroll_content, actions) = if questionnaire {
            (preset_buttons.unwrap_or(checks), Some(buttons))
        } else {
            (buttons, None)
        };
        let more = asked.files.len().saturating_sub(MAX_FILES);
        let what = div()
            .id("permission-details")
            .max_h(px(MAX_COMMAND_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&self.permission_scroll)
            .pr(px(10.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .text_size(theme::body())
            .text_color(theme::text())
            .map(|what| match &asked.command {
                Some(command) => what
                    .font_family(monospace.clone())
                    .child(div().flex_none().child(command.clone())),
                // The heading says all there is to say.
                None if call.kind.as_deref() == Some("unclear") => what,
                None => what.child(div().flex_none().child(tool_title(&call, cx))),
            })
            .children(asked.files.iter().take(MAX_FILES).map(|file| {
                div()
                    .flex_none()
                    .font_family(monospace.clone())
                    .text_size(theme::small())
                    .text_color(theme::muted())
                    .child(display_path(Path::new(file)))
            }))
            .when(more > 0, |what| {
                what.child(
                    div()
                        .flex_none()
                        .text_size(theme::small())
                        .text_color(theme::muted())
                        .child(t!(cx, "chat-more-files", count = more)),
                )
            });
        div()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(theme::warning())
            .bg(theme::elevated())
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(theme::heading())
                    .text_color(theme::text())
                    .child(icon("icons/shield-alert.svg", 15., theme::warning()))
                    .child(heading),
            )
            .children(asked.reason.map(|reason| {
                div()
                    .text_size(theme::body())
                    .text_color(theme::muted())
                    .line_clamp(4)
                    .child(reason)
            }))
            .child(with_scrollbar(what, &self.permission_scroll))
            .when(asked.command.as_deref().is_some_and(is_long), |card| {
                card.child(
                    div()
                        .text_size(theme::small())
                        .text_color(theme::warning())
                        .child(t!(cx, "chat-permission-long")),
                )
            })
            .child(with_scrollbar(
                div()
                    .id("permission-options")
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .track_scroll(&self.options_scroll)
                    .child(scroll_content),
                &self.options_scroll,
            ))
            .children(self.write_in.as_ref().map(|w| Input::new(&w.input)))
            .children(actions)
    }
}

#[cfg(test)]
mod tests {
    use mansio_acp::ToolCallUpdate;
    use serde_json::{Value, json};

    use super::{PermissionOption, asked, is_long, named, selection, toggle};

    #[test]
    fn checkboxes_allow_edits_before_a_single_submission() {
        let mut options: Vec<PermissionOption> = serde_json::from_value(json!([
            {"optionId":"1", "kind":"unchecked", "name":"Map"},
            {"optionId":"2", "kind":"checked", "name":"Chart"},
            {"optionId":"multi:", "kind":"submit", "name":"Submit"}
        ]))
        .unwrap();
        assert_eq!(selection(&options, "").as_deref(), Some("multi:2"));
        toggle(&mut options[0]);
        assert_eq!(selection(&options, "").as_deref(), Some("multi:12"));
        assert_eq!(
            selection(&options, " 其他: 紫色 ").as_deref(),
            Some("multi:12:其他: 紫色")
        );
        toggle(&mut options[1]);
        assert_eq!(selection(&options, "").as_deref(), Some("multi:1"));
        toggle(&mut options[0]);
        assert_eq!(selection(&options, "紫色").as_deref(), Some("multi::紫色"));
        assert_eq!(selection(&options, "   "), None);
    }

    fn call(value: Value) -> ToolCallUpdate {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn only_titles_of_known_tools_are_translated() {
        assert_eq!(
            named(Some("edit"), "Edit a.txt +1"),
            Some(("tool-edit", "a.txt +1"))
        );
        assert_eq!(
            named(Some("search"), "Grep Read "),
            Some(("tool-grep", "Read "))
        );
        assert_eq!(named(Some("execute"), "Read the manual"), None);
        assert_eq!(named(Some("other"), "Search docs"), None);
        assert_eq!(named(Some("edit"), "Edited"), None);
    }

    #[test]
    fn a_question_shows_the_whole_command_and_every_file() {
        let run = asked(&call(json!({
            "toolCallId": "1", "kind": "execute", "title": "echo hi",
            "rawInput": {"command": "echo hi\nrm -r build\n", "description": "Clean up"}
        })));
        assert_eq!(run.command.as_deref(), Some("echo hi\nrm -r build"));
        assert_eq!(run.reason.as_deref(), Some("Clean up"));

        let edit = asked(&call(json!({
            "toolCallId": "2", "kind": "edit", "rawInput": {"command": "x", "description": ""},
            "locations": [{"path": "/a"}, {"path": "/b"}, {"path": "/a"}]
        })));
        assert_eq!(edit.command, None);
        assert_eq!(edit.reason, None);
        assert_eq!(edit.files, ["/a", "/b"]);
    }

    #[test]
    fn a_long_command_is_pointed_out() {
        assert!(!is_long("cargo test"));
        assert!(is_long(&"echo hi\n".repeat(20)));
        assert!(is_long(&"x".repeat(1000)));
    }
}
