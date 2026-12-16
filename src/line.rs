//! Lines made up of styled text.

use std::time::Duration;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::settings::Accent;

/// What a piece of text is, which its colour is picked by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Plain,
    /// Stands out without meaning anything else.
    Strong,
    /// Less important than what is around it.
    Dim,
    /// The name of the task something belongs to.
    Task,
    /// Is going on right now. This has the accent colour.
    Active,
    Success,
    Failure,
    Skipped,
    Cancelled,
    Hint,
    Warning,
    Error,
    /// A line of a diff.
    Added,
    Removed,
    /// The path of a file or directory, in a result.
    Path,
}

impl Role {
    fn code(self, accent: Accent) -> &'static str {
        match self {
            Role::Plain => "",
            Role::Strong => "\x1b[1m",
            Role::Dim | Role::Skipped => "\x1b[90m",
            Role::Task => "\x1b[36m",
            Role::Active => match accent {
                Accent::Blue => "\x1b[1;34m",
                Accent::Magenta => "\x1b[1;35m",
                Accent::Cyan => "\x1b[1;36m",
            },
            Role::Success => "\x1b[1;32m",
            Role::Failure | Role::Error => "\x1b[1;31m",
            Role::Hint => "\x1b[1;34m",
            Role::Warning => "\x1b[1;33m",
            Role::Cancelled => "\x1b[33m",
            Role::Added => "\x1b[32m",
            Role::Removed => "\x1b[31m",
            Role::Path => "\x1b[35m",
        }
    }
}

/// A line of text in parts, each with a role.
///
/// It never holds anything which moves the cursor or changes colours, whatever
/// is added to it. The exception is [`Line::exact`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Line {
    parts: Vec<(Role, String)>,
    is_exact: bool,
}

impl Line {
    /// A line which is written byte for byte, with only its colour added if
    /// there is an accent.
    ///
    /// It stays that way: it is never cut off or padded, and neither is a line
    /// it is appended to. Since it can hold anything it must not be written to a
    /// terminal.
    pub(crate) fn exact(role: Role, text: impl Into<String>) -> Self {
        Self {
            parts: vec![(role, text.into())],
            is_exact: true,
        }
    }

    /// Add text, in which control characters are replaced by spaces.
    pub(crate) fn push(&mut self, role: Role, text: impl AsRef<str>) -> &mut Self {
        let text = text
            .as_ref()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>();

        if !text.is_empty() {
            self.parts.push((role, text));
        }

        self
    }

    pub(crate) fn append(&mut self, line: Line) -> &mut Self {
        self.parts.extend(line.parts);
        self.is_exact |= line.is_exact;
        self
    }

    /// Add spaces until the line is `width` columns wide.
    pub(crate) fn pad_to(&mut self, width: usize) -> &mut Self {
        let missing = width.saturating_sub(self.width());

        if missing > 0 && !self.is_exact {
            self.parts.push((Role::Plain, " ".repeat(missing)));
        }

        self
    }

    /// How many columns the line takes up.
    pub(crate) fn width(&self) -> usize {
        self.parts.iter().map(|(_, text)| text.width()).sum()
    }

    /// Cut the line off so that it fits in `max` columns.
    pub(crate) fn truncate(&mut self, max: usize) {
        if self.is_exact || self.width() <= max {
            return;
        }

        let mut left = max.saturating_sub(1);
        let mut parts = Vec::new();

        for (role, text) in self.parts.drain(..) {
            let width = text.width();

            if width <= left {
                left = left.saturating_sub(width);
                parts.push((role, text));
                continue;
            }

            parts.push((role, take_width(text.chars(), left)));
            break;
        }

        if max > 0 {
            parts.push((Role::Dim, "…".to_owned()));
        }

        self.parts = parts;
    }

    /// The line without its line break, and without spaces at its end unless it
    /// is exact. It has no colours without an accent.
    pub(crate) fn render(&self, accent: Option<Accent>) -> String {
        let mut out = String::new();
        // Where the line ends if what is left of it is only spaces.
        let mut end = 0;

        for (role, text) in &self.parts {
            let code = accent.map_or("", |accent| role.code(accent));
            let trimmed = text.trim_end_matches(' ');

            if trimmed.is_empty() {
                out.push_str(text);
                continue;
            }

            let spaces = text.len().saturating_sub(trimmed.len());
            out.push_str(code);
            out.push_str(trimmed);

            if !code.is_empty() {
                out.push_str("\x1b[0m");
            }

            end = out.len();
            out.extend(std::iter::repeat_n(' ', spaces));
        }

        if !self.is_exact {
            out.truncate(end);
        }

        out
    }
}

fn take_width(chars: impl Iterator<Item = char>, max: usize) -> String {
    let mut left = max;

    chars
        .take_while(|c| match left.checked_sub(c.width().unwrap_or(0)) {
            Some(rest) => {
                left = rest;
                true
            }
            None => false,
        })
        .collect()
}

/// The first line of a message, which is what it says.
pub(crate) fn first_line(text: &str) -> &str {
    let first = text.split('\n').next().unwrap_or_default();
    first.strip_suffix('\r').unwrap_or(first)
}

/// The lines of a message after its first, without the empty ones at its end.
pub(crate) fn further_lines(text: &str) -> Vec<&str> {
    let lines = text.split('\n').skip(1);
    let mut lines = lines
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect::<Vec<_>>();

    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }

    lines
}

/// Shorten text to its end, which is what tells paths apart.
pub(crate) fn shorten_start(text: &str, max: usize) -> String {
    if text.width() <= max {
        return text.to_owned();
    }

    if max == 0 {
        return String::new();
    }

    let end = take_width(text.chars().rev(), max.saturating_sub(1));
    let mut out = String::from("…");
    out.extend(end.chars().rev());
    out
}

/// Format how long something took, such as `1.2s`, `3m07s` or `1h02m`.
pub(crate) fn format_duration(d: Duration) -> String {
    let total = d.as_secs();

    match total {
        0..60 => format!("{total}.{}s", d.subsec_millis() / 100),
        60..3600 => format!("{}m{:02}s", total / 60, total % 60),
        _ => format!("{}h{:02}m", total / 3600, total / 60 % 60),
    }
}

/// Format a number of bytes, such as `12.3 MB`.
pub(crate) fn format_bytes(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }

    let mut value = bytes as f64 / 1000.0;
    let mut unit = "kB";

    for next in ["MB", "GB", "TB"] {
        if value < 999.95 {
            break;
        }

        value /= 1000.0;
        unit = next;
    }

    format!("{value:.1} {unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CYAN: Option<Accent> = Some(Accent::Cyan);

    fn line(parts: &[(Role, &str)]) -> Line {
        let mut line = Line::default();

        for (role, text) in parts {
            line.push(*role, text);
        }

        line
    }

    #[test]
    fn colours_only_if_asked_to() {
        let line = line(&[(Role::Success, "✓"), (Role::Plain, " done")]);
        assert_eq!(line.render(None), "✓ done");
        assert_eq!(line.render(CYAN), "\x1b[1;32m✓\x1b[0m done");
    }

    #[test]
    fn only_what_is_active_has_the_accent() {
        let line = line(&[(Role::Active, "▸"), (Role::Task, "a")]);
        let rendered = line.render(Some(Accent::Magenta));
        assert_eq!(rendered, "\x1b[1;35m▸\x1b[0m\x1b[36ma\x1b[0m");
    }

    #[test]
    fn spaces_at_the_end_are_left_out() {
        let mut line = line(&[(Role::Task, "a "), (Role::Plain, "b"), (Role::Dim, " ")]);
        line.pad_to(10);
        assert_eq!(line.width(), 10);
        assert_eq!(line.render(None), "a b");
        assert_eq!(line.render(CYAN), "\x1b[36ma\x1b[0m b");
        assert_eq!(Line::default().pad_to(3).render(CYAN), "");
    }

    #[test]
    fn control_characters_are_replaced() {
        let line = line(&[(Role::Plain, "a\x1b[2Jb\r\nc\td")]);
        assert_eq!(line.render(CYAN), "a [2Jb  c d");
    }

    #[test]
    fn exact_lines_stay_exact() {
        let text = "+\ta \x1b[1m\r  ";
        let mut exact = Line::exact(Role::Added, text);
        exact.truncate(3);
        exact.pad_to(80);
        assert_eq!(exact.render(None), text);
        assert_eq!(exact.render(CYAN), "\x1b[32m+\ta \x1b[1m\r\x1b[0m  ");

        let mut line = line(&[(Role::Plain, "a")]);
        line.append(exact);
        line.truncate(1);
        assert_eq!(line.render(None), format!("a{text}"));
    }

    #[test]
    fn truncate_counts_columns() {
        let full = line(&[(Role::Task, "日本"), (Role::Plain, "語 text")]);
        assert_eq!(full.width(), 11);

        for (max, expected) in [
            (11, "日本語 text"),
            (10, "日本語 te…"),
            (6, "日本…"),
            (5, "日本…"),
            (4, "日…"),
            (1, "…"),
            (0, ""),
        ] {
            let mut line = full.clone();
            line.truncate(max);
            assert_eq!(line.render(None), expected);
            assert!(line.width() <= max);
        }
    }

    #[test]
    fn lines_of_a_message() {
        assert_eq!(first_line("one"), "one");
        assert_eq!(further_lines("one"), Vec::<&str>::new());
        assert_eq!(first_line("one\r\n  two\n\nthree\r\n \n\n"), "one");
        assert_eq!(
            further_lines("one\r\n  two\n\nthree\r\n \n\n"),
            ["  two", "", "three"]
        );
        assert_eq!(further_lines("one\n\n"), Vec::<&str>::new());
    }

    #[test]
    fn shorten_keeps_the_end() {
        assert_eq!(shorten_start("repos/alpha", 11), "repos/alpha");
        assert_eq!(shorten_start("repos/alpha", 6), "…alpha");
        assert_eq!(shorten_start("repos/alpha", 0), "");
    }

    #[test]
    fn durations() {
        for (millis, expected) in [
            (0, "0.0s"),
            (59_999, "59.9s"),
            (60_000, "1m00s"),
            (3_599_000, "59m59s"),
            (3_720_000, "1h02m"),
        ] {
            assert_eq!(format_duration(Duration::from_millis(millis)), expected);
        }
    }

    #[test]
    fn bytes() {
        for (bytes, expected) in [
            (999, "999 B"),
            (1000, "1.0 kB"),
            (999_949, "999.9 kB"),
            (999_950, "1.0 MB"),
            (12_300_000, "12.3 MB"),
            (u64::MAX, "18446744.1 TB"),
        ] {
            assert_eq!(format_bytes(bytes), expected);
        }
    }
}
