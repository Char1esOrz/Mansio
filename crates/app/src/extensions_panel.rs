//! The side panel's Extensions page: the MCP servers, skills, plugins and instruction
//! files the active tab's agent loads in its working directory. Read-only.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::AgentKind;
use mansio_agents::extensions::{self, Extensions, Scope};

use crate::l10n::t;

use crate::theme;
use crate::ui::with_scrollbar;
use crate::workspace::Workspace;

#[derive(Default)]
pub(crate) struct ExtensionsState {
    /// The agent and directory the list was read for.
    pub key: Option<(AgentKind, PathBuf)>,
    pub data: Option<Arc<Extensions>>,
    pub loading: bool,
    pub show_builtin: bool,
    pub scroll: ScrollHandle,
}

impl Workspace {
    /// Reads the active tab's extensions if they are not loaded yet, or always when `force`.
    pub(crate) fn refresh_extensions(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|index| self.tabs.get(index)) else {
            return;
        };
        let key = (tab.agent, tab.cwd.clone());
        if self.extensions.loading || (!force && self.extensions.key.as_ref() == Some(&key)) {
            return;
        }
        let Some(home) = mansio_agents::home_dir() else {
            return;
        };
        if self.extensions.key.as_ref() != Some(&key) {
            self.extensions.data = None;
            self.extensions.show_builtin = false;
        }
        self.extensions.loading = true;
        let (agent, cwd) = key.clone();
        let task = cx.background_spawn(async move { extensions::discover(agent, &home, &cwd) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                this.extensions.loading = false;
                this.extensions.key = Some(key);
                this.extensions.data = Some(Arc::new(found));
                cx.notify();
                // The active tab may have changed while reading.
                this.refresh_extensions(false, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn render_extensions(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div()
            .id("extensions-body")
            .track_scroll(&self.extensions.scroll)
            .flex_1()
            .overflow_y_scroll()
            .px(px(10.))
            .pb(px(12.))
            .flex()
            .flex_col();
        let tab = self.active.and_then(|index| self.tabs.get(index));
        let message = match (tab, &self.extensions.data) {
            (None, _) => Some(t!(cx, "timeline-no-tab")),
            (Some(tab), _) if tab.agent == AgentKind::Shell => Some(t!(cx, "ext-shell")),
            (Some(_), None) => Some(t!(cx, "ext-loading")),
            _ => None,
        };
        if let Some(message) = message {
            return with_scrollbar(body.child(note(message)), &self.extensions.scroll).flex_1();
        }
        let (Some(tab), Some(data)) = (tab, self.extensions.data.as_ref()) else {
            return with_scrollbar(body, &self.extensions.scroll).flex_1();
        };
        let cwd = tab.cwd.clone();

        // MCP servers.
        body = body.child(heading(t!(cx, "ext-mcp"), data.mcp_servers.len()));
        if data.mcp_servers.is_empty() {
            body = body.child(note(t!(cx, "ext-none")));
        }
        for (index, server) in data.mcp_servers.iter().enumerate() {
            let source = server.source.clone();
            body = body.child(
                row(("mcp", index), source)
                    .when(!server.enabled, |row| row.opacity(0.55))
                    .child(
                        title_line(server.name.clone())
                            .child(badge(scope_label(&server.scope, cx)))
                            .child(badge(server.transport.clone()))
                            .when(!server.enabled, |line| {
                                line.child(badge(t!(cx, "ext-disabled")))
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(crate::settings::get(cx).font_family.clone())
                            .text_size(theme::caption())
                            .text_color(theme::faint())
                            .child(server.target.clone()),
                    ),
            );
        }

        // Skills, with the agent's built-in ones folded away.
        let (builtin, own): (Vec<_>, Vec<_>) = data
            .skills
            .iter()
            .enumerate()
            .partition(|(_, skill)| skill.scope == Scope::Builtin);
        body = body.child(heading(t!(cx, "ext-skills"), own.len()));
        if own.is_empty() {
            body = body.child(note(t!(cx, "ext-none")));
        }
        let show_builtin = self.extensions.show_builtin;
        let visible = own
            .into_iter()
            .chain(builtin.iter().copied().filter(|_| show_builtin));
        for (index, skill) in visible {
            body = body.child(
                row(("skill", index), skill.path.clone())
                    .child(
                        title_line(skill.name.clone()).child(badge(scope_label(&skill.scope, cx))),
                    )
                    .when(!skill.description.is_empty(), |row| {
                        row.child(
                            div()
                                .w_full()
                                .text_size(theme::small())
                                .text_color(theme::faint())
                                .child(clip(&skill.description, 110)),
                        )
                    }),
            );
        }
        if !builtin.is_empty() {
            let label = if show_builtin {
                t!(cx, "ext-hide-builtin")
            } else {
                t!(cx, "ext-builtin-count", count = builtin.len())
            };
            body = body.child(
                div()
                    .id("toggle-builtin")
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(theme::small())
                    .text_color(theme::muted())
                    .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.extensions.show_builtin = !this.extensions.show_builtin;
                        cx.notify();
                    }))
                    .child(label),
            );
        }

        // Plugins.
        if !data.plugins.is_empty() {
            body = body.child(heading(t!(cx, "ext-plugins"), data.plugins.len()));
            for (index, plugin) in data.plugins.iter().enumerate() {
                body = body.child(
                    row(("plugin", index), plugin.source.clone())
                        .when(!plugin.enabled, |row| row.opacity(0.55))
                        .child(
                            title_line(plugin.name.clone()).when(!plugin.enabled, |line| {
                                line.child(badge(t!(cx, "ext-disabled")))
                            }),
                        ),
                );
            }
        }

        // Instruction files.
        if !data.instructions.is_empty() {
            body = body.child(heading(t!(cx, "ext-instructions"), data.instructions.len()));
            for (index, (scope, path)) in data.instructions.iter().enumerate() {
                body = body.child(row(("instructions", index), path.clone()).child(
                    title_line(display_path(path, &cwd)).child(badge(scope_label(scope, cx))),
                ));
            }
        }
        let body = body.child(div().pt(px(14.)).child(note(t!(cx, "ext-note"))));
        with_scrollbar(body, &self.extensions.scroll).flex_1()
    }
}

fn scope_label(scope: &Scope, cx: &App) -> String {
    match scope {
        Scope::Project => t!(cx, "ext-scope-project"),
        Scope::User => t!(cx, "ext-scope-user"),
        Scope::Builtin => t!(cx, "ext-scope-builtin"),
        Scope::Plugin(name) => name.clone(),
    }
}

/// The path relative to the working directory, or with `~` for the home directory.
fn display_path(path: &Path, cwd: &Path) -> String {
    if let Ok(relative) = path.strip_prefix(cwd) {
        return relative.display().to_string();
    }
    if let Some(home) = mansio_agents::home_dir()
        && let Ok(relative) = path.strip_prefix(&home)
    {
        return format!("~/{}", relative.display());
    }
    path.display().to_string()
}

/// The first `limit` characters, with an ellipsis when cut. (`line_clamp` lays out the
/// last line of long text past the panel's edge.)
fn clip(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_string(),
    }
}

fn heading(text: String, count: usize) -> Div {
    div()
        .pt(px(14.))
        .pb(px(4.))
        .px(px(8.))
        .flex()
        .gap(px(6.))
        .text_size(theme::small())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::faint())
        .child(text)
        .child(count.to_string())
}

fn note(text: String) -> Div {
    div()
        .px(px(8.))
        .py(px(4.))
        .text_size(theme::small())
        .text_color(theme::faint())
        .child(text)
}

/// A clickable entry that opens `file` in the default text editor.
fn row(id: impl Into<ElementId>, file: PathBuf) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(8.))
        .py(px(6.))
        .rounded(px(6.))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .on_click(move |_, _, _| {
            let _ = std::process::Command::new("open")
                .arg("-t")
                .arg(&file)
                .spawn();
        })
        .flex()
        .flex_col()
        .gap(px(3.))
}

fn title_line(name: String) -> Div {
    div().flex().items_center().gap(px(6.)).min_w_0().child(
        div()
            .min_w_0()
            .truncate()
            .text_size(theme::body())
            .text_color(theme::text())
            .child(name),
    )
}

fn badge(text: String) -> Div {
    div()
        .flex_none()
        .px(px(5.))
        .rounded(px(4.))
        .bg(theme::hover())
        .text_size(theme::caption())
        .text_color(theme::muted())
        .child(text)
}
