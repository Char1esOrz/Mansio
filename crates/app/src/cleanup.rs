//! Settings → Clean up: what agents have left behind, for the user to choose what goes.
//!
//! Listed are folders agents made on their own that no conversation uses, conversations in
//! which nothing was said, and conversations that ran in folders for temporary files. A
//! folder the user chose for a project is never listed; see [`mansio_agents::clean`].

use std::collections::BTreeSet;
use std::path::PathBuf;

use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::clean::{self, Folder, Purpose, Uses};
use mansio_agents::{AgentKind, SessionSummary};

use crate::l10n::t;
use crate::projects::project_key;
use crate::settings;
use crate::settings_view::detail;
use crate::theme;
use crate::time;
use crate::ui::{agent_name, badge, button, display_path, section_label, tip};
use crate::workspace::{Workspace, now_secs};

/// What was found.
#[derive(Default)]
struct Found {
    folders: Vec<Folder>,
    /// Conversations in which nothing was said.
    empty: Vec<SessionSummary>,
    /// Those in folders for temporary files.
    passing: Vec<SessionSummary>,
}

impl Found {
    fn sessions(&self) -> impl Iterator<Item = &SessionSummary> {
        self.empty.iter().chain(&self.passing)
    }
}

#[derive(Default)]
pub(crate) struct Cleanup {
    found: Option<Found>,
    /// The items that are ticked, by their [`folder_key`] or [`session_key`].
    chosen: BTreeSet<String>,
    /// The user is asked whether to delete what is ticked.
    asks: bool,
    looks: bool,
    deletes: bool,
}

/// One thing in the list.
struct Entry {
    agent: AgentKind,
    /// What it is ticked by; `None` if it cannot be deleted here.
    key: Option<String>,
    title: String,
    place: String,
    note: String,
    /// A folder to show in the Finder.
    path: Option<PathBuf>,
}

fn folder_key(folder: &Folder) -> String {
    folder.path.to_string_lossy().into_owned()
}

fn session_key(session: &SessionSummary) -> String {
    crate::session_marks::key(session.agent, &session.id)
}

/// "12 KB", "3.4 MB".
fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB"] {
        if value < 1000. {
            break;
        }
        value /= 1000.;
        unit = next;
    }
    if value < 10. && unit != "B" {
        format!("{value:.1} {unit}")
    } else {
        format!("{value:.0} {unit}")
    }
}

/// The projects of the sidebar that lose their last conversation with `leaving`.
fn emptied(sessions: &[SessionSummary], leaving: &[SessionSummary]) -> BTreeSet<String> {
    let leaves = |session: &SessionSummary| {
        leaving
            .iter()
            .any(|other| session_key(other) == session_key(session))
    };
    let mut projects: BTreeSet<String> = leaving.iter().map(project_key).collect();
    for session in sessions.iter().filter(|session| !leaves(session)) {
        projects.remove(&project_key(session));
    }
    projects
}

/// A box to tick.
fn tick(on: bool) -> Div {
    div()
        .size(px(16.))
        .flex_none()
        .rounded(px(4.))
        .border_1()
        .border_color(if on { theme::accent() } else { theme::faint() })
        .flex()
        .items_center()
        .justify_center()
        .when(on, |tick| {
            tick.bg(theme::accent()).child(
                svg()
                    .path("icons/check.svg")
                    .size(px(12.))
                    .text_color(theme::base()),
            )
        })
}

impl Workspace {
    /// Looks for what can go. What was ticked before and is still there stays ticked.
    pub(crate) fn look_for_litter(&mut self, cx: &mut Context<Self>) {
        if self.cleanup.looks || self.cleanup.deletes {
            return;
        }
        self.cleanup.looks = true;
        self.cleanup.asks = false;
        let settings = settings::get(cx);
        let mut chosen: Vec<PathBuf> = settings.chosen_folders.iter().cloned().collect();
        chosen.extend(settings.recent_directories.iter().cloned());
        let running: Vec<PathBuf> = self.tabs.iter().map(|tab| tab.cwd.clone()).collect();
        let open: BTreeSet<String> = self
            .tabs
            .iter()
            .filter_map(|tab| {
                let id = tab.session_id.as_deref()?;
                Some(crate::session_marks::key(tab.agent, id))
            })
            .collect();
        let task = cx.background_spawn(async move {
            let Some(home) = mansio_agents::home_dir() else {
                return Found::default();
            };
            let now = now_secs();
            // Read again: the list in the sidebar can be behind, and leaves some out.
            let sessions = mansio_agents::scan_all();
            let uses = Uses {
                sessions: &sessions,
                chosen: &chosen,
                running: &running,
            };
            let is_closed = |session: &SessionSummary| !open.contains(&session_key(session));
            let mut empty = clean::empty_conversations(&home, now);
            empty.retain(|session| {
                let is_chosen = |cwd| chosen.iter().any(|folder| folder == cwd);
                is_closed(session) && !session.cwd.as_ref().is_some_and(is_chosen)
            });
            let mut passing = clean::passing_conversations(uses, now);
            passing.retain(is_closed);
            passing.sort_by_key(|session| -session.updated);
            Found {
                folders: clean::folders(&home, uses, now),
                empty,
                passing,
            }
        });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                let there: BTreeSet<String> = found
                    .folders
                    .iter()
                    .filter(|folder| folder.is_removable())
                    .map(folder_key)
                    .chain(found.sessions().map(session_key))
                    .collect();
                this.cleanup.chosen.retain(|key| there.contains(key));
                this.cleanup.found = Some(found);
                this.cleanup.looks = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Deletes what is ticked.
    fn clean_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cleanup.asks = false;
        let Some(found) = &self.cleanup.found else {
            return;
        };
        let is_chosen = |key: String| self.cleanup.chosen.contains(&key);
        let folders: Vec<Folder> = found
            .folders
            .iter()
            .filter(|folder| folder.is_removable() && is_chosen(folder_key(folder)))
            .cloned()
            .collect();
        let sessions: Vec<SessionSummary> = found
            .sessions()
            .filter(|session| is_chosen(session_key(session)))
            .cloned()
            .collect();
        if let Some(busy) = sessions.iter().find(|session| self.is_busy(session)) {
            let text = t!(cx, "project-remove-busy", title = busy.title.clone());
            self.show_notice(text, true, cx);
            return;
        }
        let mut projects = emptied(&self.sessions, &sessions);
        projects.extend(folders.iter().map(folder_key));
        settings::update(cx, |settings| {
            settings.project_order.retain(|key| !projects.contains(key));
        });
        if !sessions.is_empty() {
            self.delete_sessions(sessions, None, window, cx);
        }
        self.cleanup.deletes = true;
        self.cleanup.chosen.clear();
        let task = cx.background_spawn(async move {
            let mut failed = Vec::new();
            for folder in &folders {
                if let Err(error) = clean::remove(folder) {
                    log::warn!("could not remove a folder an agent made: {error}");
                    failed.push(error.to_string());
                }
            }
            (folders.len(), failed)
        });
        cx.spawn(async move |this, cx| {
            let (count, failed) = task.await;
            // Conversations have a notice of their own when they are gone.
            let _ = this.update(cx, |this, cx| {
                this.cleanup.deletes = false;
                if let Some(reason) = failed.first() {
                    let text = t!(
                        cx,
                        "cleanup-failed",
                        count = failed.len(),
                        reason = reason.clone()
                    );
                    this.show_notice(text, true, cx);
                } else if count > 0 {
                    this.show_notice(t!(cx, "cleanup-done", count = count), false, cx);
                }
                this.look_for_litter(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn toggle_all(&mut self, keys: &[String], cx: &mut Context<Self>) {
        let chosen = &mut self.cleanup.chosen;
        if keys.iter().all(|key| chosen.contains(key)) {
            chosen.retain(|key| !keys.contains(key));
        } else {
            chosen.extend(keys.iter().cloned());
        }
        self.cleanup.asks = false;
        cx.notify();
    }

    pub(crate) fn render_cleanup(&self, cx: &mut Context<Self>) -> AnyElement {
        let page = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(detail(t!(cx, "cleanup-about")));
        let Some(found) = &self.cleanup.found else {
            return page
                .child(detail(t!(cx, "cleanup-looking")))
                .into_any_element();
        };
        if found.folders.is_empty() && found.sessions().next().is_none() {
            return page
                .child(detail(t!(cx, "cleanup-nothing")).text_color(theme::success()))
                .into_any_element();
        }
        let of = |purpose: Purpose| {
            let folders = found.folders.iter();
            folders
                .filter(move |folder| folder.purpose == purpose)
                .collect::<Vec<_>>()
        };
        page.children(self.render_folders("cleanup-work", of(Purpose::Work), cx))
            .children(self.render_folders("cleanup-records", of(Purpose::Records), cx))
            .children(self.render_sessions("cleanup-empty", &found.empty, cx))
            .children(self.render_sessions("cleanup-passing", &found.passing, cx))
            .into_any_element()
    }

    /// A group of items with its title, what it holds, and a link that ticks all of it.
    fn render_litter(
        &self,
        title: &'static str,
        entries: Vec<Entry>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if entries.is_empty() {
            return None;
        }
        let count = entries.len();
        let keys: Vec<String> = entries.iter().filter_map(|e| e.key.clone()).collect();
        let all = !keys.is_empty() && keys.iter().all(|key| self.cleanup.chosen.contains(key));
        let label = if all {
            t!(cx, "cleanup-choose-none")
        } else {
            t!(cx, "cleanup-choose-all")
        };
        let about = match title {
            "cleanup-work" => t!(cx, "cleanup-work-detail"),
            "cleanup-records" => t!(cx, "cleanup-records-detail"),
            "cleanup-empty" => t!(cx, "cleanup-empty-detail"),
            _ => t!(cx, "cleanup-passing-detail"),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(section_label(format!("{} · {}", t!(cx, title), count)))
                        .when(!keys.is_empty(), |line| {
                            line.child(
                                button(SharedString::from(format!("{title}-all")), label)
                                    .text_color(theme::accent())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_all(&keys, cx)
                                    })),
                            )
                        }),
                )
                .child(detail(about))
                .child(
                    div()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme::border())
                        .overflow_hidden()
                        .children(entries.into_iter().enumerate().map(|(index, entry)| {
                            self.render_entry(entry, cx).when(index > 0, |row| {
                                row.border_t_1().border_color(theme::border())
                            })
                        })),
                ),
        )
    }

    fn render_entry(&self, entry: Entry, cx: &mut Context<Self>) -> Stateful<Div> {
        let Entry {
            agent,
            key,
            title,
            place,
            note,
            path,
        } = entry;
        let on = key
            .as_ref()
            .is_some_and(|key| self.cleanup.chosen.contains(key));
        let id = key.clone().unwrap_or_else(|| place.clone());
        let can = key.is_some();
        div()
            .id(SharedString::from(format!("cleanup-{id}")))
            .tooltip(tip(place.clone(), ""))
            .px(px(10.))
            .py(px(7.))
            .flex()
            .items_center()
            .gap(px(10.))
            .when(can, |row| {
                row.cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .child(tick(on))
            })
            .when(!can, |row| row.child(div().size(px(16.)).flex_none()))
            .when_some(key, |row, key| {
                row.on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_all(std::slice::from_ref(&key), cx)
                }))
            })
            .child(badge(agent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::body())
                            .text_color(if can { theme::text() } else { theme::muted() })
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(place),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(theme::small())
                    .text_color(theme::muted())
                    .child(note),
            )
            .when_some(path, |row, path| {
                row.child(
                    crate::ui::icon_button(
                        SharedString::from(format!("cleanup-show-{id}")),
                        "icons/folder.svg",
                    )
                    .tooltip(tip(t!(cx, "cleanup-show"), ""))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.reveal_path(&path);
                    }),
                )
            })
    }

    fn render_folders(
        &self,
        title: &'static str,
        folders: Vec<&Folder>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let home = mansio_agents::home_dir().unwrap_or_default();
        let entries = folders.into_iter().map(|folder| Entry {
            agent: folder.agent,
            key: folder.is_removable().then(|| folder_key(folder)),
            title: folder.name(&home),
            place: display_path(&folder.path),
            note: if !folder.is_removable() {
                let size = size(folder.bytes);
                t!(cx, "cleanup-has-files", count = folder.files, size = size)
            } else if folder.bytes == 0 {
                t!(cx, "cleanup-is-empty")
            } else {
                size(folder.bytes)
            },
            path: Some(folder.path.clone()),
        });
        let entries = entries.collect();
        self.render_litter(title, entries, cx)
    }

    fn render_sessions(
        &self,
        title: &'static str,
        sessions: &[SessionSummary],
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let entries = sessions.iter().map(|session| Entry {
            agent: session.agent,
            key: Some(session_key(session)),
            title: match session.title.as_str() {
                "" => t!(cx, "cleanup-untitled"),
                title => title.to_owned(),
            },
            place: match &session.cwd {
                Some(cwd) => display_path(cwd),
                None => agent_name(session.agent, cx),
            },
            note: time::relative(session.updated, cx),
            path: None,
        });
        let entries = entries.collect();
        self.render_litter(title, entries, cx)
    }

    /// The buttons below the page, and the question before anything is deleted.
    pub(crate) fn render_cleanup_buttons(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.cleanup;
        let line = div().flex_1().min_w_0().flex().items_center().gap(px(8.));
        if state.asks {
            return line
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(theme::body())
                        .text_color(theme::danger())
                        .child(t!(cx, "cleanup-sure", count = state.chosen.len())),
                )
                .child(
                    button("cleanup-cancel", t!(cx, "action-cancel")).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.cleanup.asks = false;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button("cleanup-confirm", t!(cx, "session-delete-confirm"))
                        .border_1()
                        .border_color(theme::danger())
                        .text_color(theme::danger())
                        .on_click(cx.listener(|this, _, window, cx| this.clean_up(window, cx))),
                );
        }
        let busy = state.looks || state.deletes;
        line.child(
            button("cleanup-look", t!(cx, "cleanup-look"))
                .when(busy, |button| button.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| this.look_for_litter(cx))),
        )
        .when(!state.chosen.is_empty() && !busy, |line| {
            line.child(
                button(
                    "cleanup-delete",
                    t!(cx, "cleanup-delete", count = state.chosen.len()),
                )
                .border_1()
                .border_color(theme::border())
                .text_color(theme::danger())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.cleanup.asks = true;
                    cx.notify();
                })),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use mansio_agents::{AgentKind, SessionSummary};

    fn session(id: &str, cwd: &str) -> SessionSummary {
        SessionSummary {
            agent: AgentKind::Claude,
            id: id.to_owned(),
            title: id.to_owned(),
            cwd: Some(cwd.into()),
            updated: 0,
            path: None,
            run_state: None,
            desktop_app: false,
        }
    }

    #[test]
    fn a_project_goes_with_its_last_conversation() {
        let all = [session("1", "/a"), session("2", "/a"), session("3", "/b")];
        let projects = super::emptied(&all, &all[1..]);
        assert_eq!(projects.into_iter().collect::<Vec<_>>(), ["/b"]);
    }

    #[test]
    fn writes_sizes() {
        for (bytes, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (1_200, "1.2 KB"),
            (131_392_000, "131 MB"),
        ] {
            assert_eq!(super::size(bytes), text);
        }
    }
}
