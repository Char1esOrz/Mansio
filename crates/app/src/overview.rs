//! The side panel's first page: where the agent works and what it reads, the files it made
//! and the changes not committed yet, each leading to its own page.

use std::path::{Path, PathBuf};

use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::AgentKind;
use mansio_agents::extensions::Scope;

use crate::l10n::t;
use crate::theme;
use crate::ui::{agent_name, button, directory_name, display_path, icon_button};
use crate::workspace::{Overlay, SidePage, Workspace};

/// Created files listed.
const MAX_CREATED: usize = 8;

/// The file `agent` reads its instructions from, in a project that has none yet.
fn instruction_file(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::Claude => "CLAUDE.md",
        _ => "AGENTS.md",
    }
}

fn heading(text: String) -> Div {
    div()
        .px(px(8.))
        .pt(px(4.))
        .pb(px(4.))
        .text_size(theme::body())
        .text_color(theme::text())
        .child(text)
}

fn row(id: impl Into<ElementId>, icon: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(8.))
        .min_h(theme::scaled(32.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .gap(px(12.))
        .text_size(theme::body())
        .text_color(theme::text())
        .child(
            svg()
                .path(icon)
                .size(px(16.))
                .flex_none()
                .text_color(theme::muted()),
        )
}

fn name(text: String) -> Div {
    div().min_w_0().truncate().child(text)
}

/// Text after a row's name, which gives way first.
fn note(text: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_color(theme::faint())
        .child(text)
}

fn separator() -> Div {
    div()
        .mx(px(8.))
        .my(px(8.))
        .h(px(1.))
        .flex_none()
        .bg(theme::border())
}

fn open_in_editor(path: &Path) {
    let _ = std::process::Command::new("open")
        .arg("-t")
        .arg(path)
        .spawn();
}

impl Workspace {
    pub(crate) fn render_overview(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(tab) = self.active.and_then(|index| self.tabs.get(index)) else {
            return div()
                .p(px(14.))
                .text_size(theme::small())
                .text_color(theme::faint())
                .child(t!(cx, "timeline-no-tab"))
                .into_any_element();
        };
        let agent = tab.agent;
        let is_agent = agent != AgentKind::Shell;
        let clickable =
            |row: Stateful<Div>| row.cursor_pointer().hover(|style| style.bg(theme::hover()));
        // The pages behind the figures may still show the tab before.
        let data = self
            .extensions
            .data
            .as_ref()
            .filter(|_| self.extensions.key.as_ref() == Some(&(agent, tab.cwd.clone())));
        let changes = Some(&self.changes).filter(|state| state.dir.as_ref() == Some(&tab.cwd));
        let repo = changes.and_then(|state| state.repo.as_ref());

        let folder = tab.cwd.clone();
        let mut page = div()
            .id("overview")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .px(px(8.))
            .py(px(10.))
            .flex()
            .flex_col()
            .child(heading(t!(cx, "overview-environment")))
            .child(
                row("overview-agent", "icons/box.svg")
                    .child(name(agent_name(agent, cx)))
                    .child(div().flex_1())
                    .child(
                        icon_button("overview-settings", "icons/settings.svg").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.overlay = Some(Overlay::Settings(Default::default()));
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(
                clickable(row("overview-folder", "icons/folder.svg"))
                    .child(name(directory_name(&folder)).flex_none())
                    .children(
                        folder
                            .parent()
                            .map(|parent| note(format!("· {}", display_path(parent)))),
                    )
                    .on_click(move |_, _, cx| cx.reveal_path(&folder)),
            );
        if repo.is_some() {
            let branch = changes
                .and_then(|state| state.head.0.clone())
                .unwrap_or_else(|| t!(cx, "side-changes-detached"));
            page = page.child(
                clickable(row("overview-branch", "icons/git-branch.svg"))
                    .child(name(branch))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.show_side_page(SidePage::Changes, window, cx)
                    })),
            );
        }

        let running = tab
            .chat
            .as_ref()
            .map_or(0, |chat| chat.read(cx).running_tasks());
        if running > 0 {
            page = page.child(
                clickable(row("overview-tasks", "icons/list-checks.svg"))
                    .child(name(t!(cx, "tasks-running", count = running)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.show_side_page(SidePage::Tasks, window, cx)
                    })),
            );
        }

        if let Some(data) = data.filter(|_| is_agent) {
            let own: Vec<&PathBuf> = data
                .instructions
                .iter()
                .filter(|(scope, _)| *scope == Scope::Project)
                .map(|(_, path)| path)
                .collect();
            let line = row("overview-instructions", "icons/sticky-note.svg")
                .child(name(t!(cx, "overview-instructions")).flex_none());
            page = page.child(match own.first() {
                Some(path) => {
                    let file = path.to_path_buf();
                    clickable(line)
                        .child(note(
                            own.iter()
                                .map(|path| directory_name(path))
                                .collect::<Vec<_>>()
                                .join(", "),
                        ))
                        .on_click(move |_, _, _| open_in_editor(&file))
                }
                None => line.child(div().flex_1()).child(
                    button("overview-add-instructions", t!(cx, "overview-add")).on_click(
                        cx.listener(move |this, _, window, cx| {
                            let prompt = t!(
                                cx,
                                "overview-instructions-prompt",
                                file = instruction_file(agent)
                            );
                            this.put_in_composer(prompt, window, cx);
                        }),
                    ),
                ),
            });
            if let Some(memory) = data.memory.clone() {
                page = page.child(
                    clickable(row("overview-memory", "icons/brain.svg"))
                        .child(name(t!(cx, "overview-memory")))
                        .on_click(move |_, _, _| open_in_editor(&memory)),
                );
            }
            let servers = data
                .mcp_servers
                .iter()
                .filter(|server| server.enabled)
                .count();
            page = page.child(separator()).child(
                clickable(
                    div()
                        .id("overview-connectors")
                        .px(px(8.))
                        .min_h(theme::scaled(32.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(theme::body())
                        .text_color(theme::text()),
                )
                .child(t!(cx, "ext-mcp"))
                .child(
                    svg()
                        .path("icons/chevron-right.svg")
                        .size(px(13.))
                        .text_color(theme::muted()),
                )
                .child(div().flex_1())
                .child(div().text_color(theme::muted()).child(t!(
                    cx,
                    "overview-connected",
                    count = servers
                )))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.show_side_page(SidePage::Extensions, window, cx)
                })),
            );
        }

        let created: Vec<PathBuf> = tab
            .chat
            .as_ref()
            .map(|chat| chat.read(cx).created_files())
            .unwrap_or_default()
            .into_iter()
            .filter(|path| path.is_file())
            .take(MAX_CREATED)
            .collect();
        if !created.is_empty() {
            page = page
                .child(separator())
                .child(heading(t!(cx, "overview-created")));
            for (index, path) in created.into_iter().enumerate() {
                let inside = path
                    .strip_prefix(&tab.cwd)
                    .ok()
                    .map(|path| path.to_string_lossy().into_owned());
                let folder = inside
                    .as_deref()
                    .and_then(|path| path.rsplit_once('/'))
                    .map(|(folder, _)| folder.to_owned());
                let cwd = tab.cwd.clone();
                page = page.child(
                    clickable(row(("overview-created", index), "icons/file.svg"))
                        .child(name(directory_name(&path)))
                        .children(folder.map(note))
                        .on_click(cx.listener(move |this, _, window, cx| match &inside {
                            Some(inside) => {
                                this.show_side_page(SidePage::Files, window, cx);
                                this.preview_file_in(cwd.clone(), inside.clone(), cx);
                            }
                            None => open_in_editor(&path),
                        })),
                );
            }
        }

        if let (Some(state), Some(_)) = (changes, repo) {
            let files = state.files.as_deref().unwrap_or_default();
            let (added, removed) = files
                .iter()
                .filter_map(|file| file.lines)
                .fold((0, 0), |(a, r), (fa, fr)| (a + fa, r + fr));
            page = page
                .child(separator())
                .child(heading(t!(cx, "side-changes")));
            let line = clickable(row("overview-changes", "icons/diff.svg")).on_click(cx.listener(
                |this, _, window, cx| this.show_side_page(SidePage::Changes, window, cx),
            ));
            page = page.child(if files.is_empty() {
                line.child(note(t!(cx, "side-changes-none")))
            } else {
                line.child(
                    div()
                        .text_color(theme::success())
                        .child(format!("+{added}")),
                )
                .child(
                    div()
                        .text_color(theme::danger())
                        .child(format!("−{removed}")),
                )
            });
            let ask = |id: &'static str,
                       label: &'static str,
                       prompt: &'static str,
                       cx: &mut Context<Self>| {
                button(id, t!(cx, label))
                    .bg(theme::hover())
                    .text_color(theme::text())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // A button in a row leads elsewhere than the row.
                        cx.stop_propagation();
                        let prompt = t!(cx, prompt);
                        this.put_in_composer(prompt, window, cx);
                    }))
            };
            let mut actions = div()
                .px(px(8.))
                .pt(px(6.))
                .flex()
                .flex_wrap()
                .justify_end()
                .gap(px(8.));
            if is_agent && !files.is_empty() {
                actions = actions.child(ask(
                    "overview-commit",
                    "overview-commit",
                    "side-changes-commit-prompt",
                    cx,
                ));
            }
            if is_agent && !state.has_remote {
                actions = actions.child(ask(
                    "overview-publish",
                    "overview-publish",
                    "overview-publish-prompt",
                    cx,
                ));
            }
            page = page.child(actions);
        }
        page.into_any_element()
    }
}
