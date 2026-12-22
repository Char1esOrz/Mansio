//! Reviewing what changed between two code checkpoints: a list of files and the diff of
//! the selected one.

use std::rc::Rc;

use gpui_kit::component::diff::{
    Diff, DiffAnnotation, DiffFile, DiffLinePosition, DiffLineRange, DiffParseOptions, DiffSide,
    DiffState,
};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_snapshot::{ChangeKind, FileChange, Repo, Store};

use crate::l10n::t;
use crate::theme;
use crate::ui::with_scrollbar;
use crate::workspace::{Overlay, Workspace};

/// Diffs longer than this are cut, to keep the view responsive.
const MAX_DIFF_LINES: usize = 4000;

/// What a changes view compares.
#[derive(Clone, Debug)]
pub(crate) enum ChangeSource {
    /// Checkpoint `from` against checkpoint `to`, or the working directory now.
    Checkpoints {
        store: Store,
        from: String,
        to: Option<String>,
    },
    /// The user's repository: the working tree against the last commit.
    WorkTree(Repo),
}

impl ChangeSource {
    fn changes(&self) -> std::io::Result<Vec<FileChange>> {
        match self {
            Self::Checkpoints { store, from, to } => store.changes(from, to.as_deref()),
            Self::WorkTree(repo) => repo.changes(),
        }
    }

    fn file_diff(&self, path: &str) -> std::io::Result<String> {
        match self {
            Self::Checkpoints { store, from, to } => store.file_diff(from, to.as_deref(), path),
            Self::WorkTree(repo) => repo.file_diff(path),
        }
    }
}

pub(crate) struct ChangesView {
    pub title: String,
    source: ChangeSource,
    /// The file to select once the list is read.
    select: Option<String>,
    pub files: Option<Vec<FileChange>>,
    pub selected: usize,
    /// The selected file's diff, once read; `None` inside when it has no text changes.
    pub diff: Option<Option<Entity<DiffState>>>,
    pub truncated: bool,
    pub error: Option<String>,
    /// Increases with every request, so a slow answer for an older selection is dropped.
    request: u64,
    pub file_scroll: ScrollHandle,
    /// Notes on changed lines, to send to the agent together.
    pub comments: Vec<ReviewComment>,
    next_comment: usize,
}

/// What the diff needs to draw a note: its ID, number, box, text and whether it is open.
type NoteView = (
    ElementId,
    usize,
    Entity<TextareaState>,
    Option<String>,
    bool,
);

/// A note on some lines of a diff.
pub(crate) struct ReviewComment {
    id: usize,
    range: DiffLineRange,
    /// The lines the note is about, as they read.
    code: String,
    input: Entity<TextareaState>,
    /// What was saved; `None` until the note is first saved.
    text: Option<String>,
    editing: bool,
    _subscription: Subscription,
}

impl ReviewComment {
    fn element_id(&self) -> ElementId {
        ElementId::NamedInteger("review-comment".into(), self.id as u64)
    }

    /// `path:12` or `path:12-14`.
    fn location(&self) -> String {
        let (start, end) = (self.range.start(), self.range.end());
        if start == end {
            format!("{}:{start}", self.range.path())
        } else {
            format!("{}:{start}-{end}", self.range.path())
        }
    }
}

/// The message that hands notes to the agent: each note with its place and the lines
/// it is about.
pub(crate) fn review_message(
    intro: &str,
    removed: &str,
    notes: &[(String, bool, String, String)],
) -> String {
    let mut message = format!("{intro}\n");
    for (index, (location, is_removed, code, text)) in notes.iter().enumerate() {
        message.push_str(&format!("\n{}. {location}", index + 1));
        if *is_removed {
            message.push_str(&format!(" ({removed})"));
        }
        message.push('\n');
        if !code.trim().is_empty() {
            message.push_str("```\n");
            message.push_str(code.trim_end());
            message.push_str("\n```\n");
        }
        message.push_str(text.trim());
        message.push('\n');
    }
    message
}

/// Cuts a patch after `MAX_DIFF_LINES` lines and reads it into files for the viewer.
/// Returns whether it was cut.
pub(crate) fn parse_patch(text: &str) -> Result<(Vec<DiffFile>, bool), String> {
    let mut end = text.len();
    let mut truncated = false;
    if let Some((index, _)) = text.match_indices('\n').nth(MAX_DIFF_LINES) {
        end = index + 1;
        truncated = true;
    }
    let options = DiffParseOptions::new().truncated_hunks(truncated);
    DiffFile::parse_with(&text[..end], options)
        .map(|files| (files, truncated))
        .map_err(|error| error.to_string())
}

impl Workspace {
    /// Shows the changes from checkpoint `from` to checkpoint `to`, or to the working
    /// directory now.
    pub(crate) fn open_changes(
        &mut self,
        title: String,
        from: String,
        to: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self
            .active
            .and_then(|index| self.tabs.get(index))
            .and_then(|tab| tab.store.clone())
        else {
            return;
        };
        self.open_change_source(
            title,
            ChangeSource::Checkpoints { store, from, to },
            None,
            window,
            cx,
        );
    }

    /// Shows the changes `source` describes, selecting the file at `select` if given.
    pub(crate) fn open_change_source(
        &mut self,
        title: String,
        source: ChangeSource,
        select: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlay = Some(Overlay::Changes(Box::new(ChangesView {
            title,
            source: source.clone(),
            select,
            files: None,
            selected: 0,
            diff: None,
            truncated: false,
            error: None,
            request: 0,
            file_scroll: ScrollHandle::new(),
            comments: Vec::new(),
            next_comment: 0,
        })));
        window.focus(&self.focus_handle, cx);
        let task = cx.background_spawn(async move { source.changes() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(Overlay::Changes(view)) = &mut this.overlay else {
                    return;
                };
                match result {
                    Ok(files) => {
                        let index = view
                            .select
                            .take()
                            .and_then(|path| files.iter().position(|file| file.path == path))
                            .unwrap_or(0);
                        let has_files = !files.is_empty();
                        view.files = Some(files);
                        if has_files {
                            this.select_change(index, cx);
                        }
                    }
                    Err(error) => view.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn select_change(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(Overlay::Changes(view)) = &mut self.overlay else {
            return;
        };
        let Some(file) = view.files.as_ref().and_then(|files| files.get(index)) else {
            return;
        };
        view.selected = index;
        view.diff = None;
        view.truncated = false;
        view.request += 1;
        view.file_scroll.scroll_to_item(index);
        let request = view.request;
        let (source, path) = (view.source.clone(), file.path.clone());
        let task = cx.background_spawn(async move {
            source
                .file_diff(&path)
                .map_err(|error| error.to_string())
                .and_then(|text| parse_patch(&text))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(Overlay::Changes(view)) = &mut this.overlay else {
                    return;
                };
                if view.request != request {
                    return;
                }
                match result {
                    Ok((files, truncated)) => {
                        let changed = files.iter().any(|file| file.has_changes());
                        view.diff = Some(changed.then(|| {
                            cx.new(|cx| DiffState::new(files, cx).with_context_lines(Some(3)))
                        }));
                        view.truncated = truncated;
                    }
                    Err(error) => view.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Starts a note on `range`, under its last line.
    fn add_comment(&mut self, range: DiffLineRange, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Changes(view)) = &mut self.overlay else {
            return;
        };
        let Some(Some(state)) = &view.diff else {
            return;
        };
        let code = state
            .read(cx)
            .files()
            .iter()
            .filter(|file| file.path() == range.path())
            .flat_map(|file| file.source_lines())
            .filter(|(position, _)| {
                position.side() == range.side()
                    && (range.start()..=range.end()).contains(&position.line())
            })
            .map(|(_, text)| text.trim_end_matches(['\n', '\r']).to_owned())
            .collect::<Vec<_>>()
            .join("\n");
        state.update(cx, |state, cx| state.set_selected_lines(None, cx));
        let id = view.next_comment;
        view.next_comment += 1;
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder(t!(cx, "review-comment-placeholder"))
        });
        input.update(cx, |state, cx| state.set_submit_on_enter(true, cx));
        let subscription = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = event {
                this.save_comment(id, window, cx);
            }
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        view.comments.push(ReviewComment {
            id,
            range,
            code,
            input,
            text: None,
            editing: true,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn comment_mut(&mut self, id: usize) -> Option<&mut ReviewComment> {
        let Some(Overlay::Changes(view)) = &mut self.overlay else {
            return None;
        };
        view.comments.iter_mut().find(|comment| comment.id == id)
    }

    fn remove_comment(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Overlay::Changes(view)) = &mut self.overlay {
            view.comments.retain(|comment| comment.id != id);
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn save_comment(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(comment) = self.comment_mut(id) else {
            return;
        };
        let text = comment.input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            self.remove_comment(id, window, cx);
            return;
        }
        comment.text = Some(text);
        comment.editing = false;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Leaves editing: a note never saved goes away, a saved one keeps its text.
    pub(crate) fn cancel_comment(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(comment) = self.comment_mut(id) else {
            return;
        };
        let Some(text) = comment.text.clone() else {
            self.remove_comment(id, window, cx);
            return;
        };
        comment.editing = false;
        let input = comment.input.clone();
        input.update(cx, |state, cx| state.set_value(text, window, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn edit_comment(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(comment) = self.comment_mut(id) else {
            return;
        };
        comment.editing = true;
        let input = comment.input.clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// The note being written in a focused box, if any.
    pub(crate) fn focused_comment(&self, window: &Window, cx: &App) -> Option<usize> {
        let Some(Overlay::Changes(view)) = &self.overlay else {
            return None;
        };
        view.comments
            .iter()
            .find(|comment| {
                comment.editing && comment.input.read(cx).focus_handle(cx).is_focused(window)
            })
            .map(|comment| comment.id)
    }

    /// Puts the saved notes in the active tab's message box, to be read and sent.
    fn send_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Changes(view)) = &self.overlay else {
            return;
        };
        let notes: Vec<(String, bool, String, String)> = view
            .comments
            .iter()
            .filter_map(|comment| {
                let text = comment.text.clone()?;
                Some((
                    comment.location(),
                    comment.range.side() == DiffSide::Original,
                    comment.code.clone(),
                    text,
                ))
            })
            .collect();
        if notes.is_empty() {
            return;
        }
        let message = review_message(
            &t!(cx, "review-message-intro"),
            &t!(cx, "review-removed-lines"),
            &notes,
        );
        self.overlay = None;
        self.put_in_composer(message, window, cx);
    }

    pub(crate) fn move_change(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(Overlay::Changes(view)) = &self.overlay else {
            return;
        };
        let count = view.files.as_ref().map_or(0, Vec::len);
        if count == 0 {
            return;
        }
        let next = (view.selected as isize + delta).clamp(0, count as isize - 1) as usize;
        if next != view.selected {
            self.select_change(next, cx);
        }
    }

    pub(crate) fn render_changes(
        &self,
        view: &ChangesView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let files = view.files.as_deref();
        let (added, removed) = files
            .unwrap_or_default()
            .iter()
            .filter_map(|file| file.lines)
            .fold((0, 0), |(a, r), (fa, fr)| (a + fa, r + fr));
        let summary = match files {
            None => t!(cx, "changes-loading"),
            Some(files) => t!(cx, "changes-summary", count = files.len()),
        };

        let header = div()
            .flex_none()
            .px(px(16.))
            .py(px(12.))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_b_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::title())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(view.title.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .text_size(theme::small())
                            .text_color(theme::muted())
                            .child(summary)
                            .when(files.is_some_and(|files| !files.is_empty()), |row| {
                                row.child(
                                    div()
                                        .text_color(theme::success())
                                        .child(format!("+{added}")),
                                )
                                .child(
                                    div()
                                        .text_color(theme::danger())
                                        .child(format!("−{removed}")),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(theme::small())
                    .text_color(theme::faint())
                    .child(t!(cx, "changes-hint")),
            );

        let body: AnyElement = if let Some(error) = &view.error {
            div()
                .p(px(16.))
                .text_size(theme::body())
                .text_color(theme::danger())
                .child(t!(cx, "changes-failed", error = error.clone()))
                .into_any_element()
        } else if files.is_some_and(|files| files.is_empty()) {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(theme::heading())
                .text_color(theme::muted())
                .child(t!(cx, "changes-none"))
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(self.render_change_list(view, cx))
                .child(self.render_diff(view, cx))
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
    }

    fn render_change_list(&self, view: &ChangesView, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("change-list")
            .track_scroll(&view.file_scroll)
            .flex_1()
            .overflow_y_scroll()
            .py(px(6.))
            .border_r_1()
            .border_color(theme::border());
        for (index, file) in view.files.as_deref().unwrap_or_default().iter().enumerate() {
            let selected = index == view.selected;
            let (mark, color) = match file.kind {
                ChangeKind::Added => ("A", theme::success()),
                ChangeKind::Deleted => ("D", theme::danger()),
                ChangeKind::Modified => ("M", theme::warning()),
            };
            let (directory, name) = match file.path.rsplit_once('/') {
                Some((directory, name)) => (directory.to_owned(), name.to_owned()),
                None => (String::new(), file.path.clone()),
            };
            list = list.child(
                div()
                    .id(("change", index))
                    .mx(px(6.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(theme::selected()))
                    .when(!selected, |row| row.hover(|style| style.bg(theme::hover())))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_change(index, cx)))
                    .child(
                        div()
                            .flex_none()
                            .w(px(12.))
                            .text_size(theme::small())
                            .font_weight(FontWeight::BOLD)
                            .text_color(color)
                            .child(mark),
                    )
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
                                    .child(name),
                            )
                            .when(!directory.is_empty(), |column| {
                                column.child(
                                    div()
                                        .truncate()
                                        .text_size(theme::caption())
                                        .text_color(theme::faint())
                                        .child(directory),
                                )
                            }),
                    )
                    .when_some(file.lines, |row, (added, removed)| {
                        row.child(
                            div()
                                .flex_none()
                                .flex()
                                .gap(px(4.))
                                .text_size(theme::caption())
                                .when(added > 0, |counts| {
                                    counts.child(
                                        div()
                                            .text_color(theme::success())
                                            .child(format!("+{added}")),
                                    )
                                })
                                .when(removed > 0, |counts| {
                                    counts.child(
                                        div()
                                            .text_color(theme::danger())
                                            .child(format!("−{removed}")),
                                    )
                                }),
                        )
                    }),
            );
        }
        with_scrollbar(list, &view.file_scroll)
            .w(px(280.))
            .flex_none()
            .h_full()
    }

    fn render_diff(&self, view: &ChangesView, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .text_size(theme::body())
            .bg(theme::surface());
        let message = |text: String| {
            div()
                .p(px(16.))
                .text_color(theme::faint())
                .child(text)
                .into_any_element()
        };
        let content = match &view.diff {
            None => message(t!(cx, "changes-loading")),
            Some(None) => message(t!(cx, "changes-no-text")),
            Some(Some(state)) => {
                let workspace = cx.entity().downgrade();
                let add = workspace.clone();
                let notes: Rc<Vec<NoteView>> = Rc::new(
                    view.comments
                        .iter()
                        .map(|comment| {
                            (
                                comment.element_id(),
                                comment.id,
                                comment.input.clone(),
                                comment.text.clone(),
                                comment.editing,
                            )
                        })
                        .collect(),
                );
                let annotations: Vec<DiffAnnotation> = view
                    .comments
                    .iter()
                    .map(|comment| {
                        DiffAnnotation::line(
                            comment.element_id(),
                            DiffLinePosition::new(
                                comment.range.path().clone(),
                                comment.range.end_side(),
                                comment.range.end(),
                            ),
                        )
                    })
                    .collect();
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        Diff::new(state)
                            .size_full()
                            .line_number(true)
                            .syntax_highlight(true)
                            .header_visible(false)
                            .font_family(crate::settings::get(cx).font_family.clone())
                            .annotations(annotations)
                            .on_add_annotation(move |range, window, cx| {
                                let range = range.clone();
                                let _ =
                                    add.update(cx, |this, cx| this.add_comment(range, window, cx));
                            })
                            .render_annotation(move |annotation, _window, cx| {
                                let note = notes.iter().find(|note| &note.0 == annotation.id());
                                match note {
                                    Some((_, id, input, text, editing)) => render_comment(
                                        *id,
                                        input,
                                        text.as_deref(),
                                        *editing,
                                        workspace.clone(),
                                        cx,
                                    ),
                                    None => div().into_any_element(),
                                }
                            }),
                    )
                    .into_any_element()
            }
        };
        let saved = view
            .comments
            .iter()
            .filter(|comment| comment.text.is_some())
            .count();
        let body = body.when(saved > 0, |body| {
            body.child(
                div()
                    .flex_none()
                    .px(px(12.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme::border())
                    .bg(theme::elevated())
                    .child(
                        svg()
                            .path("icons/message-square.svg")
                            .size(px(14.))
                            .text_color(theme::accent()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme::body())
                            .text_color(theme::text())
                            .child(t!(cx, "review-comments-count", count = saved)),
                    )
                    .child(
                        crate::ui::button("review-clear", t!(cx, "review-clear")).on_click(
                            cx.listener(|this, _, window, cx| {
                                if let Some(Overlay::Changes(view)) = &mut this.overlay {
                                    view.comments.clear();
                                }
                                window.focus(&this.focus_handle, cx);
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        crate::ui::primary_button("review-send", t!(cx, "review-send")).on_click(
                            cx.listener(|this, _, window, cx| this.send_comments(window, cx)),
                        ),
                    ),
            )
        });
        body.child(content).when(view.truncated, |body| {
            body.child(
                div()
                    .flex_none()
                    .p(px(12.))
                    .text_color(theme::faint())
                    .child(t!(cx, "changes-truncated", count = MAX_DIFF_LINES)),
            )
        })
    }
}

/// A note under its lines: a box while it is written, its text after.
fn render_comment(
    id: usize,
    input: &Entity<TextareaState>,
    text: Option<&str>,
    editing: bool,
    workspace: WeakEntity<Workspace>,
    cx: &mut App,
) -> AnyElement {
    let card = div()
        .mx(px(12.))
        .my(px(6.))
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::accent().opacity(0.5))
        .bg(theme::elevated())
        .flex()
        .flex_col()
        .gap(px(8.))
        .text_size(theme::body());
    let act = move |f: fn(&mut Workspace, usize, &mut Window, &mut Context<Workspace>)| {
        let workspace = workspace.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let _ = workspace.update(cx, |this, cx| f(this, id, window, cx));
        }
    };
    if editing {
        card.child(Textarea::new(input))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.))
                    .child(
                        crate::ui::button(("comment-cancel", id), t!(cx, "review-cancel"))
                            .on_click(act(Workspace::cancel_comment)),
                    )
                    .child(
                        crate::ui::primary_button(("comment-save", id), t!(cx, "review-save"))
                            .on_click(act(Workspace::save_comment)),
                    ),
            )
            .into_any_element()
    } else {
        card.child(
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .child(
                    svg()
                        .path("icons/message-square.svg")
                        .flex_none()
                        .mt(px(2.))
                        .size(px(13.))
                        .text_color(theme::accent()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme::text())
                        .child(text.unwrap_or_default().to_owned()),
                )
                .child(
                    crate::ui::button(("comment-edit", id), t!(cx, "review-edit"))
                        .on_click(act(Workspace::edit_comment)),
                )
                .child(
                    crate::ui::button(("comment-delete", id), t!(cx, "review-delete"))
                        .on_click(act(Workspace::remove_comment)),
                ),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::parse_patch;

    #[test]
    fn reads_and_cuts_patches() {
        let text = "diff --git a/a.txt b/a.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -3,3 +3,3 @@ fn main\n same\n-old\n+new\n same\n";
        let (files, truncated) = parse_patch(text).unwrap();
        assert!(!truncated);
        assert_eq!((files[0].additions(), files[0].deletions()), (1, 1));
        let long = format!(
            "--- a/b.txt\n+++ b/b.txt\n@@ -1,0 +1,5000 @@\n{}",
            "+x\n".repeat(5000)
        );
        let (files, truncated) = parse_patch(&long).unwrap();
        assert!(truncated);
        assert!(files[0].additions() < 5000);
    }

    #[test]
    fn writes_the_review_message() {
        let notes = vec![
            (
                "src/a.rs:3".to_owned(),
                false,
                "let x = 1;".to_owned(),
                "Name it.".to_owned(),
            ),
            (
                "src/b.rs:7-8".to_owned(),
                true,
                String::new(),
                "Keep this.".to_owned(),
            ),
        ];
        let message = super::review_message("Please address:", "removed lines", &notes);
        assert_eq!(
            message,
            "Please address:\n\n1. src/a.rs:3\n```\nlet x = 1;\n```\nName it.\n\n2. src/b.rs:7-8 (removed lines)\nKeep this.\n"
        );
    }
}
