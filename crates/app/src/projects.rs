//! The projects of the sidebar: the directories that have sessions, or had some.
//!
//! They keep their places. Opening, using or deleting a session never moves one; only the
//! user does. A project stays when its last session is deleted, until the user removes it.

use std::collections::BTreeMap;
use std::path::Path;

use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::SessionSummary;

use crate::l10n::t;
use crate::settings;
use crate::theme;
use crate::ui::{badge, button, directory_name, display_path, primary_button};
use crate::workspace::{Overlay, Workspace};

/// How many of the sessions the question names.
const NAMED: usize = 5;

/// What a session's project is known by: its directory.
pub(crate) fn project_key(session: &SessionSummary) -> String {
    session
        .cwd
        .as_deref()
        .map(|cwd| cwd.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Gives projects that have no place yet one at the top, in the order of `sessions`. One
/// that was removed is new again once a session of it goes on. One without sessions stays
/// while its directory is there. Returns whether anything changed.
pub(crate) fn place(
    order: &mut Vec<String>,
    removed: &mut BTreeMap<String, i64>,
    sessions: &[SessionSummary],
    is_there: impl Fn(&str) -> bool,
) -> bool {
    let before = (order.len(), removed.len());
    let mut new: Vec<String> = Vec::new();
    for session in sessions {
        let key = project_key(session);
        if removed.get(&key).is_some_and(|at| session.updated > *at) {
            removed.remove(&key);
        }
        if !order.contains(&key) && !new.contains(&key) && !removed.contains_key(&key) {
            new.push(key);
        }
    }
    order.retain(|key| sessions.iter().any(|s| project_key(s) == *key) || is_there(key));
    let changed = !new.is_empty() || before != (order.len(), removed.len());
    order.splice(0..0, new);
    changed
}

/// Puts a project where `target` is; those between the two move up or down by one.
pub(crate) fn move_project(order: &mut Vec<String>, key: &str, target: &str) {
    let place = |wanted: &str| order.iter().position(|key| key == wanted);
    if let (Some(from), Some(to)) = (place(key), place(target)) {
        let key = order.remove(from);
        order.insert(to, key);
    }
}

/// The question what to do with the sessions of a project the user removes.
pub(crate) struct Removal {
    key: String,
}

impl Workspace {
    fn sessions_in(&self, key: &str) -> Vec<SessionSummary> {
        let inside = |session: &&SessionSummary| project_key(session) == key;
        self.sessions.iter().filter(inside).cloned().collect()
    }

    /// Takes a project out of the list. If it has sessions, the user is asked about them.
    pub(crate) fn ask_to_remove_project(&mut self, key: String, cx: &mut Context<Self>) {
        if self.sessions_in(&key).is_empty() {
            settings::update(cx, |settings| {
                settings.project_order.retain(|known| *known != key);
            });
        } else {
            self.overlay = Some(Overlay::RemoveProject(Removal { key }));
        }
        cx.notify();
    }

    fn remove_project(&mut self, delete: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::RemoveProject(Removal { key })) = self.overlay.take() else {
            return;
        };
        self.dismiss_overlay(window, cx);
        let sessions = self.sessions_in(&key);
        if delete {
            if let Some(busy) = sessions.iter().find(|session| self.is_busy(session)) {
                let text = t!(cx, "project-remove-busy", title = busy.title.clone());
                self.show_notice(text, true, cx);
                return;
            }
            self.delete_sessions(sessions, Some(key), window, cx);
            return;
        }
        settings::update(cx, |settings| {
            settings.project_order.retain(|known| *known != key);
            let now = crate::workspace::now_secs();
            settings.removed_projects.insert(key, now);
        });
        cx.notify();
    }

    pub(crate) fn render_remove_project(
        &self,
        removal: &Removal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sessions = self.sessions_in(&removal.key);
        let count = sessions.len();
        let directory = (!removal.key.is_empty()).then(|| Path::new(&removal.key));
        let name = directory
            .map(directory_name)
            .unwrap_or_else(|| t!(cx, "session-group-unknown"));
        let line = |text: String| {
            div()
                .flex()
                .gap(px(8.))
                .text_size(theme::body())
                .text_color(theme::muted())
                .child(div().flex_none().child("•"))
                .child(div().flex_1().min_w_0().child(text))
        };
        let mut named = div()
            .p(px(10.))
            .rounded(px(6.))
            .bg(theme::hover())
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(theme::body())
            .text_color(theme::text());
        for session in sessions.iter().take(NAMED) {
            named = named.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(badge(session.agent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(session.title.clone()),
                    ),
            );
        }
        if count > NAMED {
            named = named.child(div().text_color(theme::faint()).child(t!(
                cx,
                "project-remove-others",
                count = count - NAMED
            )));
        }
        div()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::title())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(t!(cx, "project-remove-title", name = name)),
                    )
                    .children(directory.map(|directory| {
                        div()
                            .truncate()
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(display_path(directory))
                    })),
            )
            .child(named)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(line(t!(cx, "project-remove-folder")))
                    .child(line(t!(cx, "project-remove-keeps")))
                    .child(line(t!(cx, "project-remove-deletes", count = count)))
                    .when(sessions.iter().any(|session| session.desktop_app), |list| {
                        list.child(line(t!(cx, "project-remove-desktop")))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button("project-cancel", t!(cx, "action-cancel")).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.dismiss_overlay(window, cx);
                            },
                        )),
                    )
                    .child(
                        button(
                            "project-delete",
                            t!(cx, "project-remove-with-sessions", count = count),
                        )
                        .py(px(6.))
                        .border_1()
                        .border_color(theme::danger())
                        .text_color(theme::danger())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.remove_project(true, window, cx);
                        })),
                    )
                    .child(
                        primary_button("project-remove", t!(cx, "project-remove-only")).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.remove_project(false, window, cx);
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: the UI prelude brings in a `test` macro of its own.
    use super::{BTreeMap, SessionSummary, move_project, place};

    /// One session in each directory, with the time of its last message.
    fn sessions(entries: &[(&str, i64)]) -> Vec<SessionSummary> {
        entries
            .iter()
            .map(|&(directory, updated)| SessionSummary {
                agent: mansio_agents::AgentKind::Claude,
                id: "id".into(),
                title: "title".into(),
                cwd: Some(directory.into()),
                updated,
                path: None,
                run_state: None,
                desktop_app: false,
            })
            .collect()
    }

    fn placed(order: &str, entries: &[(&str, i64)]) -> (String, bool) {
        let mut order: Vec<String> = order.chars().map(String::from).collect();
        let all = |_: &str| true;
        let changed = place(&mut order, &mut BTreeMap::new(), &sessions(entries), all);
        (order.concat(), changed)
    }

    #[test]
    fn projects_keep_their_places() {
        assert_eq!(
            placed("", &[("b", 3), ("a", 2), ("b", 1)]),
            ("ba".into(), true)
        );
        // Another session became the latest.
        assert_eq!(placed("ba", &[("a", 4), ("b", 3)]), ("ba".into(), false));
        // The only session of a project was deleted.
        assert_eq!(placed("ba", &[("a", 4)]), ("ba".into(), false));
        assert_eq!(placed("ba", &[("a", 4), ("c", 3)]), ("cba".into(), true));
    }

    #[test]
    fn an_empty_project_goes_with_its_directory() {
        let mut order = vec!["a".to_owned(), "b".to_owned()];
        let gone = |key: &str| key != "a";
        assert!(place(
            &mut order,
            &mut BTreeMap::new(),
            &sessions(&[("b", 1)]),
            gone
        ));
        assert_eq!(order, ["b"]);
    }

    #[test]
    fn a_removed_project_comes_back_when_used() {
        let mut order = vec!["a".to_owned()];
        let mut removed = BTreeMap::from([("b".to_owned(), 10)]);
        let all = |_: &str| true;
        assert!(!place(
            &mut order,
            &mut removed,
            &sessions(&[("b", 10), ("a", 1)]),
            all
        ));
        assert_eq!(order, ["a"]);
        assert!(place(
            &mut order,
            &mut removed,
            &sessions(&[("b", 11), ("a", 1)]),
            all
        ));
        assert_eq!(order, ["b", "a"]);
        assert!(removed.is_empty());
    }

    #[test]
    fn moves_a_project() {
        let moved = |key, target| {
            let mut order: Vec<String> = "abcd".chars().map(String::from).collect();
            move_project(&mut order, key, target);
            order.concat()
        };
        assert_eq!(moved("d", "b"), "adbc");
        assert_eq!(moved("a", "c"), "bcad");
        assert_eq!(moved("b", "b"), "abcd");
        assert_eq!(moved("x", "b"), "abcd");
    }
}
