//! The sidebar: the way to everything else, and the sessions by project.
//!
//! Projects keep their places, see `projects.rs`. Within a project the sessions follow their
//! last message.

use std::collections::BTreeMap;
use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable as _, Size};
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::{AgentKind, SessionSummary};

use crate::l10n::t;
use crate::projects::{move_project, project_key};
use crate::session_marks::{self, SessionMark};
use crate::settings;
use crate::side_panel::DragLabel;
use crate::theme;
use crate::time;
use crate::ui::{
    TAB_BAR_HEIGHT, TRAFFIC_LIGHTS_WIDTH, badge, directory_name, display_path, drag_area,
    icon_button, tip,
};
use crate::workspace::{AttentionReason, Overlay, TabStatus, Workspace};

/// How narrow and how wide the sidebar can be made.
pub(crate) const MIN_WIDTH: f32 = 220.;
pub(crate) const MAX_WIDTH: f32 = 480.;
/// How many sessions of a project are listed before "Show more".
const GROUP_PREVIEW: usize = 5;

const ROW_HEIGHT: f32 = 30.;
const ROW_PADDING: f32 = 8.;
const ROW_RADIUS: f32 = 7.;
const ROW_GAP: f32 = 9.;
const ICON: f32 = 16.;

/// The sessions of one directory.
struct Group<'a> {
    key: String,
    directory: Option<&'a Path>,
    sessions: Vec<(usize, &'a SessionSummary)>,
    /// How many of its sessions are listed elsewhere, being pinned, or not at all.
    pinned: usize,
    hidden: usize,
}

impl<'a> Group<'a> {
    fn new(key: String, directory: Option<&'a Path>) -> Self {
        Self {
            key,
            directory,
            sessions: Vec::new(),
            pinned: 0,
            hidden: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.pinned == 0 && self.hidden == 0
    }
}

/// A project on its way to another place in the list.
struct DraggedProject(String);

/// Which directory to name besides the project's own, for those whose names are the same.
fn qualifier(group: &Group<'_>, groups: &[Group<'_>]) -> Option<String> {
    let directory = group.directory?;
    let name = directory_name(directory);
    groups
        .iter()
        .filter(|other| other.key != group.key)
        .filter_map(|other| other.directory)
        .any(|other| directory_name(other) == name)
        .then(|| directory.parent().map(directory_name))?
}

fn row(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex_none()
        .h(theme::scaled(ROW_HEIGHT))
        .px(px(ROW_PADDING))
        .rounded(px(ROW_RADIUS))
        .flex()
        .items_center()
        .gap(px(ROW_GAP))
        .text_size(theme::heading())
        .text_color(theme::text())
        .cursor_pointer()
}

fn row_icon(path: &'static str) -> Svg {
    svg()
        .path(path)
        .flex_none()
        .size(px(ICON))
        .text_color(theme::muted())
}

fn row_badge(agent: AgentKind) -> Div {
    badge(agent)
        .size(px(ICON))
        .rounded(px(5.))
        .text_size(theme::caption())
}

/// One of the entries above and below the sessions, with its shortcut while pointed at.
fn entry(id: &'static str, icon: &'static str, label: String, keys: &'static str) -> Stateful<Div> {
    row(id)
        .group(id)
        .hover(|style| style.bg(theme::hover()))
        .child(row_icon(icon))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(
            div()
                .flex_none()
                .text_size(theme::small())
                .text_color(theme::faint())
                .invisible()
                .group_hover(id, |style| style.visible())
                .child(keys),
        )
}

/// A quiet line that belongs to the rows above it.
fn more(id: impl Into<ElementId>, label: String) -> Stateful<Div> {
    row(id)
        .pl(px(ROW_PADDING + ICON + ROW_GAP))
        .text_size(theme::body())
        .text_color(theme::faint())
        .hover(|style| style.text_color(theme::text()))
        .child(label)
}

fn heading(label: String) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(theme::body())
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::muted())
        .child(label)
}

/// The button that opens the menu a right click opens too.
fn menu_button(id: impl Into<ElementId>) -> Button {
    Button::new(id).ghost().xsmall().child(
        svg()
            .path("icons/ellipsis.svg")
            .size(px(15.))
            .text_color(theme::muted()),
    )
}

fn dot() -> Div {
    div()
        .flex_none()
        .size(px(7.))
        .rounded_full()
        .bg(theme::warning())
}

impl Workspace {
    /// The projects in their order, also those without sessions. A search finds hidden and
    /// pinned sessions in their projects too, and those of projects the user removed.
    fn groups<'a>(
        &'a self,
        marks: &BTreeMap<String, SessionMark>,
        order: &'a [String],
        removed: &BTreeMap<String, i64>,
    ) -> Vec<Group<'a>> {
        let query = self.query.trim().to_lowercase();
        let searching = !query.is_empty();
        let mut groups: Vec<Group<'a>> = order
            .iter()
            .map(|key| Group::new(key.clone(), (!key.is_empty()).then(|| Path::new(key))))
            .collect();
        for (index, session) in self.sessions.iter().enumerate() {
            let key = project_key(session);
            if searching {
                let name = session.agent.product_name();
                let haystack = format!("{} {name} {key}", session.title).to_lowercase();
                if !haystack.contains(&query) {
                    continue;
                }
            } else if removed.contains_key(&key) {
                continue;
            }
            let place = groups.iter().position(|group| group.key == key);
            let place = place.unwrap_or_else(|| {
                groups.push(Group::new(key, session.cwd.as_deref()));
                groups.len() - 1
            });
            let group = &mut groups[place];
            let mark = marks
                .get(&session_marks::key(session.agent, &session.id))
                .filter(|_| !searching);
            if mark.is_some_and(|mark| mark.pinned) {
                group.pinned += 1;
            } else if mark.is_some_and(|mark| mark.hidden) && !self.show_hidden {
                group.hidden += 1;
            } else {
                group.sessions.push((index, session));
            }
        }
        // Without a session to show, a project is there to begin one, unless the user hid
        // all that it has, or it is being deleted.
        groups.retain(|group| {
            let deleting = self.deleting.contains(&group.key);
            !group.sessions.is_empty()
                || (!searching && !deleting && (group.pinned > 0 || group.hidden == 0))
        });
        groups
    }

    pub(crate) fn render_sidebar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let width = self
            .sidebar_drag_width
            .unwrap_or(settings::get(cx).sidebar_width)
            .clamp(MIN_WIDTH, MAX_WIDTH);
        let waiting = self.waiting_tabs().len();
        div()
            .relative()
            .w(px(width))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::base())
            .border_r_1()
            .border_color(theme::border())
            .child(
                div()
                    .h(theme::scaled(TAB_BAR_HEIGHT))
                    .flex_none()
                    .pl(px(TRAFFIC_LIGHTS_WIDTH))
                    .pr(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(drag_area())
                    // Up here it does not push the list down when it comes and goes.
                    .when(waiting > 0, |bar| {
                        let label = t!(cx, "waiting-title", count = waiting);
                        bar.child(
                            div()
                                .id("waiting")
                                .flex_none()
                                .h(theme::scaled(20.))
                                .px(px(8.))
                                .rounded_full()
                                .bg(theme::warning().opacity(0.14))
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .text_size(theme::small())
                                .text_color(theme::warning())
                                .cursor_pointer()
                                .hover(|style| style.bg(theme::warning().opacity(0.24)))
                                .tooltip(tip(t!(cx, "menu-next-waiting"), "⌘I"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.next_waiting(window, cx);
                                }))
                                .child(dot())
                                .child(label),
                        )
                    })
                    .child(
                        icon_button("hide-sidebar", "icons/panel-left-close.svg")
                            .tooltip(tip(t!(cx, "menu-toggle-sidebar"), "⌘B"))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx))),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(8.))
                    .pt(px(2.))
                    .pb(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        entry(
                            "new-session-button",
                            "icons/square-pen.svg",
                            t!(cx, "new-session-title"),
                            "⌘T",
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_new_session_dialog(None, window, cx)
                        })),
                    )
                    .child(
                        entry(
                            "tasks-button",
                            "icons/calendar-clock.svg",
                            t!(cx, "tasks-title"),
                            "⌘⇧S",
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.open_tasks(window, cx))),
                    )
                    .child(
                        entry(
                            "usage-button",
                            "icons/chart-column.svg",
                            t!(cx, "usage-title"),
                            "⌘⇧U",
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.open_usage(window, cx))),
                    )
                    .child(self.render_search(window, cx)),
            )
            .child(self.render_session_list(cx))
            .children(self.render_limits(window, cx))
            .child(
                div()
                    .flex_none()
                    .p(px(8.))
                    .border_t_1()
                    .border_color(theme::border())
                    .child(
                        entry(
                            "settings-button",
                            "icons/settings.svg",
                            t!(cx, "settings-title"),
                            "⌘,",
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.overlay = Some(Overlay::Settings(Default::default()));
                            window.focus(&this.focus_handle, cx);
                            cx.notify();
                        })),
                    ),
            )
            // Last, so that it lies over the list's edge.
            .child(self.render_resize_handle(true, cx))
    }

    /// The search field, which looks like the entries beside it until it is used.
    fn render_search(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let used = self.search.focus_handle(cx).is_focused(window) || !self.query.is_empty();
        row("search")
            .cursor_text()
            .when(used, |row| row.bg(theme::hover()))
            .hover(|style| style.bg(theme::hover()))
            .on_click(cx.listener(|this, _, window, cx| {
                this.search
                    .update(cx, |search, cx| search.focus(window, cx));
            }))
            .child(row_icon("icons/search.svg"))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search)
                        .appearance(false)
                        .with_size(Size::Small)
                        .px_0()
                        .text_size(theme::heading())
                        .cleanable(true),
                ),
            )
    }

    fn render_session_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let searching = !self.query.trim().is_empty();
        let marks = settings::get(cx).session_marks.clone();
        let order = settings::get(cx).project_order.clone();
        let removed = settings::get(cx).removed_projects.clone();
        let groups = self.groups(&marks, &order, &removed);
        let mut list = div()
            .id("session-list")
            .flex_1()
            .overflow_y_scrollbar()
            .px(px(8.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(1.));

        let marked = |wanted: fn(&SessionMark) -> bool| {
            let marks = &marks;
            self.sessions
                .iter()
                .enumerate()
                .filter(move |(_, session)| {
                    marks
                        .get(&session_marks::key(session.agent, &session.id))
                        .is_some_and(wanted)
                })
        };
        let hidden = marked(|mark| mark.hidden).count();
        let pinned: Vec<_> = marked(|mark| mark.pinned).collect();
        if !pinned.is_empty() && !searching {
            list = list.child(
                div()
                    .flex_none()
                    .mt(px(8.))
                    .h(theme::scaled(26.))
                    .px(px(ROW_PADDING))
                    .flex()
                    .items_center()
                    .child(heading(t!(cx, "session-group-pinned"))),
            );
            for &(index, session) in &pinned {
                list = list.child(self.render_session_row(index, session, cx));
            }
        }

        let search = &self.message_search;
        let messages_pending = searching && (search.running || !search.found.is_empty());
        if groups.is_empty() && pinned.is_empty() && !messages_pending && self.sessions_known {
            let message = if self.sessions.is_empty() {
                t!(cx, "session-list-empty")
            } else {
                t!(cx, "session-list-no-match")
            };
            list = list.child(
                div()
                    .px(px(ROW_PADDING))
                    .py(px(12.))
                    .text_size(theme::body())
                    .text_color(theme::faint())
                    .child(message),
            );
        }

        for group in &groups {
            list = list.child(self.render_group(group, qualifier(group, &groups), searching, cx));
        }

        if searching {
            list = list.children(self.render_found_messages(cx));
        } else if hidden > 0 {
            let label = if self.show_hidden {
                t!(cx, "session-hidden-hide")
            } else {
                t!(cx, "session-hidden-show", count = hidden)
            };
            list = list.child(
                more("toggle-hidden", label)
                    .mt(px(8.))
                    .pl(px(ROW_PADDING))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_hidden = !this.show_hidden;
                        cx.notify();
                    })),
            );
        }
        list
    }

    fn render_group(
        &self,
        group: &Group<'_>,
        qualifier: Option<String>,
        searching: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let key = group.key.clone();
        let collapsed = !searching && settings::get(cx).collapsed_groups.contains(&key);
        let expanded = searching || self.expanded_groups.contains(&key);
        let name = group
            .directory
            .map(directory_name)
            .unwrap_or_else(|| t!(cx, "session-group-unknown"));
        let path = group.directory.map(display_path).unwrap_or_default();
        let waiting = group.sessions.iter().any(|(_, session)| {
            self.tab_of(session)
                .is_some_and(|index| self.tabs[index].status() == TabStatus::Attention)
        });

        let directory = group.directory.map(Path::to_owned);
        let new = icon_button(
            SharedString::from(format!("group-new-{key}")),
            "icons/plus.svg",
        )
        .size(px(22.))
        .invisible()
        .group_hover("group-header", |style| style.visible())
        .tooltip(tip(t!(cx, "menu-new-session"), ""))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.open_new_session_dialog(directory.clone(), window, cx);
        }));
        let menu = || project_menu(cx.entity().downgrade(), group);
        let more_button =
            menu_button(SharedString::from(format!("group-menu-{key}"))).dropdown_menu(menu());
        let (toggled, label) = (key.clone(), name.clone());
        let header = div()
            .id(SharedString::from(format!("group-{key}")))
            .group("group-header")
            .flex_none()
            .h(theme::scaled(26.))
            .pl(px(ROW_PADDING))
            .pr(px(4.))
            .rounded(px(ROW_RADIUS))
            .flex()
            .items_center()
            .gap(px(5.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(toggled.clone(), cx)))
            .on_drag(DraggedProject(key.clone()), move |_, _, _, cx| {
                cx.new(|_| DragLabel(label.clone()))
            })
            .child(
                heading(name)
                    .id("name")
                    .group_hover("group-header", |style| style.text_color(theme::text()))
                    .when(!path.is_empty(), |name| name.tooltip(tip(path, ""))),
            )
            .when_some(qualifier, |header, qualifier| {
                header.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::small())
                        .text_color(theme::faint())
                        .child(qualifier),
                )
            })
            .child(
                svg()
                    .path(if collapsed {
                        "icons/chevron-right.svg"
                    } else {
                        "icons/chevron-down.svg"
                    })
                    .flex_none()
                    .size(px(12.))
                    .text_color(theme::faint())
                    .when(!collapsed, |chevron| {
                        chevron
                            .invisible()
                            .group_hover("group-header", |style| style.visible())
                    }),
            )
            .child(div().flex_1())
            .when(collapsed && waiting, |header| header.child(dot()))
            .when(collapsed, |header| {
                header.child(
                    div()
                        .flex_none()
                        .text_size(theme::small())
                        .text_color(theme::faint())
                        .child(group.sessions.len().to_string()),
                )
            })
            .child(
                div()
                    .invisible()
                    .group_hover("group-header", |style| style.visible())
                    // The heading is not meant.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(more_button),
            )
            .child(new)
            .context_menu(menu());

        let target = key.clone();
        let mut section = div()
            .id(SharedString::from(format!("project-{key}")))
            .flex_none()
            .mt(px(8.))
            .rounded(px(ROW_RADIUS))
            .flex()
            .flex_col()
            .gap(px(1.))
            .drag_over::<DraggedProject>(|style, _, _, _| style.bg(theme::accent().opacity(0.10)))
            .on_drop(cx.listener(move |_, dragged: &DraggedProject, _, cx| {
                settings::update(cx, |settings| {
                    move_project(&mut settings.project_order, &dragged.0, &target);
                });
                cx.notify();
            }))
            .child(header);
        if collapsed {
            return section;
        }

        if !self.sessions_known {
            return section;
        }
        if group.is_empty() {
            let directory = group.directory.map(Path::to_owned);
            let id = SharedString::from(format!("group-empty-{key}"));
            return section.child(more(id, t!(cx, "project-empty")).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.open_new_session_dialog(directory.clone(), window, cx);
                },
            )));
        }

        // What is open stays in sight.
        let shown: Vec<_> = group
            .sessions
            .iter()
            .enumerate()
            .filter(|(place, (_, session))| {
                expanded || *place < GROUP_PREVIEW || self.tab_of(session).is_some()
            })
            .map(|(_, session)| *session)
            .collect();
        let left = group.sessions.len() - shown.len();
        for (index, session) in shown {
            section = section.child(self.render_session_row(index, session, cx));
        }
        if !searching && (left > 0 || (expanded && group.sessions.len() > GROUP_PREVIEW)) {
            let label = if expanded {
                t!(cx, "session-group-less")
            } else {
                t!(cx, "session-group-more", count = left)
            };
            let id = SharedString::from(format!("group-more-{key}"));
            section =
                section.child(more(id, label).on_click(cx.listener(move |this, _, _, cx| {
                    if !this.expanded_groups.remove(&key) {
                        this.expanded_groups.insert(key.clone());
                    }
                    cx.notify();
                })));
        }
        section
    }

    /// The sessions whose messages contain the query, under the title matches.
    fn render_found_messages(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let search = &self.message_search;
        if !search.running && search.found.is_empty() {
            return Vec::new();
        }
        let mut rows = vec![
            div()
                .mt(px(14.))
                .mb(px(4.))
                .px(px(ROW_PADDING))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(theme::small())
                .text_color(theme::faint())
                .child(t!(cx, "search-messages-heading"))
                .when(search.running, |heading| {
                    heading.child(t!(cx, "search-messages-running"))
                })
                .into_any_element(),
        ];
        let mark = HighlightStyle {
            color: Some(theme::accent()),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        // Matches come session by session; each session is one row.
        let mut index = 0;
        while index < search.found.len() {
            let first = &search.found[index];
            let count = search.found[index..]
                .iter()
                .take_while(|found| {
                    found.agent == first.agent && found.session_id == first.session_id
                })
                .count();
            let group = &search.found[index..index + count];
            let number = index;
            index += count;
            let Some(session_index) = self
                .sessions
                .iter()
                .position(|session| session.agent == first.agent && session.id == first.session_id)
            else {
                continue;
            };
            let session = &self.sessions[session_index];
            let mut text = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .text_size(theme::body())
                        .text_color(theme::text())
                        .child(session.title.clone()),
                );
            for found in group {
                let speaker = match found.role {
                    mansio_agents::search::Role::User => t!(cx, "search-messages-you"),
                    mansio_agents::search::Role::Agent => t!(
                        cx,
                        "search-messages-agent",
                        agent = session.agent.product_name()
                    ),
                };
                let matched =
                    speaker.len() + found.matched.start..speaker.len() + found.matched.end;
                text = text.child(
                    div()
                        .text_size(theme::small())
                        .line_height(px(16.))
                        .text_color(theme::muted())
                        .line_clamp(2)
                        .child(
                            StyledText::new(format!("{speaker}{}", found.snippet))
                                .with_highlights([(matched, mark)]),
                        ),
                );
            }
            rows.push(
                div()
                    .id(("found-message", number))
                    .px(px(ROW_PADDING))
                    .py(px(6.))
                    .rounded(px(ROW_RADIUS))
                    .flex()
                    .gap(px(ROW_GAP))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(session) = this.sessions.get(session_index).cloned() {
                            this.open_session(&session, window, cx);
                        }
                    }))
                    .child(row_badge(session.agent))
                    .child(text)
                    .into_any_element(),
            );
        }
        rows
    }

    /// The tab in which a session is open.
    fn tab_of(&self, session: &SessionSummary) -> Option<usize> {
        self.tabs.iter().position(|tab| {
            tab.agent == session.agent && tab.session_id.as_deref() == Some(session.id.as_str())
        })
    }

    fn render_session_row(
        &self,
        index: usize,
        session: &SessionSummary,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open_tab = self.tab_of(session);
        let is_active = open_tab.is_some() && open_tab == self.active;
        let status = open_tab.map(|index| self.tabs[index].status());
        let waits = status == Some(TabStatus::Attention);
        let can_fork = session.agent.fork_args(&session.id).is_some()
            || (session.agent.acp_program().is_some() && settings::get(cx).chat_view);
        let running_elsewhere =
            session.run_state == Some(mansio_agents::RunState::Running) && open_tab.is_none();
        let group = SharedString::from(format!("session-{index}"));
        let mark = session_marks::mark(session.agent, &session.id, cx);
        let menu = || session_marks::session_menu(cx.entity().downgrade(), session, can_fork);

        let mut about = session.title.clone();
        let place = session.cwd.as_deref().map(display_path);
        let origin = session
            .desktop_app
            .then(|| t!(cx, "session-desktop-app").to_string());
        let details: Vec<String> = [Some(time::relative(session.updated, cx)), place, origin]
            .into_iter()
            .flatten()
            .collect();
        about.push('\n');
        about.push_str(&details.join(" · "));

        // What there is to know about it at the right, in whose place the menu's button
        // comes while the pointer is on the row.
        let caption = |text: String, color: Hsla| {
            div()
                .text_size(theme::small())
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let state = match status {
            Some(TabStatus::Working) => Spinner::new()
                .color(theme::accent())
                .with_size(px(12.))
                .into_any_element(),
            Some(TabStatus::Attention) => {
                let reason = match open_tab.map(|index| self.tabs[index].attention_reason) {
                    Some(AttentionReason::Bell) => t!(cx, "waiting-bell"),
                    _ => t!(cx, "waiting-finished"),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(caption(reason, theme::warning()))
                    .child(dot())
                    .into_any_element()
            }
            _ if running_elsewhere => caption(t!(cx, "session-running-elsewhere"), theme::accent()),
            _ => caption(time::short(session.updated, cx), theme::faint()),
        };
        let button = menu_button(("session-menu", index)).dropdown_menu(menu());

        row(("session", index))
            .group(group.clone())
            .when(is_active, |row| row.bg(theme::selected()))
            .when(!is_active, |row| {
                row.hover(|style| style.bg(theme::hover()))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(session) = this.sessions.get(index).cloned() {
                    this.open_session(&session, window, cx);
                }
            }))
            .child(row_badge(session.agent))
            .child(
                div()
                    .id("title")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(open_tab.is_none(), |title| {
                        title.text_color(theme::text().opacity(0.8))
                    })
                    .when(waits, |title| title.font_weight(FontWeight::MEDIUM))
                    .tooltip(tip(about, ""))
                    .child(session.title.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .group_hover(group.clone(), |style| style.invisible())
                    .when(session.desktop_app, |state| {
                        state.child(
                            svg()
                                .path("icons/monitor.svg")
                                .size(px(12.))
                                .text_color(theme::faint()),
                        )
                    })
                    .child(state),
            )
            .child(
                div()
                    .absolute()
                    .right(px(5.))
                    .invisible()
                    .group_hover(group, |style| style.visible())
                    // The row is not meant.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(button),
            )
            .when(mark.hidden, |row| row.opacity(0.55))
            .context_menu(menu())
    }

    /// The button that brings the sidebar back, in the top bar when the sidebar is hidden.
    pub(crate) fn sidebar_opener(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        (!settings::get(cx).show_sidebar).then(|| {
            icon_button("show-sidebar", "icons/panel-left-open.svg")
                .tooltip(tip(t!(cx, "menu-toggle-sidebar"), "⌘B"))
                .ml(px(TRAFFIC_LIGHTS_WIDTH - 6.))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
        })
    }
}

/// The menu of a project's heading.
fn project_menu(
    workspace: WeakEntity<Workspace>,
    group: &Group<'_>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let (key, directory) = (group.key.clone(), group.directory.map(Path::to_owned));
    move |menu, _, cx| {
        let (new_in, opener) = (directory.clone(), workspace.clone());
        let (first, mover) = (key.clone(), workspace.clone());
        let (removed, remover) = (key.clone(), workspace.clone());
        menu.item(
            PopupMenuItem::new(t!(cx, "menu-new-session")).on_click(move |_, window, cx| {
                let directory = new_in.clone();
                let _ = opener.update(cx, |this, cx| {
                    this.open_new_session_dialog(directory, window, cx);
                });
            }),
        )
        .item(
            PopupMenuItem::new(t!(cx, "project-to-top")).on_click(move |_, _, cx| {
                settings::update(cx, |settings| {
                    if let Some(top) = settings.project_order.first().cloned() {
                        move_project(&mut settings.project_order, &first, &top);
                    }
                });
                let _ = mover.update(cx, |_, cx| cx.notify());
            }),
        )
        .when_some(directory.clone(), |menu, directory| {
            menu.item(
                PopupMenuItem::new(t!(cx, "project-copy-path")).on_click(move |_, _, cx| {
                    let path = directory.display().to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(path));
                }),
            )
        })
        .separator()
        .item(
            PopupMenuItem::new(t!(cx, "project-remove")).on_click(move |_, _, cx| {
                let key = removed.clone();
                let _ = remover.update(cx, |this, cx| this.ask_to_remove_project(key, cx));
            }),
        )
    }
}
