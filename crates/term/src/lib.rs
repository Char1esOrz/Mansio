//! Terminal backend for Mansio.
//!
//! A [`Terminal`] runs a program in a pseudo-terminal, parses its output with
//! `alacritty_terminal`, and produces [`Snapshot`]s that a GUI can render. It has no GUI
//! dependency: the application receives [`TerminalEvent`]s through a callback and
//! decides how to schedule redraws.

mod keys;
mod link;
mod palette;

use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{RegexIter, RegexSearch};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::CursorShape;

pub use alacritty_terminal::vte::ansi::Rgb;
pub use keys::{KeyInput, KeyModes, encode_key};
pub use link::Link;
pub use palette::{Palette, THEMES, Theme, theme};

/// Rows of scrollback kept above the visible screen.
pub const DEFAULT_SCROLLBACK_LINES: usize = 10_000;

/// A search stops counting here.
const MAX_MATCHES: usize = 10_000;

/// Where a search goes from the match it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The query changed: the same match, or the one before it.
    Stay,
    Next,
    Previous,
}

/// The match a search is on, counted from 1, and how many there are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub current: usize,
    pub total: usize,
}

/// A regular expression that matches `text` itself.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// How to start the program in the terminal.
#[derive(Clone, Debug)]
pub struct Command {
    /// The program to run. `None` starts the user's login shell.
    pub program: Option<String>,
    pub args: Vec<String>,
    pub working_directory: Option<PathBuf>,
    /// Extra environment variables, added on top of the defaults.
    pub env: HashMap<String, String>,
    /// Run the program through the user's login shell (`$SHELL -l -i -c`), so it sees the
    /// same `PATH` and environment as in a terminal. Apps started from Finder inherit only a
    /// minimal environment, so this is the default.
    pub through_login_shell: bool,
}

impl Command {
    /// Runs `program` with `args` through the user's login shell.
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: Some(program.into()),
            args: args.into_iter().map(Into::into).collect(),
            working_directory: None,
            env: HashMap::new(),
            through_login_shell: true,
        }
    }

    /// Starts the user's login shell.
    pub fn login_shell() -> Self {
        Self {
            program: None,
            args: Vec::new(),
            working_directory: None,
            env: HashMap::new(),
            through_login_shell: true,
        }
    }

    fn shell(&self) -> tty::Shell {
        let user_shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        match (&self.program, self.through_login_shell) {
            (None, _) => tty::Shell::new(user_shell, vec!["-l".into()]),
            (Some(program), false) => tty::Shell::new(program.clone(), self.args.clone()),
            (Some(program), true) => {
                // `exec "$0" "$@"` replaces the shell with the program, passing the
                // arguments through unchanged, without any quoting.
                let mut args = vec![
                    "-l".into(),
                    "-i".into(),
                    "-c".into(),
                    "exec \"$0\" \"$@\"".into(),
                ];
                args.push(program.clone());
                args.extend(self.args.iter().cloned());
                tty::Shell::new(user_shell, args)
            }
        }
    }
}

/// The size of the terminal, in cells and pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSize {
    pub columns: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl TerminalSize {
    fn window_size(self) -> WindowSize {
        WindowSize {
            num_lines: self.rows,
            num_cols: self.columns,
            cell_width: self.cell_width,
            cell_height: self.cell_height,
        }
    }
}

impl Dimensions for TerminalSize {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }

    fn screen_lines(&self) -> usize {
        self.rows as usize
    }

    fn columns(&self) -> usize {
        self.columns as usize
    }
}

/// Events the application should react to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalEvent {
    /// New content is available: redraw.
    Wakeup,
    /// The program set the window title.
    Title(String),
    /// The program reset the window title.
    ResetTitle,
    /// The program rang the bell.
    Bell,
    /// The program asked to copy text to the clipboard (OSC 52).
    CopyToClipboard(String),
    /// The program exited.
    Exited(Option<i32>),
}

type Callback = dyn Fn(TerminalEvent) + Send + Sync;

/// Receives events from alacritty's parser and IO thread.
#[derive(Clone)]
struct Listener {
    inner: Arc<ListenerInner>,
}

struct ListenerInner {
    callback: Box<Callback>,
    sender: OnceLock<EventLoopSender>,
    size: Mutex<TerminalSize>,
    palette: RwLock<Palette>,
    exited: AtomicBool,
}

impl Listener {
    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        if let Some(sender) = self.inner.sender.get()
            && let Err(e) = sender.send(Msg::Input(bytes.into()))
        {
            log::warn!("terminal: failed to write to PTY: {e:?}");
        }
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let callback = &self.inner.callback;
        match event {
            Event::Wakeup | Event::MouseCursorDirty | Event::CursorBlinkingChange => {
                callback(TerminalEvent::Wakeup)
            }
            Event::Title(title) => callback(TerminalEvent::Title(title)),
            Event::ResetTitle => callback(TerminalEvent::ResetTitle),
            Event::Bell => callback(TerminalEvent::Bell),
            Event::ClipboardStore(_, text) => callback(TerminalEvent::CopyToClipboard(text)),
            // Reading the clipboard on a program's request would leak it; ignore.
            Event::ClipboardLoad(..) => {}
            Event::PtyWrite(text) => self.write(text.into_bytes()),
            Event::ColorRequest(index, format) => {
                let color = self.inner.palette.read().unwrap().table_color(index);
                self.write(format(color).into_bytes());
            }
            Event::TextAreaSizeRequest(format) => {
                let size = *self.inner.size.lock().unwrap();
                self.write(format(size.window_size()).into_bytes());
            }
            Event::ChildExit(status) => {
                self.inner.exited.store(true, Ordering::Release);
                callback(TerminalEvent::Exited(status.code()))
            }
            Event::Exit => {}
        }
    }
}

/// A program running in a pseudo-terminal.
pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    listener: Listener,
    size: TerminalSize,
    scrollback: usize,
}

impl Terminal {
    /// Starts `command` in a new pseudo-terminal of the given size.
    pub fn spawn(
        command: &Command,
        size: TerminalSize,
        palette: Palette,
        scrollback: usize,
        on_event: impl Fn(TerminalEvent) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let listener = Listener {
            inner: Arc::new(ListenerInner {
                callback: Box::new(on_event),
                sender: OnceLock::new(),
                size: Mutex::new(size),
                palette: RwLock::new(palette),
                exited: AtomicBool::new(false),
            }),
        };

        let config = Config {
            scrolling_history: scrollback,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, listener.clone())));

        let options = tty::Options {
            shell: Some(command.shell()),
            working_directory: command.working_directory.clone(),
            drain_on_exit: true,
            env: default_env(&command.env),
        };
        let pty = tty::new(&options, size.window_size(), 0)?;
        let event_loop = EventLoop::new(term.clone(), listener.clone(), pty, true, false)?;
        let _ = listener.inner.sender.set(event_loop.channel());
        event_loop.spawn();

        Ok(Self {
            term,
            listener,
            size,
            scrollback,
        })
    }

    /// A way to read the screen and to type from another thread. It does not keep the program
    /// alive.
    pub fn handle(&self) -> Handle {
        Handle {
            term: self.term.clone(),
            listener: self.listener.clone(),
        }
    }

    pub fn size(&self) -> TerminalSize {
        self.size
    }

    pub fn palette(&self) -> Palette {
        self.listener.inner.palette.read().unwrap().clone()
    }

    /// Changes the colors, for example when the appearance switches between light and dark.
    pub fn set_palette(&self, palette: Palette) {
        *self.listener.inner.palette.write().unwrap() = palette;
    }

    pub fn scrollback(&self) -> usize {
        self.scrollback
    }

    /// Changes how many lines of history are kept. Shrinking drops the oldest lines.
    pub fn set_scrollback(&mut self, lines: usize) {
        if lines == self.scrollback {
            return;
        }
        self.scrollback = lines;
        self.term.lock().set_options(Config {
            scrolling_history: lines,
            ..Config::default()
        });
    }

    /// Sends raw bytes to the program.
    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        self.scroll_to_bottom();
        self.listener.write(bytes);
    }

    /// Sends typed text to the program.
    pub fn write_text(&self, text: &str) {
        if !text.is_empty() {
            self.write(text.as_bytes().to_vec());
        }
    }

    /// Pastes text, using bracketed paste when the program enabled it.
    ///
    /// Escape characters are removed, so pasted content cannot end the bracketed paste
    /// early and inject keystrokes.
    pub fn paste(&self, text: &str) {
        self.write(pasted(
            text,
            self.mode().contains(TermMode::BRACKETED_PASTE),
        ));
    }

    /// Encodes and sends a key press. Returns `false` if the key is plain text that should
    /// arrive through the text input path instead.
    pub fn key(&self, input: KeyInput<'_>) -> bool {
        let modes = KeyModes {
            app_cursor: self.mode().contains(TermMode::APP_CURSOR),
        };
        match encode_key(input, modes) {
            Some(bytes) => {
                self.write(bytes);
                true
            }
            None => false,
        }
    }

    /// Resizes the terminal and the PTY.
    pub fn resize(&mut self, size: TerminalSize) {
        if size == self.size || size.columns == 0 || size.rows == 0 {
            return;
        }
        self.size = size;
        *self.listener.inner.size.lock().unwrap() = size;
        self.term.lock().resize(size);
        if let Some(sender) = self.listener.inner.sender.get() {
            let _ = sender.send(Msg::Resize(size.window_size()));
        }
    }

    /// Handles a mouse wheel movement of `lines` (positive scrolls up, toward older output)
    /// at viewport cell (`column`, `row`).
    pub fn scroll_wheel(&self, lines: i32, column: usize, row: usize) {
        if lines == 0 {
            return;
        }
        let mode = self.mode();
        if mode.intersects(TermMode::MOUSE_MODE) && mode.contains(TermMode::SGR_MOUSE) {
            let button = if lines > 0 { 64 } else { 65 };
            let report = format!("\x1b[<{button};{};{}M", column + 1, row + 1);
            self.listener
                .write(report.repeat(lines.unsigned_abs() as usize).into_bytes());
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let arrow: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            self.listener
                .write(arrow.repeat(lines.unsigned_abs() as usize));
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
        }
    }

    pub fn scroll_to_bottom(&self) {
        self.term.lock().scroll_display(Scroll::Bottom);
    }

    /// Starts a selection at viewport cell (`column`, `row`).
    pub fn start_selection(
        &self,
        column: usize,
        row: usize,
        right_half: bool,
        kind: SelectionKind,
    ) {
        let mut term = self.term.lock();
        let point = viewport_to_grid(&term, column, row);
        let side = if right_half { Side::Right } else { Side::Left };
        let ty = match kind {
            SelectionKind::Simple => SelectionType::Simple,
            SelectionKind::Word => SelectionType::Semantic,
            SelectionKind::Line => SelectionType::Lines,
        };
        term.selection = Some(Selection::new(ty, point, side));
    }

    /// Extends the current selection to viewport cell (`column`, `row`).
    pub fn update_selection(&self, column: usize, row: usize, right_half: bool) {
        let mut term = self.term.lock();
        let point = viewport_to_grid(&term, column, row);
        let side = if right_half { Side::Right } else { Side::Left };
        if let Some(selection) = term.selection.as_mut() {
            selection.update(point, side);
        }
    }

    pub fn clear_selection(&self) {
        self.term.lock().selection = None;
    }

    /// Finds `query`, taken literally, on the screen and in the history, selects the match
    /// `step` leads to from the current selection and scrolls to it. Capital letters in
    /// `query` make the search case-sensitive.
    pub fn find(&self, query: &str, step: Step) -> Found {
        let mut term = self.term.lock();
        let anchor = term
            .selection
            .as_ref()
            .and_then(|selection| selection.to_range(&*term))
            .map(|range| range.start);
        let Ok(mut regex) = RegexSearch::new(&escape(query)) else {
            return Found::default();
        };
        if query.is_empty() {
            term.selection = None;
            return Found::default();
        }
        let start = Point::new(term.topmost_line(), Column(0));
        let end = Point::new(term.bottommost_line(), term.last_column());
        let matches: Vec<_> = RegexIter::new(start, end, Direction::Right, &term, &mut regex)
            .take(MAX_MATCHES)
            .collect();
        let Some(last) = matches.len().checked_sub(1) else {
            term.selection = None;
            return Found::default();
        };
        let current = match (anchor, step) {
            (None, _) => last,
            (Some(anchor), Step::Stay) => matches
                .iter()
                .rposition(|found| *found.start() <= anchor)
                .unwrap_or(0),
            (Some(anchor), Step::Next) => matches
                .iter()
                .position(|found| *found.start() > anchor)
                .unwrap_or(0),
            (Some(anchor), Step::Previous) => matches
                .iter()
                .rposition(|found| *found.start() < anchor)
                .unwrap_or(last),
        };
        let found = &matches[current];
        let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        selection.update(*found.end(), Side::Right);
        term.selection = Some(selection);
        term.scroll_to_point(*found.start());
        Found {
            current: current + 1,
            total: matches.len(),
        }
    }

    /// The link at a cell of the screen, if it is one Mansio opens.
    pub fn link_at(&self, column: usize, row: usize) -> Option<Link> {
        link::link_at(&self.term.lock(), column, row)
    }

    /// The selected text, if any.
    pub fn selection_text(&self) -> Option<String> {
        self.term
            .lock()
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    /// Captures what is currently visible, with colors resolved, for rendering.
    pub fn snapshot(&self) -> Snapshot {
        let term = self.term.lock();
        let content = term.renderable_content();
        let columns = term.columns();
        let rows = term.screen_lines();
        let offset = content.display_offset as i32;
        let palette = &self.palette();

        let blank = Cell {
            ch: ' ',
            extra: None,
            fg: palette.foreground,
            bg: palette.background,
            style: Style::empty(),
        };
        let mut cells = vec![blank; columns * rows];

        for indexed in content.display_iter {
            let row = indexed.point.line.0 + offset;
            let column = indexed.point.column.0;
            if row < 0 || row as usize >= rows || column >= columns {
                continue;
            }
            let cell = &indexed.cell;
            let flags = cell.flags;

            let mut fg = palette.resolve(cell.fg, content.colors);
            let mut bg = palette.resolve(cell.bg, content.colors);
            if flags.contains(Flags::BOLD) {
                fg = brighten(cell.fg, fg, palette, content.colors);
            }
            if flags.contains(Flags::DIM) {
                fg = palette::dim(fg);
            }
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::HIDDEN) {
                fg = bg;
            }

            let mut style = Style::empty();
            style.set(Style::BOLD, flags.contains(Flags::BOLD));
            style.set(Style::ITALIC, flags.contains(Flags::ITALIC));
            style.set(Style::UNDERLINE, flags.intersects(Flags::ALL_UNDERLINES));
            style.set(Style::STRIKETHROUGH, flags.contains(Flags::STRIKEOUT));
            style.set(Style::WIDE, flags.contains(Flags::WIDE_CHAR));
            style.set(
                Style::SPACER,
                flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER),
            );
            if let Some(range) = &content.selection
                && range.contains(indexed.point)
            {
                style.insert(Style::SELECTED);
            }

            cells[row as usize * columns + column] = Cell {
                ch: cell.c,
                extra: cell
                    .zerowidth()
                    .map(|chars| chars.iter().collect::<String>().into_boxed_str()),
                fg,
                bg,
                style,
            };
        }

        let cursor_row = content.cursor.point.line.0 + offset;
        let cursor = (content.mode.contains(TermMode::SHOW_CURSOR)
            && content.cursor.shape != CursorShape::Hidden
            && cursor_row >= 0
            && (cursor_row as usize) < rows)
            .then(|| {
                let column = content.cursor.point.column.0.min(columns.saturating_sub(1));
                let wide = cells[cursor_row as usize * columns + column]
                    .style
                    .contains(Style::WIDE);
                Cursor {
                    row: cursor_row as usize,
                    column,
                    shape: match content.cursor.shape {
                        CursorShape::Underline => CursorStyle::Underline,
                        CursorShape::Beam => CursorStyle::Beam,
                        CursorShape::HollowBlock => CursorStyle::HollowBlock,
                        _ => CursorStyle::Block,
                    },
                    wide,
                }
            });

        Snapshot {
            columns,
            rows,
            cells,
            cursor,
            display_offset: content.display_offset,
            alt_screen: content.mode.contains(TermMode::ALT_SCREEN),
        }
    }

    fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }
}

/// Reaches a [`Terminal`] from another thread; see [`Terminal::handle`].
#[derive(Clone)]
pub struct Handle {
    term: Arc<FairMutex<Term<Listener>>>,
    listener: Listener,
}

impl Handle {
    /// The text on the screen, row by row, wherever the user has scrolled to.
    pub fn screen(&self) -> Vec<String> {
        let term = self.term.lock();
        let grid = term.grid();
        (0..term.screen_lines())
            .map(|row| {
                let mut text = String::new();
                for column in 0..term.columns() {
                    let cell = &grid[Line(row as i32)][Column(column)];
                    if cell
                        .flags
                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        continue;
                    }
                    text.push(cell.c);
                    text.extend(cell.zerowidth().into_iter().flatten());
                }
                text.truncate(text.trim_end().len());
                text
            })
            .collect()
    }

    /// Sends raw bytes to the program.
    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        self.listener.write(bytes);
    }

    /// Pastes text as [`Terminal::paste`] does, but only if the program takes it as one
    /// piece: otherwise every line break in it would be a press of Return. Returns whether
    /// it did.
    pub fn paste(&self, text: &str) -> bool {
        let takes = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        if takes {
            self.write(pasted(text, true));
        }
        takes
    }

    pub fn has_exited(&self) -> bool {
        self.listener.inner.exited.load(Ordering::Acquire)
    }
}

/// The bytes that paste `text`.
fn pasted(text: &str, bracketed: bool) -> Vec<u8> {
    let clean: String = text.chars().filter(|&c| c != '\x1b').collect();
    if bracketed {
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        // Without bracketed paste, terminals send newlines as carriage returns.
        clean.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Some(sender) = self.listener.inner.sender.get() {
            let _ = sender.send(Msg::Shutdown);
        }
    }
}

/// How a selection grows as the mouse moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionKind {
    Simple,
    Word,
    Line,
}

/// Visible terminal content with colors resolved.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub columns: usize,
    pub rows: usize,
    /// Row-major cells: `cells[row * columns + column]`.
    pub cells: Vec<Cell>,
    pub cursor: Option<Cursor>,
    /// How many lines the view is scrolled back into history.
    pub display_offset: usize,
    pub alt_screen: bool,
}

impl Snapshot {
    pub fn row(&self, row: usize) -> &[Cell] {
        &self.cells[row * self.columns..(row + 1) * self.columns]
    }

    /// A row's text, without the blanks at its end.
    pub fn text(&self, row: usize) -> String {
        let mut text = String::new();
        for cell in self.row(row) {
            if cell.style.contains(Style::SPACER) {
                continue;
            }
            text.push(cell.ch);
            text.push_str(cell.extra.as_deref().unwrap_or_default());
        }
        text.truncate(text.trim_end().len());
        text
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    /// Zero-width characters combined with `ch` (accents, variation selectors).
    pub extra: Option<Box<str>>,
    pub fg: Rgb,
    pub bg: Rgb,
    pub style: Style,
}

/// Text attributes of a cell, as a small bit set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style(u8);

impl Style {
    pub const BOLD: Self = Self(1);
    pub const ITALIC: Self = Self(1 << 1);
    pub const UNDERLINE: Self = Self(1 << 2);
    pub const STRIKETHROUGH: Self = Self(1 << 3);
    /// The cell holds a double-width character.
    pub const WIDE: Self = Self(1 << 4);
    /// The cell is the right half of a double-width character and draws nothing.
    pub const SPACER: Self = Self(1 << 5);
    pub const SELECTED: Self = Self(1 << 6);

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn set(&mut self, other: Self, on: bool) {
        if on {
            self.0 |= other.0;
        } else {
            self.0 &= !other.0;
        }
    }

    /// The attributes that affect how text is shaped (font weight and style).
    pub const fn font_bits(self) -> Self {
        Self(self.0 & (Self::BOLD.0 | Self::ITALIC.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub row: usize,
    pub column: usize,
    pub shape: CursorStyle,
    /// The cursor is on a double-width character.
    pub wide: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorStyle {
    Block,
    HollowBlock,
    Underline,
    Beam,
}

/// Bold text in one of the 8 normal ANSI colors is drawn in the bright variant.
fn brighten(
    color: alacritty_terminal::vte::ansi::Color,
    resolved: Rgb,
    palette: &Palette,
    overrides: &alacritty_terminal::term::color::Colors,
) -> Rgb {
    use alacritty_terminal::vte::ansi::{Color, NamedColor};
    match color {
        Color::Named(named) if (named as usize) < 8 => {
            palette.resolve(Color::Indexed(named as u8 + 8), overrides)
        }
        Color::Named(NamedColor::Foreground) => {
            palette.resolve(Color::Named(NamedColor::BrightForeground), overrides)
        }
        Color::Indexed(index) if index < 8 => palette.resolve(Color::Indexed(index + 8), overrides),
        _ => resolved,
    }
}

fn viewport_to_grid<T>(term: &Term<T>, column: usize, row: usize) -> Point {
    let offset = term.grid().display_offset() as i32;
    let row = row.min(term.screen_lines().saturating_sub(1)) as i32;
    let column = column.min(term.columns().saturating_sub(1));
    Point::new(Line(row - offset), Column(column))
}

/// The environment every terminal gets: a capable `TERM`, true color, and a UTF-8 locale
/// (apps started from Finder have no `LANG`, which breaks CJK text in many programs).
fn default_env(extra: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env = HashMap::from([
        ("TERM".to_owned(), "xterm-256color".to_owned()),
        ("COLORTERM".to_owned(), "truecolor".to_owned()),
        ("TERM_PROGRAM".to_owned(), "Mansio".to_owned()),
        (
            "TERM_PROGRAM_VERSION".to_owned(),
            env!("CARGO_PKG_VERSION").to_owned(),
        ),
    ]);
    if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() {
        env.insert("LANG".to_owned(), "en_US.UTF-8".to_owned());
    }
    env.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn size() -> TerminalSize {
        TerminalSize {
            columns: 40,
            rows: 10,
            cell_width: 8,
            cell_height: 16,
        }
    }

    fn row_text(snapshot: &Snapshot, row: usize) -> String {
        snapshot
            .row(row)
            .iter()
            .filter(|cell| !cell.style.contains(Style::SPACER))
            .map(|cell| cell.ch)
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    fn wait_for(
        terminal: &Terminal,
        rx: &mpsc::Receiver<TerminalEvent>,
        mut done: impl FnMut(&Snapshot) -> bool,
    ) -> Snapshot {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let snapshot = terminal.snapshot();
            if done(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "timed out; screen:\n{}",
                (0..snapshot.rows)
                    .map(|r| row_text(&snapshot, r))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            let _ = rx.recv_timeout(Duration::from_millis(100));
        }
    }

    fn spawn(command: Command) -> (Terminal, mpsc::Receiver<TerminalEvent>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let terminal = Terminal::spawn(
            &command,
            size(),
            Palette::dark(),
            DEFAULT_SCROLLBACK_LINES,
            move |event| {
                let _ = tx.lock().unwrap().send(event);
            },
        )
        .expect("spawn");
        (terminal, rx)
    }

    #[test]
    fn runs_a_program_and_renders_wide_characters() {
        let mut command = Command::new("/bin/echo", ["hello 你好"]);
        command.through_login_shell = false;
        let (terminal, rx) = spawn(command);
        let snapshot = wait_for(&terminal, &rx, |s| row_text(s, 0).contains("hello"));
        assert_eq!(row_text(&snapshot, 0), "hello 你好");
        let wide = snapshot.row(0).iter().find(|c| c.ch == '你').unwrap();
        assert!(wide.style.contains(Style::WIDE));
        assert!(
            rx.iter()
                .any(|event| matches!(event, TerminalEvent::Exited(_)))
        );
    }

    #[test]
    fn echoes_typed_input_through_cat() {
        let mut command = Command::new("/bin/cat", Vec::<String>::new());
        command.through_login_shell = false;
        let (terminal, rx) = spawn(command);
        terminal.write_text("abc");
        assert!(terminal.key(KeyInput {
            key: "enter",
            ..Default::default()
        }));
        wait_for(&terminal, &rx, |s| row_text(s, 1) == "abc");
    }

    #[test]
    fn finds_text_on_the_screen_and_in_the_history() {
        let mut command = Command::new(
            "/bin/sh",
            ["-c", "seq 1 30; echo Item 5.; echo item 5x; sleep 5"],
        );
        command.through_login_shell = false;
        let (terminal, rx) = spawn(command);
        wait_for(&terminal, &rx, |s| {
            (0..s.rows).any(|row| row_text(s, row) == "item 5x")
        });
        // The latest match first; punctuation is taken literally.
        let found = |current, total| Found { current, total };
        assert_eq!(terminal.find("item 5", Step::Stay), found(2, 2));
        assert_eq!(terminal.find("item 5", Step::Previous), found(1, 2));
        assert_eq!(terminal.find("item 5", Step::Previous), found(2, 2));
        assert_eq!(terminal.find("5.", Step::Stay).total, 1);
        assert_eq!(terminal.find("Item", Step::Stay).total, 1);
        assert_eq!(terminal.find("nothing", Step::Stay), Found::default());
        // One in the history scrolls into view.
        assert_eq!(terminal.find("12", Step::Stay), found(1, 1));
        assert!(terminal.snapshot().display_offset > 0);
        assert_eq!(terminal.selection_text().as_deref(), Some("12"));
    }

    #[test]
    fn finds_wrapped_and_marked_links() {
        let script = r"echo 'go to https://a.example/a/long/path/that/wraps ok'
printf '\033]8;;https://b.example/docs\007guide\033]8;;\007\n'; sleep 5";
        let mut command = Command::new("/bin/sh", ["-c", script]);
        command.through_login_shell = false;
        let (terminal, rx) = spawn(command);
        wait_for(&terminal, &rx, |s| row_text(s, 2) == "guide");
        let link = terminal.link_at(2, 1).unwrap();
        assert_eq!(link.uri, "https://a.example/a/long/path/that/wraps");
        assert_eq!(link.cells, [(0, 6..40), (1, 0..6)]);
        assert_eq!(terminal.link_at(20, 0), Some(link));
        assert_eq!(terminal.link_at(1, 0), None);
        let marked = terminal.link_at(3, 2).unwrap();
        assert_eq!(marked.uri, "https://b.example/docs");
        assert_eq!(marked.cells, [(2, 0..5)]);
    }

    #[test]
    fn resize_changes_dimensions() {
        let mut command = Command::new("/bin/cat", Vec::<String>::new());
        command.through_login_shell = false;
        let (mut terminal, _rx) = spawn(command);
        terminal.resize(TerminalSize {
            columns: 100,
            rows: 30,
            ..size()
        });
        let snapshot = terminal.snapshot();
        assert_eq!((snapshot.columns, snapshot.rows), (100, 30));
    }

    #[test]
    fn login_shell_command_passes_arguments_verbatim() {
        let command = Command::new("claude", ["--resume", "a b; rm -rf /"]);
        let shell = format!("{:?}", command.shell());
        assert!(shell.contains("exec \\\"$0\\\" \\\"$@\\\""), "{shell}");
        assert!(shell.contains("\"a b; rm -rf /\""), "{shell}");
    }
}
