//! Programs which tasks and steps run.
//!
//! fanfare runs nothing itself. An application says which program it runs, passes
//! on what that printed, and says how it ended.

use std::ffi::OsStr;
use std::fmt::{self, Write};
use std::iter;

use crate::describe::{Scope, text};
use crate::model::{Change, Importance, Invocation, ProgramId};

/// A program which is about to be run, see [`Scope::program`].
///
/// Nothing is told until it is started with [`Program::start`].
///
/// # Examples
///
/// ```
/// use fanfare::{Exit, Scope};
///
/// fn head(scope: &Scope) {
///     let process = scope.program("git", ["rev-parse", "HEAD"]).lookup().start();
///     process.output("5f2a91c0\n");
///     process.end(Exit::Code(0));
/// }
/// ```
#[must_use = "nothing is told until it is started"]
pub struct Program {
    scope: Scope,
    invocation: Invocation,
}

impl Program {
    pub(crate) fn new<I>(scope: &Scope, program: impl AsRef<OsStr>, args: I) -> Self
    where
        I: IntoIterator,
        I::Item: AsRef<OsStr>,
    {
        let args = args.into_iter();

        Self {
            scope: scope.clone(),
            invocation: Invocation {
                program: program.as_ref().to_string_lossy().into_owned(),
                args: args
                    .map(|a| a.as_ref().to_string_lossy().into_owned())
                    .collect(),
                host: None,
                importance: Importance::Ordinary,
            },
        }
    }

    /// Say which host it runs on, such as one it is run on with `ssh`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn restart(scope: &Scope) {
    ///     let process = scope.program("systemctl", ["restart", "web"]).host("moore").start();
    /// }
    /// ```
    pub fn host(mut self, host: impl fmt::Display) -> Self {
        self.invocation.host = Some(text(host));
        self
    }

    /// Say that it only looks something up, such as `git rev-parse HEAD`.
    ///
    /// It is then only shown with `--debug`, rather than with `--verbose`.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn head(scope: &Scope) {
    ///     let process = scope.program("git", ["rev-parse", "HEAD"]).lookup().start();
    /// }
    /// ```
    pub fn lookup(mut self) -> Self {
        self.invocation.importance = Importance::Lookup;
        self
    }

    /// Show it even without `--verbose`, such as a program the user asked to run.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn run(scope: &Scope, args: &[String]) {
    ///     let process = scope.program("cargo", args).shown().start();
    /// }
    /// ```
    pub fn shown(mut self) -> Self {
        self.invocation.importance = Importance::Wanted;
        self
    }

    /// Say that it started, right before or after it was.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Exit, Scope};
    ///
    /// fn build(scope: &Scope) {
    ///     let process = scope.program("cargo", ["build"]).start();
    ///     process.end(Exit::Code(0));
    /// }
    /// ```
    pub fn start(self) -> Process {
        let id = self.scope.sink().ids().program();

        // NB: The sink would take it as one from outside of any task.
        if !self.scope.is_over() {
            self.scope.send(Change::ProgramStarted {
                id,
                node: self.scope.node(),
                invocation: self.invocation,
            });
        }

        Process {
            scope: self.scope,
            id,
            ended: false,
        }
    }
}

impl fmt::Debug for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Program").finish_non_exhaustive()
    }
}

/// A program which was started, see [`Program::start`].
///
/// Pass on what it prints with [`Process::output`], and say how it ended with
/// [`Process::end`]. One which is dropped before that ended without saying how,
/// as when it was cancelled.
///
/// # Examples
///
/// ```
/// use std::io;
/// use std::process::Command;
///
/// use fanfare::{Exit, Scope};
///
/// fn build(scope: &Scope) -> io::Result<()> {
///     let process = scope.program("cargo", ["build", "--release"]).start();
///     let output = Command::new("cargo").args(["build", "--release"]).output()?;
///     process.output(&output.stderr);
///     process.end(output.status.code().map_or(Exit::Unknown, Exit::Code));
///     Ok(())
/// }
/// ```
#[must_use = "it ended without saying how once this is dropped"]
pub struct Process {
    scope: Scope,
    id: ProgramId,
    ended: bool,
}

impl Process {
    /// Pass on what it printed.
    ///
    /// It is taken as it was printed, so a line has to keep its line ending, and
    /// can be passed on in several parts. It is shown in the same way as
    /// [`Scope::output`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Exit, Scope};
    ///
    /// fn build(scope: &Scope) {
    ///     let process = scope.program("cargo", ["build"]).start();
    ///     process.output("   Compiling web v0.1.0\n");
    ///     process.end(Exit::Code(0));
    /// }
    /// ```
    pub fn output(&self, output: impl AsRef<[u8]>) {
        self.scope.send(Change::ProgramOutput {
            id: self.id,
            output: output.as_ref().to_vec(),
        });
    }

    /// Say how it ended.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Exit, Scope};
    ///
    /// fn build(scope: &Scope) {
    ///     let process = scope.program("cargo", ["build"]).start();
    ///     process.end(Exit::Code(101));
    /// }
    /// ```
    pub fn end(mut self, exit: Exit) {
        self.send_end(Some(exit));
    }

    fn send_end(&mut self, exit: Option<Exit>) {
        if !self.ended {
            self.ended = true;
            self.scope.send(Change::ProgramEnded { id: self.id, exit });
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.send_end(None);
    }
}

impl fmt::Debug for Process {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Process").finish_non_exhaustive()
    }
}

/// How a program ended, see [`Process::end`].
///
/// # Examples
///
/// ```
/// use std::process::ExitStatus;
///
/// use fanfare::Exit;
///
/// fn exit(status: ExitStatus) -> Exit {
///     #[cfg(unix)]
///     if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
///         return Exit::Signal(signal);
///     }
///
///     status.code().map_or(Exit::Unknown, Exit::Code)
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Exit {
    /// It exited with this code, where `0` is success.
    Code(i32),
    /// It was ended by this signal.
    Signal(i32),
    /// It ended, but how is not known.
    Unknown,
}

impl Exit {
    pub(crate) fn is_success(self) -> bool {
        self == Self::Code(0)
    }
}

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code(code) => write!(f, "exit code {code}"),
            Self::Signal(signal) => write!(f, "signal {signal}"),
            Self::Unknown => f.write_str("exit unknown"),
        }
    }
}

/// The program and its arguments, quoted so that they can be pasted into a shell.
pub(crate) fn command_line(invocation: &Invocation) -> String {
    let mut line = String::new();

    for word in iter::once(&invocation.program).chain(&invocation.args) {
        if !line.is_empty() {
            line.push(' ');
        }

        quote(word, &mut line);
    }

    line
}

fn quote(word: &str, out: &mut String) {
    let is_safe = |c: char| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c);

    if !word.is_empty() && word.chars().all(is_safe) {
        out.push_str(word);
        return;
    }

    // NB: Quoted as `$'..'` so that the line stays one and can still be pasted.
    if word.chars().any(char::is_control) {
        out.push_str("$'");

        for c in word.chars() {
            match c {
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\\' => out.push_str("\\\\"),
                '\'' => out.push_str("\\'"),
                c if c.is_control() => {
                    let _ = write!(out, "\\u{:04x}", u32::from(c));
                }
                c => out.push(c),
            }
        }

        out.push('\'');
        return;
    }

    out.push('\'');

    for c in word.chars() {
        match c {
            '\'' => out.push_str("'\\''"),
            c => out.push(c),
        }
    }

    out.push('\'');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(program: &str, args: &[&str]) -> String {
        command_line(&Invocation {
            program: program.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            host: None,
            importance: Importance::Ordinary,
        })
    }

    #[test]
    fn quotes_what_a_shell_would_take_apart() {
        assert_eq!(
            line("cargo", &["build", "--release"]),
            "cargo build --release"
        );
        assert_eq!(
            line("git", &["commit", "-m", "it's done"]),
            "git commit -m 'it'\\''s done'"
        );
        assert_eq!(line("echo", &["", "$HOME", "a b"]), "echo '' '$HOME' 'a b'");
        assert_eq!(line("ls", &["~", "*.rs"]), "ls '~' '*.rs'");
        assert_eq!(
            line("git", &["commit", "-m", "title\n\nbody's\tend\\"]),
            "git commit -m $'title\\n\\nbody\\'s\\tend\\\\'"
        );
        assert_eq!(line("printf", &["\u{1b}[1m"]), "printf $'\\u001b[1m'");
        assert_eq!(
            line("/usr/bin/env", &["RUST_LOG=debug", "a@b:c,d+e%"]),
            "/usr/bin/env RUST_LOG=debug a@b:c,d+e%"
        );
    }

    #[test]
    fn exits() {
        assert!(Exit::Code(0).is_success());
        assert!(!Exit::Code(1).is_success());
        assert!(!Exit::Signal(9).is_success());
        assert!(!Exit::Unknown.is_success());
        assert_eq!(Exit::Code(101).to_string(), "exit code 101");
        assert_eq!(Exit::Signal(9).to_string(), "signal 9");
    }
}
