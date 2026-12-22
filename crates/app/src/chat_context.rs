//! The chat composer's context popover: how full the context window is, what the last
//! turn used and the session's totals.
//!
//! Exact figures come from the agent, in `usage_update` notifications. Claude Code also
//! counts each kind of content; for the others the split is an estimate from file sizes and
//! is labelled as such.

use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use std::collections::HashSet;

use crate::chat_view::ChatView;
use crate::l10n::{l10n, t};
use crate::settings;
use crate::theme;
use crate::time;
use crate::ui::with_scrollbar;

/// Tokens one agent turn used, from agy's `_meta.antigravity.turnUsage`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TurnUsage {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub thinking: u64,
}

impl TurnUsage {
    pub fn from_meta(meta: &Value) -> Option<Self> {
        let usage = meta.get("antigravity")?.get("turnUsage")?;
        let number = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        Some(Self {
            input: number("inputTokens"),
            cached: number("cachedReadTokens"),
            output: number("outputTokens"),
            thinking: number("thoughtTokens"),
        })
    }

    /// What the whole conversation used, from `_meta.mansio.total`.
    pub fn total_from_meta(meta: &Value) -> Option<Self> {
        let usage = meta.get("mansio")?.get("total")?;
        let number = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        Some(Self {
            input: number("input"),
            cached: number("cached"),
            output: number("output"),
            thinking: 0,
        })
    }
}

/// One part of the context as the agent counts it (Claude Code reports these).
#[derive(Clone, Debug)]
pub(crate) struct Category {
    pub id: String,
    pub name: String,
    pub tokens: u64,
    /// `used`, `deferred` (not loaded yet), `buffer` (kept free for compaction) or `free`.
    pub kind: String,
}

impl Category {
    pub fn from_meta(meta: &serde_json::Value) -> Option<Vec<Self>> {
        let list = meta.pointer("/claude/categories")?.as_array()?;
        Some(
            list.iter()
                .filter_map(|item| {
                    Some(Self {
                        id: item.get("id")?.as_str()?.to_owned(),
                        name: item
                            .get("name")
                            .and_then(|name| name.as_str())
                            .unwrap_or_default()
                            .to_owned(),
                        tokens: item.get("tokens")?.as_u64()?,
                        kind: item
                            .get("kind")
                            .and_then(|kind| kind.as_str())
                            .unwrap_or("used")
                            .to_owned(),
                    })
                })
                .collect(),
        )
    }

    fn label(&self, cx: &App) -> String {
        category_label(&self.id, cx).unwrap_or_else(|| self.name.clone())
    }
}

/// One thing that takes up context: a skill, a tool or a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Detail {
    pub name: String,
    /// Where it comes from, such as a tool's MCP server.
    pub note: Option<String>,
    pub tokens: Option<u64>,
}

/// What a part of the context is made of, by the part's ID.
pub(crate) type Details = Vec<(&'static str, Vec<Detail>)>;

/// The parts Claude Code lists the contents of.
pub(crate) fn details_from_meta(meta: &Value) -> Option<Details> {
    let details = meta.pointer("/claude/details")?;
    let list = |key: &str, loaded: Option<bool>| -> Vec<Detail> {
        let mut found: Vec<Detail> = details
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|item| {
                loaded.is_none_or(|loaded| {
                    item.get("loaded").and_then(Value::as_bool).unwrap_or(true) == loaded
                })
            })
            .filter_map(|item| {
                let name = item.get("name")?.as_str()?;
                let note = item.get("note").and_then(Value::as_str);
                let (name, note) = match key {
                    // `mcp__server__tool`
                    "mcp_tools" => (name.rsplit("__").next().unwrap_or(name).to_owned(), note),
                    "memory_files" => (crate::ui::display_path(std::path::Path::new(name)), None),
                    _ => (name.to_owned(), note.filter(|note| *note != "built-in")),
                };
                Some(Detail {
                    name,
                    note: note.map(str::to_owned),
                    tokens: item.get("tokens").and_then(Value::as_u64),
                })
            })
            .collect();
        found.sort_by_key(|detail| std::cmp::Reverse(detail.tokens));
        found
    };
    Some(vec![
        ("mcp_tools", list("mcp_tools", Some(true))),
        ("memory_files", list("memory_files", None)),
        ("skills", list("skills", None)),
        ("custom_agents", list("custom_agents", None)),
        ("mcp_tools_deferred", list("mcp_tools", Some(false))),
    ])
}

/// What the agent's own files take up, from their size, for agents that do not say.
#[derive(Clone, Debug, Default)]
pub(crate) struct Estimate {
    pub instructions: u64,
    pub skills: u64,
    pub details: Details,
}

/// What the user opened in the popover.
#[derive(Default)]
pub(crate) struct ContextMenu {
    pub open: bool,
    /// The parts whose contents are listed.
    pub expanded: HashSet<String>,
    pub threshold_open: bool,
    pub scroll: ScrollHandle,
    /// When the figures arrived, and when the conversation was last compacted.
    pub updated_at: Option<i64>,
    pub compacted_at: Option<i64>,
}

fn category_label(id: &str, cx: &App) -> Option<String> {
    let key = match id {
        "system_prompt" => "context-cat-system-prompt",
        "system_tools" => "context-cat-system-tools",
        "system_tools_deferred" => "context-cat-system-tools-deferred",
        "mcp_tools" => "context-cat-mcp-tools",
        "mcp_tools_deferred" => "context-cat-mcp-tools-deferred",
        "mcp_instructions" => "context-cat-mcp-instructions",
        "mcp_servers" => "ext-mcp",
        "custom_agents" => "context-cat-agents",
        "memory_files" => "context-cat-memory",
        "skills" => "context-cat-skills",
        "messages" => "context-cat-messages",
        _ => return None,
    };
    Some(t!(cx, key))
}

fn category_color(id: &str) -> Hsla {
    match id {
        "messages" | "rest" => theme::accent(),
        "mcp_tools" => theme::warning(),
        "system_tools" => theme::success(),
        _ => theme::muted(),
    }
}

/// Everything the popover shows.
pub(crate) struct ContextInfo<'a> {
    /// The agent's own split of the context, when it reports one.
    pub categories: Option<&'a [Category]>,
    pub usage: Option<(u64, u64)>,
    pub turn: Option<TurnUsage>,
    pub estimate: Option<&'a Estimate>,
    /// What the parts are made of, as the agent counts them.
    pub details: Option<&'a Details>,
    /// Of the whole conversation, when the agent tells.
    pub total: Option<TurnUsage>,
    /// The auto-compaction threshold, when Mansio set one.
    pub threshold: Option<u64>,
    /// The threshold as chosen, for agents that let Mansio choose it.
    pub choice: Option<Option<&'a str>>,
    /// Left to itself, the agent compacts when the window is full. Others compact earlier,
    /// at a point they do not say.
    pub fills_window: bool,
    /// The agent can compact on request.
    pub can_compact: bool,
    pub running: bool,
    pub menu: &'a ContextMenu,
}

impl ContextInfo<'_> {
    /// The share of the context in use, against the auto-compaction threshold when it is
    /// known (as agy's own `/context` shows it), otherwise against the whole window.
    pub fn fraction(&self) -> f32 {
        let Some((used, size)) = self.usage else {
            return 0.;
        };
        let limit = self.threshold.unwrap_or(size).max(1);
        (used as f64 / limit as f64).clamp(0., 1.) as f32
    }
}

/// Formats a token count in the units of the user's language.
pub(crate) fn tokens(count: u64, cx: &App) -> String {
    let chinese = l10n(cx)
        .chain()
        .first()
        .is_some_and(|locale| locale.language.as_str() == "zh");
    format_tokens(count, chinese)
}

/// The size a window of whole binary megatokens goes by: 1,048,576 is "1M".
fn nominal(count: u64) -> u64 {
    if count.is_multiple_of(1_048_576) {
        count / 1_048_576 * 1_000_000
    } else {
        count
    }
}

/// Decimal units, as agy shows them: 14,995 → "15K", 512,000 → "512K"; in Chinese
/// 14,995 → "1.5万". Windows of whole binary megatokens, which is how models advertise
/// their size, keep their nominal size: 1,048,576 → "1M".
fn format_tokens(count: u64, chinese: bool) -> String {
    let short = |value: f64, unit: &str| {
        let text = format!("{value:.1}");
        format!("{}{unit}", text.trim_end_matches(".0"))
    };
    let count = nominal(count);
    match count {
        0..1_000 => count.to_string(),
        1_000..10_000 if chinese => format!("{},{:03}", count / 1_000, count % 1_000),
        _ if chinese => short(count as f64 / 10_000., "万"),
        1_000..1_000_000 => short(count as f64 / 1_000., "K"),
        _ => short(count as f64 / 1_000_000., "M"),
    }
}

/// A ring that fills with the share of the context window in use.
pub(crate) fn ring(fraction: f32, size: f32) -> impl IntoElement {
    let fraction = fraction.clamp(0., 1.);
    let color = if fraction >= 0.85 {
        theme::danger()
    } else if fraction >= 0.6 {
        theme::warning()
    } else {
        theme::accent()
    };
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let center = bounds.center();
            let radius = bounds.size.width.min(bounds.size.height) / 2. - px(1.5);
            let arc = |from: f32, to: f32| {
                let mut path = PathBuilder::stroke(px(2.));
                let steps = 48;
                for step in 0..=steps {
                    let angle = (from + (to - from) * step as f32 / steps as f32 - 0.25)
                        * std::f32::consts::TAU;
                    let point = point(
                        center.x + radius * angle.cos(),
                        center.y + radius * angle.sin(),
                    );
                    if step == 0 {
                        path.move_to(point);
                    } else {
                        path.line_to(point);
                    }
                }
                path.build().ok()
            };
            if let Some(track) = arc(0., 1.) {
                window.paint_path(track, theme::border());
            }
            if fraction > 0.
                && let Some(fill) = arc(0., fraction.max(0.02))
            {
                window.paint_path(fill, color);
            }
        },
    )
    .size(px(size))
}

/// A horizontal bar split into colored parts, each a share of the whole.
fn stacked_bar(parts: &[(f32, Hsla)]) -> Div {
    let mut bar = div()
        .w_full()
        .h(px(7.))
        .rounded_full()
        .overflow_hidden()
        .flex()
        .gap(px(1.5))
        .bg(theme::hover());
    for (share, color) in parts {
        if *share > 0. {
            bar = bar.child(
                div()
                    .h_full()
                    .w(relative(share.clamp(0.004, 1.)))
                    .flex_none()
                    .bg(*color),
            );
        }
    }
    bar
}

fn stat_row(color: Option<Hsla>, label: String, value: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(theme::body())
        .child(
            div()
                .size(px(8.))
                .rounded(px(2.))
                .flex_none()
                .when_some(color, |dot, color| dot.bg(color)),
        )
        .child(div().flex_1().text_color(theme::muted()).child(label))
        .child(div().text_color(theme::text()).child(value))
}

fn section(title: String) -> Div {
    div()
        .pt(px(10.))
        .pb(px(4.))
        .text_size(theme::small())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::faint())
        .child(title)
}

/// A line of the split: its color, name, size and share.
fn part(
    id: &str,
    color: Hsla,
    label: String,
    value: String,
    share: String,
    opens: bool,
    cx: &mut Context<ChatView>,
) -> Stateful<Div> {
    let group = id.to_owned();
    div()
        .id(SharedString::from(format!("context-part-{id}")))
        .mx(px(-6.))
        .px(px(6.))
        .py(px(3.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .text_size(theme::body())
        .child(
            div()
                .size(px(9.))
                .mr(px(11.))
                .rounded(px(2.5))
                .flex_none()
                .bg(color),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::muted())
                .when(opens, |label| label.underline())
                .child(label),
        )
        .child(div().text_color(theme::muted()).child(value))
        .child(
            div()
                .w(px(58.))
                .flex_none()
                .text_right()
                .text_color(theme::text())
                .child(share),
        )
        .when(opens, |row| {
            row.cursor_pointer()
                .hover(|style| style.bg(theme::hover()))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.toggle_context_part(group.clone(), cx)),
                )
        })
}

/// The popover's card.
pub(crate) fn render(info: &ContextInfo, max_height: Pixels, cx: &mut Context<ChatView>) -> Div {
    let card = div()
        .w(px(370.))
        .rounded(px(12.))
        .bg(theme::elevated())
        .border_1()
        .border_color(theme::border())
        .shadow_lg()
        .flex()
        .flex_col();
    let Some((used, size)) = info.usage else {
        return card
            .p(px(14.))
            .gap(px(10.))
            .child(
                div()
                    .text_size(theme::body())
                    .text_color(theme::faint())
                    .child(t!(cx, "context-none")),
            )
            .children(compact_button(info, cx).map(|button| div().flex().child(button)));
    };
    // By the size it is shown with, so that the parts add up to it.
    let limit = nominal(info.threshold.unwrap_or(size)).max(1);
    let share = |count: u64| count as f32 / limit as f32;
    let percent = |count: u64| format!("{:.1}%", share(count) * 100.);

    // The parts in use, the largest first.
    let rough = |count: u64, cx: &App| format!("≈ {}", tokens(count, cx));
    let mut parts: Vec<(String, String, u64, String)> = Vec::new();
    if let Some(categories) = info.categories {
        for category in categories.iter().filter(|each| each.kind == "used") {
            let count = category.tokens;
            parts.push((
                category.id.clone(),
                category.label(cx),
                count,
                tokens(count, cx),
            ));
        }
    } else {
        // Instruction files and skills are estimates; the rest is what remains of the
        // exact total.
        let mut rest = used;
        if let Some(estimate) = info.estimate {
            let instructions = estimate.instructions.min(rest);
            rest -= instructions;
            let skills = estimate.skills.min(rest);
            rest -= skills;
            for (id, key, count) in [
                ("memory_files", "context-instructions", instructions),
                ("skills", "context-skills", skills),
            ] {
                parts.push((id.to_owned(), t!(cx, key), count, rough(count, cx)));
            }
        }
        parts.push((
            "rest".to_owned(),
            t!(cx, "context-rest"),
            rest,
            tokens(rest, cx),
        ));
    }
    parts.retain(|(_, _, count, _)| *count > 0);
    parts.sort_by_key(|(_, _, count, _)| std::cmp::Reverse(*count));
    let bar: Vec<(f32, Hsla)> = parts
        .iter()
        .map(|(id, _, count, _)| (share(*count), category_color(id)))
        .collect();

    let details: &Details = match (info.details, info.estimate) {
        (Some(details), _) => details,
        (None, Some(estimate)) => &estimate.details,
        (None, None) => &Vec::new(),
    };
    let has_details = |id: &str| {
        details
            .iter()
            .any(|(each, list)| *each == id && !list.is_empty())
    };

    let mut body = div()
        .id("context-body")
        .min_h_0()
        .track_scroll(&info.menu.scroll)
        .overflow_y_scroll()
        .px(px(16.))
        .pt(px(14.))
        .pb(px(10.))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_baseline()
                .child(
                    div()
                        .flex_1()
                        .text_size(theme::heading())
                        .text_color(theme::text())
                        .child(t!(
                            cx,
                            "context-used",
                            percent = format!("{:.0}", info.fraction() * 100.)
                        )),
                )
                .child(
                    div()
                        .text_size(theme::body())
                        .text_color(theme::muted())
                        .child(format!("{} / {}", tokens(used, cx), tokens(limit, cx))),
                ),
        )
        .child(div().pt(px(8.)).pb(px(8.)).child(stacked_bar(&bar)))
        .children(render_threshold(info, size, cx));

    for (id, label, count, value) in parts {
        body = body.child(part(
            &id,
            category_color(&id),
            label,
            value,
            percent(count),
            has_details(&id),
            cx,
        ));
    }
    let sum = |kind: &str| -> u64 {
        info.categories
            .into_iter()
            .flatten()
            .filter(|category| category.kind == kind)
            .map(|category| category.tokens)
            .sum()
    };
    let buffer = sum("buffer");
    if buffer > 0 {
        body = body.child(part(
            "buffer",
            theme::faint(),
            t!(cx, "context-cat-buffer"),
            tokens(buffer, cx),
            percent(buffer),
            false,
            cx,
        ));
    }
    let free = limit.saturating_sub(used).saturating_sub(buffer);
    body = body.child(part(
        "free",
        theme::border(),
        t!(cx, "context-free"),
        tokens(free, cx),
        percent(free),
        false,
        cx,
    ));

    // Tools whose definitions are loaded only when needed take up nothing yet.
    let mut deferred = div().pt(px(8.)).flex().flex_col();
    for category in info
        .categories
        .into_iter()
        .flatten()
        .filter(|category| category.kind == "deferred" && category.tokens > 0)
    {
        deferred = deferred.child(part(
            &category.id,
            theme::border(),
            category.label(cx),
            tokens(category.tokens, cx),
            "—".to_owned(),
            has_details(&category.id),
            cx,
        ));
    }
    body = body.child(deferred);

    let mut lists = div().pt(px(8.)).flex().flex_col();
    for (id, list) in details.iter().filter(|(_, list)| !list.is_empty()) {
        lists = lists.child(render_details(info, id, list, cx));
    }
    body = body.child(lists);
    if info.details.is_none() && info.estimate.is_some() {
        body = body.child(
            div()
                .pt(px(6.))
                .text_size(theme::caption())
                .text_color(theme::faint())
                .child(t!(cx, "context-estimate-note")),
        );
    }
    body = render_rest(body, info, cx);

    card.max_h(max_height)
        .child(with_scrollbar(body, &info.menu.scroll))
        .child(render_footer(info, free, cx))
}

/// Where the agent compacts on its own, and the choice of another place.
fn render_threshold(
    info: &ContextInfo,
    size: u64,
    cx: &mut Context<ChatView>,
) -> Option<impl IntoElement> {
    let choice = info.choice?;
    let label = |value: Option<&str>, cx: &App| match value {
        Some(value) => settings::parse_token_limit(value, u64::MAX)
            .map_or_else(|| value.to_owned(), |count| tokens(count, cx)),
        None if choice.is_none() && info.fills_window => {
            t!(cx, "context-auto-size", size = tokens(size, cx))
        }
        None => t!(cx, "context-auto"),
    };
    let open = info.menu.threshold_open;
    let mut values = settings::AUTO_COMPACT_CHOICES.to_vec();
    if !values.contains(&choice) {
        values.push(choice);
    }
    let options = open.then(|| {
        div()
            .my(px(4.))
            .p(px(4.))
            .rounded(px(8.))
            .bg(theme::base())
            .flex()
            .flex_col()
            .children(values.into_iter().map(|value| {
                let chosen = value.map(str::to_owned);
                div()
                    .id(SharedString::from(format!("compact-at-{value:?}")))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .flex()
                    .text_size(theme::body())
                    .text_color(theme::text())
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .child(div().flex_1().child(label(value, cx)))
                    .when(value == choice, |row| row.child("✓"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_auto_compact(chosen.clone(), window, cx)
                    }))
            }))
    });
    Some(
        div()
            .pb(px(8.))
            .flex()
            .flex_col()
            .child(
                div()
                    .id("compact-threshold")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(theme::body())
                    .text_color(theme::text())
                    .when(!info.running, |row| {
                        row.cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_threshold_menu(cx)))
                    })
                    .child(div().flex_1().child(t!(cx, "context-threshold")))
                    .child(label(choice, cx))
                    .child(
                        svg()
                            .path("icons/chevron-down.svg")
                            .size(px(13.))
                            .text_color(theme::muted()),
                    ),
            )
            .children(options)
            .child(
                div()
                    .pt(px(3.))
                    .text_size(theme::small())
                    .text_color(theme::faint())
                    .child(t!(cx, "context-threshold-note"))
                    .when(choice.is_none() && !info.fills_window, |note| {
                        note.child(div().child(t!(cx, "context-threshold-agent")))
                    }),
            ),
    )
}

/// A part's contents, folded until opened.
fn render_details(
    info: &ContextInfo,
    id: &'static str,
    list: &[Detail],
    cx: &mut Context<ChatView>,
) -> impl IntoElement {
    let open = info.menu.expanded.contains(id);
    let estimated = info.details.is_none();
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .id(SharedString::from(format!("context-list-{id}")))
                .mx(px(-6.))
                .px(px(6.))
                .py(px(3.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(theme::body())
                .text_color(theme::muted())
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.toggle_context_part(id.to_owned(), cx)),
                )
                .child(
                    svg()
                        .path(if open {
                            "icons/chevron-down.svg"
                        } else {
                            "icons/chevron-right.svg"
                        })
                        .size(px(12.))
                        .flex_none()
                        .text_color(theme::muted()),
                )
                .child(
                    div()
                        .flex_1()
                        .child(category_label(id, cx).unwrap_or_default()),
                )
                .child(list.len().to_string()),
        )
        .when(open, |group| {
            group.children(list.iter().map(|detail| {
                div()
                    .pl(px(20.))
                    .py(px(1.5))
                    .flex()
                    .gap(px(8.))
                    .text_size(theme::small())
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::text())
                            .child(detail.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::faint())
                            .children(detail.note.clone()),
                    )
                    .children(detail.tokens.map(|count| {
                        div().flex_none().text_color(theme::muted()).child(format!(
                            "{}{}",
                            if estimated { "≈ " } else { "" },
                            tokens(count, cx)
                        ))
                    }))
            }))
        })
}

fn compact_button(info: &ContextInfo, cx: &mut Context<ChatView>) -> Option<Stateful<Div>> {
    info.can_compact.then(|| {
        div()
            .id("chat-compact")
            .flex_none()
            .px(px(10.))
            .py(px(4.))
            .rounded(px(7.))
            .bg(theme::hover())
            .text_size(theme::body())
            .map(|button| {
                if info.running {
                    button.text_color(theme::faint())
                } else {
                    button
                        .text_color(theme::text())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::selected()))
                        .on_click(cx.listener(|this, _, _, cx| this.compact(cx)))
                }
            })
            .child(t!(cx, "chat-compact"))
    })
}

/// What is left, the button to compact now, and how old the figures are.
fn render_footer(info: &ContextInfo, free: u64, cx: &mut Context<ChatView>) -> Div {
    let compacted = info
        .menu
        .compacted_at
        .map(|at| t!(cx, "context-compacted", time = time::relative(at, cx)));
    let updated = info.menu.updated_at.map(|at| {
        let key = if info.running {
            "context-updated-running"
        } else {
            "context-updated"
        };
        t!(cx, key, time = time::relative(at, cx))
    });
    div()
        .flex_none()
        .px(px(16.))
        .py(px(10.))
        .border_t_1()
        .border_color(theme::border())
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_size(theme::body())
                        .text_color(theme::muted())
                        .child({
                            let key = if info.fills_window || info.threshold.is_some() {
                                "context-left"
                            } else {
                                "context-left-window"
                            };
                            t!(cx, key, tokens = tokens(free, cx))
                        }),
                )
                .children(compact_button(info, cx)),
        )
        .children(updated.into_iter().chain(compacted).map(|line| {
            div()
                .text_size(theme::small())
                .text_color(theme::faint())
                .child(line)
        }))
}

/// Last turn and session totals, for any agent.
fn render_rest(mut card: Stateful<Div>, info: &ContextInfo, cx: &App) -> Stateful<Div> {
    if let Some(turn) = info.turn {
        card = card
            .child(section(t!(cx, "context-last-turn")))
            .child(stat_row(
                None,
                t!(cx, "context-input"),
                tokens(turn.input, cx),
            ))
            .child(stat_row(
                None,
                t!(cx, "context-cached"),
                tokens(turn.cached, cx),
            ))
            .child(stat_row(
                None,
                t!(cx, "context-output"),
                tokens(turn.output, cx),
            ))
            .when(turn.thinking > 0, |card| {
                card.child(stat_row(
                    None,
                    t!(cx, "context-thinking"),
                    tokens(turn.thinking, cx),
                ))
            });
    }

    if let Some(total) = info.total {
        card = card.child(section(t!(cx, "context-session")));
        for (label, value) in [
            ("context-input", total.input),
            ("context-cached", total.cached),
            ("context-output", total.output),
        ] {
            card = card.child(stat_row(None, t!(cx, label), tokens(value, cx)));
        }
    }
    card
}

#[cfg(test)]
mod tests {
    use super::{Detail, TurnUsage, details_from_meta, format_tokens};

    #[test]
    fn reads_what_a_conversation_used() {
        let meta = serde_json::json!({
            "antigravity": {"turnUsage": {
                "inputTokens": 10, "cachedReadTokens": 5, "outputTokens": 2
            }},
            "mansio": {"total": {"input": 100, "cached": 50, "output": 20}}
        });
        let turn = TurnUsage::from_meta(&meta).unwrap();
        assert_eq!((turn.input, turn.cached, turn.output), (10, 5, 2));
        let total = TurnUsage::total_from_meta(&meta).unwrap();
        assert_eq!((total.input, total.cached, total.output), (100, 50, 20));
        assert_eq!(TurnUsage::total_from_meta(&serde_json::json!({})), None);
    }

    #[test]
    fn formats_tokens() {
        assert_eq!(format_tokens(999, false), "999");
        assert_eq!(format_tokens(14_995, false), "15K");
        assert_eq!(format_tokens(13_404, false), "13.4K");
        assert_eq!(format_tokens(512_000, false), "512K");
        assert_eq!(format_tokens(838_861, false), "838.9K");
        assert_eq!(format_tokens(1_048_576, false), "1M");
        assert_eq!(format_tokens(2_500_000, false), "2.5M");
        assert_eq!(format_tokens(6_956, true), "6,956");
        assert_eq!(format_tokens(206_400, true), "20.6万");
        assert_eq!(format_tokens(400_000, true), "40万");
        assert_eq!(format_tokens(1_048_576, true), "100万");
    }

    #[test]
    fn lists_what_the_context_is_made_of() {
        let meta = serde_json::json!({"claude": {"details": {
            "mcp_tools": [
                {"name": "mcp__docs__read", "note": "docs", "tokens": 5, "loaded": true},
                {"name": "mcp__docs__write", "note": "docs", "tokens": 9, "loaded": false},
            ],
            "skills": [{"name": "dataviz", "note": "built-in", "tokens": 482}],
        }}});
        let details = details_from_meta(&meta).unwrap();
        let of = |id: &str| &details.iter().find(|(each, _)| *each == id).unwrap().1;
        assert_eq!(
            of("mcp_tools"),
            &[Detail {
                name: "read".into(),
                note: Some("docs".into()),
                tokens: Some(5),
            }]
        );
        assert_eq!(of("mcp_tools_deferred")[0].name, "write");
        assert_eq!(of("skills")[0].note, None);
        assert!(of("memory_files").is_empty());
    }
}
