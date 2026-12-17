//! What a command was run for: lists, tables, diffs and data, which go to
//! stdout.
//!
//! An application says what they hold. [`Printed::layout`] decides what that
//! looks like, which depends on whether stdout is a terminal: there a table is
//! made to fit and a diff is made to be read, of which only the start is shown if
//! it is long. Anywhere else nothing is cut off, and a diff is a patch which
//! `git apply` takes. Data is never changed.

use std::fmt::Write as _;
use std::ops::Range;

use similar::{Algorithm, DiffTag};

use crate::line::{Line, Role, format_bytes};
use crate::settings::Verbosity;
use crate::terminal::Stdout;

/// How many lines around a change are part of a diff.
const CONTEXT: usize = 3;

/// How many lines of a diff are shown in a terminal, under the one naming the
/// file, unless more is asked for.
const DIFF_LINES: usize = 40;

/// The columns a line number takes up at least.
const NUMBER_WIDTH: usize = 4;

/// What is between the columns of a table.
const GAP: &str = "  ";

/// Something which was printed to stdout.
///
/// This is called a result everywhere else, which in the code is what came out
/// of a task or step.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Printed {
    List(List),
    Table(Table),
    Diff(Diff),
    Data(Data),
}

impl Printed {
    /// What to write to stdout, where `columns` is how wide lines can be if it
    /// is a terminal, and `None` if it isn't.
    pub(crate) fn layout(self, columns: Option<usize>, verbosity: Verbosity) -> Stdout {
        let lines = match (self, columns) {
            (Printed::List(list), _) => list.layout(),
            (Printed::Table(table), columns) => table.layout(columns),
            (Printed::Diff(diff), Some(_)) => diff.layout(verbosity >= Verbosity::Verbose),
            (Printed::Diff(diff), None) => diff.patch(),
            (Printed::Data(data), _) => return Stdout::Bytes(data.bytes),
        };

        Stdout::Lines(lines)
    }
}

pub(crate) mod sealed {
    use super::Printed;

    /// Keeps [`Printed`] to fanfare.
    pub struct Sealed(pub(crate) Printed);

    pub trait Seal {
        fn seal(self) -> Sealed;
    }
}

/// What can be printed with [`Scope::print`]: a [`List`], a [`Table`], a
/// [`Diff`] or [`Data`].
///
/// It can't be implemented outside of fanfare.
///
/// # Examples
///
/// ```
/// use fanfare::{Printable, Scope};
///
/// fn print_all(scope: &Scope, results: impl IntoIterator<Item: Printable>) {
///     for result in results {
///         scope.print(result);
///     }
/// }
/// ```
///
/// [`Scope::print`]: crate::Scope::print
pub trait Printable: sealed::Seal {}

macro_rules! printable {
    ($($ty:ident),*) => {
        $(
            impl sealed::Seal for $ty {
                fn seal(self) -> sealed::Sealed {
                    sealed::Sealed(Printed::$ty(self))
                }
            }

            impl Printable for $ty {}
        )*
    };
}

printable!(List, Table, Diff, Data);

/// Data which is what the command was run for, such as a file it generated for
/// another program to read.
///
/// It is written to stdout byte for byte: nothing in it is replaced, cut off,
/// padded or coloured, and no line ending is added. That is also so in a
/// terminal, which obeys any escape sequences in it, so prefer a [`List`] for
/// text from elsewhere which is meant to be read.
///
/// A Windows console only takes UTF-8. Anything else can only be piped or
/// written to a file there.
///
/// # Examples
///
/// ```
/// use fanfare::{Data, Scope};
///
/// fn css(scope: &Scope, compiled: String) {
///     scope.print(Data::new(compiled));
/// }
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[must_use = "data is only written once it is printed"]
pub struct Data {
    bytes: Vec<u8>,
}

impl Data {
    /// The given bytes, which can also be a string.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Data;
    ///
    /// let css = Data::new("a {\n\tcolor: red;\n}\n");
    /// let magic = Data::new([0x89, b'P', b'N', b'G']);
    /// ```
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into(),
        }
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// What a part of a [`Text`] means, which is what its colour is picked by.
///
/// Without colour it looks like any other text.
///
/// # Examples
///
/// ```
/// use fanfare::{Meaning, Text};
///
/// fn changed(path: &str, is_new: bool) -> Text {
///     let meaning = if is_new { Meaning::Added } else { Meaning::Removed };
///     Text::new().path(path).plain(" ").mark(meaning, if is_new { "new" } else { "gone" })
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Meaning {
    /// Stands out from what is around it.
    Emphasis,
    /// Was added, or is new.
    Added,
    /// Was removed, or is gone.
    Removed,
    /// The path of a file or directory.
    Path,
    /// Less important than what is around it.
    Muted,
}

impl Meaning {
    fn role(self) -> Role {
        match self {
            Meaning::Emphasis => Role::Strong,
            Meaning::Added => Role::Added,
            Meaning::Removed => Role::Removed,
            Meaning::Path => Role::Path,
            Meaning::Muted => Role::Dim,
        }
    }
}

/// A line of a result, where parts of it can have a [`Meaning`]: an item of a
/// [`List`] or a cell of a [`Table`].
///
/// Parts without a meaning are plain, as is a string which is turned into one.
///
/// # Examples
///
/// ```
/// use fanfare::{List, Scope, Text};
///
/// fn show(scope: &Scope) {
///     let mut list = List::default();
///     list.push(Text::new().path("services/api.toml").plain(": ").added("replicas = 3"));
///     list.push("services/web.toml: unchanged");
///     scope.print(list);
/// }
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text {
    text: String,
    /// The parts of `text` which have a meaning, in order.
    marks: Vec<(Meaning, Range<usize>)>,
    /// The parts of `text` which link somewhere, in order.
    links: Vec<(String, Range<usize>)>,
}

impl Text {
    /// Text without anything in it.
    ///
    /// # Examples
    ///
    /// ```
    /// let text = fanfare::Text::new().plain("api ").emphasis("118");
    /// ```
    pub fn new() -> Self {
        Self::default()
    }

    /// Add text which means nothing in particular.
    ///
    /// # Examples
    ///
    /// ```
    /// let text = fanfare::Text::new().plain("up to date");
    /// ```
    pub fn plain(self, text: impl AsRef<str>) -> Self {
        self.with(None, text.as_ref())
    }

    /// Add text which means `meaning`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Meaning, Text};
    ///
    /// let text = Text::new().mark(Meaning::Added, "+3").plain(" lines");
    /// ```
    pub fn mark(self, meaning: Meaning, text: impl AsRef<str>) -> Self {
        self.with(Some(meaning), text.as_ref())
    }

    /// Add text which stands out, see [`Meaning::Emphasis`].
    ///
    /// # Examples
    ///
    /// ```
    /// let text = fanfare::Text::new().plain("version ").emphasis("1.8.3");
    /// ```
    pub fn emphasis(self, text: impl AsRef<str>) -> Self {
        self.mark(Meaning::Emphasis, text)
    }

    /// Add text which was added, see [`Meaning::Added`].
    ///
    /// # Examples
    ///
    /// ```
    /// let text = fanfare::Text::new().plain("serde ").added("1.0.228");
    /// ```
    pub fn added(self, text: impl AsRef<str>) -> Self {
        self.mark(Meaning::Added, text)
    }

    /// Add text which was removed, see [`Meaning::Removed`].
    ///
    /// # Examples
    ///
    /// ```
    /// let text = fanfare::Text::new().plain("serde ").removed("1.0.219");
    /// ```
    pub fn removed(self, text: impl AsRef<str>) -> Self {
        self.mark(Meaning::Removed, text)
    }

    /// Add the path of a file or directory, see [`Meaning::Path`].
    ///
    /// # Examples
    ///
    /// ```
    /// let text = fanfare::Text::new().path("Cargo.toml").plain(": no license");
    /// ```
    pub fn path(self, text: impl AsRef<str>) -> Self {
        self.mark(Meaning::Path, text)
    }

    /// Add text which is less important, see [`Meaning::Muted`].
    ///
    /// # Examples
    ///
    /// ```
    /// let text = fanfare::Text::new().plain("api ").muted("(cached)");
    /// ```
    pub fn muted(self, text: impl AsRef<str>) -> Self {
        self.mark(Meaning::Muted, text)
    }

    /// Add `text` which links to `url`, such as `file:///home/me/doc.pdf`.
    ///
    /// In a terminal which is coloured it is written as a hyperlink, which
    /// opens `url` when clicked if the terminal supports it. Everywhere else
    /// only `text` is written.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Text;
    ///
    /// let text = Text::new()
    ///     .link(Text::new().path("guide.pdf"), "file:///docs/guide.pdf")
    ///     .plain(" ")
    ///     .link("page 4", "file:///docs/guide.pdf#page=4");
    /// ```
    pub fn link(mut self, text: impl Into<Text>, url: impl Into<String>) -> Self {
        let text = text.into();
        let start = self.text.len();
        let mut at = 0;

        for (meaning, range) in &text.marks {
            let before = text.text.get(at..range.start).unwrap_or_default();
            self = self.with(None, before);
            let marked = text.text.get(range.clone()).unwrap_or_default();
            self = self.with(Some(*meaning), marked);
            at = range.end;
        }

        self = self.with(None, text.text.get(at..).unwrap_or_default());

        if !text.text.is_empty() {
            self.links.push((url.into(), start..self.text.len()));
        }

        self
    }

    fn with(mut self, meaning: Option<Meaning>, text: &str) -> Self {
        let start = self.text.len();
        self.text.push_str(text);

        if let Some(meaning) = meaning
            && !text.is_empty()
        {
            self.marks.push((meaning, start..self.text.len()));
        }

        self
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }

    /// The parts which mean `meaning`, in order.
    pub(crate) fn marked(&self, meaning: Meaning) -> impl Iterator<Item = &str> {
        let marks = self.marks.iter().filter(move |(m, _)| *m == meaning);
        marks.filter_map(|(_, range)| self.text.get(range.clone()))
    }

    /// The parts which link somewhere, with where they link to, in order.
    pub(crate) fn linked(&self) -> impl Iterator<Item = (&str, &str)> {
        let links = self.links.iter();
        links.filter_map(|(url, range)| Some((self.text.get(range.clone())?, url.as_str())))
    }

    fn line(&self) -> Line {
        let ranges = self.marks.iter().map(|(_, range)| range);
        let ranges = ranges.chain(self.links.iter().map(|(_, range)| range));

        let mut bounds = ranges
            .flat_map(|range| [range.start, range.end])
            .chain([0, self.text.len()])
            .collect::<Vec<_>>();

        bounds.sort_unstable();
        bounds.dedup();

        let mut out = Line::default();

        for pair in bounds.windows(2) {
            let &[start, end] = pair else {
                continue;
            };

            let within = |range: &Range<usize>| range.start <= start && end <= range.end;
            let mark = self.marks.iter().find(|(_, range)| within(range));
            let role = mark.map_or(Role::Plain, |(meaning, _)| meaning.role());
            let link = self.links.iter().find(|(_, range)| within(range));
            let text = self.text.get(start..end).unwrap_or_default();
            out.push_link(role, text, link.map(|(url, _)| url.as_str()));
        }

        out
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self {
            text,
            marks: Vec::new(),
            links: Vec::new(),
        }
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self::from(text.to_owned())
    }
}

impl From<&String> for Text {
    fn from(text: &String) -> Self {
        Self::from(text.clone())
    }
}

/// A list which is what the command was run for, such as the files it found.
///
/// Each item is a line on stdout, with nothing in front of it. Parts of an item
/// can have a [`Meaning`], see [`List::push`].
///
/// # Examples
///
/// ```
/// use fanfare::{List, Scope};
///
/// fn show(scope: &Scope) {
///     scope.print(List::new(["services/api.toml", "services/web.toml"]));
/// }
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[must_use = "a list is only shown once it is printed"]
pub struct List {
    items: Vec<Text>,
}

impl List {
    /// A list of the given items.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::List;
    ///
    /// let versions = [("api", 118), ("web", 42)];
    /// let list = List::new(versions.map(|(name, version)| format!("{name} {version}")));
    /// ```
    pub fn new(items: impl IntoIterator<Item: Into<String>>) -> Self {
        let items = items.into_iter().map(|item| Text::from(item.into()));

        Self {
            items: items.collect(),
        }
    }

    /// Add an item, which can be a [`Text`] with parts that have a meaning.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{List, Text};
    ///
    /// let mut list = List::new(["api"]);
    /// list.push(Text::new().plain("web ").muted("(frozen)"));
    /// ```
    pub fn push(&mut self, item: impl Into<Text>) {
        self.items.push(item.into());
    }

    pub(crate) fn items(&self) -> &[Text] {
        &self.items
    }

    fn layout(&self) -> Vec<Line> {
        self.items.iter().map(Text::line).collect()
    }
}

/// A table which is what the command was run for, such as the files it built and
/// how large they are.
///
/// The columns are described first, and then each row has a cell for each of
/// them.
///
/// # Examples
///
/// ```
/// use fanfare::{Cell, Scope, Table};
///
/// fn show(scope: &Scope) {
///     let mut table = Table::new()
///         .column("service")
///         .number("revision")
///         .number("image");
///
///     table.row([Cell::from("api"), Cell::from(118), Cell::bytes(31_000_000)]);
///     table.row([Cell::from("web"), Cell::from(42), Cell::bytes(48_200_000)]);
///     scope.print(table);
/// }
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[must_use = "a table is only shown once it is printed"]
pub struct Table {
    columns: Vec<Column>,
    rows: Vec<Vec<Cell>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Column {
    heading: String,
    is_number: bool,
}

impl Table {
    /// A table without any columns.
    ///
    /// # Examples
    ///
    /// ```
    /// let table = fanfare::Table::new().column("service");
    /// ```
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a column of text.
    ///
    /// # Examples
    ///
    /// ```
    /// let table = fanfare::Table::new().column("service").column("note");
    /// ```
    pub fn column(self, heading: impl Into<String>) -> Self {
        self.with(heading.into(), false)
    }

    /// Add a column of numbers, which can have a unit.
    ///
    /// # Examples
    ///
    /// ```
    /// let table = fanfare::Table::new().column("service").number("revision");
    /// ```
    pub fn number(self, heading: impl Into<String>) -> Self {
        self.with(heading.into(), true)
    }

    fn with(mut self, heading: String, is_number: bool) -> Self {
        self.columns.push(Column { heading, is_number });
        self
    }

    /// Add a row, with a cell for each column.
    ///
    /// Cells which are missing are empty. Those there is no column for are shown
    /// without a heading.
    ///
    /// # Examples
    ///
    /// ```
    /// let mut table = fanfare::Table::new().column("service").column("note");
    /// table.row(["api", "frozen"]);
    /// table.row(["web"]);
    /// ```
    pub fn row(&mut self, cells: impl IntoIterator<Item: Into<Cell>>) {
        self.rows.push(cells.into_iter().map(Into::into).collect());
    }

    pub(crate) fn headings(&self) -> impl Iterator<Item = &str> {
        self.columns.iter().map(|c| c.heading.as_str())
    }

    pub(crate) fn rows(&self) -> &[Vec<Cell>] {
        &self.rows
    }

    fn layout(&self, max: Option<usize>) -> Vec<Line> {
        let headings = self.columns.iter();
        let headings = headings.map(|c| line(Role::Strong, c.heading.to_uppercase()));
        let mut rows = vec![headings.collect::<Vec<_>>()];

        for row in &self.rows {
            rows.push(row.iter().map(Cell::line).collect());
        }

        let count = rows.iter().map(Vec::len).max().unwrap_or(0);
        let mut columns = self.columns.clone();
        columns.resize_with(count, Column::default);
        let mut widths = vec![0; count];

        for row in &rows {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = cell.width().max(*width);
            }
        }

        if let Some(max) = max {
            fit(&mut widths, &columns, max);
        }

        rows.into_iter()
            .map(|row| {
                let mut out = Line::default();

                for (index, (mut cell, (column, &width))) in
                    row.into_iter().zip(columns.iter().zip(&widths)).enumerate()
                {
                    if index > 0 {
                        out.push(Role::Plain, GAP);
                    }

                    cell.truncate(width);
                    let missing = width.saturating_sub(cell.width());

                    if column.is_number {
                        out.push(Role::Plain, " ".repeat(missing));
                        out.append(cell);
                    } else {
                        out.append(cell);
                        out.push(Role::Plain, " ".repeat(missing));
                    }
                }

                out
            })
            .collect()
    }
}

/// Make the widest columns narrower until a row fits in `max`.
///
/// Numbers are left as they are, since one which is cut off is easily taken for
/// another. If there is too little room even so, rows are wider than `max`.
fn fit(widths: &mut [usize], columns: &[Column], max: usize) {
    let gaps = GAP.len().saturating_mul(widths.len().saturating_sub(1));
    let mut texts = Vec::new();
    let mut left = max.saturating_sub(gaps);

    for (width, column) in widths.iter_mut().zip(columns) {
        if column.is_number {
            left = left.saturating_sub(*width);
        } else {
            texts.push(width);
        }
    }

    // NB: Narrowest first, so that what a column doesn't need is left to those
    // which are wider.
    texts.sort();
    let mut count = texts.len();

    for width in texts {
        let share = left.checked_div(count).unwrap_or(left).max(1);
        *width = (*width).min(share);
        left = left.saturating_sub(*width);
        count = count.saturating_sub(1);
    }
}

/// What is in a row of a [`Table`], for one of its columns.
///
/// Text and integers are turned into one, as is a [`Text`] with parts that have a
/// meaning.
///
/// # Examples
///
/// ```
/// use fanfare::{Cell, Text};
///
/// let row = [
///     Cell::from("api"),
///     Cell::from(118),
///     Cell::bytes(31_000_000),
///     Cell::from(Text::new().added("new")),
/// ];
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell(Value);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Text(Text),
    Bytes(u64),
}

impl Cell {
    /// How large something is, which is shown with a unit that fits.
    ///
    /// # Examples
    ///
    /// ```
    /// let size = fanfare::Cell::bytes(48_200_000);
    /// ```
    pub fn bytes(bytes: u64) -> Self {
        Self(Value::Bytes(bytes))
    }

    /// What it holds, without a unit.
    pub(crate) fn value(&self) -> String {
        match &self.0 {
            Value::Text(text) => text.as_str().to_owned(),
            Value::Bytes(bytes) => bytes.to_string(),
        }
    }

    /// What it holds, if that is text.
    pub(crate) fn text(&self) -> Option<&Text> {
        match &self.0 {
            Value::Text(text) => Some(text),
            Value::Bytes(..) => None,
        }
    }

    fn line(&self) -> Line {
        match &self.0 {
            Value::Text(text) => text.line(),
            Value::Bytes(bytes) => line(Role::Plain, format_bytes(*bytes)),
        }
    }
}

impl From<Text> for Cell {
    fn from(text: Text) -> Self {
        Self(Value::Text(text))
    }
}

impl From<String> for Cell {
    fn from(text: String) -> Self {
        Self::from(Text::from(text))
    }
}

impl From<&str> for Cell {
    fn from(text: &str) -> Self {
        Self::from(text.to_owned())
    }
}

macro_rules! from_integers {
    ($($ty:ty),*) => {
        $(
            impl From<$ty> for Cell {
                fn from(number: $ty) -> Self {
                    Self::from(number.to_string())
                }
            }
        )*
    };
}

from_integers!(u8, u16, u32, u64, usize, i8, i16, i32, i64, isize);

/// How a file changed, which is what the command was run for.
///
/// In a terminal only the start of a long diff is shown, unless the application is
/// run with `--verbose`.
///
/// If stdout isn't a terminal this is a patch which `git apply` and `patch` take.
/// It does not say whether a file is executable. The path is relative to where
/// the patch is applied, with a `/` between its parts.
///
/// # Examples
///
/// ```
/// use fanfare::{Diff, Scope};
///
/// fn show(scope: &Scope) {
///     scope.print(Diff::changed("services/web.toml", "replicas = 2\n", "replicas = 3\n"));
///     scope.print(Diff::created("services/worker.toml", "replicas = 1\n"));
///     scope.print(Diff::removed("services/old.toml", "replicas = 1\n"));
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use = "a diff is only shown once it is printed"]
pub struct Diff {
    path: String,
    /// `None` if there was no file, which is not the same as an empty one.
    old: Option<String>,
    new: Option<String>,
}

impl Diff {
    /// A file which has another text than before. Nothing is printed if it is
    /// the same.
    ///
    /// # Examples
    ///
    /// ```
    /// let diff = fanfare::Diff::changed("web.toml", "replicas = 2\n", "replicas = 3\n");
    /// ```
    pub fn changed(
        path: impl Into<String>,
        old: impl Into<String>,
        new: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            old: Some(old.into()),
            new: Some(new.into()),
        }
    }

    /// A file which wasn't there before.
    ///
    /// # Examples
    ///
    /// ```
    /// let diff = fanfare::Diff::created("worker.toml", "replicas = 1\n");
    /// ```
    pub fn created(path: impl Into<String>, new: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            old: None,
            new: Some(new.into()),
        }
    }

    /// A file which is gone, with the text it had.
    ///
    /// # Examples
    ///
    /// ```
    /// let diff = fanfare::Diff::removed("old.toml", "replicas = 1\n");
    /// ```
    pub fn removed(path: impl Into<String>, old: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            old: Some(old.into()),
            new: None,
        }
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn old_text(&self) -> Option<&str> {
        self.old.as_deref()
    }

    pub(crate) fn new_text(&self) -> Option<&str> {
        self.new.as_deref()
    }

    fn hunks(&self) -> Vec<Hunk<'_>> {
        hunks(&split_lines(&self.old), &split_lines(&self.new))
    }

    /// For somebody to read, who is shown all of it if `is_whole`.
    fn layout(&self, is_whole: bool) -> Vec<Line> {
        let hunks = self.hunks();

        if hunks.is_empty() && self.old == self.new {
            return Vec::new();
        }

        let mut header = line(Role::Dim, &self.path);

        match (&self.old, &self.new) {
            (None, _) => _ = header.push(Role::Dim, " · new file"),
            (_, None) => _ = header.push(Role::Dim, " · removed"),
            _ => {}
        }

        let mut out = vec![header];
        let gap = line(Role::Dim, format!("{:>NUMBER_WIDTH$}", "…"));
        // The rows which are further down than a cut diff goes.
        let mut more = 0usize;

        for (index, hunk) in hunks.iter().enumerate() {
            if index > 0 {
                out.push(gap.clone());
            }

            for row in &hunk.rows {
                let (text, is_ended) = match row.text.strip_suffix('\n') {
                    Some(text) => (text, true),
                    None => (row.text, false),
                };

                let number = row.number;
                let sign = row.kind.sign();
                let text = visible(text, row.kind);

                // NB: The header is in `out` but not one of the lines counted.
                if out.len() > DIFF_LINES {
                    more = more.saturating_add(1);
                }

                out.push(line(
                    row.kind.role(),
                    format!("{number:>NUMBER_WIDTH$} {sign} {text}"),
                ));

                if !is_ended {
                    let note = format!("{:NUMBER_WIDTH$} {NOT_ENDED}", "");
                    out.push(line(Role::Dim, note));
                }
            }
        }

        // NB: A single row takes no more room than saying that it is left out.
        if !is_whole && more > 1 {
            out.truncate(DIFF_LINES.saturating_add(1));

            // What is said next stands for the gap too.
            if out.last() == Some(&gap) {
                out.pop();
            }

            let text = format!("{:>NUMBER_WIDTH$} {more} more lines", "…");
            out.push(line(Role::Dim, text));
        }

        out
    }

    /// For `git apply` and `patch`.
    fn patch(&self) -> Vec<Line> {
        let hunks = self.hunks();
        let mut out = Vec::new();
        let mut header = |text: String| out.push(Line::exact(Role::Dim, text));

        // NB: An empty file can only be told of in a header of git. All files have
        // one, since `patch` skips a file without it which follows one with it.
        let (mode, index) = match (&self.old, &self.new) {
            (None, Some(_)) => (Some("new file mode 100644"), "0000000..e69de29"),
            (Some(_), None) => (Some("deleted file mode 100644"), "e69de29..0000000"),
            _ if hunks.is_empty() => return out,
            _ => (None, ""),
        };

        // NB: Nothing but quotes tells where a name with a space ends.
        let is_quoted = self.path.contains(' ');
        let old = quote_path("a/", &self.path, is_quoted);
        let new = quote_path("b/", &self.path, is_quoted);
        header(format!("diff --git {old} {new}"));

        if let Some(mode) = mode {
            header(mode.to_owned());
        }

        if hunks.is_empty() {
            // The index names an empty file, without which `patch` refuses it.
            header(format!("index {index}"));
            return out;
        }

        let name = |prefix: &str, text: &Option<String>| {
            if text.is_none() {
                return "/dev/null".to_owned();
            }

            let mut name = quote_path(prefix, &self.path, false);

            // NB: Without the tab the name would end at its first space for some.
            if name.contains(' ') && !name.starts_with('"') {
                name.push('\t');
            }

            name
        };

        header(format!("--- {}", name("a/", &self.old)));
        header(format!("+++ {}", name("b/", &self.new)));

        for hunk in hunks {
            let old = position(&hunk.old);
            let new = position(&hunk.new);
            out.push(Line::exact(Role::Dim, format!("@@ -{old} +{new} @@")));

            for row in hunk.rows {
                let sign = row.kind.sign();
                let text = row.text.strip_suffix('\n');
                let exact = format!("{sign}{}", text.unwrap_or(row.text));
                out.push(Line::exact(row.kind.role(), exact));

                if text.is_none() {
                    out.push(Line::exact(Role::Dim, NOT_ENDED));
                }
            }
        }

        out
    }
}

/// Follows a line at the end of a file which has no line break.
const NOT_ENDED: &str = "\\ No newline at end of file";

/// Changes which are close to each other, with what is around them.
struct Hunk<'a> {
    /// The lines of the old and new text it covers, from zero.
    old: Range<usize>,
    new: Range<usize>,
    rows: Vec<Row<'a>>,
}

struct Row<'a> {
    kind: RowKind,
    /// From one, in the old text if it was removed and the new one otherwise.
    number: usize,
    /// With its line break, if it has one.
    text: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKind {
    Same,
    Removed,
    Added,
}

impl RowKind {
    fn sign(self) -> char {
        match self {
            RowKind::Same => ' ',
            RowKind::Removed => '-',
            RowKind::Added => '+',
        }
    }

    fn role(self) -> Role {
        match self {
            RowKind::Same => Role::Dim,
            RowKind::Removed => Role::Removed,
            RowKind::Added => Role::Added,
        }
    }
}

/// Not like [`str::lines`], since how a line ends can be what changed.
fn split_lines(text: &Option<String>) -> Vec<&str> {
    let text = text.as_deref().unwrap_or_default();
    text.split_inclusive('\n').collect()
}

fn hunks<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<Hunk<'a>> {
    let ops = similar::capture_diff_slices(Algorithm::Myers, old, new);

    similar::group_diff_ops(ops, CONTEXT)
        .into_iter()
        .filter_map(|ops| {
            let (first, last) = (ops.first()?, ops.last()?);

            let mut hunk = Hunk {
                old: first.old_range().start..last.old_range().end,
                new: first.new_range().start..last.new_range().end,
                rows: Vec::new(),
            };

            for op in &ops {
                if op.tag() == DiffTag::Equal {
                    hunk.push(RowKind::Same, new, op.new_range());
                } else {
                    hunk.push(RowKind::Removed, old, op.old_range());
                    hunk.push(RowKind::Added, new, op.new_range());
                }
            }

            Some(hunk)
        })
        .collect()
}

impl<'a> Hunk<'a> {
    fn push(&mut self, kind: RowKind, lines: &[&'a str], range: Range<usize>) {
        let texts = lines.get(range.clone()).unwrap_or_default();

        for (index, text) in range.zip(texts) {
            self.rows.push(Row {
                kind,
                number: index.saturating_add(1),
                text,
            });
        }
    }
}

/// Where a hunk is, as a patch has it. If it covers no lines that is the line
/// before it.
fn position(range: &Range<usize>) -> String {
    let start = if range.is_empty() {
        range.start
    } else {
        range.start.saturating_add(1)
    };

    format!("{start},{}", range.len())
}

/// Show the control characters of a line which changed, since they can be all
/// that did.
fn visible(text: &str, kind: RowKind) -> String {
    let text = text.replace('\t', "    ");

    if kind == RowKind::Same {
        return text;
    }

    text.chars()
        .map(|c| match c {
            '\0'..='\x1f' => char::from_u32(u32::from(c) | 0x2400).unwrap_or(c),
            '\x7f' => '␡',
            c => c,
        })
        .collect()
}

/// A path as git writes it: in quotes if it has anything which would not be
/// taken for a part of it, or if `is_quoted` is set.
fn quote_path(prefix: &str, path: &str, is_quoted: bool) -> String {
    if !is_quoted && !path.contains(|c: char| c.is_control() || matches!(c, '"' | '\\')) {
        return format!("{prefix}{path}");
    }

    let mut out = format!("\"{prefix}");

    for c in path.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => {
                for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                    _ = write!(out, "\\{byte:03o}");
                }
            }
            c => out.push(c),
        }
    }

    out.push('"');
    out
}

fn line(role: Role, text: impl AsRef<str>) -> Line {
    let mut line = Line::default();
    line.push(role, text);
    line
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

    use super::*;
    use crate::settings::Accent;

    fn render(printed: &Printed, columns: Option<usize>, accent: Option<Accent>) -> String {
        render_at(printed, columns, accent, Verbosity::Normal)
    }

    fn render_at(
        printed: &Printed,
        columns: Option<usize>,
        accent: Option<Accent>,
        verbosity: Verbosity,
    ) -> String {
        let Stdout::Lines(lines) = printed.clone().layout(columns, verbosity) else {
            panic!("expected lines");
        };

        let lines = lines.iter().map(|line| line.render(accent) + "\n");
        lines.collect()
    }

    fn services() -> Table {
        let mut table = Table::new()
            .column("service")
            .number("revision")
            .number("image")
            .column("deployed")
            .column("note");

        for (name, revision, image, deployed, note) in [
            ("api", 118, 31_000_000, "2026-12-09", ""),
            (
                "billing",
                7,
                22_400_000,
                "2026-11-30",
                "frozen until the audit is done",
            ),
            ("web", 42, 48_200_000, "2026-12-11", "new landing page"),
        ] {
            table.row([
                name.into(),
                revision.into(),
                Cell::bytes(image),
                deployed.into(),
                note.into(),
            ]);
        }

        table
    }

    #[test]
    fn lists_are_the_same_everywhere() {
        let list = Printed::List(List::new(["services/api.toml", "services/web.toml"]));
        let expected = "services/api.toml\nservices/web.toml\n";
        assert_eq!(render(&list, None, None), expected);
        assert_eq!(render(&list, Some(5), Some(Accent::Cyan)), expected);
    }

    #[test]
    fn meanings_are_coloured() {
        let text = Text::new()
            .path("api.toml")
            .plain(": ")
            .removed("2")
            .plain(" → ")
            .added("3")
            .muted(" (scaled)")
            .emphasis("!");

        let mut list = List::default();
        list.push(text.clone());
        let list = Printed::List(list);

        let plain = "api.toml: 2 → 3 (scaled)!\n";
        assert_eq!(render(&list, None, None), plain);
        assert_eq!(render(&list, Some(5), None), plain);

        let coloured = "\x1b[35mapi.toml\x1b[0m: \x1b[31m2\x1b[0m → \x1b[32m3\x1b[0m\
            \x1b[90m (scaled)\x1b[0m\x1b[1m!\x1b[0m\n";

        assert_eq!(render(&list, None, Some(Accent::Cyan)), coloured);

        let mut table = Table::new().column("change").column("note");
        table.row([Cell::from(text), Cell::from("frozen")]);
        let table = Printed::Table(table);

        assert_eq!(
            render(&table, None, None),
            "CHANGE                     NOTE\napi.toml: 2 → 3 (scaled)!  frozen\n"
        );

        // What is cut off keeps the meaning of what is left.
        assert_eq!(
            render(&table, Some(16), Some(Accent::Cyan)),
            "\x1b[1mCHANGE\x1b[0m    \x1b[1mNOTE\x1b[0m\n\
            \x1b[35mapi.tom\x1b[0m\x1b[90m…\x1b[0m  frozen\n"
        );
    }

    #[test]
    fn links_are_written_only_with_colour() {
        let text = Text::new()
            .plain("in ")
            .link(Text::new().path("a.pdf").plain(" p"), "file:///a.pdf")
            .plain(" ")
            .link("4", "file:///a b.pdf#page=4\x1b]8;;\x07x");

        assert_eq!(
            text.linked().collect::<Vec<_>>(),
            [
                ("a.pdf p", "file:///a.pdf"),
                ("4", "file:///a b.pdf#page=4\x1b]8;;\x07x")
            ]
        );
        assert_eq!(text.marked(Meaning::Path).collect::<Vec<_>>(), ["a.pdf"]);

        let mut list = List::default();
        list.push(text);
        let list = Printed::List(list);

        assert_eq!(render(&list, None, None), "in a.pdf p 4\n");

        let coloured = "in \x1b]8;;file:///a.pdf\x1b\\\x1b[35ma.pdf\x1b[0m\x1b]8;;\x1b\\\
            \x1b]8;;file:///a.pdf\x1b\\ p\x1b]8;;\x1b\\ \
            \x1b]8;;file:///a%20b.pdf#page=4%1B]8;;%07x\x1b\\4\x1b]8;;\x1b\\\n";

        assert_eq!(render(&list, None, Some(Accent::Cyan)), coloured);
    }

    #[test]
    fn meanings_are_found_in_order() {
        let text = Text::new().path("a").plain("b").added("").path("c");
        assert_eq!(text.as_str(), "abc");
        assert_eq!(text.marked(Meaning::Path).collect::<Vec<_>>(), ["a", "c"]);
        assert_eq!(text.marked(Meaning::Added).count(), 0);
        assert_eq!(Text::from("a"), Text::new().plain("a"));
    }

    #[test]
    fn tables_are_cut_to_a_terminal() {
        let table = Printed::Table(services());

        let expected = "\
SERVICE  REVISION    IMAGE  DEPLOYED    NOTE
api           118  31.0 MB  2026-12-09
billing         7  22.4 MB  2026-11-30  frozen until the a…
web            42  48.2 MB  2026-12-11  new landing page
";

        assert_eq!(render(&table, Some(59), None), expected);

        let expected = expected.replace("the a…", "the audit is done");
        assert_eq!(render(&table, None, None), expected);
        assert_eq!(render(&table, Some(70), None), expected);
    }

    #[test]
    fn numbers_are_never_cut_off() {
        let mut table = Table::new().column("a").number("b").column("c");
        table.row(["long text", "123456789", "日本語日本語"]);
        let table = Printed::Table(table);

        assert_eq!(
            render(&table, Some(23), None),
            "A              B  C\nlong…  123456789  日本…\n"
        );

        assert_eq!(
            render(&table, Some(1), None),
            "A          B  C\n…  123456789  …\n"
        );
    }

    #[test]
    fn rows_of_other_lengths() {
        let mut table = Table::new().column("a").number("b");
        table.row(["one"]);
        table.row(["two", "2", "extra"]);
        table.row(["a\nb"]);

        assert_eq!(
            render(&Printed::Table(table), None, None),
            "A    B\none\ntwo  2  extra\na b\n"
        );

        let nothing = Printed::Table(Table::new().column("a"));
        assert_eq!(render(&nothing, Some(0), None), "A\n");
    }

    fn web() -> (String, String) {
        let before = (1..12).map(|n| format!("{n}\n")).collect::<String>();
        let text = |n| format!("{before}image = \"web\"\nreplicas = {n}\ntimeout = \"30s\"\n");
        (text(2), text(3))
    }

    #[test]
    fn diffs_on_a_terminal() {
        let (old, new) = web();
        let diff = Printed::Diff(Diff::changed("services/web.toml", old, new));

        assert_eq!(
            render(&diff, Some(80), None),
            "\
services/web.toml
  10   10
  11   11
  12   image = \"web\"
  13 - replicas = 2
  13 + replicas = 3
  14   timeout = \"30s\"
"
        );

        let coloured = render(&diff, Some(80), Some(Accent::Cyan));
        assert!(coloured.contains("\x1b[31m  13 - replicas = 2\x1b[0m\n"));
        assert!(coloured.contains("\x1b[32m  13 + replicas = 3\x1b[0m\n"));

        let created = Printed::Diff(Diff::created("a.toml", "a\nb"));

        assert_eq!(
            render(&created, Some(80), None),
            "a.toml · new file\n   1 + a\n   2 + b\n     \\ No newline at end of file\n"
        );

        let removed = Printed::Diff(Diff::removed("a.toml", ""));
        assert_eq!(render(&removed, Some(80), None), "a.toml · removed\n");
    }

    #[test]
    fn distant_changes_are_apart() {
        let text = |first, last| {
            let lines = (2..20).map(|n| format!("{n}\n")).collect::<String>();
            format!("{first}\n{lines}{last}\n")
        };

        let diff = Printed::Diff(Diff::changed("a", text("a", "b"), text("c", "d")));

        assert_eq!(
            render(&diff, Some(80), None),
            "a
   1 - a
   1 + c
   2   2
   3   3
   4   4
   …
  17   17
  18   18
  19   19
  20 - b
  20 + d
"
        );
    }

    fn numbered(lines: Range<usize>) -> String {
        lines.map(|n| format!("{n}\n")).collect()
    }

    fn created(lines: usize) -> Printed {
        Printed::Diff(Diff::created("a", numbered(0..lines)))
    }

    #[test]
    fn long_diffs_are_cut_in_a_terminal() {
        let whole = render_at(&created(100), Some(80), None, Verbosity::Verbose);
        assert_eq!(whole.lines().count(), 101);
        assert!(whole.ends_with(" 100 + 99\n"));

        for verbosity in [Verbosity::Debug, Verbosity::Trace] {
            assert_eq!(render_at(&created(100), Some(80), None, verbosity), whole);
        }

        let start = whole.split_inclusive('\n').take(41).collect::<String>();
        let expected = format!("{start}   … 60 more lines\n");

        for verbosity in [Verbosity::Quiet, Verbosity::Normal] {
            let cut = render_at(&created(100), Some(80), None, verbosity);
            assert_eq!(cut, expected);
        }

        assert!(render(&created(42), Some(80), None).ends_with("  40 + 39\n   … 2 more lines\n"));

        // One line more than is shown takes no more room than saying so.
        for lines in [40, 41] {
            let diff = render(&created(lines), Some(80), None);
            assert_eq!(diff.lines().count(), lines + 1);
            assert!(!diff.contains('…'));
        }

        let patch = render(&created(100), None, None);
        assert!(patch.ends_with("+98\n+99\n"));
        assert_eq!(
            patch.lines().filter(|line| line.starts_with('+')).count(),
            101
        );
    }

    #[test]
    fn gaps_of_long_diffs() {
        // The first hunk is `added` lines and three around them, so that the gap
        // after it is line `added + 4`.
        let diff = |added| {
            let old = numbered(0..20);
            let new = format!("{}{old}end\n", "new\n".repeat(added));
            render(&Printed::Diff(Diff::changed("a", old, new)), Some(80), None)
        };

        // The gap counts towards what is shown, but not what is left out.
        let cut = diff(35);
        assert_eq!(cut.lines().count(), 42);
        assert!(cut.contains("   …\n"));
        assert!(cut.ends_with("\n   … 3 more lines\n"));

        // A gap which would be last is left to the line which follows.
        let cut = diff(36);
        assert_eq!(cut.lines().count(), 41);
        assert!(!cut.contains("   …\n"));
        assert!(cut.ends_with("   … 4 more lines\n"));
    }

    #[test]
    fn a_diff_can_not_affect_the_terminal() {
        let diff = Diff::changed("a\x1b[2J", "\x1b[1m\r\n\tb\r\n", "\x1b[1m\n\tb\r\n");

        assert_eq!(
            render(&Printed::Diff(diff), Some(80), None),
            "a [2J\n   1 - ␛[1m␍\n   1 + ␛[1m\n   2       b\n"
        );
    }

    #[test]
    fn patches() {
        let (old, new) = web();
        let diff = Printed::Diff(Diff::changed("services/web.toml", old, new));

        let expected = "\
diff --git a/services/web.toml b/services/web.toml
--- a/services/web.toml
+++ b/services/web.toml
@@ -10,5 +10,5 @@
 10
 11
 image = \"web\"
-replicas = 2
+replicas = 3
 timeout = \"30s\"
";

        assert_eq!(render(&diff, None, None), expected);

        let coloured = render(&diff, None, Some(Accent::Cyan));
        assert!(coloured.contains("\x1b[31m-replicas = 2\x1b[0m\n"));

        let worker = "image = \"worker\"\nreplicas = 1\n";
        let diff = Printed::Diff(Diff::created("services/worker.toml", worker));

        assert_eq!(
            render(&diff, None, None),
            "\
diff --git a/services/worker.toml b/services/worker.toml
new file mode 100644
--- /dev/null
+++ b/services/worker.toml
@@ -0,0 +1,2 @@
+image = \"worker\"
+replicas = 1
"
        );
    }

    #[test]
    fn patches_of_empty_files() {
        let created = Printed::Diff(Diff::created("a b", ""));
        let removed = Printed::Diff(Diff::removed("a b", ""));

        assert_eq!(
            render(&created, None, None),
            "diff --git \"a/a b\" \"b/a b\"\nnew file mode 100644\nindex 0000000..e69de29\n"
        );

        assert_eq!(
            render(&removed, None, None),
            "diff --git \"a/a b\" \"b/a b\"\ndeleted file mode 100644\nindex e69de29..0000000\n"
        );
    }

    #[test]
    fn nothing_changed() {
        for text in ["", "a\n", "a"] {
            let diff = Printed::Diff(Diff::changed("a", text, text));
            assert_eq!(render(&diff, None, None), "");
            assert_eq!(render(&diff, Some(80), None), "");
        }
    }

    /// Write the files there are before or after a change, and nothing else.
    #[cfg(unix)]
    fn write_files<'a>(dir: &Path, files: impl Iterator<Item = (&'a str, &'a Option<String>)>) {
        _ = fs::remove_dir_all(dir);
        fs::create_dir_all(dir).unwrap();

        for (path, text) in files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();

            if let Some(text) = text {
                fs::write(path, text).unwrap();
            }
        }
    }

    /// Run a program which applies a patch in `dir`.
    #[cfg(unix)]
    fn apply(dir: &Path, program: &[&str], patch: &str) {
        let patch_file = dir.with_extension("patch");
        fs::write(&patch_file, patch).unwrap();

        // NB: Without the ceiling this would be a part of the repository around
        // it, and git skips everything outside of that without a word.
        let output = Command::new(program[0])
            .args(&program[1..])
            .current_dir(dir)
            .env("GIT_CEILING_DIRECTORIES", dir.parent().unwrap())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .stdin(fs::File::open(&patch_file).unwrap())
            .output()
            .unwrap();

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "{program:?}\n{stdout}{stderr}\n{patch}"
        );
    }

    #[cfg(unix)]
    fn patch_of(diffs: &[Diff]) -> String {
        let diffs = diffs.iter().cloned();
        diffs
            .map(|diff| render(&Printed::Diff(diff), None, None))
            .collect()
    }

    /// Check that a patch turns the old files into the new ones, and back.
    #[cfg(unix)]
    fn check_patch(dir: &Path, program: &[&str], diffs: &[Diff]) {
        let patch = patch_of(diffs);
        let old = || diffs.iter().map(|d| (d.path.as_str(), &d.old));
        let new = || diffs.iter().map(|d| (d.path.as_str(), &d.new));

        let check = |files: Vec<(&str, &Option<String>)>| {
            for (path, text) in files {
                let found = fs::read(dir.join(path)).ok();
                let text = text.as_ref().map(|text| text.as_bytes().to_vec());
                assert_eq!(found, text, "{program:?} {path:?}\n{patch}");
            }
        };

        write_files(dir, old());
        apply(dir, program, &patch);
        check(new().collect());

        write_files(dir, new());
        apply(dir, &[program, &["-R"]].concat(), &patch);
        check(old().collect());
    }

    // NB: Some of the paths can't exist on Windows.
    #[cfg(unix)]
    #[test]
    fn patches_are_applied() {
        const GIT: &[&str] = &["git", "apply", "--whitespace=nowarn"];
        const PATCH: &[&str] = &["patch", "-p1", "--binary", "--batch"];

        let (old, new) = web();

        let mut diffs = vec![
            Diff::changed("dir/web.toml", old, new),
            Diff::created("created/empty", ""),
            Diff::created("created/text", "a\nb\n"),
            Diff::removed("removed/empty", ""),
            Diff::removed("removed/text", "a\nb\n"),
            Diff::created("created/not ended", "a\nb"),
            Diff::removed("removed/not ended", "a\nb"),
            Diff::changed("became empty", "a\nb\n", ""),
            Diff::changed("was empty", "", "a\nb\n"),
            Diff::changed("now ended", "a\nb", "a\nb\n"),
            Diff::changed("no longer ended", "a\nb\n", "a\nb"),
            Diff::changed("never ended", "a\nb", "c\nb"),
            Diff::changed(
                "whitespace",
                "\ta\r\nb  \nc\rd\n \n\n",
                "\ta\n\tb   \r\nc\re\n \n\t\r\n\n",
            ),
            Diff::changed("escapes", "\x1b[1ma\0\u{9b}\n", "\x1b[1mb\0\u{9b}\n"),
            Diff::changed("signs", "-- a\n++ b\n@@ c\n", "-- b\n++ b\n\\ c\n"),
            Diff::changed("a space", "a\n", "b\n"),
            Diff::changed("a\"quote", "a\n", "b\n"),
            Diff::created("with\ttab \"and\" \\ \r\x1b\u{9b} ö", "a\n"),
            Diff::removed("with\ttab and empty", ""),
            Diff::created("ö 日本", "a\n"),
            Diff::created("last empty", ""),
        ];

        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-patches");
        let has_patch = Command::new("patch").arg("--version").output().is_ok();

        for program in [GIT, PATCH] {
            if program == PATCH && !has_patch {
                continue;
            }

            for diff in &diffs {
                check_patch(&dir.join("one"), program, std::slice::from_ref(diff));
            }

            check_patch(&dir.join("all"), program, &diffs);
            diffs.reverse();
            check_patch(&dir.join("all"), program, &diffs);

            // The mode in the patch is only a guess.
            let removed = [Diff::removed("run", "a\n"), Diff::removed("empty", "")];
            let files = dir.join("executable");
            write_files(&files, removed.iter().map(|d| (d.path.as_str(), &d.old)));

            for diff in &removed {
                let mode = fs::Permissions::from_mode(0o755);
                fs::set_permissions(files.join(&diff.path), mode).unwrap();
            }

            apply(&files, program, &patch_of(&removed));
            assert_eq!(fs::read_dir(&files).unwrap().count(), 0);
        }

        // Refused by `patch`.
        let diff = Diff::created("line\nbreak", "a\n");
        check_patch(&dir.join("one"), GIT, &[diff]);

        fs::remove_dir_all(dir).unwrap();
    }
}
