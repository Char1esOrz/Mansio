//! Edit the commands offered alongside detected terminal agents.
use crate::l10n::t;
use crate::settings_view::{SettingsPage, detail};
use crate::ui::{button, primary_button, section_label};
use crate::workspace::{Overlay, Workspace};
use crate::{settings, theme, tools};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

#[derive(Default)]
pub(crate) struct Editor {
    document: Option<tools::Document>,
    form: Option<Form>,
    error: Option<String>,
    remove: Option<usize>,
    back: Option<(mansio_agents::AgentKind, std::path::PathBuf)>,
}

struct Form {
    index: Option<usize>,
    name: Entity<InputState>,
    line: Entity<InputState>,
}

impl Workspace {
    pub(crate) fn load_custom_tools(&mut self, cx: &mut Context<Self>) {
        self.tool_editor = Editor::default();
        match tools::Document::read(&tools::file_path()) {
            Ok(doc) => {
                self.tools = tools::list(&settings::get(cx).located.names()).0;
                self.tool_editor.document = Some(doc);
            }
            Err(e) => self.tool_editor.error = Some(format!("agents.json: {e}")),
        }
        cx.notify();
    }

    pub(crate) fn add_custom_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_custom_tools(cx);
        if let Some(Overlay::NewSession {
            agent, directory, ..
        }) = &self.overlay
        {
            self.tool_editor.back = Some((*agent, directory.clone()));
        }
        self.overlay = Some(Overlay::Settings(SettingsPage::Custom));
        self.tool_form(None, window, cx);
    }

    fn tool_form(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = &self.tool_editor.document else {
            return;
        };
        let tool = index.map(|i| &doc.entries[i]);
        let label = tool.map(|t| t.name.clone()).unwrap_or_default();
        let line = tool
            .map(|t| shlex::try_join(t.command.iter().map(String::as_str)))
            .transpose();
        let Ok(line) = line else {
            self.tool_editor.error = Some(t!(cx, "custom-invalid"));
            cx.notify();
            return;
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(label));
        let line = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("my-agent --verbose")
                .default_value(line.unwrap_or_default())
        });
        name.update(cx, |state, cx| state.focus(window, cx));
        self.tool_editor.form = Some(Form { index, name, line });
        self.tool_editor.remove = None;
        self.tool_editor.error = None;
        cx.notify();
    }

    fn persist_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = &mut self.tool_editor;
        let Some(doc) = &editor.document else { return };
        let (index, tool) = if let Some(form) = &editor.form {
            let Some(tool) =
                tools::from_fields(&form.name.read(cx).value(), &form.line.read(cx).value())
            else {
                editor.error = Some(t!(cx, "custom-invalid"));
                cx.notify();
                return;
            };
            if doc
                .entries
                .iter()
                .enumerate()
                .any(|(i, t)| Some(i) != form.index && t.name.eq_ignore_ascii_case(&tool.name))
            {
                editor.error = Some(t!(cx, "custom-duplicate"));
                cx.notify();
                return;
            }
            (form.index, Some(tool))
        } else {
            (editor.remove, None)
        };
        match doc.save(&tools::file_path(), index, tool.as_ref()) {
            Ok(true) => {
                let back = editor.back.take();
                self.load_custom_tools(cx);
                if let Some((agent, directory)) = back {
                    self.overlay = Some(Overlay::NewSession {
                        agent,
                        directory,
                        tool,
                    });
                }
                window.focus(&self.focus_handle, cx);
            }
            Ok(false) => editor.error = Some(t!(cx, "custom-changed")),
            Err(e) => editor.error = Some(format!("agents.json: {e}")),
        }
        cx.notify();
    }

    pub(crate) fn render_custom_tools(&self, cx: &mut Context<Self>) -> AnyElement {
        let editor = &self.tool_editor;
        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(detail(t!(cx, "custom-detail")));
        let cancel = button("custom-cancel", t!(cx, "action-cancel")).on_click(cx.listener(
            |this, _, window, cx| {
                let back = this.tool_editor.back.take();
                this.load_custom_tools(cx);
                if let Some((agent, directory)) = back {
                    this.overlay = Some(Overlay::NewSession {
                        agent,
                        directory,
                        tool: None,
                    })
                }
                window.focus(&this.focus_handle, cx);
            },
        ));
        let row = || div().flex().items_center().gap(px(8.));
        if let Some(form) = &editor.form {
            page =
                page.child(section_label(t!(cx, "custom-name")))
                    .child(Input::new(&form.name))
                    .child(section_label(t!(cx, "custom-command")))
                    .child(Input::new(&form.line))
                    .child(detail(t!(cx, "custom-help")))
                    .child(row().justify_end().child(cancel).child(
                        primary_button("custom-save", t!(cx, "custom-save")).on_click(
                            cx.listener(|this, _, window, cx| this.persist_tool(window, cx)),
                        ),
                    ));
        } else if let Some(doc) = &editor.document {
            if let Some(i) = editor.remove {
                page = page
                    .child(div().text_color(theme::text()).child(t!(
                        cx,
                        "custom-confirm",
                        name = doc.entries[i].name.clone()
                    )))
                    .child(
                        row().justify_end().child(cancel).child(
                            button("custom-confirm", t!(cx, "custom-remove"))
                                .text_color(theme::danger())
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.persist_tool(window, cx)
                                    }),
                                ),
                        ),
                    );
            } else {
                for (i, tool) in doc.entries.iter().enumerate() {
                    page = page.child(
                        row()
                            .py(px(9.))
                            .border_b_1()
                            .border_color(theme::border())
                            .child(
                                svg()
                                    .path("icons/square-terminal.svg")
                                    .size(px(18.))
                                    .text_color(theme::accent())
                                    .flex_none(),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(theme::text())
                                            .child(tool.name.clone()),
                                    )
                                    .child(
                                        detail(tool.command.first().cloned().unwrap_or_default())
                                            .truncate(),
                                    ),
                            )
                            .child(button(("custom-edit", i), t!(cx, "custom-edit")).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.tool_form(Some(i), window, cx)
                                }),
                            ))
                            .child(
                                button(("custom-remove", i), t!(cx, "custom-remove"))
                                    .text_color(theme::danger())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.tool_editor.remove = Some(i);
                                        cx.notify();
                                    })),
                            ),
                    );
                }
                page = page.child(row().child(
                    primary_button("custom-add", t!(cx, "custom-add")).on_click(
                        cx.listener(|this, _, window, cx| this.tool_form(None, window, cx)),
                    ),
                ));
            }
        }
        if let Some(error) = &editor.error {
            page = page.child(detail(error.clone()).text_color(theme::danger()));
        }
        page.child(
            row()
                .child(
                    button("custom-json", "agents.json")
                        .text_color(theme::accent())
                        .on_click(cx.listener(|this, _, _, cx| this.edit_tools(cx))),
                )
                .child(
                    button("custom-reload", t!(cx, "custom-reload"))
                        .on_click(cx.listener(|this, _, _, cx| this.load_custom_tools(cx))),
                ),
        )
        .into_any_element()
    }
}
