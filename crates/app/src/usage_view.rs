//! Usage statistics: cost, requests, tokens and speed by model, project and day, from the
//! agents' own session files (see `mansio_agents::usage`). What was read is kept in
//! `usage.db` beside the settings, since the agents delete old sessions.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::chart::BarChart;
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::AgentKind;
use mansio_agents::pricing::{self, OwnPrices};
use mansio_agents::usage::Usage;

use crate::l10n::t;
use crate::theme;
use crate::time;
use crate::ui::with_scrollbar;
use crate::workspace::{Overlay, Workspace, now_secs};

/// Weeks shown in the heat map.
const WEEKS: i64 = 53;
/// Rows in the model and project tables.
const TABLE_ROWS: usize = 50;

/// One model response.
#[derive(Clone)]
pub(crate) struct Row {
    agent: AgentKind,
    project: Option<Arc<Path>>,
    day: i64,
    usage: Usage,
    /// In US dollars, if the model's price is known.
    cost: Option<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Models,
    Projects,
    /// By day, or by hour.
    Times,
}

/// The time the figures are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Range {
    /// Since midnight.
    Today,
    /// The 24 hours until now.
    LastDay,
    /// Whole days, today included.
    Days(i64),
    All,
}

impl Range {
    const ALL: [(Self, &str); 6] = [
        (Self::Today, "usage-range-today"),
        (Self::LastDay, "usage-range-24h"),
        (Self::Days(7), "usage-range-7"),
        (Self::Days(30), "usage-range-30"),
        (Self::Days(90), "usage-range-90"),
        (Self::All, "usage-range-all"),
    ];

    /// Whether the chart and the table go by the hour, not by the day.
    fn hourly(self) -> bool {
        matches!(self, Self::Today | Self::LastDay)
    }

    fn contains(self, timestamp: i64, now: i64) -> bool {
        match self {
            Self::Today => timestamp >= time::day_start(now),
            Self::LastDay => timestamp > now - 86_400,
            Self::Days(days) => time::local_day(timestamp) > time::local_day(now) - days,
            Self::All => true,
        }
    }

    /// The hours the chart shows, by their beginning.
    fn hours(self, now: i64) -> Vec<i64> {
        let first = match self {
            Self::Today => time::day_start(now),
            _ => time::hour_start(now - 86_400 + 1),
        };
        let last = match self {
            Self::Today => first + 23 * 3600,
            _ => now,
        };
        (0..)
            .map(|hour| first + hour * 3600)
            .take_while(|hour| *hour <= last)
            .collect()
    }
}

/// A figure at the top, which the chart shows by day or hour.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Metric {
    Cost,
    Requests,
    Tokens,
    CacheRate,
}

impl Metric {
    const ALL: [(Self, &str); 4] = [
        (Self::Cost, "usage-cost"),
        (Self::Requests, "usage-requests"),
        (Self::Tokens, "usage-total"),
        (Self::CacheRate, "usage-cache-rate"),
    ];

    fn of(self, sum: &Sum) -> f64 {
        match self {
            Self::Cost => sum.cost,
            Self::Requests => sum.requests as f64,
            Self::Tokens => sum.total() as f64,
            Self::CacheRate => sum.cache_rate().unwrap_or(0.) * 100.,
        }
    }

    fn format(self, value: f64) -> String {
        match self {
            Self::Cost => dollars(value),
            Self::Requests => grouped(value.round() as u64),
            Self::Tokens => compact(value as u64),
            Self::CacheRate => percent(value / 100.),
        }
    }
}

/// A column of the table.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Column {
    Requests,
    Cost,
    Tokens,
    CacheRate,
    Success,
    Speed,
    FirstToken,
}

impl Column {
    /// With the label and what explains it.
    const ALL: [(Self, &str, Option<&str>); 7] = [
        (Self::Requests, "usage-column-requests", None),
        (Self::Cost, "usage-column-cost", Some("usage-help-cost")),
        (Self::Tokens, "usage-column-total", None),
        (
            Self::CacheRate,
            "usage-column-cache",
            Some("usage-help-cache"),
        ),
        (
            Self::Success,
            "usage-column-success",
            Some("usage-help-success"),
        ),
        (Self::Speed, "usage-column-speed", Some("usage-help-speed")),
        (
            Self::FirstToken,
            "usage-column-first",
            Some("usage-help-first"),
        ),
    ];

    /// What to sort by; unknown values come last.
    fn of(self, sum: &Sum) -> f64 {
        match self {
            Self::Requests => Some(sum.requests as f64),
            Self::Cost => (sum.unpriced < sum.requests).then_some(sum.cost),
            Self::Tokens => Some(sum.total() as f64),
            Self::CacheRate => sum.cache_rate(),
            Self::Success => sum.success_rate(),
            Self::Speed => sum.speed(),
            Self::FirstToken => sum.first_token(),
        }
        .unwrap_or(-1.)
    }
}

/// How often the figures are taken from the session files while nobody looks at them.
const RECORD_EVERY: Duration = Duration::from_secs(30 * 60);
/// Seconds after which choosing another time reads the session files again.
const STALE_AFTER: i64 = 60;

pub(crate) struct UsageView {
    rows: Option<Arc<Vec<Row>>>,
    /// The user's own prices, and what is wrong with their file.
    prices: OwnPrices,
    prices_error: Option<String>,
    range: Range,
    agent: Option<AgentKind>,
    metric: Metric,
    tab: Tab,
    /// The column the table is sorted by, and whether the smallest comes first.
    sort: Option<(Column, bool)>,
    loaded_at: i64,
    scroll: ScrollHandle,
}

/// Tokens and responses, summed.
#[derive(Clone, Copy, Default)]
struct Sum {
    requests: u64,
    input: u64,
    cache_write: u64,
    cache_read: u64,
    output: u64,
    cost: f64,
    /// Requests whose model has no known price; `cost` leaves them out.
    unpriced: u64,
    /// Requests of agents that record failures, and those that failed.
    judged: u64,
    failed: u64,
    /// Output of the requests whose speed can be told, and the time they took.
    timed_output: u64,
    timed_ms: u64,
    /// Requests whose first token's time is known, and the time to it.
    first_tokens: u64,
    first_ms: u64,
}

/// Shorter answers say more about the wait than about the speed.
const SPEED_MIN_OUTPUT: u64 = 200;
const SPEED_MIN_MS: u64 = 1_000;

impl Sum {
    fn add(&mut self, row: &Row) {
        let usage = &row.usage;
        self.requests += 1;
        // Codex leaves failed requests out of its files.
        if row.agent != AgentKind::Codex {
            self.judged += 1;
            self.failed += u64::from(usage.failed);
        }
        if let Some(ms) = usage.duration_ms
            && !usage.failed
            && ms >= SPEED_MIN_MS
            && usage.output >= SPEED_MIN_OUTPUT
        {
            self.timed_output += usage.output;
            self.timed_ms += ms;
        }
        if let Some(ms) = usage.first_token_ms {
            self.first_tokens += 1;
            self.first_ms += ms;
        }
        match row.cost {
            Some(cost) => self.cost += cost,
            None => self.unpriced += 1,
        }
        self.input += usage.input;
        self.cache_write += usage.cache_write;
        self.cache_read += usage.cache_read;
        self.output += usage.output;
    }

    fn total(&self) -> u64 {
        self.input + self.cache_write + self.cache_read + self.output
    }

    /// The cost as shown, or a dash when no price is known.
    fn cost_label(&self) -> String {
        if self.unpriced == self.requests && self.requests > 0 {
            "—".to_owned()
        } else {
            dollars(self.cost)
        }
    }

    fn success_rate(&self) -> Option<f64> {
        (self.judged > 0).then(|| 1. - self.failed as f64 / self.judged as f64)
    }

    /// Output tokens a second, the wait for the first one included.
    fn speed(&self) -> Option<f64> {
        (self.timed_ms > 0).then(|| self.timed_output as f64 * 1000. / self.timed_ms as f64)
    }

    /// Seconds to the first token, on average.
    fn first_token(&self) -> Option<f64> {
        (self.first_tokens > 0).then(|| self.first_ms as f64 / 1000. / self.first_tokens as f64)
    }

    /// The share of input read from the cache.
    fn cache_rate(&self) -> Option<f64> {
        let input = self.input + self.cache_write + self.cache_read;
        (input > 0).then(|| self.cache_read as f64 / input as f64)
    }
}

/// `1.2K`, `34M`, `1.27B`.
pub(crate) fn compact(value: u64) -> String {
    let value = value as f64;
    let (scaled, unit) = match value {
        v if v >= 1e9 => (v / 1e9, "B"),
        v if v >= 1e6 => (v / 1e6, "M"),
        v if v >= 1e3 => (v / 1e3, "K"),
        v => return format!("{v:.0}"),
    };
    if scaled >= 100. {
        format!("{scaled:.0}{unit}")
    } else if scaled >= 10. {
        format!("{scaled:.1}{unit}")
    } else {
        format!("{scaled:.2}{unit}")
    }
}

/// `$0.04`, `$12.30`, `$1,234`.
fn dollars(value: f64) -> String {
    if value > 0. && value < 0.01 {
        "<$0.01".to_owned()
    } else if value < 1_000. {
        format!("${value:.2}")
    } else {
        format!("${}", grouped(value.round() as u64))
    }
}

/// A price per million tokens: `$4`, `$0.20`, `$0.075`.
fn unit_price(value: f64) -> String {
    if value.fract() == 0. {
        format!("${value:.0}")
    } else if (value * 100.).fract().abs() < 1e-9 {
        format!("${value:.2}")
    } else {
        format!("${value:.3}")
    }
}

/// `12,345`.
fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// `97.9%`, `100%`. Never rounds up to everything.
fn percent(share: f64) -> String {
    if share >= 1. {
        "100%".to_owned()
    } else {
        format!("{:.1}%", (share * 1000.).floor() / 10.)
    }
}

/// Makes the chart grow anew for each range.
fn key_of(range: Range) -> i64 {
    match range {
        Range::Today => -1,
        Range::LastDay => -2,
        Range::Days(days) => days,
        Range::All => 0,
    }
}

fn day_label(day: i64) -> String {
    let (year, month, date) = time::civil(day);
    format!("{year}-{month:02}-{date:02}")
}

fn short_day(day: i64) -> String {
    let (_, month, date) = time::civil(day);
    format!("{month}/{date}")
}

fn project_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn ledger() -> PathBuf {
    crate::settings::data_dir().join("usage.db")
}

/// A question mark that explains a figure when pointed at.
fn help(id: impl Into<ElementId>, text: String) -> impl IntoElement {
    div()
        .id(id)
        .size(px(13.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(theme::faint())
        .text_size(px(9.))
        .line_height(px(11.))
        .text_color(theme::faint())
        .child("?")
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
        })
}

/// What a row of the table is about.
struct TableRow {
    name: String,
    agent: Option<AgentKind>,
    /// Below the name.
    detail: Option<String>,
    sum: Sum,
}

impl Workspace {
    pub(crate) fn open_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Some(Overlay::Usage(Box::new(UsageView {
            rows: None,
            prices: OwnPrices::new(),
            prices_error: None,
            range: Range::Days(30),
            agent: None,
            metric: Metric::Cost,
            tab: Tab::Models,
            sort: None,
            loaded_at: 0,
            scroll: ScrollHandle::new(),
        })));
        window.focus(&self.focus_handle, cx);
        self.load_usage(cx);
        cx.notify();
    }

    fn load_usage(&mut self, cx: &mut Context<Self>) {
        let sessions = self.sessions.clone();
        let task = cx.background_spawn(async move {
            let usage = mansio_agents::usage::collect(&sessions, &ledger());
            let (prices, prices_error) = match crate::prices::load() {
                Ok(prices) => (prices, None),
                Err(error) => (OwnPrices::new(), Some(error)),
            };
            let rows: Vec<Row> = usage
                .into_iter()
                .map(|entry| Row {
                    agent: entry.agent,
                    project: entry.project,
                    day: time::local_day(entry.usage.timestamp),
                    cost: pricing::cost(&entry.usage, &prices),
                    usage: entry.usage,
                })
                .collect();
            (Arc::new(rows), prices, prices_error)
        });
        cx.spawn(async move |this, cx| {
            let (rows, prices, prices_error) = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Overlay::Usage(view)) = &mut this.overlay {
                    view.rows = Some(rows);
                    view.prices = prices;
                    view.prices_error = prices_error;
                    view.loaded_at = now_secs();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Adds what is new in the session files to the ledger now and then, before the agents
    /// delete them.
    pub(crate) fn record_usage(&mut self, cx: &mut Context<Self>) {
        if self.sessions.is_empty()
            || self
                .usage_recorded
                .is_some_and(|recorded| recorded.elapsed() < RECORD_EVERY)
        {
            return;
        }
        self.usage_recorded = Some(Instant::now());
        let sessions = self.sessions.clone();
        cx.background_spawn(async move {
            mansio_agents::usage::collect(&sessions, &ledger());
        })
        .detach();
    }

    fn usage_view(&mut self) -> Option<&mut UsageView> {
        match &mut self.overlay {
            Some(Overlay::Usage(view)) => Some(view),
            _ => None,
        }
    }

    pub(crate) fn render_usage(&self, view: &UsageView, cx: &mut Context<Self>) -> AnyElement {
        let now = now_secs();
        let today = time::local_day(now);
        let chip = |id: SharedString, label: String, on: bool| {
            div()
                .id(id)
                .px(px(9.))
                .py(px(3.))
                .rounded(px(6.))
                .text_size(theme::body())
                .cursor_pointer()
                .when(on, |chip| {
                    chip.bg(theme::selected()).text_color(theme::text())
                })
                .when(!on, |chip| {
                    chip.text_color(theme::muted())
                        .hover(|style| style.bg(theme::hover()))
                })
                .child(label)
        };

        let mut ranges = div()
            .flex()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(8.))
            .bg(theme::base());
        for (range, key) in Range::ALL {
            ranges = ranges.child(chip(key.into(), t!(cx, key), view.range == range).on_click(
                cx.listener(move |this, _, _, cx| {
                    let Some(view) = this.usage_view() else {
                        return;
                    };
                    view.range = range;
                    let stale = now_secs() - view.loaded_at > STALE_AFTER;
                    if stale && view.rows.is_some() {
                        this.load_usage(cx);
                    }
                    cx.notify();
                }),
            ));
        }

        let rows = view.rows.as_deref();
        let present: Vec<AgentKind> = AgentKind::ALL
            .into_iter()
            .filter(|agent| rows.is_some_and(|rows| rows.iter().any(|row| row.agent == *agent)))
            .collect();
        let mut agents = div()
            .flex()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(8.))
            .bg(theme::base())
            .child(
                chip(
                    "usage-agent-all".into(),
                    t!(cx, "usage-agent-all"),
                    view.agent.is_none(),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(view) = this.usage_view() {
                        view.agent = None;
                        cx.notify();
                    }
                })),
            );
        for agent in present {
            agents = agents.child(
                chip(
                    SharedString::from(format!("usage-agent-{}", agent.id())),
                    agent.product_name().to_owned(),
                    view.agent == Some(agent),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(view) = this.usage_view() {
                        view.agent = Some(agent);
                        cx.notify();
                    }
                })),
            );
        }

        let subtitle = if rows.is_none() {
            t!(cx, "usage-loading")
        } else {
            t!(
                cx,
                "usage-source",
                time = time::relative(view.loaded_at, cx)
            )
        };
        let header = div()
            .flex_none()
            .px(px(20.))
            .pt(px(16.))
            .pb(px(12.))
            .flex()
            .items_center()
            .gap(px(12.))
            .border_b_1()
            .border_color(theme::border())
            .child(
                svg()
                    .path("icons/chart-column.svg")
                    .size(px(18.))
                    .text_color(theme::text()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(theme::title())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(t!(cx, "usage-title")),
                    )
                    .child(
                        div()
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(subtitle),
                    ),
            )
            .child(agents)
            .child(ranges);

        let Some(rows) = rows else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme::faint())
                        .child(t!(cx, "usage-loading")),
                )
                .into_any_element();
        };

        let range = view.range;
        let by_agent = |row: &&Row| view.agent.is_none_or(|agent| row.agent == agent);

        // Everything in the heat map's year, and everything in the range.
        let mut per_day: HashMap<i64, Sum> = HashMap::new();
        // In the range, by day or by the beginning of the hour.
        let mut times: HashMap<i64, Sum> = HashMap::new();
        let mut total = Sum::default();
        let mut models: HashMap<(AgentKind, &str), Sum> = HashMap::new();
        let mut projects: HashMap<Option<&Path>, Sum> = HashMap::new();
        for row in rows.iter().filter(by_agent) {
            per_day.entry(row.day).or_default().add(row);
            if range.contains(row.usage.timestamp, now) {
                total.add(row);
                let time = if range.hourly() {
                    time::hour_start(row.usage.timestamp)
                } else {
                    row.day
                };
                times.entry(time).or_default().add(row);
                models
                    .entry((row.agent, pricing::plain_name(&row.usage.model)))
                    .or_default()
                    .add(row);
                projects.entry(row.project.as_deref()).or_default().add(row);
            }
        }
        let shown: Vec<i64> = match range {
            Range::Today | Range::LastDay => range.hours(now),
            Range::Days(days) => (today - days + 1..=today).collect(),
            Range::All => {
                let earliest = times.keys().min().copied().unwrap_or(today);
                (earliest.max(today - 365)..=today).collect()
            }
        };

        let note = |metric: Metric| match metric {
            Metric::Cost if total.unpriced > 0 => {
                Some(t!(cx, "usage-cost-unpriced", count = total.unpriced))
            }
            Metric::Cost => Some(t!(cx, "usage-help-cost")),
            Metric::Requests => None,
            Metric::Tokens => Some(t!(
                cx,
                "usage-help-tokens",
                input = compact(total.input),
                output = compact(total.output),
                read = compact(total.cache_read),
                write = compact(total.cache_write)
            )),
            Metric::CacheRate => Some(t!(cx, "usage-help-cache")),
        };
        let mut figures = div().flex().border_b_1().border_color(theme::border());
        for (metric, key) in Metric::ALL {
            let on = view.metric == metric;
            let value = match metric {
                Metric::Cost => total.cost_label(),
                Metric::CacheRate => total.cache_rate().map_or("—".to_owned(), percent),
                _ => metric.format(metric.of(&total)),
            };
            figures = figures.child(
                div()
                    .id(key)
                    .flex_1()
                    .min_w_0()
                    .px(px(18.))
                    .pt(px(14.))
                    .pb(px(12.))
                    .border_b_2()
                    .border_color(if on {
                        theme::text()
                    } else {
                        transparent_black()
                    })
                    .cursor_pointer()
                    .when(!on, |figure| figure.hover(|style| style.bg(theme::hover())))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(theme::body())
                            .text_color(if on { theme::text() } else { theme::muted() })
                            .child(t!(cx, key))
                            .children(
                                note(metric)
                                    .map(|note| help(SharedString::from(format!("{key}-?")), note)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if on { theme::text() } else { theme::muted() })
                            .child(value),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(view) = this.usage_view() {
                            view.metric = metric;
                            cx.notify();
                        }
                    })),
            );
        }

        let section = |title: String| {
            div()
                .text_size(theme::body())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title)
        };
        let card = || {
            div()
                .rounded(px(12.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::surface())
                .overflow_hidden()
                .flex()
                .flex_col()
        };

        let heatmap = self.render_heatmap(&per_day, today, cx);

        let metric = view.metric;
        let bars: Vec<(i64, f64)> = shown
            .into_iter()
            .map(|time| (time, times.get(&time).map_or(0., |sum| metric.of(sum))))
            .collect();
        let tick = (bars.len() / 10).max(1);
        let hourly = range.hourly();
        let time_label = move |time: i64| {
            if hourly {
                let day = day_label(time::local_day(time));
                format!("{day} {}", time::hour_label(time))
            } else {
                day_label(time)
            }
        };
        let chart = BarChart::new(bars)
            .id("usage-daily")
            .band(move |(time, _): &(i64, f64)| {
                if hourly {
                    time::hour_label(*time)
                } else {
                    short_day(*time)
                }
            })
            .value(|(_, value): &(i64, f64)| *value)
            .tick_margin(tick)
            .value_axis(true)
            .value_tick_format(move |value| match metric {
                Metric::Cost if value.fract() == 0. => format!("${value:.0}"),
                Metric::Tokens => metric.format(value).replace(".00", ""),
                Metric::CacheRate => format!("{value:.0}%"),
                Metric::Requests => compact(value as u64),
                _ => metric.format(value),
            })
            .tooltip_title(move |(time, _): &(i64, f64)| time_label(*time).into())
            .tooltip_value(move |_, value| metric.format(value).into())
            .corner_radii(px(3.))
            .appear_key((
                key_of(range),
                view.agent.map(|agent| agent as usize),
                metric as usize,
            ));
        let metric_name = Metric::ALL
            .iter()
            .find(|(each, _)| *each == metric)
            .map_or("", |(_, key)| key);

        let tabs = {
            let mut tabs = div()
                .flex()
                .gap(px(20.))
                .px(px(18.))
                .pt(px(12.))
                .border_b_1()
                .border_color(theme::border());
            for (tab, key, count) in [
                (Tab::Models, "usage-tab-models", models.len()),
                (Tab::Projects, "usage-tab-projects", projects.len()),
                (
                    Tab::Times,
                    if hourly {
                        "usage-tab-hours"
                    } else {
                        "usage-tab-days"
                    },
                    times.len(),
                ),
            ] {
                let on = view.tab == tab;
                tabs = tabs.child(
                    div()
                        .id(SharedString::from(key))
                        .pb(px(10.))
                        .border_b_2()
                        .border_color(if on {
                            theme::text()
                        } else {
                            transparent_black()
                        })
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(theme::body())
                        .text_color(if on { theme::text() } else { theme::muted() })
                        .cursor_pointer()
                        .child(t!(cx, key))
                        .child(
                            div()
                                .px(px(6.))
                                .rounded(px(5.))
                                .bg(theme::hover())
                                .text_size(theme::small())
                                .text_color(theme::muted())
                                .child(count.to_string()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(view) = this.usage_view() {
                                view.tab = tab;
                                view.sort = None;
                                cx.notify();
                            }
                        })),
                );
            }
            tabs
        };

        let (first_column, mut table) = match view.tab {
            Tab::Times => {
                let mut times: Vec<(i64, Sum)> = times.into_iter().collect();
                times.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
                let rows: Vec<TableRow> = times
                    .into_iter()
                    .map(|(time, sum)| TableRow {
                        name: time_label(time),
                        agent: None,
                        detail: None,
                        sum,
                    })
                    .collect();
                let column = if hourly {
                    "usage-column-hour"
                } else {
                    "usage-column-day"
                };
                (t!(cx, column), rows)
            }
            Tab::Models => {
                let rows = models
                    .into_iter()
                    .map(|((agent, model), sum)| TableRow {
                        name: if model.is_empty() {
                            t!(cx, "usage-model-unknown")
                        } else {
                            model.to_owned()
                        },
                        agent: Some(agent),
                        detail: pricing::price(model, &view.prices).map(|price| {
                            t!(
                                cx,
                                "usage-price",
                                input = unit_price(price.input),
                                output = unit_price(price.output),
                                cached = unit_price(price.cache_read)
                            )
                        }),
                        sum,
                    })
                    .collect();
                (t!(cx, "usage-column-model"), rows)
            }
            Tab::Projects => {
                let rows = projects
                    .into_iter()
                    .map(|(project, sum)| TableRow {
                        name: project
                            .map(project_name)
                            .unwrap_or_else(|| t!(cx, "session-group-unknown")),
                        agent: None,
                        detail: project.map(crate::ui::display_path),
                        sum,
                    })
                    .collect();
                (t!(cx, "usage-column-project"), rows)
            }
        };
        // Days and hours run back from now until a column is chosen.
        let sort = view
            .sort
            .or((view.tab != Tab::Times).then_some((Column::Requests, false)));
        if let Some((column, ascending)) = sort {
            table.sort_by(|a, b| {
                let order = column.of(&a.sum).total_cmp(&column.of(&b.sum));
                let order = if ascending { order } else { order.reverse() };
                order.then_with(|| a.name.cmp(&b.name))
            });
        }
        if view.tab != Tab::Times {
            table.truncate(TABLE_ROWS);
        }
        let table = self.render_usage_table(first_column, table, sort, cx);

        let body = div()
            .id("usage-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&view.scroll)
            .px(px(20.))
            .py(px(16.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                card().flex_none().child(figures).child(
                    div()
                        .px(px(18.))
                        .py(px(14.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(section(t!(
                            cx,
                            if hourly {
                                "usage-by-hour"
                            } else {
                                "usage-by-day"
                            },
                            figure = t!(cx, metric_name)
                        )))
                        .child(div().h(px(190.)).child(chart)),
                ),
            )
            .child(card().flex_none().child(tabs).child(table))
            .child(
                card()
                    .flex_none()
                    .p(px(18.))
                    .gap(px(10.))
                    .child(section(t!(cx, "usage-heatmap")))
                    .child(heatmap),
            )
            .child(
                div()
                    .text_size(theme::small())
                    .text_color(theme::faint())
                    .child(t!(cx, "usage-footnote")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(theme::small())
                    .child(
                        crate::ui::button("edit-prices", t!(cx, "usage-edit-prices"))
                            .text_color(theme::accent())
                            .on_click(cx.listener(|this, _, _, cx| this.edit_prices(cx))),
                    )
                    .children(view.prices_error.clone().map(|error| {
                        div().text_color(theme::danger()).child(t!(
                            cx,
                            "usage-prices-error",
                            error = error
                        ))
                    })),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(with_scrollbar(body, &view.scroll).flex_1())
            .into_any_element()
    }

    /// A year of days, a column a week, Monday on top.
    fn render_heatmap(
        &self,
        per_day: &HashMap<i64, Sum>,
        today: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const CELL: f32 = 14.;
        const GAP: f32 = 3.;
        let start = today - time::weekday(today) - (WEEKS - 1) * 7;
        let peak = (start..=today)
            .filter_map(|day| per_day.get(&day).map(Sum::total))
            .max()
            .unwrap_or(0)
            .max(1);
        let level = |tokens: u64| -> usize {
            if tokens == 0 {
                0
            } else {
                // Square root spreads a few heavy days over more shades.
                let share = (tokens as f64 / peak as f64).sqrt();
                1 + ((share * 4.).ceil() as usize).clamp(1, 4) - 1
            }
        };
        let shade = |level: usize| match level {
            0 => theme::hover(),
            level => theme::accent().opacity(0.2 + 0.2 * level as f32),
        };

        let mut months = div().flex().gap(px(GAP)).pl(px(26.)).h(px(14.));
        let mut columns = div().flex().gap(px(GAP));
        let mut last_month = None;
        for week in 0..WEEKS {
            let first = start + week * 7;
            let (_, month, date) = time::civil(first);
            // A month is named over its first week; the first column may end one.
            let label = (last_month != Some(month) && (week > 0 || date <= 7))
                .then(|| t!(cx, "usage-month", month = month));
            last_month = Some(month);
            months = months.child(
                div()
                    .w(px(CELL))
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(theme::caption())
                    .text_color(theme::faint())
                    .children(label.filter(|_| week < WEEKS - 2)),
            );
            let mut column = div().flex().flex_col().gap(px(GAP));
            for offset in 0..7 {
                let day = first + offset;
                if day > today {
                    column = column.child(div().size(px(CELL)));
                    continue;
                }
                let sum = per_day.get(&day).copied().unwrap_or_default();
                let label = format!("{}  {}", day_label(day), compact(sum.total()));
                column = column.child(
                    div()
                        .id(("heat", day as u64))
                        .size(px(CELL))
                        .rounded(px(2.))
                        .bg(shade(level(sum.total())))
                        .tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(label.clone())
                                .build(window, cx)
                        }),
                );
            }
            columns = columns.child(column);
        }
        let weekdays = div()
            .w(px(26.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .children((0..7).map(|index| {
                div()
                    .h(px(CELL))
                    .text_size(theme::caption())
                    .line_height(px(CELL))
                    .text_color(theme::faint())
                    .children((index % 2 == 0).then(|| {
                        t!(
                            cx,
                            ["usage-mon", "usage-wed", "usage-fri", "usage-sun"][index / 2]
                        )
                    }))
            }));
        let legend = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(3.))
            .text_size(theme::caption())
            .text_color(theme::faint())
            .child(t!(cx, "usage-less"))
            .children((0..5).map(|level| div().size(px(CELL)).rounded(px(2.)).bg(shade(level))))
            .child(t!(cx, "usage-more"));
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(months)
            .child(div().flex().child(weekdays).child(columns))
            .child(legend)
            .into_any_element()
    }

    fn render_usage_table(
        &self,
        first_column: String,
        rows: Vec<TableRow>,
        sort: Option<(Column, bool)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cell = || div().w(px(88.)).flex_none().flex().justify_end();
        let mut header = div()
            .flex()
            .items_center()
            .px(px(18.))
            .py(px(9.))
            .text_size(theme::small())
            .text_color(theme::muted())
            .border_b_1()
            .border_color(theme::border())
            .child(div().flex_1().min_w_0().child(first_column));
        for (column, key, explained) in Column::ALL {
            let sorted = sort.filter(|(by, _)| *by == column);
            header = header.child(
                cell()
                    .id(key)
                    .items_center()
                    .gap(px(4.))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme::text()))
                    .when(sorted.is_some(), |cell| cell.text_color(theme::text()))
                    .child(t!(cx, key))
                    .children(
                        explained
                            .map(|text| help(SharedString::from(format!("{key}-?")), t!(cx, text))),
                    )
                    .children(sorted.map(|(_, ascending)| if ascending { "↑" } else { "↓" }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(view) = this.usage_view() {
                            let ascending = sorted.is_some_and(|(_, ascending)| !ascending);
                            view.sort = Some((column, ascending));
                            cx.notify();
                        }
                    })),
            );
        }
        if rows.is_empty() {
            return div()
                .flex()
                .flex_col()
                .child(header)
                .child(
                    div()
                        .px(px(18.))
                        .py(px(16.))
                        .text_size(theme::body())
                        .text_color(theme::faint())
                        .child(t!(cx, "usage-empty")),
                )
                .into_any_element();
        }
        let dash = || "—".to_owned();
        let last = rows.len() - 1;
        div()
            .flex()
            .flex_col()
            .child(header)
            .children(rows.into_iter().enumerate().map(|(index, row)| {
                let sum = row.sum;
                let unit = |value: String, unit: &'static str| {
                    cell().items_baseline().gap(px(2.)).child(value).child(
                        div()
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(unit),
                    )
                };
                let details = t!(
                    cx,
                    "usage-help-tokens",
                    input = compact(sum.input),
                    output = compact(sum.output),
                    read = compact(sum.cache_read),
                    write = compact(sum.cache_write)
                );
                div()
                    .flex()
                    .items_center()
                    .px(px(18.))
                    .py(px(9.))
                    .text_size(theme::body())
                    .text_color(theme::text())
                    .when(index < last, |row| {
                        row.border_b_1().border_color(theme::border().opacity(0.6))
                    })
                    .hover(|style| style.bg(theme::hover()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .children(row.agent.map(|agent| {
                                div()
                                    .size(px(8.))
                                    .rounded_full()
                                    .flex_none()
                                    .bg(theme::agent(agent))
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().child(row.name))
                                    .children(row.detail.map(|detail| {
                                        div()
                                            .truncate()
                                            .text_size(theme::small())
                                            .text_color(theme::faint())
                                            .child(detail)
                                    })),
                            ),
                    )
                    .child(cell().child(grouped(sum.requests)))
                    .child(
                        cell()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(sum.cost_label()),
                    )
                    .child(
                        cell()
                            .id(("usage-tokens", index))
                            .child(compact(sum.total()))
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(details.clone())
                                    .build(window, cx)
                            }),
                    )
                    .child(cell().child(sum.cache_rate().map_or_else(dash, percent)))
                    .child(cell().child(sum.success_rate().map_or_else(dash, percent)))
                    .child(match sum.speed() {
                        Some(speed) => unit(format!("≈{speed:.0}"), "tok/s"),
                        None => cell().child(dash()),
                    })
                    .child(match sum.first_token() {
                        Some(seconds) => unit(format!("≈{seconds:.1}"), "s"),
                        None => cell().child(dash()),
                    })
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Range, compact, dollars, grouped, percent, unit_price};
    use crate::time;

    #[test]
    fn today_and_the_last_24_hours() {
        // 2026-06-15 in the afternoon, UTC; the local hour does not matter.
        let now = 1_781_532_000 + 754;
        let midnight = time::day_start(now);
        assert!(Range::Today.contains(midnight, now));
        assert!(!Range::Today.contains(midnight - 1, now));
        assert!(Range::LastDay.contains(now - 86_399, now));
        assert!(!Range::LastDay.contains(now - 86_400, now));
        assert!(Range::Days(1).contains(midnight, now));
        assert!(!Range::Days(1).contains(midnight - 1, now));
        let today = Range::Today.hours(now);
        assert_eq!((today.len(), today[0]), (24, midnight));
        // The first and the last hour are parts, unless the hour just began.
        let last_day = Range::LastDay.hours(now);
        assert_eq!(last_day.len(), 25);
        assert_eq!(last_day[24], time::hour_start(now));
        assert_eq!(last_day[0], time::hour_start(now - 86_399));
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(compact(950), "950");
        assert_eq!(compact(1_234), "1.23K");
        assert_eq!(compact(34_500_000), "34.5M");
        assert_eq!(compact(1_274_411_289), "1.27B");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(grouped(12), "12");
        assert_eq!(percent(1.), "100%");
        assert_eq!(percent(0.9996), "99.9%");
        assert_eq!(dollars(0.), "$0.00");
        assert_eq!(dollars(0.002), "<$0.01");
        assert_eq!(dollars(1234.5), "$1,235");
        assert_eq!(unit_price(4.), "$4");
        assert_eq!(unit_price(0.2), "$0.20");
        assert_eq!(unit_price(0.075), "$0.075");
    }
}
