//! The accounts' limits at the bottom of the sidebar: how much of the hours and the week is
//! used, for the agents the user wants to see, and a card with all of it.

use std::collections::HashMap;

use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::AgentKind;
use mansio_agents::limits::{self, Error, Group, Limits, Query, Window as LimitWindow};

use crate::l10n::t;
use crate::locate;
use crate::settings::{self, Settings};
use crate::terminal_view::TerminalView;
use crate::theme;
use crate::time;
use crate::ui::{badge, button, icon_button, section_label, switch, tip, with_scrollbar};
use crate::workspace::{Workspace, now_secs};

/// How often limits are read while the window is in use, in seconds.
pub(crate) const EVERY: i64 = 15 * 60;
/// How old they may be when a turn ends or the window comes back to the front.
pub(crate) const RECENT: i64 = 5 * 60;
/// How soon they are read again once one of them was reset.
const AFTER_RESET: i64 = 60;
/// How old they may be when the card opens.
const FRESH: i64 = 60;

/// From here on a limit is nearly used up, in percent.
const HIGH: f32 = 80.;
const CRITICAL: f32 = 95.;

/// What an agent last said.
#[derive(Default)]
struct Reading {
    limits: Option<Limits>,
    /// When it said so.
    at: i64,
    /// Why it said nothing the last time.
    error: Option<Error>,
    asked_at: Option<i64>,
    asking: bool,
    request: u64,
}

impl Reading {
    /// Whether to ask again when an answer may be `wait` seconds old.
    fn is_due(&self, wait: i64, now: i64) -> bool {
        let reset = self
            .limits
            .iter()
            .flat_map(|limits| &limits.groups)
            .any(|group| {
                let mut times = group.windows.iter().filter_map(|window| window.resets_at);
                times.any(|time| time > self.at && time <= now)
            });
        let wait = if reset && self.error.is_none() {
            wait.min(AFTER_RESET)
        } else {
            wait
        };
        !self.asking
            && self
                .asked_at
                .is_none_or(|at| !(0..wait).contains(&(now - at)))
    }
}

#[derive(Default)]
pub(crate) struct LimitsState {
    readings: HashMap<AgentKind, Reading>,
    next_request: u64,
    open: bool,
    scroll: ScrollHandle,
    /// Where the click was that closed the card, so that it does not open it again.
    closed_by: Option<Point<Pixels>>,
}

/// A terminal quota page never reuses a previous account's reading.
pub(crate) enum UsagePage {
    Loading,
    Native,
    Result(Result<Limits, Error>),
}

impl UsagePage {
    pub(crate) fn render(&self, cx: &App) -> Div {
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(theme::body())
            .text_color(theme::muted());
        match self {
            Self::Loading => list.child(t!(cx, "limits-reading")),
            Self::Native => list,
            Self::Result(Err(error)) => list.child(error_text(error, cx)),
            Self::Result(Ok(limits)) => {
                for group in &limits.groups {
                    list = list
                        .child(
                            div()
                                .text_color(theme::text())
                                .font_weight(FontWeight::MEDIUM)
                                .child(group.name.clone().unwrap_or_else(|| "Antigravity".into())),
                        )
                        .children(
                            group
                                .windows
                                .iter()
                                .map(|window| render_limit_window(window, true, cx)),
                        );
                }
                list
            }
        }
    }
}

/// What a group is called in the settings: `claude`, `agy`, `agy/3p`.
fn key(agent: AgentKind, group: &str) -> String {
    if group.is_empty() {
        agent.id().to_owned()
    } else {
        format!("{}/{group}", agent.id())
    }
}

impl Settings {
    /// Whether a group is in the sidebar. Without a choice an agent's main group is.
    fn shows_limit(&self, key: &str) -> bool {
        let chosen = self.limits_shown.get(key).copied();
        chosen.unwrap_or_else(|| !key.contains('/'))
    }

    /// Whether anything of an agent is, so that it has to be asked.
    fn watches_limits(&self, agent: AgentKind) -> bool {
        let others = format!("{}/", agent.id());
        self.shows_limit(agent.id())
            || self
                .limits_shown
                .iter()
                .any(|(key, on)| *on && key.starts_with(&others))
    }
}

/// What is used of a limit now: nothing once it was reset.
fn used(window: &LimitWindow, now: i64) -> f32 {
    if window.resets_at.is_some_and(|time| time <= now) {
        0.
    } else {
        window.used
    }
}

fn color(used: f32) -> Hsla {
    if used >= CRITICAL {
        theme::danger()
    } else if used >= HIGH {
        theme::warning()
    } else {
        theme::accent()
    }
}

/// The whole number to show for a share. Only a limit that is used up is at 100.
fn rounded(used: f32, left: bool) -> u32 {
    let used = if used < 100. {
        used.round().min(99.)
    } else {
        100.
    };
    (if left { 100. - used } else { used }) as u32
}

fn window_name(window: &LimitWindow, cx: &App) -> String {
    const DAY: u32 = 24 * 60;
    let hours = (window.minutes + 30) / 60;
    let name = match window.minutes {
        minutes if minutes < 60 => t!(cx, "limits-window-minutes", count = minutes),
        minutes if minutes == 7 * DAY => t!(cx, "limits-window-week"),
        minutes if minutes >= DAY && minutes % DAY == 0 => {
            t!(cx, "limits-window-days", count = minutes / DAY)
        }
        _ => t!(cx, "limits-window-hours", count = hours),
    };
    match &window.model {
        Some(model) => format!("{name} · {model}"),
        None => name,
    }
}

fn group_name(agent: AgentKind, group: &Group, cx: &App) -> Option<String> {
    if agent == AgentKind::Antigravity && group.id == "3p" {
        return Some(t!(cx, "limits-group-3p"));
    }
    let name = group.name.as_deref()?;
    let short = name
        .strip_suffix(" Models")
        .or_else(|| name.strip_suffix(" models"));
    Some(short.unwrap_or(name).to_owned())
}

/// How to ask an agent for its limits.
pub(crate) fn query(agent: AgentKind, cx: &App) -> Option<Query> {
    Some(Query {
        agent,
        program: locate::program(agent, cx)?,
        env: crate::chat_view::chat_env(agent, cx),
        directory: settings::data_dir(),
    })
}

pub(crate) fn reset_text(resets_at: i64, now: i64, cx: &App) -> String {
    let left = (resets_at - now + 59) / 60;
    let (days, hours, minutes) = (left / 1440, left / 60 % 24, left % 60);
    let time = time::clock(resets_at, cx);
    if days > 0 {
        t!(
            cx,
            "limits-resets-days",
            days = days,
            hours = hours,
            time = time
        )
    } else if hours > 0 {
        t!(
            cx,
            "limits-resets-hours",
            hours = hours,
            minutes = minutes,
            time = time
        )
    } else {
        t!(cx, "limits-resets-minutes", minutes = minutes, time = time)
    }
}

fn error_text(error: &Error, cx: &App) -> String {
    match error {
        Error::Unavailable => t!(cx, "limits-unavailable"),
        Error::Failed(_) => t!(cx, "limits-failed"),
    }
}

fn bar(used: f32, left: bool, height: f32) -> Div {
    let share = if left { 100. - used } else { used };
    div()
        .w_full()
        .h(px(height))
        .rounded_full()
        .overflow_hidden()
        .bg(theme::selected())
        .when(share > 0., |bar| {
            bar.child(
                div()
                    .h_full()
                    .w(relative((share / 100.).clamp(0.02, 1.)))
                    .rounded_full()
                    .bg(color(used)),
            )
        })
}

impl Workspace {
    fn limit_agents(&self) -> impl Iterator<Item = AgentKind> + '_ {
        limits::AGENTS
            .into_iter()
            .filter(|agent| self.installed.is_some() && self.is_installed(*agent))
    }

    /// Reads the limits that are older than `wait` seconds, of the agents that are shown.
    pub(crate) fn refresh_limits(&mut self, wait: i64, cx: &mut Context<Self>) {
        for agent in self.limit_agents().collect::<Vec<_>>() {
            self.refresh_limits_of(agent, wait, cx);
        }
    }

    pub(crate) fn refresh_limits_of(
        &mut self,
        agent: AgentKind,
        wait: i64,
        cx: &mut Context<Self>,
    ) {
        if !self.limit_agents().any(|each| each == agent)
            || !settings::get(cx).watches_limits(agent)
        {
            return;
        }
        let reading = self.limits.readings.entry(agent).or_default();
        let now = now_secs();
        if !reading.is_due(wait, now) {
            return;
        }
        self.start_reading(agent, None, cx);
    }

    pub(crate) fn read_usage_page(
        &mut self,
        view: WeakEntity<TerminalView>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        self.start_reading(AgentKind::Antigravity, Some((view, generation)), cx);
    }

    fn start_reading(
        &mut self,
        agent: AgentKind,
        page: Option<(WeakEntity<TerminalView>, u64)>,
        cx: &mut Context<Self>,
    ) {
        let Some(query) = query(agent, cx) else {
            return;
        };
        let now = now_secs();
        self.limits.next_request += 1;
        let request = self.limits.next_request;
        let reading = self.limits.readings.entry(agent).or_default();
        if page.is_some() {
            // Invalidate cached values immediately, even during a background refresh.
            *reading = Reading::default();
        }
        reading.request = request;
        reading.asking = true;
        reading.asked_at = Some(now);
        let task = cx.background_spawn(async move { query.run() });
        cx.spawn(async move |this, cx| {
            let answer = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some((view, generation)) = page {
                    let _ = view.update(cx, |view, cx| {
                        view.receive_usage(generation, UsagePage::Result(answer.clone()), cx)
                    });
                }
                // Gone when another program was chosen meanwhile.
                let Some(reading) = this.limits.readings.get_mut(&agent) else {
                    return;
                };
                if request != reading.request {
                    return;
                }
                reading.asking = false;
                match answer {
                    Ok(limits) => {
                        reading.limits = Some(limits);
                        reading.at = now_secs();
                        reading.error = None;
                    }
                    Err(error) => {
                        if let Error::Failed(reason) = &error {
                            log::warn!("limits of {}: {reason}", agent.id());
                        } else {
                            reading.limits = None;
                        }
                        reading.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Asks again for an agent whose program or data folder is another one now.
    pub(crate) fn forget_limits(&mut self, agent: AgentKind, cx: &mut Context<Self>) {
        self.limits.readings.remove(&agent);
        self.refresh_limits_of(agent, 0, cx);
    }

    fn show_limit(&mut self, agent: AgentKind, group: &str, on: bool, cx: &mut Context<Self>) {
        settings::update(cx, |settings| {
            settings.limits_shown.insert(key(agent, group), on);
        });
        self.refresh_limits_of(agent, EVERY, cx);
        cx.notify();
    }

    fn toggle_limits_left(&mut self, cx: &mut Context<Self>) {
        settings::update(cx, |settings| settings.limits_left = !settings.limits_left);
        cx.notify();
    }

    /// The limits below the session list.
    pub(crate) fn render_limits(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let settings = settings::get(cx);
        let mut rows = Vec::new();
        for agent in self.limit_agents() {
            if !settings.watches_limits(agent) {
                continue;
            }
            let reading = self.limits.readings.get(&agent);
            let limits = reading.and_then(|reading| reading.limits.as_ref());
            let Some(limits) = limits else {
                let error = reading.and_then(|reading| reading.error.as_ref());
                // An account without limits takes no room unless the user wants to see it.
                if error == Some(&Error::Unavailable)
                    && settings.limits_shown.get(agent.id()) != Some(&true)
                {
                    continue;
                }
                let text =
                    error.map_or_else(|| t!(cx, "limits-reading"), |error| error_text(error, cx));
                rows.push(
                    limit_row(agent).child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(text),
                    ),
                );
                continue;
            };
            let shown: Vec<_> = limits
                .groups
                .iter()
                .filter(|group| settings.shows_limit(&key(agent, &group.id)))
                .collect();
            for group in &shown {
                let name = (shown.len() > 1)
                    .then(|| group_name(agent, group, cx))
                    .flatten();
                rows.push(limit_row(agent).child(limit_cells(group, name, cx)));
            }
        }
        if rows.is_empty() && !self.limits.open {
            return None;
        }
        // What is above the rows and below the title bar, without the card's own ends.
        let taken = theme::scaled(rows.len() as f32 * 44. + 110.) + px(50.);
        let room = (window.viewport_size().height - taken).max(px(140.));
        let card = self.limits.open.then(|| {
            deferred(
                anchored()
                    .anchor(Anchor::BottomLeft)
                    .offset(point(px(0.), px(-6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(self.render_limits_card(room, cx)),
            )
            .with_priority(1)
        });
        Some(
            div()
                .relative()
                .flex_none()
                .border_t_1()
                .border_color(theme::border())
                .p(px(6.))
                .child(div().absolute().top_0().left(px(8.)).children(card))
                .child(
                    div()
                        .id("limits")
                        .flex()
                        .flex_col()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()))
                        .when(self.limits.open, |area| area.bg(theme::hover()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                if this.limits.closed_by.take() != Some(event.position) {
                                    this.limits.open = true;
                                    this.refresh_limits(FRESH, cx);
                                    cx.notify();
                                }
                            }),
                        )
                        .children(rows),
                ),
        )
    }

    fn render_limits_card(&self, room: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let left = settings::get(cx).limits_left;
        let asking = self.limits.readings.values().any(|reading| reading.asking);
        let mut list = div()
            .id("limits-list")
            .track_scroll(&self.limits.scroll)
            .max_h(room)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(14.));
        for agent in self.limit_agents() {
            list = list.child(self.render_agent_limits(agent, cx));
        }
        div()
            .id("limits-card")
            .occlude()
            .w(theme::scaled(350.))
            .p(px(14.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::elevated())
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(12.))
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.limits.open = false;
                this.limits.closed_by = Some(event.position);
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme::heading())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(t!(cx, "limits-title")),
                    )
                    .child(if asking {
                        div()
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(t!(cx, "limits-reading"))
                            .into_any_element()
                    } else {
                        icon_button("limits-refresh", "icons/refresh-cw.svg")
                            .tooltip(tip(t!(cx, "limits-refresh"), ""))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_limits(0, cx)))
                            .into_any_element()
                    }),
            )
            // The scrollbar goes beside the figures, not over them.
            .child(with_scrollbar(list.pr(px(10.)), &self.limits.scroll).mr(px(-10.)))
            .child(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme::caption())
                            .text_color(theme::faint())
                            .child(t!(cx, "limits-note")),
                    )
                    .child(
                        button(
                            "limits-left",
                            if left {
                                t!(cx, "limits-show-used")
                            } else {
                                t!(cx, "limits-show-left")
                            },
                        )
                        .text_size(theme::small())
                        .text_color(theme::accent())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_limits_left(cx))),
                    ),
            )
    }

    fn render_agent_limits(&self, agent: AgentKind, cx: &mut Context<Self>) -> Div {
        let watched = settings::get(cx).watches_limits(agent);
        let reading = self.limits.readings.get(&agent).filter(|_| watched);
        let limits = reading.and_then(|reading| reading.limits.as_ref());
        let faint = |text: String| {
            div()
                .text_size(theme::small())
                .text_color(theme::faint())
                .child(text)
        };
        let groups = limits.map_or(&[][..], |limits| &limits.groups);
        let heading =
            |names: Vec<AnyElement>, age: Option<Div>, id: &str, cx: &mut Context<Self>| {
                let on = settings::get(cx).shows_limit(&key(agent, id));
                let id = id.to_owned();
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .children(names)
                    .child(div().flex_1())
                    .children(age)
                    .child(
                        icon_button(
                            SharedString::from(format!("limit-shown-{}", key(agent, &id))),
                            if on {
                                "icons/eye.svg"
                            } else {
                                "icons/eye-off.svg"
                            },
                        )
                        .size(px(22.))
                        .tooltip(tip(
                            if on {
                                t!(cx, "limits-hide")
                            } else {
                                t!(cx, "limits-show")
                            },
                            "",
                        ))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.show_limit(agent, &id, !on, cx)),
                        ),
                    )
            };

        let mut names = vec![
            badge(agent).into_any_element(),
            div()
                .text_size(theme::body())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(agent.product_name())
                .into_any_element(),
        ];
        if let Some(plan) = limits.and_then(|limits| limits.plan.as_deref()) {
            let mut letters = plan.chars();
            let first = letters.next().map(|letter| letter.to_uppercase());
            let plan = first.into_iter().flatten().chain(letters).collect();
            names.push(faint(plan).into_any_element());
        }
        // Older figures stay when the newest attempt failed, so their age is told.
        let age = reading
            .filter(|reading| reading.limits.is_some())
            .map(|reading| faint(time::relative(reading.at, cx)));
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(heading(names, age, "", cx));
        for (index, group) in groups.iter().enumerate() {
            if index > 0 {
                let name = group_name(agent, group, cx).unwrap_or_else(|| group.id.clone());
                section = section.child(heading(
                    vec![faint(name).into_any_element()],
                    None,
                    &group.id,
                    cx,
                ));
            } else if groups.len() > 1 {
                section = section.children(group_name(agent, group, cx).map(faint));
            }
            section = section.children(
                group
                    .windows
                    .iter()
                    .map(|window| render_limit_window(window, false, cx)),
            );
        }
        let status = match reading {
            None if !watched => Some(t!(cx, "limits-hidden")),
            None => Some(t!(cx, "limits-reading")),
            Some(reading) => match &reading.error {
                Some(error) => Some(error_text(error, cx)),
                None if reading.limits.is_none() => Some(t!(cx, "limits-reading")),
                None => None,
            },
        };
        let reason = match reading.and_then(|reading| reading.error.as_ref()) {
            Some(Error::Failed(reason)) => Some(reason.clone()),
            _ => None,
        };
        section.children(status.map(|text| {
            faint(text).when_some(reason, |line, reason| {
                line.child(div().line_clamp(3).child(reason))
            })
        }))
    }

    /// The same choices in the settings, where they are found when nothing is shown.
    pub(crate) fn render_limit_settings(&self, cx: &mut Context<Self>) -> Div {
        let mut choices = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(section_label(t!(cx, "settings-limits")));
        for agent in self.limit_agents() {
            let reading = self.limits.readings.get(&agent);
            let limits = reading.and_then(|reading| reading.limits.as_ref());
            let mut groups = vec![(String::new(), agent.product_name().to_owned())];
            for (index, group) in limits.iter().flat_map(|limits| &limits.groups).enumerate() {
                let Some(name) = group_name(agent, group, cx) else {
                    continue;
                };
                let label = format!("{} · {name}", agent.product_name());
                if index == 0 {
                    groups[0].1 = label;
                } else {
                    groups.push((group.id.clone(), label));
                }
            }
            for (id, label) in groups {
                let key = key(agent, &id);
                let on = settings::get(cx).shows_limit(&key);
                choices = choices.child(
                    switch(SharedString::from(format!("limits-{key}")), label, on).on_click(
                        cx.listener(move |this, _, _, cx| this.show_limit(agent, &id, !on, cx)),
                    ),
                );
            }
        }
        choices
            .child(
                switch(
                    "settings-limits-left",
                    t!(cx, "settings-limits-left"),
                    settings::get(cx).limits_left,
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_limits_left(cx))),
            )
            .child(crate::settings_view::detail(t!(
                cx,
                "settings-limits-detail"
            )))
    }
}

fn limit_row(agent: AgentKind) -> Div {
    div()
        .min_h(theme::scaled(32.))
        .px(px(6.))
        .py(px(4.))
        .flex()
        .items_center()
        .gap(px(10.))
        .child(badge(agent))
}

/// The two shortest limits that count for every model.
fn limit_cells(group: &Group, name: Option<String>, cx: &App) -> Div {
    let left = settings::get(cx).limits_left;
    let now = now_secs();
    let mut cells = div().flex().gap(px(12.));
    let windows = group.windows.iter().filter(|window| window.model.is_none());
    for window in windows.take(2) {
        let used = used(window, now);
        cells = cells.child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .gap(px(4.))
                        .text_size(theme::caption())
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::faint())
                                .child(window_name(window, cx)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(if used >= HIGH {
                                    color(used)
                                } else {
                                    theme::muted()
                                })
                                .child(format!("{}%", rounded(used, left))),
                        ),
                )
                .child(bar(used, left, 3.)),
        );
    }
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .children(name.map(|name| {
            div()
                .truncate()
                .text_size(theme::caption())
                .text_color(theme::muted())
                .child(name)
        }))
        .child(cells)
}

fn render_limit_window(window: &LimitWindow, usage_page: bool, cx: &App) -> Div {
    let left = usage_page || settings::get(cx).limits_left;
    let now = now_secs();
    let used = used(window, now);
    let percent = rounded(used, left);
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .text_size(theme::small())
                .child(
                    div()
                        .flex_none()
                        .text_color(theme::muted())
                        .child(window_name(window, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::caption())
                        .text_color(theme::faint())
                        .children(
                            window
                                .resets_at
                                .filter(|time| *time > now)
                                .map(|time| reset_text(time, now, cx)),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(if used >= HIGH {
                            color(used)
                        } else {
                            theme::text()
                        })
                        .child(if usage_page {
                            t!(cx, "limits-left", percent = format!("{:.2}", 100. - used))
                        } else if left {
                            t!(cx, "limits-left", percent = percent)
                        } else {
                            t!(cx, "limits-used", percent = percent)
                        }),
                ),
        )
        .child(bar(used, left, 5.))
}

#[cfg(test)]
mod tests {
    use super::{EVERY, Group, LimitWindow, Limits, Reading, rounded, used};
    use crate::settings::Settings;
    use mansio_agents::AgentKind;

    fn window(used: f32, resets_at: Option<i64>) -> LimitWindow {
        LimitWindow {
            minutes: 300,
            model: None,
            used,
            resets_at,
        }
    }

    #[test]
    fn asks_when_it_is_time() {
        let mut reading = Reading::default();
        assert!(reading.is_due(EVERY, 1000));
        reading.asking = true;
        assert!(!reading.is_due(0, 1000));

        let mut reading = Reading {
            limits: Some(Limits {
                plan: None,
                groups: vec![Group {
                    windows: vec![window(50., Some(1100))],
                    ..Group::default()
                }],
            }),
            at: 1000,
            asked_at: Some(1000),
            ..Reading::default()
        };
        assert!(reading.is_due(0, 1000));
        assert!(!reading.is_due(EVERY, 1090));
        // It was reset, so what is known no longer holds.
        assert!(reading.is_due(EVERY, 1100));
        // The new answer still has the old time: once a minute is enough.
        reading.asked_at = Some(1100);
        assert!(!reading.is_due(EVERY, 1130));
        assert!(!reading.is_due(i64::MAX, 1110));
        // The clock was put back.
        assert!(reading.is_due(EVERY, 500));
    }

    #[test]
    fn chooses_what_to_show() {
        let mut settings = Settings::default();
        assert!(settings.shows_limit("agy"));
        assert!(!settings.shows_limit("agy/3p"));
        assert!(settings.watches_limits(AgentKind::Antigravity));
        settings.limits_shown.insert("agy".to_owned(), false);
        assert!(!settings.watches_limits(AgentKind::Antigravity));
        settings.limits_shown.insert("agy/3p".to_owned(), true);
        assert!(settings.watches_limits(AgentKind::Antigravity));
        assert!(settings.watches_limits(AgentKind::Claude));
    }

    #[test]
    fn counts_what_is_used() {
        assert_eq!(used(&window(70., Some(100)), 99), 70.);
        assert_eq!(used(&window(70., Some(100)), 100), 0.);
        assert_eq!(rounded(11.67, false), 12);
        assert_eq!(rounded(11.67, true), 88);
        assert_eq!(rounded(99.8, false), 99);
        assert_eq!(rounded(99.8, true), 1);
        assert_eq!(rounded(100., true), 0);
    }
}
