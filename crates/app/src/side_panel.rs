//! The side panel's pages besides the timeline and extensions: uncommitted changes in the
//! project's repository, the agent's plan and steps, the project's files and a terminal.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::component::Sizable as _;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextViewState;
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_acp::ToolStatus;
use mansio_snapshot::{ChangeKind, FileChange, Repo};
use mansio_term::Command;

use crate::chat_view::ChatView;
use crate::highlight;
use crate::l10n::t;
use crate::pull_request::{self, CheckState, Lookup, PullRequest};
use crate::review::ChangeSource;
use crate::settings;
use crate::terminal_view::TerminalView;
use crate::theme;
use crate::ui::with_scrollbar;
use crate::workspace::{SidePage, Workspace};

pub(crate) const MIN_WIDTH: f32 = 280.;
/// The panel names the page it shows from this width on.
pub(crate) const NAMES_FROM: f32 = 370.;
pub(crate) const MAX_WIDTH: f32 = 900.;
/// What a wide side panel leaves for the conversation.
const MAIN_MIN_WIDTH: f32 = 380.;
/// Lists this large are cut, to keep the panel responsive.
const MAX_FILES: usize = 20_000;
const MAX_PREVIEW_BYTES: u64 = 512 * 1024;
const MAX_PREVIEW_LINES: usize = 3_000;
const MAX_HIGHLIGHTED_LINE: usize = 2_000;
/// How long a pull request's state is shown before it is asked for again.
const PULL_REQUEST_FOR: Duration = Duration::from_secs(60);
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct ChangesState {
    pub dir: Option<PathBuf>,
    pub repo: Option<Repo>,
    pub files: Option<Vec<FileChange>>,
    pub error: Option<String>,
    pub loading: bool,
    pub loaded_at: Option<Instant>,
    pub scroll: ScrollHandle,
    /// The branch and the last commit's subject.
    pub head: (Option<String>, Option<String>),
    /// The repository is known to a server, such as GitHub.
    pub has_remote: bool,
    /// The pull request, with the repository and branch it was looked up for and when.
    pull: Option<(PathBuf, String, Instant, Lookup)>,
    pull_loading: bool,
}

/// One directory's entries: names, and whether each is a directory.
type Children = HashMap<String, Vec<(String, bool)>>;

#[derive(Default)]
pub(crate) struct FilesState {
    pub dir: Option<PathBuf>,
    pub children: Option<Children>,
    pub truncated: bool,
    pub expanded: HashSet<String>,
    pub loading: bool,
    /// The file being previewed: its relative path and its content, or why it cannot be
    /// shown.
    preview: Option<(String, Result<Preview, String>)>,
    /// The file being read for a preview, with its directory.
    pending: Option<(PathBuf, String)>,
    pub scroll: ScrollHandle,
}

/// A file's content, ready to show.
pub(crate) enum Preview {
    /// Lines of text with their syntax names, if the language is known.
    Text(Vec<String>, Option<highlight::LineNames>),
    /// Markdown, shown formatted.
    Markdown(Entity<TextViewState>),
    /// An image, loaded from its path.
    Image(PathBuf),
}

/// What reading a file for its preview gives, before the parts that need the interface.
enum Loaded {
    Text(Vec<String>, Option<highlight::LineNames>),
    Markdown(String),
    Image(PathBuf),
}

/// A file or folder dragged from the project tree.
#[derive(Clone)]
pub(crate) struct DraggedPath(pub PathBuf);

/// What follows the pointer during such a drag.
pub(crate) struct DragLabel(pub String);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::elevated())
            .text_size(theme::body())
            .text_color(theme::text())
            .child(self.0.clone())
    }
}

impl Workspace {
    /// Switches the side panel to `page` and loads what it shows.
    pub(crate) fn show_side_page(
        &mut self,
        page: SidePage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.side_page = page;
        self.refresh_side_page(false, window, cx);
        cx.notify();
    }

    /// Shows the side panel, if it is hidden, with `page`.
    pub(crate) fn open_side_page(
        &mut self,
        page: SidePage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !settings::get(cx).show_timeline {
            settings::update(cx, |settings| settings.show_timeline = true);
        }
        self.show_side_page(page, window, cx);
    }

    /// How wide the side panel is, also while its edge is dragged. The conversation keeps
    /// some room beside it.
    pub(crate) fn side_width(&self, cx: &App) -> f32 {
        let current = settings::get(cx);
        let sessions = if current.show_sidebar {
            self.sidebar_drag_width.unwrap_or(current.sidebar_width)
        } else {
            0.
        };
        let room = self.window_width - sessions - MAIN_MIN_WIDTH;
        self.side_drag_width
            .unwrap_or(current.side_panel_width)
            .min(room)
            .clamp(MIN_WIDTH, MAX_WIDTH)
    }

    pub(crate) fn active_chat(&self) -> Option<Entity<ChatView>> {
        self.active
            .and_then(|index| self.tabs.get(index))
            .and_then(|tab| tab.chat.clone())
    }

    pub(crate) fn render_side_chat_page(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.active_chat() {
            Some(chat) => chat.update(cx, |chat, cx| chat.render_side_chat(cx)),
            None => note(t!(cx, "side-chat-chat-only")).into_any_element(),
        }
    }

    /// Loads the current page's data for the active tab, if it is stale or `force`.
    pub(crate) fn refresh_side_page(
        &mut self,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.side_page {
            SidePage::Timeline | SidePage::Tasks => {}
            SidePage::SideChat => {
                if let Some(chat) = self.active_chat() {
                    let input = chat.read(cx).side_chat_focus(cx);
                    window.focus(&input, cx);
                }
            }
            SidePage::Overview => {
                self.refresh_extensions(force, cx);
                self.refresh_changes(force, cx);
            }
            SidePage::Extensions => self.refresh_extensions(force, cx),
            SidePage::Changes => self.refresh_changes(force, cx),
            SidePage::Files => self.refresh_files(force, cx),
            SidePage::Terminal => self.ensure_side_terminal(window, cx),
            SidePage::Browser => self.ensure_browser(window, cx),
        }
    }

    pub(crate) fn active_cwd(&self) -> Option<PathBuf> {
        self.active
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.cwd.clone())
    }

    // ----- Changes --------------------------------------------------------------------

    pub(crate) fn refresh_changes(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(dir) = self.active_cwd() else {
            return;
        };
        let state = &mut self.changes;
        let fresh = state.dir.as_ref() == Some(&dir)
            && state
                .loaded_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(2));
        if state.loading || (fresh && !force) {
            return;
        }
        if state.dir.as_ref() != Some(&dir) {
            state.files = None;
            state.repo = None;
            state.error = None;
        }
        state.loading = true;
        let task = cx.background_spawn({
            let dir = dir.clone();
            async move {
                let repo = Repo::find(&dir);
                let files = repo.as_ref().map(Repo::changes);
                let head = repo.as_ref().map(Repo::head).unwrap_or_default();
                let has_remote = repo.as_ref().is_some_and(Repo::has_remote);
                (repo, files, head, has_remote)
            }
        });
        cx.spawn(async move |this, cx| {
            let (repo, files, head, has_remote) = task.await;
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.changes;
                state.loading = false;
                state.loaded_at = Some(Instant::now());
                state.dir = Some(dir);
                state.repo = repo;
                state.head = head;
                state.has_remote = has_remote;
                match files {
                    Some(Ok(files)) => {
                        state.files = Some(files);
                        state.error = None;
                    }
                    Some(Err(error)) => state.error = Some(error.to_string()),
                    None => state.files = None,
                }
                this.refresh_pull_request(force, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Looks up the branch's pull request, at most once a minute unless `force`.
    fn refresh_pull_request(&mut self, force: bool, cx: &mut Context<Self>) {
        let state = &mut self.changes;
        let (Some(repo), Some(branch)) = (state.repo.clone(), state.head.0.clone()) else {
            return;
        };
        let root = repo.root().to_owned();
        let fresh = state.pull.as_ref().is_some_and(|(of, on, at, _)| {
            *of == root && *on == branch && at.elapsed() < PULL_REQUEST_FOR
        });
        if state.pull_loading || (fresh && !force) {
            return;
        }
        state.pull_loading = true;
        let task = cx.background_spawn(async move {
            let found = if repo.has_remote() {
                pull_request::look_up(repo.root())
            } else {
                Lookup::Unavailable
            };
            (root, branch, found)
        });
        cx.spawn(async move |this, cx| {
            let (root, branch, found) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.changes.pull_loading = false;
                this.changes.pull = Some((root, branch, Instant::now(), found));
                cx.notify();
            });
        })
        .detach();
    }

    /// The branch's pull request with its checks, or a button to have one opened.
    fn render_pull_request(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = &self.changes;
        let branch = state.head.0.as_ref()?;
        let (root, on, _, found) = state.pull.as_ref()?;
        if state.repo.as_ref()?.root() != root || on != branch {
            return None;
        }
        let pull = match found {
            Lookup::Found(pull) => pull,
            Lookup::None if !matches!(branch.as_str(), "main" | "master") => {
                let open = crate::ui::button("ask-pull-request", t!(cx, "side-pr-ask-open"))
                    .border_1()
                    .border_color(theme::border())
                    .on_click(cx.listener(|this, _, window, cx| {
                        let prompt = t!(cx, "side-pr-open-prompt");
                        this.put_in_composer(prompt, window, cx);
                    }));
                return Some(
                    div()
                        .mx(px(14.))
                        .mt(px(8.))
                        .flex()
                        .child(open)
                        .into_any_element(),
                );
            }
            _ => return None,
        };
        let url = pull.url.clone();
        let failed = pull.count(CheckState::Failed);
        let mut checks = div()
            .flex()
            .flex_wrap()
            .gap(px(10.))
            .text_size(theme::small())
            .text_color(theme::muted())
            .child(pull_state(pull, cx));
        for (state, color, key) in [
            (CheckState::Failed, theme::danger(), "side-pr-failed"),
            (CheckState::Running, theme::warning(), "side-pr-running"),
            (CheckState::Passed, theme::success(), "side-pr-passed"),
        ] {
            let count = pull.count(state);
            if count > 0 {
                checks = checks.child(div().text_color(color).child(t!(cx, key, count = count)));
            }
        }
        let comments = pull.threads.len();
        if comments > 0 {
            checks = checks.child(div().text_color(theme::warning()).child(t!(
                cx,
                "side-pr-comments",
                count = comments
            )));
        }
        let address = (comments > 0).then(|| {
            t!(
                cx,
                "side-pr-comments-prompt",
                number = pull.number.to_string(),
                comments = pull.open_comments()
            )
        });
        let prompt = (failed > 0).then(|| {
            t!(
                cx,
                "side-pr-fix-prompt",
                number = pull.number.to_string(),
                checks = pull.failures()
            )
        });
        Some(
            div()
                .mx(px(14.))
                .mt(px(10.))
                .p(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::surface())
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .id("open-pull-request")
                        .flex()
                        .gap(px(6.))
                        .text_size(theme::body())
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme::accent()))
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .child(
                            div()
                                .flex_none()
                                .text_color(theme::muted())
                                .child(format!("#{}", pull.number)),
                        )
                        .child(div().min_w_0().truncate().child(pull.title.clone())),
                )
                .child(checks)
                .when(prompt.is_some() || address.is_some(), |card| {
                    let ask = |id: &'static str, label: String, prompt: String| {
                        crate::ui::button(id, label)
                            .border_1()
                            .border_color(theme::border())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.put_in_composer(prompt.clone(), window, cx)
                            }))
                    };
                    let fix = t!(cx, "side-pr-ask-fix");
                    let reply = t!(cx, "side-pr-ask-comments");
                    card.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .children(prompt.map(|prompt| ask("fix-checks", fix, prompt)))
                            .children(address.map(|prompt| ask("fix-comments", reply, prompt))),
                    )
                })
                .into_any_element(),
        )
    }

    pub(crate) fn render_changes_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.changes;
        let Some(repo) = state.repo.clone() else {
            let message = if state.loading || state.loaded_at.is_none() {
                t!(cx, "ext-loading")
            } else {
                t!(cx, "side-changes-no-repo")
            };
            return note(message).into_any_element();
        };
        let files = state.files.as_deref().unwrap_or_default();
        let (added, removed) = files
            .iter()
            .filter_map(|file| file.lines)
            .fold((0, 0), |(a, r), (fa, fr)| (a + fa, r + fr));
        let repo_name = repo
            .root()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut list = div()
            .id("side-changes")
            .track_scroll(&state.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(8.))
            .pb(px(12.))
            .flex()
            .flex_col();
        if let Some(error) = &state.error {
            list = list.child(note(error.clone()));
        } else if files.is_empty() {
            list = list.child(note(t!(cx, "side-changes-none")));
        }
        for (index, file) in files.iter().enumerate() {
            let (dir, name) = match file.path.rsplit_once('/') {
                Some((dir, name)) => (format!("{dir}/"), name.to_owned()),
                None => (String::new(), file.path.clone()),
            };
            let (letter, color) = match file.kind {
                ChangeKind::Added => ("A", theme::success()),
                ChangeKind::Modified => ("M", theme::warning()),
                ChangeKind::Deleted => ("D", theme::danger()),
            };
            let path = file.path.clone();
            let source = ChangeSource::WorkTree(repo.clone());
            let title = t!(cx, "side-changes-title", repo = repo_name.clone());
            list = list.child(
                div()
                    .id(("change-file", index))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_change_source(
                            title.clone(),
                            source.clone(),
                            Some(path.clone()),
                            window,
                            cx,
                        )
                    }))
                    .child(
                        div()
                            .w(px(12.))
                            .flex_none()
                            .text_size(theme::small())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(letter),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .gap(px(6.))
                            .text_size(theme::body())
                            .child(div().flex_none().text_color(theme::text()).child(name))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme::faint())
                                    .child(dir),
                            ),
                    )
                    .when_some(file.lines, |row, (add, del)| {
                        row.child(
                            div()
                                .flex_none()
                                .flex()
                                .gap(px(4.))
                                .text_size(theme::small())
                                .child(div().text_color(theme::success()).child(format!("+{add}")))
                                .child(div().text_color(theme::danger()).child(format!("−{del}"))),
                        )
                    }),
            );
        }
        let all_title = t!(cx, "side-changes-title", repo = repo_name.clone());
        let all_source = ChangeSource::WorkTree(repo.clone());
        let (branch, subject) = &state.head;
        let head = div()
            .mx(px(14.))
            .mt(px(10.))
            .mb(px(2.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(theme::body())
                    .text_color(theme::text())
                    .child(
                        svg()
                            .path("icons/git-branch.svg")
                            .size(px(13.))
                            .text_color(theme::muted()),
                    )
                    .child(
                        div().truncate().child(
                            branch
                                .clone()
                                .unwrap_or_else(|| t!(cx, "side-changes-detached")),
                        ),
                    ),
            )
            .children(subject.clone().map(|subject| {
                div()
                    .pl(px(19.))
                    .truncate()
                    .text_size(theme::small())
                    .text_color(theme::faint())
                    .child(t!(cx, "side-changes-last-commit", subject = subject))
            }));
        let commit = (!files.is_empty()).then(|| {
            div()
                .mx(px(14.))
                .mt(px(8.))
                .mb(px(4.))
                .flex()
                .gap(px(6.))
                .child(
                    crate::ui::button("ask-commit", t!(cx, "side-changes-ask-commit"))
                        .border_1()
                        .border_color(theme::border())
                        .on_click(cx.listener(|this, _, window, cx| {
                            let prompt = t!(cx, "side-changes-commit-prompt");
                            this.put_in_composer(prompt, window, cx);
                        })),
                )
                .child(
                    crate::ui::button("ask-review", t!(cx, "side-changes-ask-review"))
                        .border_1()
                        .border_color(theme::border())
                        .on_click(cx.listener(|this, _, window, cx| {
                            let prompt = t!(cx, "side-changes-review-prompt");
                            this.put_in_composer(prompt, window, cx);
                        })),
                )
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(head)
            .children(self.render_pull_request(cx))
            .children(commit)
            .child(
                div()
                    .px(px(14.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(theme::small())
                    .text_color(theme::muted())
                    .child(div().flex_1().min_w_0().truncate().child(t!(
                        cx,
                        "side-changes-summary",
                        count = files.len()
                    )))
                    .child(
                        div()
                            .text_color(theme::success())
                            .child(format!("+{added}")),
                    )
                    .child(
                        div()
                            .text_color(theme::danger())
                            .child(format!("−{removed}")),
                    )
                    .when(!files.is_empty(), |row| {
                        row.child(
                            div()
                                .id("review-all-changes")
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(5.))
                                .cursor_pointer()
                                .text_color(theme::text())
                                .hover(|style| style.bg(theme::hover()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_change_source(
                                        all_title.clone(),
                                        all_source.clone(),
                                        None,
                                        window,
                                        cx,
                                    )
                                }))
                                .child(t!(cx, "side-changes-review")),
                        )
                    }),
            )
            .child(with_scrollbar(list, &state.scroll).flex_1())
            .into_any_element()
    }

    // ----- Tasks ----------------------------------------------------------------------

    pub(crate) fn render_tasks_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(chat) = self.active_chat() else {
            return note(t!(cx, "side-tasks-chat-only")).into_any_element();
        };
        let (plan, steps) = chat.read(cx).tasks(cx);
        let running = chat.read(cx).is_running();
        let mut body = div()
            .id("side-tasks")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .px(px(10.))
            .pb(px(12.))
            .flex()
            .flex_col();
        let tasks = chat.update(cx, |chat, cx| chat.render_background_tasks(cx));
        if !tasks.is_empty() {
            body = body
                .child(heading(t!(cx, "side-tasks-background")))
                .children(tasks);
        }
        body = body.child(heading(t!(cx, "chat-plan")));
        match plan {
            Some(entries) if !entries.is_empty() => {
                let done = entries
                    .iter()
                    .filter(|entry| entry.status.as_deref() == Some("completed"))
                    .count();
                body = body.child(note(t!(
                    cx,
                    "side-tasks-progress",
                    done = done,
                    total = entries.len()
                )));
                for entry in entries {
                    let (icon, color) = match entry.status.as_deref() {
                        Some("completed") => ("icons/circle-check.svg", theme::success()),
                        Some("in_progress") => ("icons/circle-dot.svg", theme::accent()),
                        _ => ("icons/circle.svg", theme::faint()),
                    };
                    let finished = entry.status.as_deref() == Some("completed");
                    body = body.child(
                        div()
                            .px(px(6.))
                            .py(px(4.))
                            .flex()
                            .items_start()
                            .gap(px(8.))
                            .child(
                                svg()
                                    .path(icon)
                                    .size(px(14.))
                                    .mt(px(1.))
                                    .flex_none()
                                    .text_color(color),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(theme::body())
                                    .text_color(if finished {
                                        theme::faint()
                                    } else {
                                        theme::text()
                                    })
                                    .when(finished, |text| text.line_through())
                                    .child(entry.content.clone()),
                            ),
                    );
                }
            }
            _ => body = body.child(note(t!(cx, "side-tasks-no-plan"))),
        }
        body = body.child(heading(if running {
            t!(cx, "side-tasks-steps-running")
        } else {
            t!(cx, "side-tasks-steps")
        }));
        if steps.is_empty() {
            body = body.child(note(t!(cx, "side-tasks-no-steps")));
        }
        for step in steps {
            let status: AnyElement = match step.status {
                Some(ToolStatus::Completed) => svg()
                    .path("icons/check.svg")
                    .size(px(13.))
                    .text_color(theme::success())
                    .into_any_element(),
                Some(ToolStatus::Failed) => svg()
                    .path("icons/x.svg")
                    .size(px(13.))
                    .text_color(theme::danger())
                    .into_any_element(),
                _ if running => Spinner::new()
                    .with_size(gpui_kit::component::Size::XSmall)
                    .into_any_element(),
                _ => div().size(px(13.)).into_any_element(),
            };
            body = body.child(
                div()
                    .px(px(6.))
                    .py(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        svg()
                            .path(step.icon)
                            .size(px(13.))
                            .flex_none()
                            .text_color(theme::muted()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::body())
                            .text_color(theme::text())
                            .child(step.title),
                    )
                    .child(div().flex_none().child(status)),
            );
        }
        body.into_any_element()
    }

    // ----- Files ----------------------------------------------------------------------

    pub(crate) fn refresh_files(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(dir) = self.active_cwd() else {
            return;
        };
        let state = &mut self.files;
        if state.loading || (state.dir.as_ref() == Some(&dir) && state.children.is_some() && !force)
        {
            return;
        }
        if state.dir.as_ref() != Some(&dir) {
            state.children = None;
            state.expanded.clear();
        }
        if state.dir.as_ref() != Some(&dir) {
            self.close_preview(cx);
        }
        let state = &mut self.files;
        state.loading = true;
        let task = cx.background_spawn({
            let dir = dir.clone();
            async move { list_files(&dir) }
        });
        cx.spawn(async move |this, cx| {
            let (paths, truncated) = task.await;
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.files;
                state.loading = false;
                state.dir = Some(dir);
                state.children = Some(build_tree(&paths));
                state.truncated = truncated;
                cx.notify();
                // Another tab may have come to the front meanwhile.
                if this.active_cwd() != this.files.dir {
                    this.refresh_files(false, cx);
                }
            });
        })
        .detach();
    }

    /// Closes the preview and forgets the one being read. GPUI keeps an image loaded from a
    /// path until told otherwise, and would show the old one after the file changed.
    fn close_preview(&mut self, cx: &mut App) {
        self.files.pending = None;
        if let Some((_, Ok(Preview::Image(path)))) = self.files.preview.take() {
            ImageSource::from(path).remove_asset(cx);
        }
    }

    /// Shows a file of `dir`, which may not have been listed yet.
    pub(crate) fn preview_file_in(&mut self, dir: PathBuf, path: String, cx: &mut Context<Self>) {
        if self.files.dir.as_ref() != Some(&dir) {
            self.close_preview(cx);
            self.files.children = None;
            self.files.expanded.clear();
            self.files.dir = Some(dir);
            self.refresh_files(false, cx);
        }
        self.preview_file(path, cx);
    }

    fn preview_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(dir) = self.files.dir.clone() else {
            return;
        };
        let request = (dir.clone(), path.clone());
        self.files.pending = Some(request.clone());
        let task = cx.background_spawn({
            let full = dir.join(&path);
            async move { read_preview(&full) }
        });
        cx.spawn(async move |this, cx| {
            let content = task.await;
            let _ = this.update(cx, |this, cx| {
                // Another file was chosen, or the page now shows another directory.
                if this.files.pending.as_ref() != Some(&request) {
                    return;
                }
                this.close_preview(cx);
                let content = content.map(|loaded| match loaded {
                    Loaded::Text(lines, names) => Preview::Text(lines, names),
                    Loaded::Markdown(text) => {
                        Preview::Markdown(cx.new(|cx| TextViewState::markdown(&text, cx)))
                    }
                    Loaded::Image(path) => Preview::Image(path),
                });
                this.files.preview = Some((path, content));
                this.files.scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn render_files_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.files;
        if let (Some((path, content)), Some(dir)) = (&state.preview, &state.dir) {
            return self.render_preview(path, content, dir, cx);
        }
        let Some(children) = &state.children else {
            return note(t!(cx, "ext-loading")).into_any_element();
        };
        let mut list = div()
            .id("side-files")
            .track_scroll(&state.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(6.))
            .py(px(6.))
            .flex()
            .flex_col();
        let mut rows = Vec::new();
        visible_rows(children, &state.expanded, "", 0, &mut rows);
        if rows.is_empty() {
            list = list.child(note(t!(cx, "ext-none")));
        }
        for (index, (path, name, is_dir, depth)) in rows.into_iter().enumerate() {
            let expanded = is_dir && state.expanded.contains(&path);
            let icon = match (is_dir, expanded) {
                (true, true) => "icons/folder-open.svg",
                (true, false) => "icons/folder.svg",
                _ => "icons/file.svg",
            };
            let dragged = DraggedPath(state.dir.as_deref().unwrap_or(Path::new("")).join(&path));
            let label = name.clone();
            list = list.child(
                div()
                    .id(("file-row", index))
                    .on_drag(dragged, move |_, _, _, cx| {
                        cx.new(|_| DragLabel(label.clone()))
                    })
                    .pl(px(6. + depth as f32 * 14.))
                    .pr(px(6.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_dir {
                            if !this.files.expanded.remove(&path) {
                                this.files.expanded.insert(path.clone());
                            }
                            cx.notify();
                        } else {
                            this.preview_file(path.clone(), cx);
                        }
                    }))
                    .child(
                        svg()
                            .path(icon)
                            .size(px(14.))
                            .flex_none()
                            .text_color(if is_dir {
                                theme::accent()
                            } else {
                                theme::muted()
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::body())
                            .text_color(theme::text())
                            .child(name),
                    ),
            );
        }
        if state.truncated {
            list = list.child(note(t!(cx, "side-files-truncated", count = MAX_FILES)));
        }
        with_scrollbar(list, &state.scroll)
            .flex_1()
            .into_any_element()
    }

    fn render_preview(
        &self,
        path: &str,
        content: &Result<Preview, String>,
        dir: &Path,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let full = dir.join(path);
        let mentioned = full.clone();
        let header = div()
            .px(px(8.))
            .py(px(6.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_b_1()
            .border_color(theme::border())
            .child(
                div()
                    .id("preview-back")
                    .size(px(24.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_preview(cx);
                        cx.notify();
                    }))
                    .child(
                        svg()
                            .path("icons/arrow-left.svg")
                            .size(px(14.))
                            .text_color(theme::muted()),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::body())
                    .text_color(theme::text())
                    .child(path.to_owned()),
            )
            .child(
                div()
                    .id("preview-mention")
                    .flex_none()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(theme::small())
                    .text_color(theme::muted())
                    .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.mention_path(&mentioned, window, cx)
                    }))
                    .child(t!(cx, "side-files-mention")),
            )
            .child(
                div()
                    .id("preview-open")
                    .flex_none()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(theme::small())
                    .text_color(theme::muted())
                    .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                    .on_click(move |_, _, _| {
                        let _ = std::process::Command::new("open").arg(&full).spawn();
                    })
                    .child(t!(cx, "side-files-open")),
            );
        let body =
            match content {
                Err(reason) => note(reason.clone()).into_any_element(),
                Ok(Preview::Image(path)) => div()
                    .flex_1()
                    .min_h_0()
                    .p(px(12.))
                    .child(
                        img(path.clone())
                            .size_full()
                            .object_fit(ObjectFit::ScaleDown),
                    )
                    .into_any_element(),
                Ok(Preview::Markdown(text)) => with_scrollbar(
                    div()
                        .id("preview-markdown")
                        .track_scroll(&self.files.scroll)
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(px(12.))
                        .text_size(theme::heading())
                        .text_color(theme::text())
                        .child(crate::markdown::view(text)),
                    &self.files.scroll,
                )
                .flex_1()
                .into_any_element(),
                Ok(Preview::Text(lines, names)) => {
                    let width = lines.len().to_string().len();
                    let mut code = div()
                        .id("preview-body")
                        .track_scroll(&self.files.scroll)
                        .flex_1()
                        .min_h_0()
                        .overflow_scroll()
                        .py(px(6.))
                        .font_family(crate::settings::get(cx).font_family.clone())
                        .text_size(theme::small())
                        .flex()
                        .flex_col();
                    for (number, line) in lines.iter().enumerate() {
                        let styles = names
                            .as_ref()
                            .and_then(|names| names.get(number))
                            .map(|names| highlight::styles(names, cx))
                            .unwrap_or_default();
                        code =
                            code.child(
                                div()
                                    .flex()
                                    .whitespace_nowrap()
                                    .child(
                                        div()
                                            .flex_none()
                                            .px(px(8.))
                                            .text_color(theme::faint())
                                            .child(format!("{:>width$}", number + 1)),
                                    )
                                    .child(div().pr(px(12.)).text_color(theme::text()).child(
                                        StyledText::new(line.clone()).with_highlights(styles),
                                    )),
                            );
                    }
                    with_scrollbar(code, &self.files.scroll)
                        .flex_1()
                        .into_any_element()
                }
            };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .into_any_element()
    }

    // ----- Terminal -------------------------------------------------------------------

    /// Starts the active tab's side terminal, a login shell in its directory, if needed.
    pub(crate) fn ensure_side_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|index| self.tabs.get(index)) else {
            return;
        };
        let alive: HashSet<u64> = self.tabs.iter().map(|tab| tab.id).collect();
        self.side_terminals.retain(|id, _| alive.contains(id));
        if self.side_terminals.contains_key(&tab.id) {
            return;
        }
        let mut command = Command::login_shell();
        command.working_directory = Some(tab.cwd.clone());
        let id = tab.id;
        let view = cx.new(|cx| TerminalView::new(command, window, cx));
        self.side_terminals.insert(id, view);
    }

    pub(crate) fn render_terminal_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = self
            .active
            .and_then(|index| self.tabs.get(index))
            .and_then(|tab| self.side_terminals.get(&tab.id))
            .cloned();
        match view {
            Some(view) => div()
                .flex_1()
                .min_h_0()
                .pl(px(6.))
                .child(view)
                .into_any_element(),
            None => note(t!(cx, "ext-loading")).into_any_element(),
        }
    }

    /// The handle that resizes a side of the window: the session list by its right edge,
    /// or the side panel by its left one.
    pub(crate) fn render_resize_handle(
        &self,
        sessions: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = if sessions {
            self.sidebar_resizing
        } else {
            self.side_resizing
        };
        div()
            .id(if sessions {
                "sidebar-resize"
            } else {
                "side-resize"
            })
            .absolute()
            .map(|handle| {
                if sessions {
                    handle.right(px(-3.))
                } else {
                    handle.left(px(-3.))
                }
            })
            .top_0()
            .bottom_0()
            .w(px(6.))
            .cursor_col_resize()
            .hover(|style| style.bg(theme::accent().opacity(0.4)))
            .when(active, |handle| handle.bg(theme::accent().opacity(0.6)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if sessions {
                        this.sidebar_resizing = true;
                    } else {
                        this.side_resizing = true;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }
}

pub(crate) fn note(text: String) -> Div {
    div()
        .px(px(14.))
        .py(px(8.))
        .text_size(theme::body())
        .text_color(theme::faint())
        .child(text)
}

fn heading(text: String) -> Div {
    div()
        .px(px(6.))
        .pt(px(12.))
        .pb(px(4.))
        .text_size(theme::small())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::faint())
        .child(text)
}

/// Files under `dir`, relative and with `/` separators: Git's view (tracked and untracked,
/// ignored files left out) inside a repository, otherwise a walk that skips hidden and
/// build directories. Returns whether the list was cut.
pub(crate) fn list_files(dir: &Path) -> (Vec<String>, bool) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.quotepath=off",
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output();
    if let Ok(output) = output
        && output.status.success()
    {
        let mut paths: Vec<String> = output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect();
        paths.sort();
        paths.dedup();
        let truncated = paths.len() > MAX_FILES;
        paths.truncate(MAX_FILES);
        return (paths, truncated);
    }
    let mut paths = Vec::new();
    let mut stack = vec![(PathBuf::new(), 0usize)];
    while let Some((relative, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(dir.join(&relative)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || matches!(name.as_str(), "node_modules" | "target") {
                continue;
            }
            let path = relative.join(&name);
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                if depth < 8 {
                    stack.push((path, depth + 1));
                }
            } else {
                paths.push(path.to_string_lossy().replace('\\', "/"));
                if paths.len() > MAX_FILES {
                    paths.sort();
                    paths.truncate(MAX_FILES);
                    return (paths, true);
                }
            }
        }
    }
    paths.sort();
    (paths, false)
}

/// Groups file paths by directory: each directory's children, folders first, by name.
fn build_tree(paths: &[String]) -> Children {
    let mut children: HashMap<String, HashSet<(String, bool)>> = HashMap::new();
    for path in paths {
        let mut parent = String::new();
        let parts: Vec<&str> = path.split('/').collect();
        for (index, part) in parts.iter().enumerate() {
            let is_dir = index + 1 < parts.len();
            children
                .entry(parent.clone())
                .or_default()
                .insert(((*part).to_owned(), is_dir));
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(part);
        }
    }
    children
        .into_iter()
        .map(|(dir, entries)| {
            let mut entries: Vec<_> = entries.into_iter().collect();
            entries.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
            });
            (dir, entries)
        })
        .collect()
}

/// The rows to show: `(path, name, is_dir, depth)`, descending into expanded folders.
fn visible_rows(
    children: &Children,
    expanded: &HashSet<String>,
    dir: &str,
    depth: usize,
    rows: &mut Vec<(String, String, bool, usize)>,
) {
    let Some(entries) = children.get(dir) else {
        return;
    };
    for (name, is_dir) in entries {
        let path = if dir.is_empty() {
            name.clone()
        } else {
            format!("{dir}/{name}")
        };
        rows.push((path.clone(), name.clone(), *is_dir, depth));
        if *is_dir && expanded.contains(&path) {
            visible_rows(children, expanded, &path, depth + 1, rows);
        }
    }
}

/// Whether the pull request is open, merged or waiting for something, in one word or two.
fn pull_state(pull: &PullRequest, cx: &App) -> String {
    match (pull.state.as_str(), pull.draft, pull.review.as_str()) {
        ("MERGED", _, _) => t!(cx, "side-pr-merged"),
        ("CLOSED", _, _) => t!(cx, "side-pr-closed"),
        (_, true, _) => t!(cx, "side-pr-draft"),
        (_, _, "APPROVED") => t!(cx, "side-pr-approved"),
        (_, _, "CHANGES_REQUESTED") => t!(cx, "side-pr-changes-requested"),
        _ => t!(cx, "side-pr-open"),
    }
}

fn read_preview(path: &Path) -> Result<Loaded, String> {
    let meta = std::fs::metadata(path).map_err(|error| error.to_string())?;
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "ico" | "svg"
    ) {
        if meta.len() > MAX_IMAGE_BYTES {
            return Err(format!("{} MB", meta.len() / (1024 * 1024)));
        }
        return Ok(Loaded::Image(path.to_owned()));
    }
    if meta.len() > MAX_PREVIEW_BYTES {
        return Err(format!("{} KB", meta.len() / 1024));
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    if bytes.contains(&0) {
        return Err("binary".to_owned());
    }
    let text = String::from_utf8_lossy(&bytes);
    if matches!(extension.as_str(), "md" | "markdown") {
        return Ok(Loaded::Markdown(text.into_owned()));
    }
    let lines: Vec<String> = text
        .lines()
        .take(MAX_PREVIEW_LINES)
        .map(|line| line.replace('\t', "    "))
        .collect();
    // Highlighting a minified file takes long and helps nobody.
    let names = if lines.iter().all(|line| line.len() <= MAX_HIGHLIGHTED_LINE) {
        highlight::names(&path.to_string_lossy(), &lines.join("\n"))
    } else {
        None
    };
    Ok(Loaded::Text(lines, names))
}

#[cfg(test)]
mod tests {
    use super::{build_tree, visible_rows};
    use std::collections::HashSet;

    #[test]
    fn builds_and_walks_the_tree() {
        let paths = ["README.md", "src/lib.rs", "src/ui/view.rs", "Cargo.toml"].map(String::from);
        let tree = build_tree(&paths);
        let mut rows = Vec::new();
        visible_rows(&tree, &HashSet::new(), "", 0, &mut rows);
        let names: Vec<_> = rows.iter().map(|row| row.1.as_str()).collect();
        assert_eq!(names, ["src", "Cargo.toml", "README.md"]);
        let expanded: HashSet<String> = ["src".to_owned()].into();
        rows.clear();
        visible_rows(&tree, &expanded, "", 0, &mut rows);
        let paths: Vec<_> = rows.iter().map(|row| (row.0.as_str(), row.3)).collect();
        assert_eq!(
            paths,
            [
                ("src", 0),
                ("src/ui", 1),
                ("src/lib.rs", 1),
                ("Cargo.toml", 0),
                ("README.md", 0)
            ]
        );
    }
}
