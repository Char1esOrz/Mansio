//! Open a file of the project by name (⌘P).

use std::path::PathBuf;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat_view::match_files;
use crate::l10n::t;
use crate::side_panel::list_files;
use crate::theme;
use crate::ui::with_scrollbar;
use crate::workspace::{Overlay, SidePage, Workspace};

const ROWS: usize = 50;

pub(crate) struct FileFinder {
    dir: PathBuf,
    input: Entity<InputState>,
    /// The project's files, once listed.
    files: Option<Vec<String>>,
    matches: Vec<String>,
    selected: usize,
    scroll: ScrollHandle,
    _subscription: Subscription,
}

impl FileFinder {
    fn update(&mut self, cx: &App) {
        let query = self.input.read(cx).value().trim().to_owned();
        self.matches = match_files(self.files.as_deref().unwrap_or_default(), &query, ROWS);
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }
}

impl Workspace {
    /// Opens the finder, or closes it if it is open.
    pub(crate) fn toggle_file_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Files(_))) {
            self.dismiss_overlay(window, cx);
            return;
        }
        let Some(dir) = self.active_cwd() else {
            return;
        };
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!(cx, "file-finder-placeholder")));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if let Some(Overlay::Files(finder)) = &mut this.overlay {
                        finder.update(cx);
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => this.confirm_file(window, cx),
                _ => {}
            },
        );
        input.update(cx, |input, cx| input.focus(window, cx));
        self.overlay = Some(Overlay::Files(Box::new(FileFinder {
            dir: dir.clone(),
            input,
            files: None,
            matches: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            _subscription: subscription,
        })));
        let task = cx.background_spawn({
            let dir = dir.clone();
            async move { list_files(&dir).0 }
        });
        cx.spawn(async move |this, cx| {
            let files = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Overlay::Files(finder)) = &mut this.overlay
                    && finder.dir == dir
                {
                    finder.files = Some(files);
                    finder.update(cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn move_file(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(Overlay::Files(finder)) = &mut self.overlay
            && !finder.matches.is_empty()
        {
            let count = finder.matches.len() as isize;
            finder.selected = (finder.selected as isize + by).rem_euclid(count) as usize;
            finder.scroll.scroll_to_item(finder.selected);
            cx.notify();
        }
    }

    fn confirm_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Files(finder)) = &self.overlay else {
            return;
        };
        let Some(path) = finder.matches.get(finder.selected).cloned() else {
            return;
        };
        let dir = finder.dir.clone();
        self.dismiss_overlay(window, cx);
        self.open_side_page(SidePage::Files, window, cx);
        self.preview_file_in(dir, path, cx);
    }

    pub(crate) fn render_file_finder(
        &self,
        finder: &FileFinder,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut list = div()
            .id("file-finder-list")
            .track_scroll(&finder.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(6.))
            .flex()
            .flex_col();
        if finder.matches.is_empty() {
            let text = if finder.files.is_none() {
                t!(cx, "ext-loading")
            } else {
                t!(cx, "file-finder-none")
            };
            list = list.child(
                div()
                    .p(px(10.))
                    .text_size(theme::body())
                    .text_color(theme::faint())
                    .child(text),
            );
        }
        for (position, path) in finder.matches.iter().enumerate() {
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
            list = list.child(
                div()
                    .id(("file-finder-item", position))
                    .flex_none()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .text_size(theme::body())
                    .when(position == finder.selected, |row| row.bg(theme::selected()))
                    .when(position != finder.selected, |row| {
                        row.hover(|style| style.bg(theme::hover()))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(Overlay::Files(finder)) = &mut this.overlay {
                            finder.selected = position;
                        }
                        this.confirm_file(window, cx);
                    }))
                    .child(
                        div()
                            .flex_none()
                            .max_w(relative(0.6))
                            .truncate()
                            .text_color(theme::text())
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .child(folder.to_owned()),
                    ),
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
                    .child(Input::new(&finder.input)),
            )
            .child(with_scrollbar(list, &finder.scroll).flex_1())
            .into_any_element()
    }
}
