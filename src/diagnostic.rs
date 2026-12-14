//! Findings about something the user can fix.

use std::fmt;

use crate::describe::{Scope, text};

/// How bad a [`Diagnostic`] is.
///
/// # Examples
///
/// ```
/// use fanfare::{Diagnostic, Severity};
///
/// fn unpinned(strict: bool) -> Diagnostic {
///     let severity = if strict { Severity::Error } else { Severity::Warning };
///     Diagnostic::new(severity, "image has no digest")
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Severity {
    /// It has to be fixed.
    Error,
    /// It should be looked at, but things work as they are.
    Warning,
}

/// A finding about something the user can fix, such as what a linter has to say
/// about a file.
///
/// [`Scope::emit`] tells the user about it. How many errors and warnings were found
/// is told at the end.
///
/// A finding is not a failure of what found it: a task which finds an error has
/// done its job, and still ends the way the application says. If there was an
/// error the run is shown as one which didn't go well, but its exit code is up
/// to the application, which has to return an error of its own for it. Use
/// [`Scope::warning`] for what isn't about something to fix.
///
/// # Examples
///
/// ```
/// use fanfare::{Diagnostic, Scope};
///
/// fn check(scope: &Scope) {
///     let diagnostic = Diagnostic::error("unknown key `tiemout`")
///         .rule("unknown-key")
///         .file("services/web.toml")
///         .line(14)
///         .column(1)
///         .hint("did you mean `timeout`?");
///
///     scope.emit(diagnostic);
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use = "a diagnostic is only shown once it is emitted"]
pub struct Diagnostic {
    pub(crate) severity: Severity,
    pub(crate) message: String,
    pub(crate) rule: Option<String>,
    pub(crate) file: Option<String>,
    pub(crate) line: Option<usize>,
    pub(crate) column: Option<usize>,
    pub(crate) notes: Vec<String>,
    pub(crate) hints: Vec<String>,
}

impl Diagnostic {
    /// A finding which is as bad as `severity` says.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, Severity};
    ///
    /// let diagnostic = Diagnostic::new(Severity::Warning, "image has no digest");
    /// ```
    pub fn new(severity: Severity, message: impl fmt::Display) -> Self {
        Self {
            severity,
            message: text(message),
            rule: None,
            file: None,
            line: None,
            column: None,
            notes: Vec::new(),
            hints: Vec::new(),
        }
    }

    /// Something which has to be fixed.
    ///
    /// # Examples
    ///
    /// ```
    /// let diagnostic = fanfare::Diagnostic::error("unknown key `tiemout`");
    /// ```
    pub fn error(message: impl fmt::Display) -> Self {
        Self::new(Severity::Error, message)
    }

    /// Something which should be looked at.
    ///
    /// # Examples
    ///
    /// ```
    /// let diagnostic = fanfare::Diagnostic::warning("image has no digest");
    /// ```
    pub fn warning(message: impl fmt::Display) -> Self {
        Self::new(Severity::Warning, message)
    }

    /// The name of the rule which found it, which is what the user looks for to
    /// read more about it or to turn it off.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Diagnostic;
    ///
    /// let diagnostic = Diagnostic::warning("image has no digest").rule("unpinned-image");
    /// ```
    pub fn rule(mut self, rule: impl fmt::Display) -> Self {
        self.rule = Some(text(rule));
        self
    }

    /// The file it is in.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    ///
    /// use fanfare::Diagnostic;
    ///
    /// let path = Path::new("services/api.toml");
    /// let diagnostic = Diagnostic::warning("image has no digest").file(path.display());
    /// ```
    pub fn file(mut self, file: impl fmt::Display) -> Self {
        self.file = Some(text(file));
        self
    }

    /// The line of the [file](Diagnostic::file) it is on, where the first one is
    /// 1.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Diagnostic;
    ///
    /// let diagnostic = Diagnostic::warning("image has no digest").file("api.toml").line(3);
    /// ```
    pub fn line(mut self, line: impl Into<Option<usize>>) -> Self {
        self.line = line.into();
        self
    }

    /// The column of the [line](Diagnostic::line) it starts at, where the first
    /// one is 1.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Diagnostic;
    ///
    /// let diagnostic = Diagnostic::warning("image has no digest")
    ///     .file("api.toml")
    ///     .line(3)
    ///     .column(12);
    /// ```
    pub fn column(mut self, column: impl Into<Option<usize>>) -> Self {
        self.column = column.into();
        self
    }

    /// Add something which helps to understand it. There can be several.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Diagnostic;
    ///
    /// let diagnostic = Diagnostic::warning("image has no digest")
    ///     .note("`latest` has changed 4 times in the last week");
    /// ```
    pub fn note(mut self, note: impl fmt::Display) -> Self {
        self.notes.push(text(note));
        self
    }

    /// Add what the user can do about it. There can be several.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Diagnostic;
    ///
    /// let diagnostic = Diagnostic::error("unknown key `tiemout`")
    ///     .hint("did you mean `timeout`?");
    /// ```
    pub fn hint(mut self, hint: impl fmt::Display) -> Self {
        self.hints.push(text(hint));
        self
    }

    /// Tell the user about it, as a finding in the current task or step.
    ///
    /// Use [`Scope::emit`](crate::Scope::emit) to say which task or step it is
    /// about, such as for a task which is started by hand.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Diagnostic;
    ///
    /// fanfare::step("checking", || {
    ///     Diagnostic::error("unknown key `tiemout`").emit();
    ///     io::Result::Ok(())
    /// })?;
    /// # io::Result::Ok(())
    /// ```
    pub fn emit(self) {
        Scope::current().emit(self);
    }

    /// Where it is, such as `web.toml:14:1`. A line means nothing without a file,
    /// nor does a column without a line.
    pub(crate) fn location(&self) -> Option<String> {
        let file = self.file.as_deref()?;

        Some(match (self.line, self.column) {
            (Some(line), Some(column)) => format!("{file}:{line}:{column}"),
            (Some(line), None) => format!("{file}:{line}"),
            (None, _) => file.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations() {
        let found = Diagnostic::error("a");
        assert_eq!(found.clone().line(1).column(2).location(), None);

        let found = found.file("a.toml");
        assert_eq!(found.location().unwrap(), "a.toml");
        assert_eq!(found.clone().column(2).location().unwrap(), "a.toml");

        let found = found.line(14);
        assert_eq!(found.location().unwrap(), "a.toml:14");
        assert_eq!(found.column(1).location().unwrap(), "a.toml:14:1");
    }

    #[test]
    fn failing_to_display_is_not_a_panic() {
        struct Broken;

        impl fmt::Display for Broken {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("half")?;
                Err(fmt::Error)
            }
        }

        assert_eq!(Diagnostic::error(Broken).note(Broken).notes, ["half"]);
    }
}
