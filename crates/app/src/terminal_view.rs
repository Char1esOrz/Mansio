//! A GPUI view that renders a [`mansio_term::Terminal`] and routes input to it.
//!
//! Input follows the macOS model GPUI implements:
//!
//! - Special keys and Ctrl/Option/Command combinations arrive in `on_key_down` and are
//!   encoded into escape sequences.
//! - Printable text, including text composed with an input method, arrives through the
//!   [`EntityInputHandler`] implementation. While an IME is composing, the marked text is
//!   drawn at the cursor and nothing is sent to the program until it is committed.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_term::{
    Command, CursorStyle as TermCursor, KeyInput, Link, Palette, SelectionKind, Snapshot,
    Style as CellStyle, Terminal, TerminalEvent, TerminalSize,
};

use crate::l10n::t;
use crate::limits_view::UsagePage;
use crate::side_panel::DraggedPath;
use crate::theme;
use crate::ui::button;

actions!(terminal, [Copy, Paste, SendTab, SendBackTab]);

const KEY_CONTEXT: &str = "Terminal";
const LINE_HEIGHT_FACTOR: f32 = 1.3;
const PADDING: f32 = 8.0;

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-c", Copy, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-v", Paste, Some(KEY_CONTEXT)),
        // The window root binds Tab to focus navigation; inside a terminal, Tab belongs
        // to the program (shell completion, agent UIs).
        KeyBinding::new("tab", SendTab, Some(KEY_CONTEXT)),
        KeyBinding::new("shift-tab", SendBackTab, Some(KEY_CONTEXT)),
    ]);
}

/// Where the grid was last laid out, for converting mouse positions and placing the IME.
#[derive(Clone, Copy, Debug)]
struct GridLayout {
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    columns: usize,
    rows: usize,
}

impl GridLayout {
    /// The cell under `position`, and whether the position is in the cell's right half.
    fn cell_at(&self, position: Point<Pixels>) -> (usize, usize, bool) {
        let x = (position.x - self.origin.x).as_f32().max(0.) / self.cell.width.as_f32();
        let y = (position.y - self.origin.y).as_f32().max(0.) / self.cell.height.as_f32();
        let column = (x as usize).min(self.columns.saturating_sub(1));
        let row = (y as usize).min(self.rows.saturating_sub(1));
        (column, row, x.fract() >= 0.5)
    }

    fn bounds(&self) -> Bounds<Pixels> {
        Bounds::new(
            self.origin,
            size(
                self.cell.width * self.columns as f32,
                self.cell.height * self.rows as f32,
            ),
        )
    }

    fn cell_bounds(&self, column: usize, row: usize, width_in_cells: usize) -> Bounds<Pixels> {
        Bounds::new(
            point(
                self.origin.x + self.cell.width * column as f32,
                self.origin.y + self.cell.height * row as f32,
            ),
            size(self.cell.width * width_in_cells as f32, self.cell.height),
        )
    }
}

/// What happened in a terminal, for the workspace to track activity and status.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminalViewEvent {
    /// The program wrote output.
    Output,
    Bell,
    Title(String),
    Exited(Option<i32>),
    /// The user pressed Return in the terminal.
    Submitted,
    /// The built-in agy tab entered /usage. The response belongs to this opening.
    AgyUsage(u64),
    /// Files were dropped on the terminal; their paths are typed in.
    FilesDropped,
}

/// The size of a terminal that is not on screen.
const HIDDEN_SIZE: TerminalSize = TerminalSize {
    columns: 120,
    rows: 50,
    cell_width: 8,
    cell_height: 17,
};

/// Only inspect output briefly after Return, or while the page is open.
/// Do not intercept typing, send keys, or restart the session.
#[derive(Default)]
struct UsageWatch {
    until: Option<Instant>,
    page: Option<UsagePage>,
    generation: u64,
}

impl UsageWatch {
    fn refresh(&mut self) -> u64 {
        self.generation += 1;
        self.page = Some(UsagePage::Loading);
        self.generation
    }

    fn observe(&mut self, screen: impl FnOnce() -> Vec<String>) -> Option<u64> {
        if self.page.is_none() && self.until.is_none_or(|t| Instant::now() >= t) {
            return None;
        }
        if !mansio_agy::shows_usage(&screen()) {
            self.page = None;
            return None;
        }
        self.until = None;
        self.page.is_none().then(|| self.refresh())
    }

    fn complete(&mut self, generation: u64, page: UsagePage) {
        if self.generation == generation && matches!(self.page, Some(UsagePage::Loading)) {
            self.page = Some(page);
        }
    }
}

pub struct TerminalView {
    usage: Option<UsageWatch>,
    terminal: Option<Terminal>,
    palette: Palette,
    focus_handle: FocusHandle,
    /// Text being composed by an input method, not yet sent to the program.
    marked_text: Option<String>,
    layout: Option<GridLayout>,
    /// Where the cursor was last drawn: `(column, row)`.
    cursor_cell: Option<(usize, usize)>,
    status: Option<String>,
    exited: bool,
    selecting: bool,
    /// The link under the pointer while ⌘ is held.
    link: Option<Link>,
    scroll_remainder: f32,
    _events: Option<Task<()>>,
    /// Blink phase of the cursor; true while it is shown.
    blink_visible: bool,
    /// Last keystroke or output; the cursor stays solid for a moment after it.
    last_activity: Instant,
    _blink: Task<()>,
}

/// How often a blinking cursor toggles.
const BLINK_INTERVAL: Duration = Duration::from_millis(530);

impl TerminalView {
    pub fn new(command: Command, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let palette = crate::theme::terminal_palette(cx);
        let scrollback = crate::settings::get(cx).scrollback();

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<TerminalEvent>();
        let spawned = Terminal::spawn(
            &command,
            HIDDEN_SIZE,
            palette.clone(),
            scrollback,
            move |event| {
                let _ = tx.unbounded_send(event);
            },
        );

        let (terminal, status, events) = match spawned {
            Ok(terminal) => {
                let task = cx.spawn_in(window, async move |this, cx| {
                    while let Some(first) = rx.next().await {
                        // Coalesce bursts of output into one update.
                        let mut events = vec![first];
                        while let Ok(event) = rx.try_recv() {
                            events.push(event);
                        }
                        let updated = this.update_in(cx, |view, window, cx| {
                            view.handle_events(events, window, cx)
                        });
                        if updated.is_err() {
                            break;
                        }
                    }
                });
                (Some(terminal), None, Some(task))
            }
            Err(error) => {
                let program = command.program.clone().unwrap_or_default();
                log::error!("failed to start {program}: {error}");
                let message = t!(
                    cx,
                    "terminal-spawn-failed",
                    program = program,
                    error = error.to_string()
                );
                (None, Some(message), None)
            }
        };

        Self {
            usage: None,
            terminal,
            palette,
            focus_handle,
            marked_text: None,
            layout: None,
            cursor_cell: None,
            exited: status.is_some(),
            status,
            selecting: false,
            link: None,
            scroll_remainder: 0.,
            _events: events,
            blink_visible: true,
            last_activity: Instant::now(),
            _blink: cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(BLINK_INTERVAL).await;
                    let alive = this.update_in(cx, |view, window, cx| {
                        let blink = crate::settings::get(cx).cursor_blink;
                        let focused = view.focus_handle.is_focused(window);
                        let visible = !blink
                            || !focused
                            || view.last_activity.elapsed() < BLINK_INTERVAL
                            || !view.blink_visible;
                        if visible != view.blink_visible {
                            view.blink_visible = visible;
                            cx.notify();
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            }),
        }
    }

    pub(crate) fn watch_agy_usage(&mut self) {
        self.usage = Some(UsageWatch::default());
    }

    pub(crate) fn receive_usage(
        &mut self,
        generation: u64,
        page: UsagePage,
        cx: &mut Context<Self>,
    ) {
        if let Some(usage) = &mut self.usage {
            usage.complete(generation, page);
            cx.notify();
        }
    }

    fn submitted(&mut self, cx: &mut Context<Self>) {
        if let Some(usage) = &mut self.usage {
            usage.until = Some(Instant::now() + Duration::from_secs(3));
        }
        cx.emit(TerminalViewEvent::Submitted);
    }

    fn handle_events(
        &mut self,
        events: Vec<TerminalEvent>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_activity = Instant::now();
        self.blink_visible = true;
        let mut output = false;
        for event in events {
            match event {
                TerminalEvent::Wakeup => {
                    // The text under the pointer may be another now.
                    self.link = None;
                    output = true
                }
                TerminalEvent::Bell => cx.emit(TerminalViewEvent::Bell),
                TerminalEvent::Title(title) => cx.emit(TerminalViewEvent::Title(title)),
                TerminalEvent::ResetTitle => cx.emit(TerminalViewEvent::Title(String::new())),
                TerminalEvent::CopyToClipboard(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text))
                }
                TerminalEvent::Exited(code) => {
                    self.exited = true;
                    let shown = code.map_or_else(|| "unknown".to_owned(), |code| code.to_string());
                    self.status = Some(t!(cx, "terminal-exited", code = shown));
                    cx.emit(TerminalViewEvent::Exited(code));
                }
            }
        }
        if self.exited {
            self.usage = None;
        } else if output
            && let (Some(usage), Some(terminal)) = (&mut self.usage, &self.terminal)
            && let Some(generation) = usage.observe(|| terminal.handle().screen())
        {
            cx.emit(TerminalViewEvent::AgyUsage(generation));
        }
        if output {
            cx.emit(TerminalViewEvent::Output);
        }
        cx.notify();
    }

    /// Finds text on the screen and in the history. An empty query ends the search.
    pub fn find(
        &mut self,
        query: &str,
        step: mansio_term::Step,
        cx: &mut Context<Self>,
    ) -> mansio_term::Found {
        let found = self
            .terminal
            .as_ref()
            .map(|terminal| terminal.find(query, step))
            .unwrap_or_default();
        cx.notify();
        found
    }

    pub fn has_exited(&self) -> bool {
        self.exited
    }

    /// Reads and types into the terminal from elsewhere; `None` if the program did not start.
    pub fn handle(&self) -> Option<mansio_term::Handle> {
        self.terminal.as_ref().map(Terminal::handle)
    }

    /// Why the program did not start.
    pub fn problem(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// Gives a terminal that is not on screen a usual size, so that the program draws its
    /// whole interface.
    pub fn rest(&mut self) {
        if let Some(terminal) = &mut self.terminal {
            terminal.resize(HIDDEN_SIZE);
        }
    }

    /// Writes raw bytes to the program, as if typed.
    pub fn send_bytes(&self, bytes: impl Into<std::borrow::Cow<'static, [u8]>>) {
        if let Some(terminal) = &self.terminal {
            terminal.write(bytes);
        }
    }

    /// Sends text as a paste (bracketed when the program asks for it), then Return.
    pub fn submit_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(terminal) = &self.terminal else {
            return;
        };
        if self.exited {
            return;
        }
        terminal.paste(text);
        self.submitted(cx);
        // Some TUIs treat a Return that arrives in the same read as the paste as part of it.
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(60))
                .await;
            let _ = this.update(cx, |view, _| view.send_bytes(b"\r"));
        })
        .detach();
    }

    /// Sends byte sequences one after another with a pause between them, for key
    /// sequences that programs must see as separate key presses.
    pub fn send_sequence(
        &mut self,
        parts: Vec<std::borrow::Cow<'static, [u8]>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            for (index, part) in parts.into_iter().enumerate() {
                if index > 0 {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(150))
                        .await;
                }
                if this.update(cx, |view, _| view.send_bytes(part)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.last_activity = Instant::now();
        self.blink_visible = true;
        let Some(terminal) = &self.terminal else {
            return;
        };
        if self.marked_text.is_some() {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let input = KeyInput {
            key: &keystroke.key,
            ctrl: modifiers.control,
            alt: modifiers.alt,
            shift: modifiers.shift,
            cmd: modifiers.platform,
        };
        if terminal.key(input) {
            terminal.clear_selection();
            if keystroke.key == "enter" && !modifiers.modified() {
                self.submitted(cx);
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let (Some(terminal), Some(layout)) = (&self.terminal, self.layout) else {
            return;
        };
        let (column, row, right_half) = layout.cell_at(event.position);
        if event.modifiers.platform {
            if let Some(link) = terminal.link_at(column, row) {
                crate::markdown::open_link(&link.uri, window, cx);
            }
            return;
        }
        let kind = match event.click_count {
            2 => SelectionKind::Word,
            n if n >= 3 => SelectionKind::Line,
            _ => SelectionKind::Simple,
        };
        terminal.start_selection(column, row, right_half, kind);
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            self.show_link(event.position, event.modifiers, cx);
            return;
        }
        let (Some(terminal), Some(layout)) = (&self.terminal, self.layout) else {
            return;
        };
        let (column, row, right_half) = layout.cell_at(event.position);
        terminal.update_selection(column, row, right_half);
        cx.notify();
    }

    /// Marks the link under the pointer while ⌘ is held.
    fn show_link(&mut self, position: Point<Pixels>, modifiers: Modifiers, cx: &mut Context<Self>) {
        let link = self
            .layout
            .filter(|layout| modifiers.platform && layout.bounds().contains(&position))
            .zip(self.terminal.as_ref())
            .and_then(|(layout, terminal)| {
                let (column, row, _) = layout.cell_at(position);
                terminal.link_at(column, row)
            });
        if link != self.link {
            self.link = link;
            cx.notify();
        }
    }

    /// Types the paths of dropped files, as Terminal does.
    fn drop_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let text = paths
            .iter()
            .filter_map(|path| typed_path(path))
            .map(|path| path + " ")
            .collect::<String>();
        if let Some(terminal) = self.terminal.as_ref().filter(|_| !text.is_empty()) {
            terminal.paste(&text);
        }
        window.focus(&self.focus_handle, cx);
        cx.emit(TerminalViewEvent::FilesDropped);
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.selecting = false;
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let (Some(terminal), Some(layout)) = (&self.terminal, self.layout) else {
            return;
        };
        let delta = event.delta.pixel_delta(layout.cell.height).y.as_f32();
        self.scroll_remainder += delta / layout.cell.height.as_f32();
        let lines = self.scroll_remainder.trunc();
        self.scroll_remainder -= lines;
        if lines != 0. {
            let (column, row, _) = layout.cell_at(event.position);
            terminal.scroll_wheel(lines as i32, column, row);
            cx.notify();
        }
    }

    fn copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.terminal.as_ref().and_then(Terminal::selection_text) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &Paste, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = &self.terminal else {
            return;
        };
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            terminal.paste(&text);
        }
    }

    fn send_tab(&mut self, _: &SendTab, _window: &mut Window, _cx: &mut Context<Self>) {
        self.send_key(KeyInput {
            key: "tab",
            ..Default::default()
        });
    }

    fn send_back_tab(&mut self, _: &SendBackTab, _window: &mut Window, _cx: &mut Context<Self>) {
        self.send_key(KeyInput {
            key: "tab",
            shift: true,
            ..Default::default()
        });
    }

    fn send_key(&self, input: KeyInput<'_>) {
        if let Some(terminal) = &self.terminal {
            terminal.key(input);
        }
    }

    fn marked_len_utf16(&self) -> usize {
        self.marked_text
            .as_deref()
            .map_or(0, |text| text.encode_utf16().count())
    }
}

impl EventEmitter<TerminalViewEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = to_hsla(self.palette.background);
        let foreground = to_hsla(self.palette.foreground);
        div()
            .id("terminal")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .cursor(if self.link.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            })
            .relative()
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(theme::hover()))
            .drag_over::<DraggedPath>(|style, _, _, _| style.bg(theme::hover()))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_paths(paths.paths(), window, cx)
            }))
            .on_drop(cx.listener(|this, path: &DraggedPath, window, cx| {
                this.drop_paths(std::slice::from_ref(&path.0), window, cx)
            }))
            .on_modifiers_changed(
                cx.listener(|this, event: &ModifiersChangedEvent, window, cx| {
                    this.show_link(window.mouse_position(), event.modifiers, cx)
                }),
            )
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::send_tab))
            .on_action(cx.listener(Self::send_back_tab))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(
                div()
                    .flex_1()
                    .p(px(PADDING))
                    .child(TerminalElement { view: cx.entity() }),
            )
            // Where the link leads: a program can mark any text as one.
            .when_some(self.link.as_ref(), |this, link| {
                this.child(
                    div()
                        .absolute()
                        .bottom(px(6.))
                        .left(px(6.))
                        .max_w(relative(0.9))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::elevated())
                        .text_size(theme::small())
                        .text_color(theme::muted())
                        .truncate()
                        .child(link.uri.clone()),
                )
            })
            .when_some(
                self.usage
                    .as_ref()
                    .and_then(|u| u.page.as_ref())
                    .filter(|page| !matches!(page, UsagePage::Native)),
                |this, page| {
                    this.child(
                        div()
                            .id("agy-current-usage")
                            .absolute()
                            .inset_0()
                            .occlude()
                            .bg(theme::surface())
                            .cursor_default()
                            .p(px(16.))
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_move(|_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(theme::heading())
                                            .text_color(theme::text())
                                            .child(t!(cx, "agy-current-usage")),
                                    )
                                    .when(!matches!(page, UsagePage::Loading), |row| {
                                        row.child(
                                            button("refresh-usage", t!(cx, "limits-refresh"))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(usage) = &mut this.usage {
                                                        cx.emit(TerminalViewEvent::AgyUsage(
                                                            usage.refresh(),
                                                        ));
                                                        cx.notify();
                                                    }
                                                })),
                                        )
                                    })
                                    .child(
                                        button("original-usage", t!(cx, "agy-native-usage"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(usage) = &mut this.usage {
                                                    usage.page = Some(UsagePage::Native);
                                                    cx.notify();
                                                }
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .id("agy-usage-body")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .child(page.render(cx)),
                            )
                            .child(
                                div()
                                    .text_size(theme::small())
                                    .text_color(theme::muted())
                                    .child(t!(cx, "agy-usage-source")),
                            ),
                    )
                },
            )
            .when_some(self.status.clone(), |this, status| {
                this.child(
                    div()
                        .px(px(PADDING + 4.))
                        .py(px(6.))
                        .border_t_1()
                        .border_color(foreground.opacity(0.15))
                        .text_color(foreground.opacity(0.7))
                        .text_size(theme::body())
                        .child(status),
                )
            })
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let marked = self.marked_text.as_deref().unwrap_or("");
        let units: Vec<u16> = marked.encode_utf16().collect();
        let range = range_utf16.start.min(units.len())..range_utf16.end.min(units.len());
        adjusted_range.replace(range.clone());
        Some(String::from_utf16_lossy(&units[range]))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked_len_utf16();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_text
            .as_ref()
            .map(|_| 0..self.marked_len_utf16())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked_text = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked_text = None;
        if let Some(terminal) = &self.terminal {
            terminal.clear_selection();
            terminal.write_text(text);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked_text = (!new_text.is_empty()).then(|| new_text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The IME candidate window is placed relative to the cursor.
        let layout = self.layout?;
        let (column, row) = self.cursor_cell.unwrap_or((0, 0));
        Some(layout.cell_bounds(column, row, 1))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.marked_len_utf16())
    }

    fn set_selected_text_range(
        &mut self,
        _range_utf16: Range<usize>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.terminal.is_some()
    }
}

/// Wraps GPUI's element input handler to disable macOS press-and-hold, so held keys
/// repeat as in any terminal instead of opening the accent picker.
struct TerminalInputHandler(ElementInputHandler<TerminalView>);

impl InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        self.0
            .selected_text_range(ignore_disabled_input, window, cx)
    }
    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.0.marked_text_range(window, cx)
    }
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        self.0.text_for_range(range, adjusted, window, cx)
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.replace_text_in_range(range, text, window, cx)
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .replace_and_mark_text_in_range(range, text, selected, window, cx)
    }
    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.0.unmark_text(window, cx)
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.0.bounds_for_range(range, window, cx)
    }
    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Bounds<Pixels>> {
        self.0.selection_bounds_for_range(range, window, cx)
    }
    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        self.0.character_index_for_point(point, window, cx)
    }
    fn set_selected_text_range(&mut self, range: Range<usize>, window: &mut Window, cx: &mut App) {
        self.0.set_selected_text_range(range, window, cx)
    }
    fn element_bounds(&mut self, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        self.0.element_bounds(window, cx)
    }
    fn text_length_utf16(&mut self, window: &mut Window, cx: &mut App) -> Option<usize> {
        self.0.text_length_utf16(window, cx)
    }
    fn accepts_text_input(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.0.accepts_text_input(window, cx)
    }
    fn prefers_ime_for_printable_keys(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.0.prefers_ime_for_printable_keys(window, cx)
    }
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }
}

/// Paints the terminal grid.
struct TerminalElement {
    view: Entity<TerminalView>,
}

struct TextSegment {
    origin: Point<Pixels>,
    line: ShapedLine,
}

struct Frame {
    line_height: Pixels,
    /// Backgrounds and the block cursor, painted below text.
    under: Vec<PaintQuad>,
    text: Vec<TextSegment>,
    /// Decorations and the other cursor shapes, painted above text.
    over: Vec<PaintQuad>,
    /// Box-drawing and block characters, drawn as shapes.
    glyphs: crate::box_drawing::Glyphs,
}

/// How to draw the cursor this frame.
#[derive(Clone, Copy)]
struct CursorOptions {
    shape: crate::settings::CursorShape,
    /// False during the hidden half of a blink.
    visible: bool,
}

impl CursorOptions {
    /// The shape to draw, after the user's preference.
    fn resolve(self, requested: TermCursor) -> TermCursor {
        use crate::settings::CursorShape;
        match self.shape {
            CursorShape::Program => requested,
            CursorShape::Block => TermCursor::Block,
            CursorShape::Bar => TermCursor::Beam,
            CursorShape::Underline => TermCursor::Underline,
        }
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let appearance = crate::settings::get(cx);
        let size_value = appearance.font_size();
        let scrollback = appearance.scrollback();
        let cursor_shape = appearance.cursor_shape;
        let font_size = px(size_value);
        let regular = font(appearance.font_family.clone());
        let wanted_palette = crate::theme::terminal_palette(cx);
        let font_id = window.text_system().resolve_font(&regular);
        let cell_width = window
            .text_system()
            .advance(font_id, font_size, 'm')
            .map(|advance| advance.width)
            .unwrap_or(px(size_value * 0.6));
        let line_height = px((size_value * LINE_HEIGHT_FACTOR).round());

        let columns = ((bounds.size.width.as_f32() / cell_width.as_f32()).floor() as usize).max(2);
        let rows = ((bounds.size.height.as_f32() / line_height.as_f32()).floor() as usize).max(1);
        let layout = GridLayout {
            origin: bounds.origin,
            cell: size(cell_width, line_height),
            columns,
            rows,
        };
        let focused = self.view.read(cx).focus_handle.is_focused(window);

        let (snapshot, marked_text, palette) = self
            .view
            .update(cx, |view, _cx| {
                view.layout = Some(layout);
                if view.palette != wanted_palette {
                    view.palette = wanted_palette.clone();
                    if let Some(terminal) = &view.terminal {
                        terminal.set_palette(wanted_palette);
                    }
                }
                let terminal = view.terminal.as_mut()?;
                terminal.set_scrollback(scrollback);
                terminal.resize(TerminalSize {
                    columns: columns as u16,
                    rows: rows as u16,
                    cell_width: cell_width.as_f32().round() as u16,
                    cell_height: line_height.as_f32().round() as u16,
                });
                let snapshot = terminal.snapshot();
                view.cursor_cell = snapshot.cursor.map(|cursor| (cursor.column, cursor.row));
                Some((snapshot, view.marked_text.clone(), view.palette.clone()))
            })
            .unwrap_or_else(|| (empty_snapshot(), None, self.view.read(cx).palette.clone()));
        let cursor = CursorOptions {
            shape: cursor_shape,
            visible: self.view.read(cx).blink_visible,
        };

        let mut frame = build_frame(
            &snapshot,
            &layout,
            &palette,
            marked_text.as_deref(),
            focused,
            cursor,
            &regular,
            font_size,
            line_height,
            window,
        );
        if let Some(link) = &self.view.read(cx).link {
            for (row, range) in &link.cells {
                let mut line = layout.cell_bounds(range.start, *row, range.len());
                line.origin.y += line.size.height - px(1.);
                line.size.height = px(1.);
                frame.over.push(fill(line, to_hsla(palette.foreground)));
            }
        }
        frame
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        frame: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.view.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            TerminalInputHandler(ElementInputHandler::new(bounds, self.view.clone())),
            cx,
        );

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for quad in frame.under.drain(..) {
                window.paint_quad(quad);
            }
            for quad in frame.glyphs.quads.drain(..) {
                window.paint_quad(quad);
            }
            for (path, color) in frame.glyphs.paths.drain(..) {
                window.paint_path(path, color);
            }
            for segment in &frame.text {
                if let Err(error) = segment.line.paint(
                    segment.origin,
                    frame.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("failed to paint terminal text: {error}");
                }
            }
            for quad in frame.over.drain(..) {
                window.paint_quad(quad);
            }
        });
    }
}

/// A path as one types it in a shell. `None` for names with control characters, such as a
/// line break, which could run what comes before it.
fn typed_path(path: &Path) -> Option<String> {
    let path = path.to_str()?;
    if path.chars().any(char::is_control) {
        return None;
    }
    let mut typed = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch.is_ascii() && !ch.is_ascii_alphanumeric() && !"/._-+,:@%".contains(ch) {
            typed.push('\\');
        }
        typed.push(ch);
    }
    Some(typed)
}

fn empty_snapshot() -> Snapshot {
    Snapshot {
        columns: 0,
        rows: 0,
        cells: Vec::new(),
        cursor: None,
        display_offset: 0,
        alt_screen: false,
    }
}

/// Turns a snapshot into quads and shaped text.
///
/// Runs of ASCII characters with the same style are shaped together. Every other
/// character is shaped and placed on its own, at its exact column, because fallback
/// fonts (CJK, symbols, emoji) do not share the grid's advance width.
#[allow(clippy::too_many_arguments)]
fn build_frame(
    snapshot: &Snapshot,
    layout: &GridLayout,
    palette: &Palette,
    marked_text: Option<&str>,
    focused: bool,
    cursor_options: CursorOptions,
    regular: &Font,
    font_size: Pixels,
    line_height: Pixels,
    window: &mut Window,
) -> Frame {
    let mut frame = Frame {
        line_height,
        under: Vec::new(),
        text: Vec::new(),
        over: Vec::new(),
        glyphs: Default::default(),
    };
    let scale = window.scale_factor();
    let default_bg = palette.background;
    let selection_bg = to_hsla(palette.selection_background);
    let cursor_color = to_hsla(palette.cursor);
    let composing = marked_text.is_some();

    let cursor_shown = focused && cursor_options.visible;
    let block_cursor = snapshot
        .cursor
        .filter(|cursor| {
            cursor_shown && !composing && cursor_options.resolve(cursor.shape) == TermCursor::Block
        })
        .map(|cursor| (cursor.column, cursor.row));

    for row in 0..snapshot.rows {
        let cells = snapshot.row(row);

        // Backgrounds, merged into runs of equal color.
        let mut column = 0;
        while column < cells.len() {
            let selected = cells[column].style.contains(CellStyle::SELECTED);
            let bg = cells[column].bg;
            let mut end = column + 1;
            while end < cells.len()
                && cells[end].bg == bg
                && cells[end].style.contains(CellStyle::SELECTED) == selected
            {
                end += 1;
            }
            if selected || bg != default_bg {
                let color = if selected { selection_bg } else { to_hsla(bg) };
                frame
                    .under
                    .push(fill(layout.cell_bounds(column, row, end - column), color));
            }
            column = end;
        }

        // Text, shaped in segments.
        let mut column = 0;
        while column < cells.len() {
            let cell = &cells[column];
            if cell.style.contains(CellStyle::SPACER) {
                column += 1;
                continue;
            }
            let fg_for = |column: usize| {
                if block_cursor == Some((column, row)) {
                    palette.background
                } else {
                    cells[column].fg
                }
            };
            let fg = fg_for(column);

            if cell.extra.is_none() && crate::box_drawing::handles(cell.ch) {
                let width = if cell.style.contains(CellStyle::WIDE) {
                    2
                } else {
                    1
                };
                crate::box_drawing::draw(
                    cell.ch,
                    layout.cell_bounds(column, row, width),
                    to_hsla(fg),
                    scale,
                    &mut frame.glyphs,
                );
                column += 1;
                continue;
            }

            let mut text = String::new();
            let start = column;

            if cell.ch.is_ascii() && cell.extra.is_none() && !cell.style.contains(CellStyle::WIDE) {
                while column < cells.len() {
                    let next = &cells[column];
                    if !next.ch.is_ascii()
                        || next.extra.is_some()
                        || next.style.contains(CellStyle::WIDE)
                        || next.style.contains(CellStyle::SPACER)
                        || fg_for(column) != fg
                        || next.style.font_bits() != cell.style.font_bits()
                    {
                        break;
                    }
                    text.push(next.ch);
                    column += 1;
                }
            } else {
                text.push(cell.ch);
                if let Some(extra) = &cell.extra {
                    text.push_str(extra);
                }
                column += 1;
            }

            let width_in_cells = column - start + usize::from(cell.style.contains(CellStyle::WIDE));
            add_decorations(
                &mut frame.over,
                layout,
                start,
                row,
                width_in_cells,
                cell.style,
                to_hsla(fg),
            );

            if text.trim().is_empty() {
                continue;
            }
            let run = TextRun {
                len: text.len(),
                font: styled_font(regular, cell.style),
                color: to_hsla(fg),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window
                .text_system()
                .shape_line(text.into(), font_size, &[run], None);
            frame.text.push(TextSegment {
                origin: layout.cell_bounds(start, row, 1).origin,
                line,
            });
        }
    }

    // Cursor.
    if let Some(cursor) = snapshot.cursor.filter(|_| !composing) {
        let width = if cursor.wide { 2 } else { 1 };
        let bounds = layout.cell_bounds(cursor.column, cursor.row, width);
        let bar = px(2.);
        match (focused, cursor_options.resolve(cursor.shape)) {
            (true, _) if !cursor_options.visible => {}
            (true, TermCursor::Block) => frame.under.push(fill(bounds, cursor_color)),
            (true, TermCursor::Beam) => frame.over.push(fill(
                Bounds::new(bounds.origin, size(bar, bounds.size.height)),
                cursor_color,
            )),
            (true, TermCursor::Underline) => frame.over.push(fill(
                Bounds::new(
                    point(bounds.origin.x, bounds.bottom() - bar),
                    size(bounds.size.width, bar),
                ),
                cursor_color,
            )),
            _ => frame
                .over
                .push(outline(bounds, cursor_color, BorderStyle::Solid)),
        }
    }

    // IME composition, drawn over the cursor position.
    if let (Some(text), Some(cursor)) = (marked_text, snapshot.cursor) {
        let color = to_hsla(palette.foreground);
        let run = TextRun {
            len: text.len(),
            font: regular.clone(),
            color,
            background_color: None,
            underline: Some(UnderlineStyle {
                color: Some(color),
                thickness: px(1.),
                wavy: false,
            }),
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.to_owned().into(), font_size, &[run], None);
        let origin = layout.cell_bounds(cursor.column, cursor.row, 1).origin;
        frame.over.push(fill(
            Bounds::new(origin, size(line.width, line_height)),
            to_hsla(palette.background),
        ));
        frame.text.push(TextSegment { origin, line });
    }

    frame
}

fn add_decorations(
    quads: &mut Vec<PaintQuad>,
    layout: &GridLayout,
    column: usize,
    row: usize,
    width_in_cells: usize,
    style: CellStyle,
    color: Hsla,
) {
    let bounds = layout.cell_bounds(column, row, width_in_cells);
    let thickness = px(1.);
    if style.contains(CellStyle::UNDERLINE) {
        let y = bounds.bottom() - px(2.);
        quads.push(fill(
            Bounds::new(
                point(bounds.origin.x, y),
                size(bounds.size.width, thickness),
            ),
            color,
        ));
    }
    if style.contains(CellStyle::STRIKETHROUGH) {
        let y = bounds.origin.y + bounds.size.height / 2.;
        quads.push(fill(
            Bounds::new(
                point(bounds.origin.x, y),
                size(bounds.size.width, thickness),
            ),
            color,
        ));
    }
}

fn styled_font(regular: &Font, style: CellStyle) -> Font {
    let mut font = regular.clone();
    if style.contains(CellStyle::BOLD) {
        font.weight = FontWeight::BOLD;
    }
    if style.contains(CellStyle::ITALIC) {
        font.style = FontStyle::Italic;
    }
    font
}

fn to_hsla(color: mansio_term::Rgb) -> Hsla {
    Rgba {
        r: color.r as f32 / 255.,
        g: color.g as f32 / 255.,
        b: color.b as f32 / 255.,
        a: 1.,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::typed_path;
    use std::path::Path;

    #[test]
    fn every_quota_opening_starts_fresh_and_ignores_stale_answers() {
        use super::{Duration, Instant, UsagePage, UsageWatch};
        use mansio_agents::limits::Limits;
        let panel = || {
            "────────────\n>\n────────────\n└ Models & Quota\n  ↑/↓ Scroll · esc Close"
                .lines()
                .map(String::from)
                .collect()
        };
        let mut usage = UsageWatch::default();
        assert_eq!(
            usage.observe(|| panic!("idle terminal must not be scanned")),
            None
        );
        usage.until = Some(Instant::now() + Duration::from_secs(3));
        let first = usage.observe(panel).unwrap();
        assert_eq!(usage.observe(panel), None);
        usage.observe(Vec::new);
        usage.complete(first, UsagePage::Result(Ok(Limits::default())));
        assert!(usage.page.is_none());

        usage.until = Some(Instant::now() + Duration::from_secs(3));
        let second = usage.observe(panel).unwrap();
        usage.complete(first, UsagePage::Result(Ok(Limits::default())));
        assert!(matches!(usage.page, Some(UsagePage::Loading)));
        usage.complete(second, UsagePage::Result(Ok(Limits::default())));
        assert!(matches!(usage.page, Some(UsagePage::Result(Ok(_)))));
        let retry = usage.refresh();
        assert!(matches!(usage.page, Some(UsagePage::Loading)));
        usage.page = Some(UsagePage::Native);
        usage.complete(retry, UsagePage::Result(Ok(Limits::default())));
        assert!(matches!(usage.page, Some(UsagePage::Native)));
    }

    #[test]
    fn dropped_paths_are_typed_for_a_shell() {
        let typed = |path: &str| typed_path(Path::new(path));
        assert_eq!(typed("/a/b-c.txt").as_deref(), Some("/a/b-c.txt"));
        assert_eq!(
            typed("/a/截图 (1) $x.png").as_deref(),
            Some("/a/截图\\ \\(1\\)\\ \\$x.png")
        );
        assert_eq!(typed("/a/b\nrm -rf c"), None);
    }
}
