//! The settings dialog.

use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::l10n::t;
use crate::settings;
use crate::theme;
use crate::ui::{button, display_path, primary_button, section_label, switch};
use crate::workspace::{Overlay, Workspace};

/// The dialog's pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingsPage {
    #[default]
    General,
    Terminal,
    Agents,
    /// The agents' command line tools and their updates.
    Tools,
    Custom,
    /// What macOS lets Mansio and the agents do.
    Permissions,
    /// What agents have left behind.
    Cleanup,
}

impl SettingsPage {
    const ALL: [SettingsPage; 7] = [
        Self::General,
        Self::Terminal,
        Self::Agents,
        Self::Tools,
        Self::Custom,
        Self::Permissions,
        Self::Cleanup,
    ];

    fn label_key(self) -> &'static str {
        match self {
            Self::General => "settings-page-general",
            Self::Terminal => "settings-page-terminal",
            Self::Agents => "settings-page-agents",
            Self::Custom => "settings-page-custom",
            Self::Tools => "settings-page-tools",
            Self::Permissions => "settings-page-permissions",
            Self::Cleanup => "settings-page-cleanup",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "icons/settings.svg",
            Self::Terminal => "icons/square-terminal.svg",
            Self::Agents => "icons/messages-square.svg",
            Self::Custom => "icons/box.svg",
            Self::Tools => "icons/rotate-ccw.svg",
            Self::Permissions => "icons/shield-alert.svg",
            Self::Cleanup => "icons/brush-cleaning.svg",
        }
    }
}

/// A line of explanation under a setting.
pub(crate) fn detail(text: String) -> Div {
    div()
        .text_size(theme::small())
        .text_color(theme::faint())
        .child(text)
}

impl Workspace {
    pub(crate) fn render_settings(&self, page: SettingsPage, cx: &mut Context<Self>) -> AnyElement {
        let current = settings::get(cx).clone();
        let chip = |id: SharedString, label: String, on: bool| {
            div()
                .id(id)
                .px(px(10.))
                .py(px(5.))
                .rounded(px(6.))
                .border_1()
                .border_color(if on { theme::accent() } else { theme::border() })
                .when(on, |chip| chip.bg(theme::accent().opacity(0.12)))
                .text_size(theme::body())
                .text_color(theme::text())
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()))
                .child(label)
        };

        let mut languages = div().flex().flex_wrap().gap(px(6.)).child(
            chip(
                "language-system".into(),
                t!(cx, "settings-language-system"),
                current.language.is_none(),
            )
            .on_click(cx.listener(|this, _, window, cx| this.set_language(None, window, cx))),
        );
        for locale in mansio_i18n::available_locales() {
            let tag = locale.id.to_string();
            if tag == mansio_i18n::PSEUDO_LOCALE.to_string() {
                continue;
            }
            let on = current.language.as_deref() == Some(tag.as_str());
            let value = tag.clone();
            languages = languages.child(
                chip(
                    SharedString::from(format!("language-{tag}")),
                    locale.native_name.clone(),
                    on,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_language(Some(value.clone()), window, cx)
                })),
            );
        }

        // Appearance: light or dark, terminal font and size, scrollback.
        let mut appearances = div().flex().flex_wrap().gap(px(6.));
        for (value, key) in [
            (settings::Appearance::System, "settings-appearance-system"),
            (settings::Appearance::Dark, "settings-appearance-dark"),
            (settings::Appearance::Light, "settings-appearance-light"),
        ] {
            appearances = appearances.child(
                chip(
                    SharedString::from(format!("appearance-{key}")),
                    t!(cx, key),
                    current.appearance == value,
                )
                .on_click(cx.listener(move |_, _, window, cx| {
                    settings::update(cx, |s| s.appearance = value);
                    theme::apply(window, cx);
                    cx.notify();
                })),
            );
        }

        let font_size = current.font_size();
        let step = |id: &'static str, label: &'static str| {
            button(id, label).border_1().border_color(theme::border())
        };
        let steps = |smaller: Stateful<Div>, value: String, larger: Stateful<Div>| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(smaller)
                .child(
                    div()
                        .min_w(theme::scaled(48.))
                        .flex()
                        .justify_center()
                        .text_size(theme::body())
                        .text_color(theme::text())
                        .child(value),
                )
                .child(larger)
        };
        let terminal_step = |id, label, delta: f32| {
            step(id, label).on_click(cx.listener(move |_, _, _, cx| {
                settings::update(cx, |s| {
                    s.font_size = (s.font_size() + delta)
                        .clamp(settings::MIN_FONT_SIZE, settings::MAX_FONT_SIZE)
                });
                cx.refresh_windows();
            }))
        };
        let terminal_sizes = steps(
            terminal_step("font-smaller", "−", -1.),
            t!(cx, "settings-font-size-value", size = font_size as i64),
            terminal_step("font-larger", "+", 1.),
        );
        let text_step = |id, label, by: i16| {
            step(id, label)
                .on_click(cx.listener(move |_, _, window, cx| theme::step_text(by, window, cx)))
        };
        let text_sizes = steps(
            text_step("text-smaller", "−", -1),
            t!(
                cx,
                "settings-text-size-value",
                percent = i64::from(current.text_percent())
            ),
            text_step("text-larger", "+", 1),
        );

        let mut scrollbacks = div().flex().flex_wrap().gap(px(6.));
        for lines in [2_000usize, 5_000, 10_000, 50_000] {
            scrollbacks = scrollbacks.child(
                chip(
                    SharedString::from(format!("scrollback-{lines}")),
                    t!(cx, "settings-scrollback-lines", count = lines as i64),
                    current.scrollback() == lines,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    settings::update(cx, |s| s.scrollback = lines);
                    cx.refresh_windows();
                })),
            );
        }

        // Terminal color schemes for the current light or dark mode.
        let light = theme::is_light();
        let chosen = if light {
            current.terminal_theme_light.clone()
        } else {
            current.terminal_theme_dark.clone()
        };
        let mut schemes = div().flex().flex_wrap().gap(px(6.));
        for scheme in mansio_term::THEMES
            .iter()
            .filter(|scheme| scheme.light == light)
        {
            let palette = &scheme.palette;
            let swatch = |color: mansio_term::Rgb| {
                div().size(px(8.)).rounded_full().bg(theme::color(
                    (u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b),
                ))
            };
            let mut dots = div().flex().gap(px(2.));
            for index in [1, 2, 3, 4, 5] {
                dots = dots.child(swatch(palette.ansi[index]));
            }
            let id = scheme.id;
            schemes = schemes.child(
                chip(
                    SharedString::from(format!("scheme-{id}")),
                    String::new(),
                    chosen == id,
                )
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .bg(theme::color(
                            (u32::from(palette.background.r) << 16)
                                | (u32::from(palette.background.g) << 8)
                                | u32::from(palette.background.b),
                        ))
                        .child(dots),
                )
                .child(scheme.name)
                .on_click(cx.listener(move |_, _, _, cx| {
                    settings::update(cx, |s| {
                        if light {
                            s.terminal_theme_light = id.to_owned();
                        } else {
                            s.terminal_theme_dark = id.to_owned();
                        }
                    });
                    cx.refresh_windows();
                })),
            );
        }

        let mut cursors = div().flex().flex_wrap().gap(px(6.));
        for (value, key) in [
            (settings::CursorShape::Program, "settings-cursor-program"),
            (settings::CursorShape::Block, "settings-cursor-block"),
            (settings::CursorShape::Bar, "settings-cursor-bar"),
            (
                settings::CursorShape::Underline,
                "settings-cursor-underline",
            ),
        ] {
            cursors = cursors.child(
                chip(
                    SharedString::from(format!("cursor-{key}")),
                    t!(cx, key),
                    current.cursor_shape == value,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    settings::update(cx, |s| s.cursor_shape = value);
                    cx.refresh_windows();
                })),
            );
        }

        // What new Claude Code chats start with.
        let mut claude_models = div().flex().flex_wrap().gap(px(6.));
        for (value, name) in [
            ("opus", "Opus"),
            ("fable", "Fable"),
            ("sonnet", "Sonnet"),
            ("haiku", "Haiku"),
        ] {
            claude_models = claude_models.child(
                chip(
                    SharedString::from(format!("claude-model-{value}")),
                    name.to_owned(),
                    current.claude_model == value,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    settings::update(cx, |s| s.claude_model = value.to_owned());
                    cx.notify();
                })),
            );
        }
        let mut claude_efforts = div().flex().flex_wrap().gap(px(6.));
        for (value, key) in [
            ("low", "chat-claude-effort-low"),
            ("medium", "chat-claude-effort-medium"),
            ("high", "chat-claude-effort-high"),
            ("xhigh", "chat-claude-effort-xhigh"),
            ("max", "chat-claude-effort-max"),
        ] {
            claude_efforts = claude_efforts.child(
                chip(
                    SharedString::from(format!("claude-effort-{value}")),
                    t!(cx, key),
                    current.claude_effort == value,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    settings::update(cx, |s| s.claude_effort = value.to_owned());
                    cx.notify();
                })),
            );
        }

        // agy's auto-compaction threshold; `None` keeps its server default.
        let mut compact_choices = div().flex().flex_wrap().gap(px(6.));
        for value in settings::AUTO_COMPACT_CHOICES {
            let label = match value {
                None => t!(cx, "settings-agy-compact-default"),
                Some(value) => value.to_owned(),
            };
            compact_choices = compact_choices.child(
                chip(
                    SharedString::from(format!("agy-compact-{}", value.unwrap_or("default"))),
                    label,
                    current.agy_auto_compact.as_deref() == value,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    settings::update(cx, |s| s.agy_auto_compact = value.map(str::to_owned));
                    cx.notify();
                })),
            );
        }

        let toggle =
            |id: &'static str, label: String, on: bool, change: fn(&mut settings::Settings)| {
                switch(id, label, on).on_click(cx.listener(move |_, _, _, cx| {
                    settings::update(cx, change);
                    cx.notify();
                }))
            };

        // Under a switch, in line with its label.
        let switch_detail = |text: String| detail(text).pl(px(40.));

        let content = div()
            .id(page.label_key())
            .flex_1()
            .min_h_0()
            .p(px(18.))
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .gap(px(12.));
        let content = match page {
            SettingsPage::General => content
                .child(section_label(t!(cx, "settings-language")))
                .child(languages)
                .child(section_label(t!(cx, "settings-appearance")))
                .child(appearances)
                .child(section_label(t!(cx, "settings-font")))
                .children(self.render_font_menu(false, cx))
                .child(section_label(t!(cx, "settings-text-size")))
                .child(text_sizes)
                .child(detail(t!(cx, "settings-text-size-detail")))
                .child(section_label(t!(cx, "settings-behavior")))
                .child(toggle(
                    "toggle-updates",
                    t!(cx, "update-auto"),
                    current.check_updates,
                    |s| s.check_updates = !s.check_updates,
                ))
                .child(switch_detail(format!(
                    "Mansio {}",
                    env!("CARGO_PKG_VERSION")
                )))
                .child(toggle(
                    "toggle-notifications",
                    t!(cx, "settings-notifications"),
                    current.notifications,
                    |s| s.notifications = !s.notifications,
                ))
                .child(toggle(
                    "toggle-continue-after-limit",
                    t!(cx, "settings-continue-after-limit"),
                    current.continue_after_limit,
                    |s| s.continue_after_limit = !s.continue_after_limit,
                ))
                .child(switch_detail(t!(
                    cx,
                    "settings-continue-after-limit-detail"
                )))
                .child(toggle(
                    "toggle-reopen",
                    t!(cx, "settings-reopen"),
                    current.reopen_tabs,
                    |s| s.reopen_tabs = !s.reopen_tabs,
                ))
                .child(toggle(
                    "toggle-timeline",
                    t!(cx, "settings-timeline"),
                    current.show_timeline,
                    |s| s.show_timeline = !s.show_timeline,
                ))
                .child(toggle(
                    "toggle-snapshots",
                    t!(cx, "settings-snapshots"),
                    current.snapshots,
                    |s| s.snapshots = !s.snapshots,
                ))
                .child(switch_detail(t!(cx, "settings-snapshots-detail")))
                .child(section_label(t!(cx, "side-browser")))
                .child(detail(t!(cx, "settings-browser-detail")))
                .child(
                    div().flex().child(
                        button("forget-websites", t!(cx, "settings-browser-clear"))
                            .on_click(cx.listener(|this, _, _, cx| this.forget_websites(cx))),
                    ),
                )
                .child(section_label(t!(cx, "settings-data")))
                .child(
                    div()
                        .text_size(theme::small())
                        .text_color(theme::muted())
                        .child(display_path(&settings::data_dir())),
                )
                .child(section_label(t!(cx, "settings-report")))
                .child(detail(t!(cx, "settings-report-detail")))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(
                            button("copy-diagnostics", t!(cx, "settings-report-copy")).on_click(
                                cx.listener(|this, _, _, cx| {
                                    let found: Vec<&str> = this
                                        .installed
                                        .iter()
                                        .flatten()
                                        .filter_map(|agent| agent.program())
                                        .collect();
                                    let text = crate::logs::diagnostics(&found, cx);
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                    let done = t!(cx, "notice-diagnostics-copied");
                                    this.show_notice(done, false, cx);
                                }),
                            ),
                        )
                        .child(
                            button("show-logs", t!(cx, "settings-report-logs"))
                                .on_click(|_, _, cx| cx.reveal_path(&crate::logs::dir())),
                        ),
                ),
            SettingsPage::Terminal => content
                .child(section_label(if light {
                    t!(cx, "settings-terminal-theme-light")
                } else {
                    t!(cx, "settings-terminal-theme-dark")
                }))
                .child(schemes)
                .child(section_label(t!(cx, "settings-code-font")))
                .children(self.render_font_menu(true, cx))
                .child(detail(t!(cx, "settings-code-font-detail")))
                .child(section_label(t!(cx, "settings-terminal-size")))
                .child(terminal_sizes)
                .child(section_label(t!(cx, "settings-cursor")))
                .child(cursors)
                .child(toggle(
                    "toggle-cursor-blink",
                    t!(cx, "settings-cursor-blink"),
                    current.cursor_blink,
                    |s| s.cursor_blink = !s.cursor_blink,
                ))
                .child(section_label(t!(cx, "settings-scrollback")))
                .child(scrollbacks)
                .child(detail(t!(cx, "settings-scrollback-detail"))),
            SettingsPage::Agents => content
                .child(toggle(
                    "toggle-chat-view",
                    t!(cx, "settings-chat-view"),
                    current.chat_view,
                    |s| s.chat_view = !s.chat_view,
                ))
                .child(switch_detail(t!(cx, "settings-chat-view-detail")))
                .child(toggle(
                    "toggle-composer",
                    t!(cx, "settings-composer"),
                    current.show_composer,
                    |s| s.show_composer = !s.show_composer,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(toggle(
                            "toggle-quick-actions",
                            t!(cx, "settings-quick-actions"),
                            current.show_quick_actions,
                            |s| s.show_quick_actions = !s.show_quick_actions,
                        ))
                        .child(
                            button("edit-quick-actions", t!(cx, "action-edit-quick-actions"))
                                .text_color(theme::accent())
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.edit_quick_actions(cx)),
                                ),
                        ),
                )
                .when_some(self.custom_actions.error.clone(), |panel, error| {
                    panel.child(
                        switch_detail(t!(cx, "settings-quick-actions-error", error = error))
                            .text_color(theme::danger()),
                    )
                })
                .child(section_label(t!(cx, "settings-claude-model")))
                .child(claude_models)
                .child(section_label(t!(cx, "settings-claude-effort")))
                .child(claude_efforts)
                .child(detail(t!(cx, "settings-claude-detail")))
                .child(section_label(t!(cx, "settings-agy-compact")))
                .child(compact_choices)
                .child(detail(t!(cx, "settings-agy-compact-detail")))
                .child(self.render_limit_settings(cx)),
            SettingsPage::Custom => content.child(self.render_custom_tools(cx)),
            SettingsPage::Tools => content.child(self.render_cli_updates(cx)),
            SettingsPage::Permissions => content.child(self.render_permissions(cx)),
            SettingsPage::Cleanup => content.child(self.render_cleanup(cx)),
        };

        let mut pages = div()
            .w(theme::scaled(176.))
            .flex_none()
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .bg(theme::base())
            .border_r_1()
            .border_color(theme::border())
            .child(
                div()
                    .px(px(8.))
                    .py(px(8.))
                    .text_size(theme::title())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(t!(cx, "settings-title")),
            );
        for each in SettingsPage::ALL {
            let on = each == page;
            pages = pages.child(
                div()
                    .id(each.label_key())
                    .role(Role::Tab)
                    .aria_label(t!(cx, each.label_key()))
                    .aria_selected(on)
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .text_size(theme::body())
                    .text_color(theme::text())
                    .when(on, |row| row.bg(theme::selected()))
                    .when(!on, |row| row.hover(|style| style.bg(theme::hover())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.overlay = Some(Overlay::Settings(each));
                        match each {
                            SettingsPage::Custom => this.load_custom_tools(cx),
                            SettingsPage::Tools => this.check_versions(cx),
                            SettingsPage::Permissions => this.watch_permissions(cx),
                            SettingsPage::Cleanup => this.look_for_litter(cx),
                            _ => {}
                        }
                        cx.notify();
                    }))
                    .child(
                        svg()
                            .path(each.icon())
                            .size(px(15.))
                            .flex_none()
                            .text_color(theme::muted()),
                    )
                    .child(t!(cx, each.label_key())),
            );
        }

        div()
            .size_full()
            .flex()
            .child(pages)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(content)
                    .child(
                        div()
                            .flex_none()
                            .px(px(18.))
                            .py(px(12.))
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .justify_end()
                            .when(page == SettingsPage::Cleanup, |line| {
                                line.child(self.render_cleanup_buttons(cx))
                            })
                            .child(
                                primary_button("close-settings", t!(cx, "action-done")).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.dismiss_overlay(window, cx)
                                    }),
                                ),
                            ),
                    ),
            )
            .into_any_element()
    }
}
