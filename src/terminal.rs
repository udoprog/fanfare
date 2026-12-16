//! The only place which writes: redrawing, width, escaping and suspending.
//!
//! A [`Terminal`] takes lines which stay ([`Terminal::keep`]), lines which are
//! redrawn below them ([`Terminal::draw`]), and results
//! ([`Terminal::print`]). The first two go to stderr and results go to stdout.
//! Both can be the same terminal, so what is drawn is always gone before
//! anything is written above it.
//!
//! What is passed in has been written once a call returns, unless the terminal
//! is suspended, or it comes from a writer which is being written to. It is then
//! written as soon as that is over. No lock is held while writing, so whatever a
//! writer does can't deadlock. A caller is free to hold a lock of its own, such
//! as to keep what it writes in order.
//!
//! Nothing is redrawn by itself, and nothing here asks for the time or the real
//! terminal, so this also works where there is neither, such as in a browser.
//! What changes all the time, such as a duration, is drawn again by whoever
//! keeps time:
//!
//! ```text
//! if terminal.start_draw(now) {
//!     terminal.draw(render(&model, terminal.room()));
//! }
//! ```

use std::fmt::Write as _;
use std::io::{self, Write};
use std::mem;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};
use std::time::Duration;

use because::Context;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::error::{Error, Message};
use crate::line::Line;
use crate::settings::Accent;

/// What changes all the time is drawn no more often than this.
const REDRAW_INTERVAL: Duration = Duration::from_millis(50);

/// How lines are written.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Options {
    /// Whether anything is redrawn. Otherwise only lines which stay are written.
    pub(crate) live: bool,
    /// The accent of what goes to stderr, or `None` to not colour it.
    pub(crate) stderr_accent: Option<Accent>,
    /// The same for what goes to stdout.
    pub(crate) stdout_accent: Option<Accent>,
}

/// How large a terminal is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Size {
    pub(crate) columns: u16,
    pub(crate) rows: u16,
}

impl Size {
    /// Used if the size is not known.
    pub(crate) const DEFAULT: Self = Self {
        columns: 80,
        rows: 24,
    };
}

/// A line which stays.
#[derive(Clone, Debug)]
pub(crate) enum Kept {
    Line(Line),
    /// What a program printed, as it was printed.
    ///
    /// It keeps its colours, and nothing else which could affect the terminal.
    Output(Vec<u8>),
}

impl Kept {
    fn render(&self, accent: Option<Accent>) -> String {
        match self {
            Kept::Line(line) => line.render(accent),
            Kept::Output(output) => clean_output(output, accent.is_some()),
        }
    }
}

impl From<Line> for Kept {
    fn from(line: Line) -> Self {
        Self::Line(line)
    }
}

/// Everything which is written goes through this.
pub(crate) struct Terminal {
    live: bool,
    size: Box<dyn Fn() -> Option<Size> + Send + Sync>,
    /// Only held for as long as it takes to look at or change it.
    state: Mutex<State>,
    /// Notified when nothing is being written any more.
    idle: Condvar,
    /// Only locked by the thread which is the [`State::writer`].
    screen: Mutex<Screen>,
}

/// What is to be written.
#[derive(Default)]
struct State {
    /// The thread which is writing.
    writer: Option<ThreadId>,
    /// Whether there is anything to do for a writer.
    changed: bool,
    items: Vec<Item>,
    /// What whoever suspended the terminal writes to it.
    asides: Vec<Aside>,
    live: Vec<Line>,
    /// How many have the terminal for themselves.
    suspended: usize,
    /// The question the cursor was left at the end of.
    question: Option<Line>,
    finished: bool,
    /// When [`Terminal::start_draw`] last said so.
    last_draw: Option<Duration>,
    /// Why results could not be written.
    error: Option<io::Error>,
}

/// What is written to stdout.
pub(crate) enum Stdout {
    Lines(Vec<Line>),
    /// Written as it is.
    Bytes(Vec<u8>),
}

impl Stdout {
    fn is_empty(&self) -> bool {
        match self {
            Stdout::Lines(lines) => lines.is_empty(),
            Stdout::Bytes(bytes) => bytes.is_empty(),
        }
    }
}

impl From<Vec<Line>> for Stdout {
    fn from(lines: Vec<Line>) -> Self {
        Stdout::Lines(lines)
    }
}

enum Item {
    Kept(Kept),
    Results(Stdout),
    /// Ends the line the cursor was left on.
    Break,
}

enum Aside {
    Line(Line),
    /// Leaves the cursor after the line, for an answer.
    Question(Line),
    /// Ends the line of a question which nothing more is known about, such as
    /// what was typed so far. It can't be taken back after this.
    Break,
    /// Ends the line of a question whose answer was not shown.
    End,
    /// Erases the lines before it, with an answer this wide which was ended.
    TakeBack {
        answer: usize,
    },
}

/// What is written in one go.
struct Work {
    items: Vec<Item>,
    asides: Vec<Aside>,
    live: Vec<Line>,
    is_held: bool,
}

impl State {
    fn is_held(&self) -> bool {
        self.suspended > 0 && !self.finished
    }

    fn take(&mut self) -> Option<Work> {
        if !mem::take(&mut self.changed) {
            return None;
        }

        let asides = mem::take(&mut self.asides);

        if self.is_held() {
            return Some(Work {
                items: Vec::new(),
                asides,
                live: Vec::new(),
                is_held: true,
            });
        }

        Some(Work {
            items: mem::take(&mut self.items),
            asides,
            live: self.live.clone(),
            is_held: false,
        })
    }
}

impl Terminal {
    /// `size` is asked each time something is written, since it can change. It
    /// is `None` if it is not known.
    pub(crate) fn new(
        options: Options,
        size: impl Fn() -> Option<Size> + Send + Sync + 'static,
        stderr: impl Write + Send + 'static,
        stdout: impl Write + Send + 'static,
    ) -> Self {
        Self {
            live: options.live,
            size: Box::new(size),
            state: Mutex::new(State::default()),
            idle: Condvar::new(),
            screen: Mutex::new(Screen {
                stderr: Box::new(stderr),
                stdout: Some(Box::new(stdout)),
                stderr_accent: options.stderr_accent,
                stdout_accent: options.stdout_accent,
                drawn: Vec::new(),
                columns: 0,
                asides: Vec::new(),
            }),
        }
    }

    /// The room there is for lines which are drawn. What doesn't fit is cut off.
    ///
    /// This is one less than the terminal has both ways. Some terminals wrap once
    /// the last column is written to, and the last row is where the cursor is.
    pub(crate) fn room(&self) -> Size {
        let size = self.size();

        Size {
            columns: size.columns.saturating_sub(1).max(1),
            rows: size.rows.saturating_sub(1),
        }
    }

    fn size(&self) -> Size {
        // NB: Some terminals say that they have no columns or rows at all when
        // they don't know.
        (self.size)()
            .filter(|size| size.columns > 0 && size.rows > 0)
            .unwrap_or(Size::DEFAULT)
    }

    /// Write lines which stay, above what is drawn.
    ///
    /// They are not cut off, but left to the terminal to wrap.
    #[cfg(test)]
    pub(crate) fn keep(&self, lines: impl IntoIterator<Item: Into<Kept>>) {
        self.update(lines, None);
    }

    /// Replace the lines which are redrawn. Nothing is written if they are the
    /// same as before.
    #[cfg(test)]
    pub(crate) fn draw(&self, lines: Vec<Line>) {
        self.update(None::<Kept>, Some(lines));
    }

    /// Write lines which stay and replace those which are redrawn at once, so
    /// that something which ends is never seen in both or in neither.
    pub(crate) fn update(
        &self,
        kept: impl IntoIterator<Item: Into<Kept>>,
        live: Option<Vec<Line>>,
    ) {
        self.queue(kept, live);
        self.flush();
    }

    /// The same as [`Terminal::update`], but nothing is written until the next
    /// [`Terminal::flush`].
    ///
    /// Anything can happen while writing, such as that something is logged. This
    /// lets a caller decide on the order of lines with a lock which is gone by
    /// then.
    pub(crate) fn queue(&self, kept: impl IntoIterator<Item: Into<Kept>>, live: Option<Vec<Line>>) {
        // NB: This can run anything, so it is done before locking.
        let kept = kept
            .into_iter()
            .map(|line| Item::Kept(line.into()))
            .collect::<Vec<_>>();

        self.enqueue(|state| {
            state.items.extend(kept);

            if let Some(live) = live
                && self.live
                && !state.finished
            {
                state.live = live;
            }
        });
    }

    /// Write a result to stdout: lines as wide as they are, or bytes as they are.
    ///
    /// If that fails it is returned by [`Terminal::finish`], and no more results
    /// are written.
    pub(crate) fn print(&self, result: impl Into<Stdout>) {
        self.queue_print(result);
        self.flush();
    }

    /// The same as [`Terminal::print`], but nothing is written until the next
    /// [`Terminal::flush`], as with [`Terminal::queue`].
    pub(crate) fn queue_print(&self, result: impl Into<Stdout>) {
        let result = result.into();

        if !result.is_empty() {
            self.enqueue(|state| state.items.push(Item::Results(result)));
        }
    }

    /// Whether what changes all the time is to be drawn at `now`, the time since
    /// the start of the run, which counts as having drawn it.
    ///
    /// It is not if that was done just before, or if it would not be seen. It
    /// then has to be drawn later, since the last change would be missing.
    pub(crate) fn start_draw(&self, now: Duration) -> bool {
        let mut state = self.lock();

        if !self.live || state.finished || state.is_held() {
            return false;
        }

        let is_due = state
            .last_draw
            .is_none_or(|last| now.saturating_sub(last) >= REDRAW_INTERVAL);

        if is_due {
            state.last_draw = Some(now);
        }

        is_due
    }

    /// Leave the terminal to something else until the guard is dropped, such as a
    /// question or a program.
    ///
    /// What is drawn is gone once this returns. Anything which is written in the
    /// meantime is held back, and follows when the last guard is dropped.
    pub(crate) fn suspend(&self) -> Suspended<'_> {
        self.pause();
        Suspended { terminal: self }
    }

    /// The same as [`Terminal::suspend`] without a guard. [`Terminal::resume`] is
    /// to be called once for each time this is.
    pub(crate) fn pause(&self) {
        self.change(|state| state.suspended = state.suspended.saturating_add(1));
    }

    pub(crate) fn resume(&self) {
        self.change(|state| {
            state.suspended = state.suspended.saturating_sub(1);

            // NB: It is only left if whoever asked panicked.
            if state.suspended == 0 && state.question.take().is_some() {
                state.asides.push(Aside::Break);
            }
        });
    }

    /// Leave the terminal to `f`, which writes whole lines to it by other means.
    ///
    /// If something is being asked, the question is written again after them.
    pub(crate) fn interject<T>(&self, f: impl FnOnce() -> T) -> T {
        let _suspended = self.suspend();

        self.change(|state| {
            if state.question.is_some() {
                state.asides.push(Aside::Break);
            }
        });

        let value = f();

        self.change(|state| {
            let question = state.question.clone();
            state.asides.extend(question.map(Aside::Question));
        });

        value
    }

    /// Remove what is drawn and write what was held back, even if the terminal is
    /// still suspended. Nothing is drawn after this, while lines and results are
    /// still written.
    ///
    /// Fails if results could not be written, other than because whoever read
    /// them stopped doing so, such as `head`.
    pub(crate) fn finish(&self) -> Result<(), Error> {
        self.change(|state| {
            state.finished = true;
            state.live.clear();

            if state.question.take().is_some() {
                state.items.insert(0, Item::Break);
            }
        });

        match self.lock().error.take() {
            Some(error) => Err(error).context(Message::WritingStdout),
            None => Ok(()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Change what is to be written, and write it.
    fn change(&self, f: impl FnOnce(&mut State)) {
        self.enqueue(f);
        self.flush();
    }

    fn enqueue(&self, f: impl FnOnce(&mut State)) {
        let mut state = self.lock();
        f(&mut state);
        state.changed = true;
    }

    /// Write everything there is to write. If another thread is doing so already
    /// this waits for it.
    pub(crate) fn flush(&self) {
        let current = thread::current().id();
        let mut state = self.lock();

        while let Some(writer) = state.writer {
            if writer == current {
                // NB: This was called by what is being written to, further up on
                // this thread, which looks for more before it is done.
                return;
            }

            state = self
                .idle
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }

        state.writer = Some(current);
        drop(state);

        let _writing = Writing { terminal: self };
        let mut screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);

        loop {
            // NB: The lock must be gone before anything is written.
            let work = self.lock().take();

            let Some(work) = work else {
                break;
            };

            if let Err(error) = screen.write(work, self.size()) {
                self.lock().error.get_or_insert(error);
            }
        }
    }
}

/// Lets others write when dropped, a panicking writer included.
struct Writing<'a> {
    terminal: &'a Terminal,
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        self.terminal.lock().writer = None;
        self.terminal.idle.notify_all();
    }
}

/// The terminal is left to something else until this is dropped.
#[must_use = "the terminal is resumed when this is dropped"]
pub(crate) struct Suspended<'a> {
    terminal: &'a Terminal,
}

impl Suspended<'_> {
    /// Whether lines can be taken back.
    pub(crate) fn is_live(&self) -> bool {
        self.terminal.live
    }

    /// Write a line to stderr right away.
    pub(crate) fn line(&self, line: Line) {
        self.terminal
            .change(|state| state.asides.push(Aside::Line(line)));
    }

    /// Write a line to stderr right away, leaving the cursor after it for an
    /// answer.
    pub(crate) fn ask(&self, line: Line) {
        self.terminal.change(|state| {
            state.question = Some(line.clone());
            state.asides.push(Aside::Question(line));
        });
    }

    /// Go on after a question was answered, where `answer` is what was typed if
    /// that was shown.
    ///
    /// While live, all that was written since the terminal was suspended is
    /// replaced by `line`. Otherwise it stays as it is.
    pub(crate) fn answered(&self, answer: Option<&str>, line: Option<Line>) {
        self.terminal.change(|state| {
            // NB: It is gone if the run ended in the meantime, and so is its line.
            if state.question.take().is_none() {
                return;
            }

            if answer.is_none() {
                state.asides.push(Aside::End);
            }

            if self.is_live() {
                let answer = answer.map_or(0, typed_width);
                state.asides.push(Aside::TakeBack { answer });
                state.asides.extend(line.map(Aside::Line));
            }
        });
    }

    /// Go on after a question which was not answered. It stays, with whatever was
    /// typed.
    pub(crate) fn give_up(&self) {
        self.terminal.change(|state| {
            if state.question.take().is_some() {
                state.asides.push(Aside::Break);
            }
        });
    }
}

impl Drop for Suspended<'_> {
    fn drop(&mut self) {
        self.terminal.resume();
    }
}

/// How wide a terminal shows what is typed, where control characters are shown as
/// the likes of `^X`.
fn typed_width(text: &str) -> usize {
    text.chars()
        .map(|c| {
            if c.is_control() {
                2
            } else {
                c.width().unwrap_or(0)
            }
        })
        .sum()
}

/// What has been written.
struct Screen {
    stderr: Box<dyn Write + Send>,
    /// `None` once it could not be written to, so that nothing follows a gap.
    stdout: Option<Box<dyn Write + Send>>,
    stderr_accent: Option<Accent>,
    stdout_accent: Option<Accent>,
    /// The lines right above the cursor, which is at the start of a line.
    drawn: Vec<Drawn>,
    /// How many columns there were when they were drawn.
    columns: u16,
    /// How wide the lines are which were written since the terminal was
    /// suspended, and which can be taken back.
    asides: Vec<usize>,
}

#[derive(PartialEq, Eq)]
struct Drawn {
    text: String,
    width: usize,
}

impl Screen {
    /// Fails if results can't be written. Nothing can be done about stderr, so
    /// that is ignored.
    fn write(&mut self, work: Work, size: Size) -> io::Result<()> {
        let live = self.render_live(work.live, size);
        let mut result = Ok(());
        let mut buf = String::new();

        // What is drawn already can stay for as long as it is the same, if it
        // stays where it is.
        let same =
            if work.items.is_empty() && work.asides.is_empty() && self.columns == size.columns {
                let pairs = self.drawn.iter().zip(&live);
                pairs.take_while(|(old, new)| old == new).count()
            } else {
                0
            };

        self.erase(same, size, &mut buf);

        for item in work.items {
            match item {
                Item::Kept(kept) => {
                    buf.push_str(&kept.render(self.stderr_accent));
                    buf.push('\n');
                }
                Item::Results(printed) => {
                    self.write_stderr(&mem::take(&mut buf));
                    result = result.and(self.write_stdout(printed));
                }
                Item::Break => buf.push('\n'),
            }
        }

        for aside in work.asides {
            self.write_aside(aside, size, &mut buf);
        }

        if !work.is_held {
            self.asides.clear();
        }

        for line in live.into_iter().skip(same) {
            buf.push_str(&line.text);
            buf.push('\n');
            self.drawn.push(line);
        }

        self.columns = size.columns;
        self.write_stderr(&buf);
        result
    }

    fn write_aside(&mut self, aside: Aside, size: Size, buf: &mut String) {
        match aside {
            Aside::Line(line) => {
                self.asides.push(line.render(None).width());
                buf.push_str(&line.render(self.stderr_accent));
                buf.push('\n');
            }
            Aside::Question(line) => {
                self.asides
                    .push(line.render(None).width().saturating_add(1));
                buf.push_str(&line.render(self.stderr_accent));
                buf.push(' ');
            }
            Aside::Break => {
                self.asides.clear();
                buf.push('\n');
            }
            Aside::End => buf.push('\n'),
            Aside::TakeBack { answer } => {
                if let Some(question) = self.asides.last_mut() {
                    *question = question.saturating_add(answer);
                }

                erase_rows(mem::take(&mut self.asides).into_iter(), size, buf);
            }
        }
    }

    fn render_live(&self, lines: Vec<Line>, size: Size) -> Vec<Drawn> {
        let columns = usize::from(size.columns).saturating_sub(1).max(1);
        // NB: What has scrolled off the screen can't be erased.
        let rows = usize::from(size.rows).saturating_sub(1);

        lines
            .into_iter()
            .take(rows)
            .map(|mut line| {
                line.truncate(columns);

                Drawn {
                    text: line.render(self.stderr_accent),
                    width: line.render(None).width(),
                }
            })
            .collect()
    }

    /// Erase what is drawn but for the first `keep` lines.
    fn erase(&mut self, keep: usize, size: Size, buf: &mut String) {
        let widths = self.drawn.iter().skip(keep).map(|line| line.width);
        erase_rows(widths, size, buf);
        self.drawn.truncate(keep);
    }

    fn write_stderr(&mut self, text: &str) {
        if !text.is_empty() {
            _ = self.stderr.write_all(text.as_bytes());
            _ = self.stderr.flush();
        }
    }

    fn write_stdout(&mut self, printed: Stdout) -> io::Result<()> {
        let Some(stdout) = &mut self.stdout else {
            return Ok(());
        };

        let bytes = match printed {
            Stdout::Lines(lines) => {
                let mut text = String::new();

                for line in lines {
                    text.push_str(&line.render(self.stdout_accent));
                    text.push('\n');
                }

                text.into_bytes()
            }
            Stdout::Bytes(bytes) => bytes,
        };

        let result = stdout.write_all(&bytes).and_then(|()| stdout.flush());

        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                self.stdout = None;

                // NB: Whoever reads it has seen enough.
                if error.kind() == io::ErrorKind::BrokenPipe {
                    Ok(())
                } else {
                    Err(error)
                }
            }
        }
    }
}

/// Erase the lines right above the cursor, which are this wide.
fn erase_rows(widths: impl Iterator<Item = usize>, size: Size, buf: &mut String) {
    // NB: Terminals wrap what they show anew when they become narrower, so that a
    // line takes up several rows.
    let columns = usize::from(size.columns).max(1);
    let rows = widths
        .map(|width| width.div_ceil(columns).max(1))
        .sum::<usize>();

    if rows > 0 {
        _ = write!(buf, "\x1b[{rows}A\r\x1b[J");
    }
}

/// Splits what a program prints into lines.
#[derive(Debug, Default)]
pub(crate) struct OutputLines {
    partial: Vec<u8>,
}

impl OutputLines {
    /// Add what was printed, giving the lines which are complete.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut lines = Vec::new();
        let mut parts = bytes.split(|&b| b == b'\n');
        let last = parts.next_back().unwrap_or_default();

        for part in parts {
            self.partial.extend_from_slice(part);
            lines.push(mem::take(&mut self.partial));
        }

        self.partial.extend_from_slice(last);

        // NB: A progress bar can go on for long without ending its line, and only
        // its last state is shown.
        let shown = self.partial.trim_ascii_end();

        if let Some(end) = shown.iter().rposition(|&b| b == b'\r') {
            self.partial.drain(..=end);
        }

        lines
    }

    /// The last line if it was not ended.
    pub(crate) fn finish(&mut self) -> Option<Vec<u8>> {
        let partial = mem::take(&mut self.partial);
        (!partial.is_empty()).then_some(partial)
    }
}

/// Clean up a line printed by a program, so that it can't affect anything but
/// itself. Of its escape sequences only colours are kept, if `coloured` is set.
pub(crate) fn clean_output(line: &[u8], coloured: bool) -> String {
    let text = String::from_utf8_lossy(line);
    let text = text.trim_end_matches(['\r', '\n']);
    // NB: Progress bars overwrite their line, so only the last state is shown.
    let text = text.rsplit('\r').next().unwrap_or(text);

    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    // Whether a colour is set which has not been reset.
    let mut is_set = false;

    while let Some(c) = chars.next() {
        // What follows an escape also exists as a single character.
        let sequence = match c {
            '\x1b' => chars.next_if(|c| ('0'..='~').contains(c)).or(Some('\x1b')),
            '\u{9b}' => Some('['),
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => Some(']'),
            _ => None,
        };

        match sequence {
            Some('[') => {
                let mut params = String::new();

                while let Some(c) = chars.next_if(|c| (' '..='?').contains(c)) {
                    params.push(c);
                }

                let end = chars.next_if(|c| ('@'..='~').contains(c));

                // NB: With anything else in it, it is something other than a
                // colour.
                let is_colour =
                    end == Some('m') && params.chars().all(|c| matches!(c, '0'..='9' | ';' | ':'));

                if coloured && is_colour {
                    _ = write!(out, "\x1b[{params}m");
                    is_set = !params.chars().all(|c| c == '0');
                }
            }
            // Text for the terminal itself, such as a title or a link.
            Some(']' | 'P' | 'X' | '^' | '_') => {
                // NB: An escape ends it, whatever that is the start of.
                while let Some(c) = chars.next_if(|&c| c != '\x1b') {
                    if matches!(c, '\x07' | '\u{9c}') {
                        break;
                    }
                }
            }
            // Such as `ESC ( B`, which picks a character set.
            Some('\x1b') => {
                while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
                chars.next_if(|c| ('0'..='~').contains(c));
            }
            Some(_) => {}
            None if c.is_control() && c != '\t' => {}
            None => out.push(c),
        }
    }

    if is_set {
        out.push_str("\x1b[0m");
    }

    out
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicU16, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, OnceLock, Weak};

    use super::*;
    use crate::line::Role;

    /// What was written, to one or both of stderr and stdout.
    #[derive(Clone, Default)]
    pub(crate) struct Buf(Arc<Mutex<Vec<u8>>>);

    impl Buf {
        pub(crate) fn bytes(&self) -> Vec<u8> {
            self.0.lock().unwrap().clone()
        }

        pub(crate) fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }

        /// What was written since the last time.
        pub(crate) fn take(&self) -> String {
            String::from_utf8(mem::take(&mut *self.0.lock().unwrap())).unwrap()
        }

        /// What a terminal shows, which wraps lines that are too long for it.
        pub(crate) fn shown(&self, columns: usize) -> String {
            let text = self.text();
            let mut chars = text.chars();
            let mut rows = vec![String::new()];
            let mut row = 0;

            while let Some(c) = chars.next() {
                match c {
                    '\n' => {
                        row += 1;
                        rows.resize(rows.len().max(row + 1), String::new());
                    }
                    // NB: It is always followed by erasing the line.
                    '\r' => assert!(chars.as_str().starts_with("\x1b[J")),
                    '\x1b' => {
                        let sequence = chars.as_str().strip_prefix('[').unwrap();
                        let end = sequence.find(char::is_alphabetic).unwrap();
                        let (params, rest) = sequence.split_at(end);
                        chars = rest.chars();

                        match chars.next() {
                            Some('A') => row -= params.parse::<usize>().unwrap(),
                            Some('J') => {
                                rows.truncate(row + 1);
                                rows[row].clear();
                            }
                            Some('m') => {}
                            end => panic!("unexpected sequence: {end:?}"),
                        }
                    }
                    c => {
                        if rows[row].width() + c.width().unwrap() > columns {
                            row += 1;
                            rows.insert(row, String::new());
                        }

                        rows[row].push(c);
                    }
                }
            }

            rows.join("\n")
        }
    }

    impl Write for Buf {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Can't be written to.
    #[derive(Clone)]
    struct Broken(io::ErrorKind, Arc<AtomicU16>);

    impl Broken {
        fn new(kind: io::ErrorKind) -> Self {
            Self(kind, Arc::default())
        }

        fn attempts(&self) -> u16 {
            self.1.load(Ordering::Relaxed)
        }
    }

    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            self.1.fetch_add(1, Ordering::Relaxed);
            Err(self.0.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(self.0.into())
        }
    }

    /// Calls a function before it writes.
    struct Before<F>(F, Buf);

    impl<F> Write for Before<F>
    where
        F: FnMut(),
    {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (self.0)();
            self.1.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    const PLAIN: Options = Options {
        live: false,
        stderr_accent: None,
        stdout_accent: None,
    };

    const LIVE: Options = Options {
        live: true,
        ..PLAIN
    };

    fn size(columns: u16, rows: u16) -> impl Fn() -> Option<Size> {
        move || Some(Size { columns, rows })
    }

    /// Stderr and stdout are the same terminal.
    fn terminal(options: Options, columns: u16, rows: u16) -> (Terminal, Buf) {
        let buf = Buf::default();
        let terminal = Terminal::new(options, size(columns, rows), buf.clone(), buf.clone());
        (terminal, buf)
    }

    fn line(text: &str) -> Line {
        let mut line = Line::default();
        line.push(Role::Plain, text);
        line
    }

    fn lines<const N: usize>(text: [&str; N]) -> Vec<Line> {
        text.map(line).into()
    }

    #[test]
    fn lines_stay_above_what_is_drawn() {
        let (terminal, buf) = terminal(LIVE, 20, 10);

        terminal.draw(lines(["a", "b"]));
        assert_eq!(buf.shown(20), "a\nb\n");
        terminal.keep([line("one")]);
        assert_eq!(buf.shown(20), "one\na\nb\n");
        terminal.update([line("two")], Some(lines(["b"])));
        assert_eq!(buf.shown(20), "one\ntwo\nb\n");
        terminal.draw(Vec::new());
        assert_eq!(buf.shown(20), "one\ntwo\n");
    }

    #[test]
    fn only_what_changed_is_written() {
        let (terminal, buf) = terminal(LIVE, 20, 10);

        terminal.draw(lines(["a", "b", "c"]));
        assert_eq!(buf.take(), "a\nb\nc\n");
        terminal.draw(lines(["a", "b", "c"]));
        assert_eq!(buf.take(), "");
        terminal.draw(lines(["a", "B", "c"]));
        assert_eq!(buf.take(), "\x1b[2A\r\x1b[JB\nc\n");
        terminal.draw(lines(["a", "B", "c", "d"]));
        assert_eq!(buf.take(), "d\n");
        terminal.draw(lines(["a"]));
        assert_eq!(buf.take(), "\x1b[3A\r\x1b[J");
    }

    #[test]
    fn nothing_is_drawn_unless_live() {
        let (terminal, buf) = terminal(PLAIN, 5, 10);

        assert!(!terminal.start_draw(Duration::ZERO));
        terminal.update([line("longer than that")], Some(lines(["a"])));
        assert_eq!(buf.text(), "longer than that\n");
    }

    #[test]
    fn what_changes_all_the_time_is_drawn_now_and_then() {
        let (terminal, _) = terminal(LIVE, 20, 10);
        let start_draw = |millis| terminal.start_draw(Duration::from_millis(millis));

        assert!(start_draw(0));
        assert!(!start_draw(49));
        assert!(start_draw(50));
        assert!(!start_draw(99));

        {
            let _suspended = terminal.suspend();
            assert!(!start_draw(200));
        }

        assert!(start_draw(200));
        // The time going backwards is not a reason to draw.
        assert!(!start_draw(0));
    }

    #[test]
    fn what_is_drawn_is_cut_to_the_terminal() {
        let (terminal, buf) = terminal(LIVE, 10, 4);

        assert_eq!(
            terminal.room(),
            Size {
                columns: 9,
                rows: 3
            }
        );

        for _ in 0..3 {
            terminal.keep([line("a line which wraps")]);
            terminal.draw(lines(["123456789", "1234567890", "日本語日本", "gone"]));
            terminal.draw(Vec::new());
        }

        let wrapped = "a line whi\nch wraps\n";
        assert_eq!(buf.shown(10), wrapped.repeat(3));
        terminal.draw(lines(["123456789", "1234567890", "日本語日本", "gone"]));

        assert_eq!(
            buf.shown(10),
            format!("{}123456789\n12345678…\n日本語日…\n", wrapped.repeat(3))
        );
    }

    #[test]
    fn unknown_and_tiny_sizes() {
        for size in [None, Some((0, 0)), Some((80, 0))] {
            let size = size.map(|(columns, rows)| Size { columns, rows });
            let terminal = Terminal::new(LIVE, move || size, io::sink(), io::sink());

            assert_eq!(
                terminal.room(),
                Size {
                    columns: 79,
                    rows: 23
                }
            );
        }

        let (terminal, buf) = terminal(LIVE, 1, 1);
        terminal.draw(lines(["abc"]));
        assert_eq!(buf.text(), "");
    }

    #[test]
    fn becoming_narrower_wraps_what_is_drawn() {
        let buf = Buf::default();
        let columns = Arc::new(AtomicU16::new(20));

        let size = {
            let columns = columns.clone();

            move || {
                Some(Size {
                    columns: columns.load(Ordering::Relaxed),
                    rows: 24,
                })
            }
        };

        let terminal = Terminal::new(LIVE, size, buf.clone(), buf.clone());
        terminal.draw(lines(["0123456789abcde", "", "x"]));
        buf.take();

        // Drawn again although it is the same, with the first line on two rows.
        columns.store(10, Ordering::Relaxed);
        terminal.draw(lines(["0123456789abcde", "", "x"]));
        assert_eq!(buf.take(), "\x1b[4A\r\x1b[J01234567…\n\nx\n");

        columns.store(20, Ordering::Relaxed);
        terminal.draw(lines(["0123456789abcde", "", "x"]));
        assert_eq!(buf.take(), "\x1b[3A\r\x1b[J0123456789abcde\n\nx\n");
    }

    #[test]
    fn results_go_to_stdout() {
        let (stderr, stdout) = (Buf::default(), Buf::default());
        let options = Options {
            stderr_accent: Some(Accent::Cyan),
            ..LIVE
        };
        let terminal = Terminal::new(options, size(10, 10), stderr.clone(), stdout.clone());
        let mut task = Line::default();
        task.push(Role::Task, "task");

        terminal.draw(vec![task.clone()]);
        terminal.print(vec![task, line("wider than the terminal")]);
        terminal.keep([line("kept")]);
        terminal.finish().unwrap();

        assert_eq!(stdout.text(), "task\nwider than the terminal\n");
        assert_eq!(stderr.shown(10), "kept\n");
        assert!(stderr.text().contains("\x1b[36mtask\x1b[0m\n"));
    }

    #[test]
    fn links_only_go_to_coloured_stdout() {
        for (stdout_accent, expected) in [
            (None, "see docs\n"),
            (
                Some(Accent::Cyan),
                "see \x1b]8;;https://e.com\x1b\\docs\x1b]8;;\x1b\\\n",
            ),
        ] {
            let (stderr, stdout) = (Buf::default(), Buf::default());
            let options = Options {
                stdout_accent,
                ..LIVE
            };
            let terminal = Terminal::new(options, size(4, 10), stderr.clone(), stdout.clone());
            let mut line = line("see ");
            line.push_link(Role::Plain, "docs", Some("https://e.com"));
            terminal.print(vec![line]);
            terminal.finish().unwrap();
            assert_eq!(stdout.text(), expected);
        }
    }

    #[test]
    fn bytes_go_to_stdout_as_they_are() {
        let (stderr, stdout) = (Buf::default(), Buf::default());
        let options = Options {
            stdout_accent: Some(Accent::Cyan),
            ..LIVE
        };
        let terminal = Terminal::new(options, size(4, 10), stderr.clone(), stdout.clone());

        terminal.print(lines(["a"]));
        terminal.print(Stdout::Bytes(b"\0\t\r\n\x1b[1mwider\xff".to_vec()));
        terminal.print(Stdout::Bytes(Vec::new()));
        terminal.print(Stdout::Bytes(b"b".to_vec()));
        terminal.finish().unwrap();

        assert_eq!(stdout.bytes(), b"a\n\0\t\r\n\x1b[1mwider\xffb");
        assert_eq!(stderr.text(), "");
    }

    #[test]
    fn what_is_drawn_is_gone_before_results() {
        let (terminal, buf) = terminal(LIVE, 20, 10);

        terminal.draw(lines(["a"]));
        terminal.print(lines(["result"]));
        assert_eq!(buf.take(), "a\n\x1b[1A\r\x1b[Jresult\na\n");
    }

    #[test]
    fn suspending_holds_back_everything() {
        let (terminal, buf) = terminal(LIVE, 20, 10);

        terminal.draw(lines(["a"]));
        let outer = terminal.suspend();
        assert_eq!(buf.shown(20), "");

        {
            let _inner = terminal.suspend();
            terminal.draw(lines(["b"]));
            terminal.keep([line("one")]);
        }

        // The inner one being done doesn't resume anything.
        terminal.print(lines(["two"]));
        assert_eq!(buf.shown(20), "");

        // As a program would.
        buf.clone().write_all(b"Password:\n").unwrap();
        drop(outer);
        assert_eq!(buf.shown(20), "Password:\none\ntwo\nb\n");
    }

    #[test]
    fn a_question_is_replaced_by_its_answer() {
        for (options, shown, expected) in [
            (LIVE, Some("y"), "kept\nGo on? yes\na\n"),
            (LIVE, None, "kept\nGo on? yes\na\n"),
            (PLAIN, Some("y"), "kept\nOthers go on.\nGo on? y\n"),
            (PLAIN, None, "kept\nOthers go on.\nGo on? \n"),
        ] {
            let (terminal, buf) = terminal(options, 20, 10);
            terminal.update([line("kept")], Some(lines(["a"])));

            {
                let suspended = terminal.suspend();
                suspended.line(line("Others go on."));
                suspended.ask(line("Go on?"));
                assert_eq!(buf.shown(20), "kept\nOthers go on.\nGo on? ");

                // What is typed is echoed by the terminal.
                if let Some(shown) = shown {
                    let echoed = format!("{shown}\n");
                    buf.clone().write_all(echoed.as_bytes()).unwrap();
                }

                suspended.answered(shown, Some(line("Go on? yes")));
            }

            assert_eq!(buf.shown(20), expected);
        }
    }

    #[test]
    fn a_question_which_wraps_is_taken_back() {
        let columns = Arc::new(AtomicU16::new(40));
        let buf = Buf::default();

        let size = {
            let columns = columns.clone();

            move || {
                let columns = columns.load(Ordering::Relaxed);
                Some(Size { columns, rows: 10 })
            }
        };

        let terminal = Terminal::new(LIVE, size, buf.clone(), buf.clone());
        let suspended = terminal.suspend();
        suspended.ask(line("Which one?"));
        assert_eq!(buf.take(), "Which one? ");

        // The terminal wraps it anew, into 11 + 10 columns.
        columns.store(7, Ordering::Relaxed);
        suspended.answered(Some("0123456789"), None);
        assert_eq!(buf.take(), "\x1b[3A\r\x1b[J");
    }

    #[test]
    fn a_question_which_was_not_answered_stays() {
        let (terminal, buf) = terminal(LIVE, 20, 10);
        terminal.draw(lines(["a"]));
        let suspended = terminal.suspend();

        suspended.ask(line("Go on?"));
        suspended.give_up();
        suspended.ask(line("Go on?"));
        // Whoever asked panicked.
        drop(suspended);
        assert_eq!(buf.shown(20), "Go on? \nGo on? \na\n");
    }

    #[test]
    fn finishing_leaves_nothing_drawn() {
        let (terminal, buf) = terminal(LIVE, 20, 10);

        terminal.draw(lines(["a"]));
        terminal.finish().unwrap();
        assert_eq!(buf.shown(20), "");

        terminal.update([line("late")], Some(lines(["b"])));
        assert!(!terminal.start_draw(Duration::ZERO));
        terminal.finish().unwrap();
        assert_eq!(buf.shown(20), "late\n");
    }

    #[test]
    fn finishing_during_a_question() {
        let (terminal, buf) = terminal(LIVE, 20, 10);
        terminal.draw(lines(["a"]));

        let suspended = terminal.suspend();
        suspended.ask(line("Go on?"));
        terminal.keep([line("cancelled")]);
        terminal.finish().unwrap();
        assert_eq!(buf.shown(20), "Go on? \ncancelled\n");

        terminal.keep([line("bye")]);
        drop(suspended);
        assert_eq!(buf.shown(20), "Go on? \ncancelled\nbye\n");
    }

    #[test]
    fn closed_stdout_is_not_an_error() {
        let (stderr, stdout) = (Buf::default(), Broken::new(io::ErrorKind::BrokenPipe));
        let terminal = Terminal::new(LIVE, size(20, 10), stderr.clone(), stdout.clone());

        terminal.print(lines(["a"]));
        terminal.print(lines(["b"]));
        terminal.keep([line("kept")]);
        terminal.finish().unwrap();

        assert_eq!(stdout.attempts(), 1);
        assert_eq!(stderr.text(), "kept\n");
    }

    #[test]
    fn results_which_are_lost_are_an_error() {
        let stdout = Broken::new(io::ErrorKind::StorageFull);
        let terminal = Terminal::new(PLAIN, size(20, 10), io::sink(), stdout.clone());

        terminal.print(lines(["a"]));
        terminal.print(lines(["b"]));
        let error = terminal.finish().unwrap_err();

        assert_eq!(error.to_string(), "Writing to stdout");
        assert!(std::error::Error::source(&error).is_some());
        assert_eq!(stdout.attempts(), 1);
        // It is told once.
        terminal.finish().unwrap();
    }

    #[test]
    fn closed_stderr_does_not_matter() {
        let (stderr, stdout) = (Broken::new(io::ErrorKind::BrokenPipe), Buf::default());
        let terminal = Terminal::new(LIVE, size(20, 10), stderr, stdout.clone());

        terminal.update([line("kept")], Some(lines(["a"])));
        terminal.print(lines(["result"]));
        terminal.finish().unwrap();
        assert_eq!(stdout.text(), "result\n");
    }

    /// A terminal which calls `f` with itself the first time it is written to.
    fn terminal_calling(f: impl Fn(&Terminal) + Send + 'static) -> (Arc<Terminal>, Buf) {
        let buf = Buf::default();
        let this = Arc::new(OnceLock::<Weak<Terminal>>::new());

        let stderr = {
            let this = this.clone();
            let mut f = Some(f);

            let call = move || {
                if let Some(f) = f.take() {
                    f(&this.get().unwrap().upgrade().unwrap());
                }
            };

            Before(call, buf.clone())
        };

        let terminal = Arc::new(Terminal::new(LIVE, size(20, 10), stderr, buf.clone()));
        this.set(Arc::downgrade(&terminal)).unwrap();
        (terminal, buf)
    }

    #[test]
    fn logging_while_writing() {
        let (terminal, buf) = terminal_calling(|terminal| {
            terminal.update([line("logged")], Some(lines(["b"])));
            terminal.print(lines(["result"]));
            drop(terminal.suspend());
        });

        terminal.update([line("one")], Some(lines(["a"])));
        assert_eq!(buf.shown(20), "one\nlogged\nresult\nb\n");
    }

    #[test]
    fn a_writer_which_panics_does_not_block_others() {
        let (terminal, buf) = terminal_calling(|_| panic!("on purpose"));

        thread::scope(|s| {
            let result = s.spawn(|| terminal.keep([line("lost")])).join();
            assert!(result.is_err());
        });

        terminal.keep([line("kept")]);
        assert_eq!(buf.text(), "kept\n");
    }

    #[test]
    fn suspending_waits_for_others() {
        let (writing, is_writing) = mpsc::channel();
        let (go_on, may_go_on) = mpsc::channel();

        let (terminal, buf) = terminal_calling(move |_| {
            writing.send(()).unwrap();
            may_go_on.recv().unwrap();
        });

        thread::scope(|s| {
            s.spawn(|| terminal.keep([line("one")]));
            is_writing.recv().unwrap();

            let suspending = s.spawn(|| {
                let _suspended = terminal.suspend();
                buf.text()
            });

            go_on.send(()).unwrap();
            assert_eq!(suspending.join().unwrap(), "one\n");
        });
    }

    #[test]
    fn many_threads() {
        let (terminal, buf) = terminal(LIVE, 20, 10);

        thread::scope(|s| {
            for thread in 0..4 {
                let terminal = &terminal;

                s.spawn(move || {
                    for n in 0..50 {
                        let text = format!("{thread} {n}");
                        terminal.update([line(&text)], Some(lines(["a", "b"])));

                        if n % 10 == 0 {
                            let suspended = terminal.suspend();
                            suspended.line(line("asked"));
                        }
                    }
                });
            }
        });

        terminal.finish().unwrap();
        let shown = buf.shown(20);

        for thread in 0..4 {
            let start = format!("{thread} ");
            let found = shown.lines().filter_map(|line| line.strip_prefix(&start));
            let found = found.map(|n| n.parse().unwrap()).collect::<Vec<u32>>();
            assert_eq!(found, (0..50).collect::<Vec<_>>());
        }

        assert_eq!(shown.lines().count(), 4 * 50 + 4 * 5);
    }

    #[test]
    fn output_of_programs() {
        for (stderr_accent, expected) in [
            (None, " red\n\n"),
            (Some(Accent::Cyan), " \x1b[31mred\x1b[0m\n\n"),
        ] {
            let options = Options {
                stderr_accent,
                ..LIVE
            };

            let (terminal, buf) = terminal(options, 20, 10);

            terminal.keep([
                Kept::Output(b" \x1b[31mred\x1b[2J".to_vec()),
                Kept::Output(b"\x1b[2J".to_vec()),
            ]);

            assert_eq!(buf.text(), expected);
        }
    }

    #[test]
    fn output_can_not_affect_the_terminal() {
        for (text, expected) in [
            ("\x1b[1;31merror\x1b[0m: no\r\n", "error: no"),
            ("\x1b[2J\x1b[5Agone\x07\0\x08", "gone"),
            (" 10%\r 50%\r100%\r", "100%"),
            ("a\tb", "a\tb"),
            // Links and titles, ended in each way there is or not at all.
            (
                "see \x1b]8;;https://example.com\x1b\\this\x1b]8;;\x07",
                "see this",
            ),
            ("\x1b]0;title\u{9c}a\x1bPdata\x1b[31mb", "ab"),
            ("a\x1b]0;title", "a"),
            // Character sets, such as by `tput sgr0`.
            ("a\x1b(B\x1b[mb", "ab"),
            ("\x1b7a\x1b8b\x1bc", "ab"),
            // The same as single characters.
            ("\u{9b}2Ja\u{9d}0;title\x07b\u{85}", "ab"),
            // Sequences which are cut off, or broken by another.
            ("a\x1b", "a"),
            ("a\x1b[3", "a"),
            ("a\x1b[3\x1b[2Jb", "ab"),
            ("a\x1b\x1b[2Jb", "ab"),
        ] {
            assert_eq!(clean_output(text.as_bytes(), false), expected, "{text:?}");
        }

        assert_eq!(clean_output(b"a\xff\x9b2Jb", false), "a\u{fffd}\u{fffd}2Jb");
    }

    #[test]
    fn output_keeps_only_colours() {
        for (text, expected) in [
            ("\x1b[32mok\x1b[0m\x1b[K", "\x1b[32mok\x1b[0m"),
            ("\x1b[32mok\x1b[m", "\x1b[32mok\x1b[m"),
            ("\x1b[38;5;1mno reset", "\x1b[38;5;1mno reset\x1b[0m"),
            ("\x1b[4:3mcurly\x1b[0m", "\x1b[4:3mcurly\x1b[0m"),
            // These end like a colour, but change how keys are sent and move the
            // cursor.
            ("\x1b[>4;2ma", "a"),
            ("\x1b[\x1b8ma", "ma"),
            ("\x1b[\x085ma", "5ma"),
        ] {
            assert_eq!(clean_output(text.as_bytes(), true), expected, "{text:?}");
        }
    }

    #[test]
    fn output_is_never_cut_off() {
        let long = format!("  {}  ", "日".repeat(100_000));
        assert_eq!(clean_output(long.as_bytes(), true), long);
    }

    #[test]
    fn output_is_split_into_lines() {
        let mut output = OutputLines::default();

        assert_eq!(output.push(b"a"), [b""; 0]);
        assert_eq!(output.push(b"b\r"), [b""; 0]);
        assert_eq!(output.push(b"\n\nc\nd"), [&b"ab\r"[..], b"", b"c"]);
        assert_eq!(output.push(b""), [b""; 0]);
        assert_eq!(output.finish().as_deref(), Some(&b"d"[..]));
        assert_eq!(output.finish(), None);

        // Only the last state of a progress bar is remembered.
        for n in 0..100 {
            assert_eq!(output.push(format!("\r{n}%").as_bytes()), [b""; 0]);
            assert!(output.partial.len() <= 3);
        }

        assert_eq!(output.push(b"\rdone\n"), [b"99%\rdone"]);
    }
}
