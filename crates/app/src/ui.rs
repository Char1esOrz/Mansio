//! Drawing the workspace. State and behaviour live in `workspace.rs`.

use std::path::{Path, PathBuf};

use gpui_kit::base::A11yDisabledExt;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::{AgentKind, NativeRewind};

use crate::l10n::t;
use crate::session_marks;
use crate::settings;
use crate::settings_view::SettingsPage;
use crate::theme;
use crate::time;
use crate::workspace::{KEY_CONTEXT, Overlay, SidePage, SwitchItem, TabStatus, Workspace};

pub(crate) const TAB_BAR_HEIGHT: f32 = 36.;
/// Room for the window's traffic lights at the top left.
pub(crate) const TRAFFIC_LIGHTS_WIDTH: f32 = 78.;

/// A small text button.
pub(crate) fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(5.))
        .text_size(theme::body())
        .text_color(theme::muted())
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .child(label)
}

/// A square button showing one of the bundled Lucide icons.
pub(crate) fn icon_button(id: impl Into<ElementId>, icon: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(26.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .child(svg().path(icon).size(px(15.)).text_color(theme::muted()))
}

/// The beginning of a prompt as one paragraph: `line_clamp` counts lines of each paragraph.
pub(crate) fn preview(text: &str) -> String {
    const MAX_CHARS: usize = 400;
    let mut short = String::new();
    for word in text.split_whitespace() {
        if !short.is_empty() {
            short.push(' ');
        }
        short.push_str(word);
        if short.len() > MAX_CHARS * 4 {
            break;
        }
    }
    short.chars().take(MAX_CHARS).collect()
}

/// A tooltip naming what an icon stands for, with its shortcut if it has one.
pub(crate) fn tip(label: String, keys: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView {
    // Menu items that open a dialog end in an ellipsis; a tooltip does not need it.
    let mut text = label.trim_end_matches('…').to_owned();
    if !keys.is_empty() {
        text.push_str("  ");
        text.push_str(keys);
    }
    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
}

/// Empty space that moves the window when dragged, like a title bar. A double click
/// zooms the window, following the system setting.
pub(crate) fn drag_area() -> Div {
    div().flex_1().min_w(px(24.)).h_full().on_mouse_down(
        MouseButton::Left,
        |event: &MouseDownEvent, window, _| {
            if event.click_count >= 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        },
    )
}

/// A switch with its label.
pub(crate) fn switch(id: impl Into<ElementId>, label: String, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Switch)
        .aria_label(label.clone())
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex()
        .items_center()
        .gap(px(10.))
        .py(px(4.))
        .cursor_pointer()
        .child(
            div()
                .w(px(30.))
                .h(px(17.))
                .rounded_full()
                .bg(if on {
                    theme::accent()
                } else {
                    theme::selected()
                })
                .flex()
                .items_center()
                .px(px(2.))
                .when(on, |track| track.justify_end())
                .child(div().size(px(13.)).rounded_full().bg(gpui_kit::white())),
        )
        .child(
            div()
                .text_size(theme::body())
                .text_color(theme::text())
                .child(label),
        )
}

/// A prominent button.
pub(crate) fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .px(px(14.))
        .py(px(6.))
        .rounded(px(6.))
        .text_size(theme::heading())
        .bg(theme::accent().opacity(0.9))
        .text_color(theme::base())
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|style| style.bg(theme::accent()))
        .child(label)
}

pub(crate) fn badge(agent: AgentKind) -> Div {
    badge_with(agent.badge().to_owned(), theme::agent(agent))
}

/// The badge of an agent Mansio only knows by name: its first letter.
fn letter_badge(name: &str) -> Div {
    let letter = name
        .chars()
        .next()
        .map(|first| first.to_uppercase().collect());
    badge_with(letter.unwrap_or_default(), theme::muted())
}

fn badge_with(letter: String, color: Hsla) -> Div {
    div()
        .flex_none()
        .size(px(18.))
        .rounded(px(4.))
        .bg(color.opacity(0.16))
        .text_color(color)
        .text_size(theme::small())
        .font_weight(FontWeight::BOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(letter)
}

fn status_dot(status: TabStatus) -> Div {
    let color = match status {
        TabStatus::Working => theme::accent(),
        TabStatus::Attention => theme::warning(),
        TabStatus::Idle => theme::success().opacity(0.7),
        TabStatus::Exited => theme::faint(),
        TabStatus::Dormant => theme::border(),
    };
    div().flex_none().size(px(7.)).rounded_full().bg(color)
}

/// One of the side panel's pages: its icon, and its title too when it is the one shown, so
/// that all of them fit in any language.
fn side_page_tab(
    page: SidePage,
    selected: bool,
    named: bool,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(format!(
            "side-page-{}",
            page.label_key()
        )))
        .flex_none()
        .h(theme::scaled(26.))
        .px(px(5.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(theme::body())
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text())
        .hover(|style| style.bg(theme::hover()))
        .on_click(cx.listener(move |this, _, window, cx| this.show_side_page(page, window, cx)))
        .child(
            svg()
                .path(page.icon())
                .size(px(15.))
                .text_color(if selected {
                    theme::text()
                } else {
                    theme::muted()
                }),
        )
        .map(|tab| {
            let label = t!(cx, page.label_key());
            let tab = tab.when(selected, |tab| tab.bg(theme::hover()));
            if selected && named {
                tab.child(label)
            } else {
                tab.tooltip(tip(label, ""))
            }
        })
}

/// Puts a scrollbar over a scroll area. As a child of the area itself it would scroll away.
#[track_caller]
pub(crate) fn with_scrollbar(area: Stateful<Div>, handle: &ScrollHandle) -> Div {
    div()
        .relative()
        .min_h_0()
        .flex()
        .flex_col()
        .child(area.min_h_0())
        .vertical_scrollbar(handle)
}

pub(crate) fn section_label(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(theme::small())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::faint())
        .child(text.into())
}

pub(crate) fn directory_name(path: &Path) -> String {
    if Some(path) == mansio_agents::home_dir().as_deref() {
        return "~".to_owned();
    }
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

pub(crate) fn display_path(path: &Path) -> String {
    match mansio_agents::home_dir()
        .and_then(|home| path.strip_prefix(&home).ok().map(Path::to_owned))
    {
        Some(relative) if relative.as_os_str().is_empty() => "~".to_owned(),
        Some(relative) => format!("~/{}", relative.display()),
        None => path.display().to_string(),
    }
}

pub(crate) fn agent_name(agent: AgentKind, cx: &App) -> String {
    if agent == AgentKind::Shell {
        t!(cx, "agent-shell")
    } else {
        agent.product_name().to_owned()
    }
}

impl Workspace {
    fn render_tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Only the tabs scroll; the buttons beside them stay in view.
        let mut tabs = div()
            .id("tabs")
            .track_scroll(&self.tab_scroll)
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(2.))
            .overflow_x_scroll();
        for (index, tab) in self.tabs.iter().enumerate() {
            let active = self.active == Some(index);
            let shown = self.is_shown(index);
            let title = self.tab_title(tab, cx);
            let group = SharedString::from(format!("tab-{}", tab.id));
            tabs = tabs.child(
                div()
                    .id(("tab", tab.id))
                    .group(group.clone())
                    .h(theme::scaled(26.))
                    .max_w(px(240.))
                    .min_w(px(130.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .cursor_pointer()
                    .when(active, |tab| {
                        tab.bg(theme::surface())
                            .border_1()
                            .border_color(theme::border())
                    })
                    .when(shown && !active, |tab| tab.bg(theme::surface()))
                    .when(!active, |tab| tab.hover(|style| style.bg(theme::hover())))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if event.modifiers().alt {
                            this.open_beside(index, window, cx)
                        } else {
                            this.activate(index, window, cx)
                        }
                    }))
                    .child(match &tab.program {
                        Some(_) if !tab.fallback_title.is_empty() => {
                            letter_badge(&tab.fallback_title)
                        }
                        _ => badge(tab.agent),
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::body())
                            .text_color(if shown { theme::text() } else { theme::muted() })
                            .child(title),
                    )
                    // The status, replaced by the close button under the pointer.
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                status_dot(tab.status())
                                    .group_hover(group.clone(), |style| style.invisible()),
                            )
                            .child(
                                div()
                                    .id(("close-tab", tab.id))
                                    .absolute()
                                    .inset_0()
                                    .rounded(px(4.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(theme::body())
                                    .text_color(theme::faint())
                                    .invisible()
                                    .group_hover(group, |style| style.visible())
                                    .hover(|style| {
                                        style.bg(theme::selected()).text_color(theme::text())
                                    })
                                    .child("×")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.close_tab(index, window, cx);
                                    })),
                            ),
                    )
                    .context_menu(session_marks::tab_menu(
                        cx.entity().downgrade(),
                        tab.id,
                        self.session_of(tab)
                            .map(|session| (session.agent, session.id.clone())),
                    )),
            );
        }
        // The chat or the agent's own interface, for agents that have both.
        let mode_switch = self
            .active
            .and_then(|index| self.tabs.get(index).map(|tab| (index, tab)))
            .filter(|(_, tab)| {
                tab.program.is_none() && tab.agent.acp_program().is_some() && tab.is_live()
            })
            .map(|(index, tab)| {
                let is_chat = tab.shown_chat().is_some();
                let choice = |id, path, label: String, hint: String, on: bool| {
                    div()
                        .id(id)
                        .h(theme::scaled(20.))
                        .px(px(8.))
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(theme::small())
                        .map(|choice| {
                            if on {
                                choice.bg(theme::base()).text_color(theme::text())
                            } else {
                                choice
                                    .text_color(theme::muted())
                                    .cursor_pointer()
                                    .hover(|style| style.text_color(theme::text()))
                                    .tooltip(tip(hint, "⌘⇧M"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.toggle_cli(index, window, cx)
                                    }))
                            }
                        })
                        .child(svg().path(path).size(px(13.)).text_color(if on {
                            theme::text()
                        } else {
                            theme::muted()
                        }))
                        .child(label)
                };
                div()
                    .flex_none()
                    .mr(px(4.))
                    .p(px(2.))
                    .rounded(px(7.))
                    .bg(theme::selected())
                    .flex()
                    .child(choice(
                        "show-chat",
                        "icons/messages-square.svg",
                        t!(cx, "action-show-chat"),
                        t!(cx, "action-show-chat-hint"),
                        is_chat,
                    ))
                    .child(choice(
                        "show-cli",
                        "icons/square-terminal.svg",
                        t!(cx, "action-show-cli"),
                        t!(cx, "action-show-cli-hint"),
                        !is_chat,
                    ))
            });
        div()
            .h(theme::scaled(TAB_BAR_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .px(px(6.))
            .bg(theme::base())
            .border_b_1()
            .border_color(theme::border())
            .children(self.sidebar_opener(cx))
            .child(tabs)
            .child(
                icon_button("new-tab", "icons/plus.svg")
                    .tooltip(tip(t!(cx, "menu-new-session"), "⌘T"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_new_session_dialog(None, window, cx)
                    })),
            )
            .child(drag_area())
            .children(mode_switch)
            .when(self.active.is_some(), |bar| {
                bar.child(
                    icon_button("toggle-split", "icons/columns-2.svg")
                        .tooltip(tip(t!(cx, "menu-split"), "⌘\\"))
                        .when(self.split.is_some(), |button| button.bg(theme::selected()))
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_split(window, cx))),
                )
            })
    }

    fn render_main(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(index) = self.active else {
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(theme::scaled(TAB_BAR_HEIGHT))
                        .flex_none()
                        .flex()
                        .items_center()
                        .px(px(6.))
                        .children(self.sidebar_opener(cx))
                        .child(drag_area()),
                )
                .child(div().flex_1().min_h_0().child(self.render_welcome(cx)))
                .into_any_element();
        };
        let panes = self.split.and_then(|(left, right)| {
            let position = |id| self.tabs.iter().position(|tab| tab.id == id);
            Some((position(left)?, position(right)?))
        });
        let body = match panes {
            Some((left, right)) => h_resizable("panes")
                .child(
                    resizable_panel()
                        .size_range(px(280.)..Pixels::MAX)
                        .child(self.render_pane(left, true, cx)),
                )
                .child(
                    resizable_panel()
                        .size_range(px(280.)..Pixels::MAX)
                        .child(self.render_pane(right, true, cx)),
                )
                .into_any_element(),
            None => self.render_pane(index, false, cx),
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::surface())
            .child(self.render_tab_bar(cx))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// One tab's content with its prompt box. Beside another one (`split`), a line on top
    /// marks the active pane and a click makes a pane active.
    fn render_pane(&self, index: usize, split: bool, cx: &mut Context<Self>) -> AnyElement {
        let tab = &self.tabs[index];
        let active = self.active == Some(index);
        let show_composer = settings::get(cx).show_composer;
        let mut column = div()
            .id(("pane", tab.id))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::surface())
            .when(split, |pane| {
                pane.child(
                    div()
                        .flex_none()
                        .h(px(2.))
                        .w_full()
                        .when(active, |line| line.bg(theme::accent().opacity(0.7))),
                )
            })
            // A chat takes dropped files itself.
            .when(tab.shown_chat().is_none(), |pane| {
                pane.on_drop(cx.listener(
                    move |this, path: &crate::side_panel::DraggedPath, window, cx| {
                        this.activate(index, window, cx);
                        this.mention_path(&path.0, window, cx);
                    },
                ))
            })
            .when(!active, |pane| {
                pane.capture_any_mouse_down(
                    cx.listener(move |this, _, window, cx| this.activate(index, window, cx)),
                )
            });

        column = match (tab.shown_terminal(), tab.shown_chat()) {
            (_, Some(chat)) => column.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(chat.clone())
                    .children(self.render_find(tab.id, cx)),
            ),
            (Some(view), None) => column.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(view.clone())
                    .children(self.render_find(tab.id, cx)),
            ),
            (None, None) => column.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(t!(cx, "tab-dormant")),
                    )
                    .child(primary_button("wake", t!(cx, "action-resume")).on_click(
                        cx.listener(move |this, _, window, cx| this.wake(index, window, cx)),
                    )),
            ),
        };

        if tab.shown_chat().is_some() {
            return column.into_any_element();
        }
        if tab.exited && tab.view.is_some() {
            column =
                column.child(
                    div()
                        .flex_none()
                        .px(px(14.))
                        .py(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .border_t_1()
                        .border_color(theme::border())
                        .text_size(theme::body())
                        .text_color(theme::muted())
                        .child(t!(cx, "tab-exited"))
                        .child(
                            button("restart", t!(cx, "action-resume"))
                                .text_color(theme::accent())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.wake(index, window, cx)
                                })),
                        ),
                );
        }

        let running = tab.view.is_some() && !tab.exited;
        if running && settings::get(cx).show_quick_actions {
            let actions = crate::quick_actions::for_agent(tab.agent, &self.custom_actions, cx);
            let mut row = div()
                .id("quick-actions")
                .flex_none()
                .px(px(10.))
                .pt(px(6.))
                .pb(px(2.))
                .flex()
                .items_center()
                .gap(px(6.))
                .overflow_x_scroll()
                .border_t_1()
                .border_color(theme::border())
                .bg(theme::base());
            for (number, action) in actions.into_iter().enumerate() {
                row = row.child(
                    div()
                        .id(("quick-action", number))
                        .flex_none()
                        .px(px(9.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme::border())
                        .text_size(theme::small())
                        .text_color(theme::muted())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                        .child(action.label.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.run_quick_action(action.clone(), window, cx)
                        })),
                );
            }
            column = column.child(row);
        }

        if show_composer {
            column = column.child(
                div()
                    .flex_none()
                    .px(px(10.))
                    .pt(px(8.))
                    .pb(px(6.))
                    .border_t_1()
                    .border_color(theme::border())
                    .bg(theme::base())
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    // The box belongs to the active pane; the other one keeps its place, so
                    // that its terminal does not change size with the focus.
                    .child(if active {
                        Textarea::new(&self.composer).into_any_element()
                    } else {
                        div()
                            .h(theme::scaled(36.))
                            .px(px(11.))
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(theme::border())
                            .text_color(theme::faint())
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(t!(cx, "composer-placeholder")),
                            )
                            .into_any_element()
                    })
                    .child(
                        div()
                            .text_size(theme::caption())
                            .text_color(theme::faint())
                            .truncate()
                            .child(t!(cx, "composer-hint")),
                    ),
            );
        }
        column.into_any_element()
    }

    fn render_welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut agents = div().flex().flex_wrap().justify_center().gap(px(8.));
        for agent in AgentKind::ALL {
            let installed = self.is_installed(agent);
            agents = agents.child(
                div()
                    .id(("start", agent as usize))
                    .w(px(132.))
                    .p(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::surface())
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .when(installed, |card| {
                        card.cursor_pointer()
                            .hover(|style| {
                                style.border_color(theme::agent(agent)).bg(theme::hover())
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // Without a project yet, ask for one instead of
                                // starting an agent in the home directory.
                                let Some(directory) =
                                    settings::get(cx).recent_directories.first().cloned()
                                else {
                                    this.open_new_session_dialog(None, window, cx);
                                    if let Some(Overlay::NewSession { agent: current, .. }) =
                                        &mut this.overlay
                                    {
                                        *current = agent;
                                    }
                                    return;
                                };
                                this.open_new(
                                    crate::workspace::LaunchRequest {
                                        agent,
                                        program: None,
                                        cwd: directory,
                                    },
                                    window,
                                    cx,
                                );
                            }))
                    })
                    .when(!installed, |card| {
                        card.opacity(0.65)
                            .cursor_pointer()
                            .hover(|style| style.opacity(1.).bg(theme::hover()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.overlay = Some(Overlay::Settings(SettingsPage::Tools));
                                this.check_versions(cx);
                                cx.notify();
                            }))
                    })
                    .child(badge(agent).size(px(28.)).text_size(theme::title()))
                    .child(
                        div()
                            .text_size(theme::body())
                            .text_color(theme::text())
                            .child(agent_name(agent, cx)),
                    )
                    .when(!installed, |card| {
                        card.child(
                            div()
                                .text_size(theme::small())
                                .text_color(theme::accent())
                                .child(t!(cx, "agent-install")),
                        )
                    }),
            );
        }
        let hint = match settings::get(cx).recent_directories.first() {
            Some(directory) => t!(cx, "welcome-directory", directory = display_path(directory)),
            None => t!(cx, "welcome-first-run"),
        };
        div()
            .size_full()
            .bg(theme::surface())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(18.))
            .child(
                div()
                    .text_size(px(30.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(t!(cx, "app-name")),
            )
            .child(
                div()
                    .text_size(theme::heading())
                    .text_color(theme::muted())
                    .child(t!(cx, "app-tagline")),
            )
            .child(agents)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(theme::body())
                    .text_color(theme::faint())
                    .child(hint)
                    .child(
                        button("welcome-choose", t!(cx, "new-session-other")).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.open_new_session_dialog(None, window, cx);
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .text_size(theme::small())
                    .text_color(theme::faint())
                    .child(t!(cx, "welcome-shortcuts")),
            )
    }

    fn render_timeline(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.side_page;
        let tab = self.active.and_then(|index| self.tabs.get(index));
        let session = tab.and_then(|tab| self.session_of(tab));
        let mut header_actions = div().flex().flex_wrap().gap(px(2.));
        if let Some(tab) = tab {
            if tab.agent.native_rewind() != NativeRewind::Unsupported {
                header_actions =
                    header_actions.child(button("rewind", t!(cx, "action-rewind")).on_click(
                        cx.listener(|this, _, window, cx| this.rewind_conversation(window, cx)),
                    ));
            }
            let chat_forks = tab
                .chat
                .as_ref()
                .is_some_and(|chat| chat.read(cx).can_fork());
            if chat_forks
                || session.is_some_and(|session| session.agent.fork_args(&session.id).is_some())
            {
                header_actions = header_actions.child(
                    button("fork-active", t!(cx, "action-fork"))
                        .on_click(cx.listener(|this, _, window, cx| this.fork_active(window, cx))),
                );
            }
        }
        // Everything since the session's first checkpoint (or the oldest one).
        let first = self
            .timeline
            .prompts
            .iter()
            .find_map(|prompt| self.checkpoint_for(prompt))
            .or_else(|| self.timeline.checkpoints.last())
            .cloned();
        if let Some(first) = first.filter(|_| tab.is_some_and(|tab| tab.store.is_some())) {
            let title = t!(cx, "changes-title-all", time = time::clock(first.time, cx));
            header_actions = header_actions.child(
                button("all-changes", t!(cx, "action-all-changes")).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.open_changes(title.clone(), first.id.clone(), None, window, cx)
                    },
                )),
            );
        }
        if self.timeline.undo.is_some() {
            header_actions = header_actions.child(
                button("undo-restore", t!(cx, "action-undo-restore"))
                    .text_color(theme::warning())
                    .on_click(cx.listener(|this, _, window, cx| this.undo_restore(window, cx))),
            );
        }

        let mut body = div()
            .id("timeline-body")
            .track_scroll(&self.timeline.scroll)
            .flex_1()
            .overflow_y_scroll()
            .px(px(10.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(2.));
        let empty_message = match (tab, session) {
            (None, _) => Some(t!(cx, "timeline-no-tab")),
            (Some(tab), None) if tab.agent == AgentKind::Shell => Some(t!(cx, "timeline-shell")),
            (Some(_), None) => Some(t!(cx, "timeline-waiting")),
            (Some(_), Some(_)) if self.timeline.prompts.is_empty() && !self.timeline.loading => {
                Some(t!(cx, "timeline-empty"))
            }
            _ => None,
        };
        if let Some(message) = empty_message {
            body = body.child(
                div()
                    .pt(px(8.))
                    .text_size(theme::body())
                    .text_color(theme::faint())
                    .child(message),
            );
        }
        // Without prompts to anchor them, list the checkpoints themselves, oldest first.
        if self.timeline.prompts.is_empty() && !self.timeline.checkpoints.is_empty() {
            body = body.child(
                div()
                    .pt(px(12.))
                    .pb(px(4.))
                    .child(section_label(t!(cx, "timeline-checkpoint-list"))),
            );
            for (number, checkpoint) in self.timeline.checkpoints.iter().rev().enumerate() {
                let group = SharedString::from(format!("checkpoint-{number}"));
                let restore = checkpoint.clone();
                // Checkpoints are newest first; `number` counts from the oldest.
                let total = self.timeline.checkpoints.len();
                let next = total
                    .checked_sub(number + 2)
                    .and_then(|index| self.timeline.checkpoints.get(index))
                    .map(|next| next.id.clone());
                let from = checkpoint.id.clone();
                let changes_title = t!(
                    cx,
                    "changes-title-checkpoint",
                    time = time::clock(checkpoint.time, cx)
                );
                body = body.child(
                    div()
                        .id(("checkpoint", number))
                        .group(group.clone())
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_changes(
                                changes_title.clone(),
                                from.clone(),
                                next.clone(),
                                window,
                                cx,
                            )
                        }))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(theme::caption())
                                .text_color(theme::faint())
                                .child(time::clock(checkpoint.time, cx)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::body())
                                .text_color(theme::muted())
                                .child(checkpoint.message.clone()),
                        )
                        .child(
                            button(("restore-checkpoint", number), t!(cx, "action-restore"))
                                .invisible()
                                .group_hover(group, |style| style.visible())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.restore_checkpoint(restore.clone(), window, cx)
                                })),
                        ),
                );
            }
        }
        for (number, prompt) in self.timeline.prompts.iter().enumerate() {
            let checkpoint = self.checkpoint_for(prompt).cloned();
            let group = SharedString::from(format!("prompt-{number}"));
            // The turn's changes run up to the state when the next prompt was sent.
            let next = self.timeline.prompts[number + 1..]
                .iter()
                .find_map(|prompt| self.checkpoint_for(prompt))
                .map(|checkpoint| checkpoint.id.clone());
            let changes = checkpoint.as_ref().map(|checkpoint| {
                (
                    t!(cx, "changes-title-prompt", number = number + 1),
                    checkpoint.id.clone(),
                    next,
                )
            });
            let time = prompt
                .timestamp
                .map(|timestamp| time::clock(timestamp, cx))
                .unwrap_or_default();
            body = body.child(
                div()
                    .id(("prompt", number))
                    .group(group.clone())
                    .p(px(8.))
                    .rounded(px(6.))
                    .hover(|style| style.bg(theme::hover()))
                    .when_some(changes, |row, (title, from, to)| {
                        row.cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_changes(
                                    title.clone(),
                                    from.clone(),
                                    to.clone(),
                                    window,
                                    cx,
                                )
                            }))
                    })
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(theme::caption())
                            .text_color(theme::faint())
                            .child(format!("#{}", number + 1))
                            .child(time)
                            .child(div().flex_1())
                            .when_some(checkpoint, |row, checkpoint| {
                                row.child(
                                    button(("restore", number), t!(cx, "action-restore-code"))
                                        .invisible()
                                        .group_hover(group, |style| style.visible())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.restore_checkpoint(checkpoint.clone(), window, cx)
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(theme::body())
                            .text_color(theme::text())
                            .line_clamp(4)
                            .child(preview(&prompt.text)),
                    ),
            );
        }

        let checkpoint_note = match tab {
            Some(_) if !settings::get(cx).snapshots => t!(cx, "timeline-snapshots-off"),
            Some(tab) if tab.store.is_none() => t!(cx, "timeline-snapshots-unavailable"),
            Some(_) => t!(
                cx,
                "timeline-checkpoints",
                count = self.timeline.checkpoints.len()
            ),
            None => String::new(),
        };

        let width = self.side_width(cx);
        let refreshable = matches!(
            page,
            SidePage::Overview | SidePage::Changes | SidePage::Files | SidePage::Extensions
        );
        let mut tabs = div()
            .h(theme::scaled(TAB_BAR_HEIGHT))
            .flex_none()
            .px(px(8.))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme::border())
            .gap(px(2.));
        let named = settings::get(cx).side_panel_width >= crate::side_panel::NAMES_FROM;
        for each in SidePage::ALL {
            tabs = tabs.child(side_page_tab(each, each == page, named, cx));
        }
        tabs = tabs
            .child(drag_area())
            .when(refreshable && self.active.is_some(), |bar| {
                bar.child(
                    icon_button("refresh-side", "icons/refresh-cw.svg")
                        .tooltip(tip(t!(cx, "side-refresh"), ""))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.refresh_side_page(true, window, cx)
                        })),
                )
            });
        div()
            .relative()
            .w(px(width))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::base())
            .border_l_1()
            .border_color(theme::border())
            .child(self.render_resize_handle(false, cx))
            .child(tabs)
            .map(|panel| match page {
                SidePage::Timeline => panel
                    .child(
                        div()
                            .px(px(10.))
                            .pt(px(6.))
                            .pb(px(4.))
                            .child(header_actions),
                    )
                    .child(with_scrollbar(body, &self.timeline.scroll).flex_1())
                    .child(
                        div()
                            .flex_none()
                            .px(px(14.))
                            .py(px(8.))
                            .border_t_1()
                            .border_color(theme::border())
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(checkpoint_note),
                    ),
                SidePage::Overview => panel.child(self.render_overview(cx)),
                SidePage::Extensions => panel.child(self.render_extensions(cx)),
                SidePage::Changes => panel.child(self.render_changes_page(cx)),
                SidePage::Tasks => panel.child(self.render_tasks_page(cx)),
                SidePage::Files => panel.child(self.render_files_page(cx)),
                SidePage::Terminal => panel.child(self.render_terminal_page(cx)),
                SidePage::Browser => panel.child(self.render_browser_page(cx)),
                SidePage::SideChat => panel.child(self.render_side_chat_page(cx)),
            })
    }

    /// Follows the mouse with the edge of the session list or the side panel.
    fn drag_edge(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The button was let go outside the window.
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_edge_drag(cx);
            return;
        }
        if self.sidebar_resizing {
            self.sidebar_drag_width = Some(
                f32::from(event.position.x)
                    .clamp(crate::sidebar::MIN_WIDTH, crate::sidebar::MAX_WIDTH),
            );
            cx.notify();
        }
        if self.side_resizing {
            let right = window.viewport_size().width - event.position.x;
            self.side_drag_width = Some(f32::from(right));
            self.side_drag_width = Some(self.side_width(cx));
            cx.notify();
        }
    }

    fn drop_edge(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.end_edge_drag(cx);
    }

    fn end_edge_drag(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.sidebar_resizing) && !std::mem::take(&mut self.side_resizing) {
            return;
        }
        self.side_resizing = false;
        if let Some(width) = self.sidebar_drag_width.take() {
            settings::update(cx, |settings| settings.sidebar_width = width);
        }
        if let Some(width) = self.side_drag_width.take() {
            settings::update(cx, |settings| settings.side_panel_width = width);
        }
        cx.notify();
    }

    fn render_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let overlay = self.overlay.as_ref()?;
        let card = match overlay {
            Overlay::NewSession {
                agent,
                tool,
                directory,
            } => self
                .render_new_session(*agent, tool.as_ref(), directory, cx)
                .into_any_element(),
            Overlay::Switcher {
                input,
                query,
                selected,
            } => self
                .render_switcher(input, query, *selected, cx)
                .into_any_element(),
            Overlay::Settings(page) => self.render_settings(*page, cx),
            Overlay::Files(finder) => self.render_file_finder(finder, cx),
            Overlay::Rename(rename) => self.render_rename(rename, cx),
            Overlay::Delete(request) => self.render_delete(request, cx),
            Overlay::RemoveProject(removal) => self.render_remove_project(removal, cx),
            Overlay::Shortcuts => self.render_shortcuts(cx),
            Overlay::Changes(view) => self.render_changes(view, cx).into_any_element(),
            Overlay::Usage(view) => self.render_usage(view, cx),
            Overlay::Tasks(view) => self.render_tasks(view, cx),
        };
        let wide = matches!(overlay, Overlay::Changes(_) | Overlay::Usage(_));
        let card_width = if matches!(
            overlay,
            Overlay::Shortcuts | Overlay::Settings(_) | Overlay::Tasks(_)
        ) {
            720.
        } else {
            560.
        };
        Some(
            div()
                .id("overlay")
                .absolute()
                .inset_0()
                .bg(gpui_kit::black().opacity(0.45))
                .flex()
                .justify_center()
                .when(wide, |backdrop| backdrop.items_center())
                .when(!wide, |backdrop| backdrop.items_start().pt(px(90.)))
                .occlude()
                .on_click(cx.listener(|this, _, window, cx| this.dismiss_overlay(window, cx)))
                .child(
                    div()
                        .id("overlay-card")
                        .when(wide, |card| card.w(relative(0.9)).h(relative(0.86)))
                        .when(!wide, |card| card.w(px(card_width)).max_h(px(560.)))
                        // The same height for every page.
                        .when(
                            matches!(overlay, Overlay::Settings(_) | Overlay::Tasks(_)),
                            |card| card.h(px(540.)),
                        )
                        .flex()
                        .flex_col()
                        .rounded(px(10.))
                        .bg(theme::elevated())
                        .border_1()
                        .border_color(theme::border())
                        .shadow_lg()
                        .overflow_hidden()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(card),
                ),
        )
    }

    fn render_new_session(
        &self,
        selected: AgentKind,
        selected_tool: Option<&crate::tools::Tool>,
        directory: &Path,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut agents = div().flex().flex_wrap().gap(px(6.));
        for agent in AgentKind::ALL {
            let installed = self.is_installed(agent);
            let is_selected = agent == selected && selected_tool.is_none();
            agents = agents.child(
                div()
                    .id(("pick-agent", agent as usize))
                    .role(Role::RadioButton)
                    .aria_label(agent_name(agent, cx))
                    .aria_toggled(if is_selected {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if is_selected {
                        theme::agent(agent)
                    } else {
                        theme::border()
                    })
                    .when(is_selected, |chip| {
                        chip.bg(theme::agent(agent).opacity(0.12))
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(installed, |chip| {
                        chip.cursor_pointer()
                            .hover(|style| style.bg(theme::hover()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(Overlay::NewSession {
                                    agent: current,
                                    tool,
                                    ..
                                }) = &mut this.overlay
                                {
                                    *current = agent;
                                    *tool = None;
                                    cx.notify();
                                }
                            }))
                    })
                    .when(!installed, |chip| chip.opacity(0.4))
                    .child(badge(agent))
                    .child(
                        div()
                            .text_size(theme::body())
                            .text_color(theme::text())
                            .child(agent_name(agent, cx)),
                    )
                    .a11y_disabled(!installed),
            );
        }

        for (index, tool) in self.tools.iter().enumerate() {
            let is_selected = selected_tool == Some(tool);
            let choice = tool.clone();
            agents = agents.child(
                div()
                    .id(("pick-tool", index))
                    .role(Role::RadioButton)
                    .aria_label(tool.name.clone())
                    .aria_toggled(if is_selected {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if is_selected {
                        theme::accent()
                    } else {
                        theme::border()
                    })
                    .when(is_selected, |chip| chip.bg(theme::accent().opacity(0.12)))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .text_size(theme::body())
                    .text_color(theme::text())
                    .child(letter_badge(&tool.name))
                    .child(
                        div()
                            .min_w_0()
                            .max_w(px(210.))
                            .truncate()
                            .child(tool.name.clone()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Overlay::NewSession { tool, .. }) = &mut this.overlay {
                            *tool = Some(choice.clone());
                            cx.notify();
                        }
                    })),
            );
        }
        agents = agents.child(
            button("edit-agents", t!(cx, "new-session-edit-agents"))
                .self_center()
                .on_click(cx.listener(|this, _, window, cx| this.add_custom_tool(window, cx))),
        );

        let mut directories: Vec<PathBuf> = settings::get(cx).recent_directories.clone();
        for session in &self.sessions {
            if directories.len() >= 10 {
                break;
            }
            if let Some(cwd) = &session.cwd
                && cwd.is_dir()
                && !directories.contains(cwd)
            {
                directories.push(cwd.clone());
            }
        }
        let mut list = div().flex().flex_col().gap(px(1.));
        for (index, candidate) in directories.into_iter().take(10).enumerate() {
            let is_selected = candidate == directory;
            let path = candidate.clone();
            list = list.child(
                div()
                    .id(("pick-directory", index))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .flex()
                    .gap(px(8.))
                    .cursor_pointer()
                    .when(is_selected, |row| row.bg(theme::selected()))
                    .when(!is_selected, |row| {
                        row.hover(|style| style.bg(theme::hover()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Overlay::NewSession { directory, .. }) = &mut this.overlay {
                            *directory = path.clone();
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .text_size(theme::body())
                            .text_color(theme::text())
                            .child(directory_name(&candidate)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(display_path(&candidate)),
                    ),
            );
        }

        div()
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .text_size(theme::title())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(t!(cx, "new-session-title")),
            )
            .child(section_label(t!(cx, "new-session-agent")))
            .child(agents)
            .child(section_label(t!(cx, "new-session-directory")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_size(theme::body())
                            .text_color(theme::text())
                            .child(display_path(directory)),
                    )
                    .child(
                        button("choose-directory", t!(cx, "new-session-choose"))
                            .on_click(cx.listener(|this, _, _, cx| this.choose_directory(cx))),
                    ),
            )
            .child(
                div()
                    .id("directory-list")
                    .max_h(px(200.))
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(button("cancel-new", t!(cx, "action-cancel")).on_click(
                        cx.listener(|this, _, window, cx| this.dismiss_overlay(window, cx)),
                    ))
                    .child(
                        primary_button("start-new", t!(cx, "action-start")).on_click(
                            cx.listener(|this, _, window, cx| this.confirm_new_session(window, cx)),
                        ),
                    ),
            )
    }

    fn render_switcher(
        &self,
        input: &Entity<gpui_kit::component::input::InputState>,
        query: &str,
        selected: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let items = self.switcher_items(query, cx);
        let mut list = div()
            .id("switcher-list")
            .flex_1()
            .overflow_y_scrollbar()
            .p(px(6.))
            .flex()
            .flex_col();
        if items.is_empty() {
            list = list.child(
                div()
                    .p(px(10.))
                    .text_size(theme::body())
                    .text_color(theme::faint())
                    .child(t!(cx, "session-list-no-match")),
            );
        }
        for (position, item) in items.iter().enumerate() {
            let (agent, title, detail, open) = match *item {
                SwitchItem::Tab(index) => {
                    let tab = &self.tabs[index];
                    (
                        tab.agent,
                        self.tab_title(tab, cx),
                        display_path(&tab.cwd),
                        true,
                    )
                }
                SwitchItem::Session(index) => {
                    let session = &self.sessions[index];
                    let detail = format!(
                        "{} · {}",
                        session.cwd.as_deref().map(display_path).unwrap_or_default(),
                        time::relative(session.updated, cx)
                    );
                    (session.agent, session.title.clone(), detail, false)
                }
            };
            list = list.child(
                div()
                    .id(("switch-item", position))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .when(position == selected, |row| row.bg(theme::selected()))
                    .when(position != selected, |row| {
                        row.hover(|style| style.bg(theme::hover()))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(Overlay::Switcher { selected, .. }) = &mut this.overlay {
                            *selected = position;
                        }
                        this.confirm_switcher(window, cx);
                    }))
                    .child(badge(agent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme::body())
                                    .text_color(theme::text())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme::caption())
                                    .text_color(theme::faint())
                                    .child(detail),
                            ),
                    )
                    .when(open, |row| {
                        row.child(
                            div()
                                .text_size(theme::caption())
                                .text_color(theme::accent())
                                .child(t!(cx, "switcher-open")),
                        )
                    }),
            );
        }
        div()
            .h(px(480.))
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(10.))
                    .border_b_1()
                    .border_color(theme::border())
                    .child(Input::new(input)),
            )
            .child(list)
    }

    fn render_notice(&self) -> Option<impl IntoElement> {
        let notice = self.notice.as_ref()?;
        Some(
            div()
                .absolute()
                .bottom(px(64.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .max_w(px(520.))
                        .px(px(14.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(theme::elevated())
                        .border_1()
                        .border_color(if notice.error {
                            theme::danger()
                        } else {
                            theme::border()
                        })
                        .shadow_lg()
                        .text_size(theme::body())
                        .text_color(theme::text())
                        .child(notice.text.clone()),
                ),
        )
    }

    fn on_capture_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(overlay) = &self.overlay else { return };
        let key = event.keystroke.key.as_str();
        let plain = !event.keystroke.modifiers.modified();
        // Keys typed into a review note belong to it; Escape leaves the note.
        if let Some(id) = self.focused_comment(window, cx) {
            if key == "escape" {
                cx.stop_propagation();
                self.cancel_comment(id, window, cx);
            }
            return;
        }
        match (overlay, key) {
            (_, "escape") => {
                cx.stop_propagation();
                self.dismiss_overlay(window, cx);
            }
            (Overlay::Switcher { .. }, "up") => {
                cx.stop_propagation();
                self.move_switcher(-1, cx);
            }
            (Overlay::Switcher { .. }, "down") => {
                cx.stop_propagation();
                self.move_switcher(1, cx);
            }
            (Overlay::Files(_), "up") => {
                cx.stop_propagation();
                self.move_file(-1, cx);
            }
            (Overlay::Files(_), "down") => {
                cx.stop_propagation();
                self.move_file(1, cx);
            }
            (Overlay::Changes(_), "up") => {
                cx.stop_propagation();
                self.move_change(-1, cx);
            }
            (Overlay::Changes(_), "down") => {
                cx.stop_propagation();
                self.move_change(1, cx);
            }
            (Overlay::NewSession { .. }, "enter") if plain => {
                cx.stop_propagation();
                self.confirm_new_session(window, cx);
            }
            _ => {}
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window_width = f32::from(window.viewport_size().width);
        self.prepare_font_menus(window, cx);
        let current = settings::get(cx);
        let (show_sidebar, show_timeline) = (current.show_sidebar, current.show_timeline);
        let root = div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .flex()
            .bg(theme::base())
            .text_color(theme::text())
            .capture_key_down(cx.listener(Self::on_capture_key))
            .on_mouse_move(cx.listener(Self::drag_edge))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::drop_edge));
        // In front of everything, or a page in the browser would take the mouse on its way.
        let dragging = (self.sidebar_resizing || self.side_resizing).then(|| {
            div()
                .absolute()
                .inset_0()
                .occlude()
                .cursor_col_resize()
                .on_mouse_move(cx.listener(Self::drag_edge))
                .on_mouse_up(MouseButton::Left, cx.listener(Self::drop_edge))
        });
        self.register_actions(root, cx)
            .when(show_sidebar, |root| {
                root.child(self.render_sidebar(window, cx))
            })
            .child(self.render_main(cx))
            .when(show_timeline && self.active.is_some(), |root| {
                root.child(self.render_timeline(cx))
            })
            .children(self.render_notice())
            .children(self.render_overlay(cx))
            .children(dragging)
    }
}
