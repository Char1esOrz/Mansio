//! What the user did to sessions in the sidebar: names, pins and hidden ones. Kept in
//! Mansio's settings; the agents' own files are not changed.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::{AgentKind, SessionSummary};
use serde::{Deserialize, Serialize};

use crate::l10n::t;
use crate::settings;
use crate::theme;
use crate::workspace::{Overlay, Workspace};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionMark {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// The session a side chat copied to make this one. It is deleted with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side_of: Option<String>,
}

/// The key of a session in the settings.
pub(crate) fn key(agent: AgentKind, id: &str) -> String {
    format!("{}/{id}", agent.id())
}

pub(crate) struct Rename {
    agent: AgentKind,
    id: String,
    input: Entity<InputState>,
    _subscription: Subscription,
}

pub(crate) fn mark(agent: AgentKind, id: &str, cx: &App) -> SessionMark {
    settings::get(cx)
        .session_marks
        .get(&key(agent, id))
        .cloned()
        .unwrap_or_default()
}

/// Gives sessions the names the user chose.
pub(crate) fn apply_names(sessions: &mut [SessionSummary], cx: &App) {
    let marks = &settings::get(cx).session_marks;
    if marks.is_empty() {
        return;
    }
    for session in sessions {
        if let Some(name) = marks
            .get(&key(session.agent, &session.id))
            .and_then(|mark| mark.name.clone())
        {
            session.title = name;
        }
    }
}

impl Workspace {
    pub(crate) fn change_mark(
        &mut self,
        agent: AgentKind,
        id: &str,
        change: impl FnOnce(&mut SessionMark),
        cx: &mut Context<Self>,
    ) {
        settings::update(cx, |settings| {
            let key = key(agent, id);
            let mark = settings.session_marks.entry(key.clone()).or_default();
            change(mark);
            if *mark == SessionMark::default() {
                settings.session_marks.remove(&key);
            }
        });
        cx.notify();
    }

    /// The session of the tab in front, once the agent has saved it.
    fn active_session(&self) -> Option<(AgentKind, String)> {
        let tab = self.active.and_then(|index| self.tabs.get(index))?;
        let session = self.session_of(tab)?;
        Some((session.agent, session.id.clone()))
    }

    pub(crate) fn rename_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((agent, id)) = self.active_session() {
            self.open_rename(agent, id, window, cx);
        }
    }

    pub(crate) fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        if let Some((agent, id)) = self.active_session() {
            let flip = |mark: &mut SessionMark| {
                mark.pinned = !mark.pinned;
                mark.hidden = false;
            };
            self.change_mark(agent, &id, flip, cx);
        }
    }

    pub(crate) fn open_rename(
        &mut self,
        agent: AgentKind,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self
            .sessions
            .iter()
            .find(|session| session.agent == agent && session.id == id)
        else {
            return;
        };
        let title = session.title.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!(cx, "session-rename-placeholder"))
                .default_value(title)
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.confirm_rename(window, cx);
                }
            });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            // Typing replaces the old name.
            let all = 0..input.value().len();
            input.set_selected_range(all, cx);
        });
        self.overlay = Some(Overlay::Rename(Rename {
            agent,
            id,
            input,
            _subscription: subscription,
        }));
        cx.notify();
    }

    fn confirm_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Rename(rename)) = &self.overlay else {
            return;
        };
        let (agent, id) = (rename.agent, rename.id.clone());
        let name = rename.input.read(cx).value().trim().to_owned();
        let session = self
            .sessions
            .iter_mut()
            .find(|session| session.agent == agent && session.id == id);
        let unchanged = session
            .as_ref()
            .is_some_and(|session| session.title == name);
        if !unchanged {
            if let Some(session) = session.filter(|_| !name.is_empty()) {
                session.title = name.clone();
            }
            // Without a name of its own, the session gets the agent's back.
            let name = (!name.is_empty()).then_some(name);
            self.change_mark(agent, &id, |mark| mark.name = name, cx);
            self.refresh_sessions(cx);
        }
        self.dismiss_overlay(window, cx);
    }

    pub(crate) fn render_rename(&self, rename: &Rename, cx: &mut Context<Self>) -> AnyElement {
        div()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(theme::body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(t!(cx, "session-rename-title")),
            )
            .child(Input::new(&rename.input))
            .child(
                div()
                    .text_size(theme::small())
                    .text_color(theme::faint())
                    .child(t!(cx, "session-rename-note")),
            )
            .into_any_element()
    }
}

/// The menu of a session's row.
pub(crate) fn session_menu(
    workspace: WeakEntity<Workspace>,
    session: &SessionSummary,
    can_fork: bool,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let session = session.clone();
    move |menu, _, cx| {
        let mark = mark(session.agent, &session.id, cx);
        // One entry: what it says, and what it does to the session.
        let entry = |label: String,
                     run: fn(
            &mut Workspace,
            SessionSummary,
            &mut Window,
            &mut Context<Workspace>,
        )| {
            let (workspace, session) = (workspace.clone(), session.clone());
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                let session = session.clone();
                let _ = workspace.update(cx, |this, cx| run(this, session, window, cx));
            })
        };
        let pin = if mark.pinned {
            t!(cx, "session-unpin")
        } else {
            t!(cx, "session-pin")
        };
        let hide = if mark.hidden {
            t!(cx, "session-unhide")
        } else {
            t!(cx, "session-hide")
        };
        menu.item(entry(
            t!(cx, "session-rename"),
            |this, session, window, cx| this.open_rename(session.agent, session.id, window, cx),
        ))
        .item(entry(pin, |this, session, _, cx| {
            this.change_mark(
                session.agent,
                &session.id,
                |mark| {
                    mark.pinned = !mark.pinned;
                    mark.hidden = false;
                },
                cx,
            )
        }))
        .item(entry(hide, |this, session, _, cx| {
            this.change_mark(
                session.agent,
                &session.id,
                |mark| {
                    mark.hidden = !mark.hidden;
                    mark.pinned = false;
                },
                cx,
            )
        }))
        .when(can_fork, |menu| {
            menu.item(entry(t!(cx, "action-fork"), |this, session, window, cx| {
                this.fork_session(&session, window, cx)
            }))
        })
        .separator()
        .item(entry(t!(cx, "session-copy-id"), |_, session, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(session.id))
        }))
        .separator()
        .item(entry(t!(cx, "session-delete"), |this, session, _, cx| {
            this.ask_to_delete(session, cx)
        }))
    }
}

/// The menu of a tab.
pub(crate) fn tab_menu(
    workspace: WeakEntity<Workspace>,
    tab_id: u64,
    session: Option<(AgentKind, String)>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _, cx| {
        let close = {
            let workspace = workspace.clone();
            PopupMenuItem::new(t!(cx, "menu-close-tab")).on_click(move |_, window, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    if let Some(index) = this.tabs.iter().position(|tab| tab.id == tab_id) {
                        this.close_tab(index, window, cx);
                    }
                });
            })
        };
        let menu = match session.clone() {
            Some((agent, id)) => {
                let workspace = workspace.clone();
                menu.item(PopupMenuItem::new(t!(cx, "session-rename")).on_click(
                    move |_, window, cx| {
                        let id = id.clone();
                        let _ = workspace
                            .update(cx, |this, cx| this.open_rename(agent, id, window, cx));
                    },
                ))
            }
            None => menu,
        };
        menu.item(close)
    }
}
