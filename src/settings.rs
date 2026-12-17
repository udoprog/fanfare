//! Colour, verbosity, and live or plain, from flags and the environment.

use std::ffi::OsString;

/// The colour which sets an application apart from others.
///
/// The exact shade is up to the theme of the terminal. Other colours already
/// mean something, such as red for what failed. The default is cyan.
///
/// # Examples
///
/// ```
/// use fanfare::Accent;
///
/// let accent = Accent::Magenta;
/// assert_ne!(accent, Accent::default());
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Accent {
    Blue,
    Magenta,
    #[default]
    Cyan,
}

/// Whether colour is used, as asked for by the person running the application.
///
/// # Examples
///
/// ```
/// use fanfare::{ColorChoice, Flags};
///
/// let mut flags = Flags::default();
/// flags.color = Some(ColorChoice::Never);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
pub enum ColorChoice {
    /// Use colour for what is written to a terminal.
    Auto,
    /// Always use colour.
    Always,
    /// Never use colour.
    Never,
}

impl ColorChoice {
    fn from_variable(value: &str) -> Option<Self> {
        let is = |names: &[&str]| {
            names
                .iter()
                .any(|name| value.trim().eq_ignore_ascii_case(name))
        };

        if is(&["always", "1", "true", "yes"]) {
            Some(Self::Always)
        } else if is(&["never", "0", "false", "no"]) {
            Some(Self::Never)
        } else if is(&["auto"]) {
            Some(Self::Auto)
        } else {
            None
        }
    }
}

/// One of the streams which output is written to.
///
/// Used to ask whether what is written to it is to be coloured, see
/// [`Scope::is_colored`](crate::Scope::is_colored).
///
/// # Examples
///
/// ```
/// use fanfare::{App, Stream};
///
/// let app = App::builder("ship");
///
/// if app.is_colored(Stream::Stdout) {
///     println!("\x1b[1mUsage:\x1b[0m ship <service>");
/// } else {
///     println!("Usage: ship <service>");
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// The flags which every application built with fanfare has.
///
/// With the `clap` feature these are arguments which can be flattened into those
/// of the application: `--color <auto|always|never>`, `--plain`, `-q`/`--quiet`,
/// `-v`/`--verbose`, `--debug` and `--trace`.
///
/// # Precedence
///
/// Below, `NAME` is the name of the application in upper case, with anything
/// which is not an ASCII letter or digit replaced by `_`. An application called
/// `my-tool` reads `MY_TOOL_COLOR`. A variable is *set* if it is not empty, `0`
/// or `false`. In each table the first row which applies decides.
///
/// Colour is decided for stdout and stderr each:
///
/// | When | Colour is used |
/// |---|---|
/// | `--color always` or `--color never` | always or never |
/// | `--color auto` | on a terminal, unless `TERM=dumb` |
/// | `NAME_COLOR` is `always`, `1`, `true` or `yes` | always |
/// | `NAME_COLOR` is `never`, `0`, `false` or `no` | never |
/// | `NAME_COLOR` is `auto` | on a terminal, unless `TERM=dumb` |
/// | `NO_COLOR` is not empty | never |
/// | `CLICOLOR_FORCE` or `FORCE_COLOR` is set | always |
/// | `TERM=dumb` | never |
/// | otherwise | on a terminal |
///
/// What is running is redrawn in place when live, and only lines which stay are
/// written when plain:
///
/// | When | Shown |
/// |---|---|
/// | `--plain` | plain |
/// | `NAME_PLAIN` is set | plain |
/// | `TERM=dumb` | plain |
/// | stderr is not a terminal | plain |
/// | otherwise | live |
///
/// How much is shown is only decided by flags. `--trace` and `--debug` also show
/// what `--verbose` does:
///
/// | When | Shown |
/// |---|---|
/// | `--trace` | debug and trace logs of the application |
/// | `--debug` | debug logs of the application, and programs which only look something up |
/// | `--verbose` | every step, the programs which are run and what they print even if they succeed, and long diffs in full |
/// | `--quiet` | only what is wrong, and results |
/// | otherwise | what is worth knowing |
///
/// `RUST_LOG` wins over these for the logs it is about, see
/// [`App`](crate::App#logs). Without the `tracing01` feature there are no logs, so
/// it has no effect, and `--debug` and `--trace` only add lookups to what `--verbose`
/// does.
///
/// # Examples
///
/// An application which parses its own arguments sets the fields:
///
/// ```
/// let mut flags = fanfare::Flags::default();
/// flags.quiet = true;
/// ```
///
/// With the `clap` feature they are flattened instead:
///
/// ```
/// # #[cfg(feature = "clap")]
/// # fn main() {
/// use clap::Parser;
///
/// #[derive(Parser)]
/// struct Args {
///     #[command(flatten)]
///     flags: fanfare::Flags,
/// }
///
/// let args = Args::parse_from(["app", "--plain", "--color", "never"]);
/// assert!(args.flags.plain);
/// # }
/// # #[cfg(not(feature = "clap"))]
/// # fn main() {}
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "clap", derive(clap::Args))]
// Or else these docs describe an application which has no description.
#[cfg_attr(feature = "clap", command(about = None, long_about = None))]
#[non_exhaustive]
pub struct Flags {
    /// When to use colour.
    #[cfg_attr(
        feature = "clap",
        arg(long, value_enum, global = true, value_name = "WHEN")
    )]
    pub color: Option<ColorChoice>,
    /// Only print lines which stay, without redrawing what is running.
    #[cfg_attr(feature = "clap", arg(long, global = true))]
    pub plain: bool,
    /// Only show what is wrong, and results.
    #[cfg_attr(feature = "clap", arg(long, short, global = true))]
    pub quiet: bool,
    /// Show every step, and the programs which are run and what they print.
    #[cfg_attr(feature = "clap", arg(long, short, global = true))]
    pub verbose: bool,
    /// Show debug logs, and programs which only look something up.
    #[cfg_attr(feature = "clap", arg(long, global = true))]
    pub debug: bool,
    /// Show trace logs.
    #[cfg_attr(feature = "clap", arg(long, global = true))]
    pub trace: bool,
}

/// How much is shown, the least first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Verbosity {
    Quiet,
    Normal,
    Verbose,
    Debug,
    Trace,
}

/// Which of the streams are terminals.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Terminals {
    pub(crate) stdout: bool,
    pub(crate) stderr: bool,
}

/// What is in effect for a run. The precedence is documented on [`Flags`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    pub(crate) accent: Accent,
    pub(crate) stdout_colored: bool,
    pub(crate) stderr_colored: bool,
    pub(crate) live: bool,
    pub(crate) verbosity: Verbosity,
}

impl Settings {
    /// Settle the settings of the application called `name`, where `env` looks
    /// up an environment variable, such as [`std::env::var_os`].
    pub(crate) fn new(
        name: &str,
        accent: Accent,
        flags: &Flags,
        env: impl Fn(&str) -> Option<OsString>,
        terminals: Terminals,
    ) -> Self {
        let prefix = variable_prefix(name);
        let is_set = |variable: &str| {
            env(variable).is_some_and(|value| {
                !value.is_empty() && value != "0" && !value.eq_ignore_ascii_case("false")
            })
        };

        let dumb = env("TERM").is_some_and(|value| value.eq_ignore_ascii_case("dumb"));
        let no_color = env("NO_COLOR").is_some_and(|value| !value.is_empty());
        let forced = is_set("CLICOLOR_FORCE") || is_set("FORCE_COLOR");

        let choice = flags.color.or_else(|| {
            let value = env(&format!("{prefix}_COLOR"))?;
            ColorChoice::from_variable(value.to_str()?)
        });

        let colored = |terminal: bool| match choice {
            Some(ColorChoice::Always) => true,
            Some(ColorChoice::Never) => false,
            None if no_color => false,
            None if forced => true,
            Some(ColorChoice::Auto) | None => terminal && !dumb,
        };

        let plain = flags.plain || is_set(&format!("{prefix}_PLAIN"));

        let verbosity = if flags.trace {
            Verbosity::Trace
        } else if flags.debug {
            Verbosity::Debug
        } else if flags.verbose {
            Verbosity::Verbose
        } else if flags.quiet {
            Verbosity::Quiet
        } else {
            Verbosity::Normal
        };

        Self {
            accent,
            stdout_colored: colored(terminals.stdout),
            stderr_colored: colored(terminals.stderr),
            live: !plain && !dumb && terminals.stderr,
            verbosity,
        }
    }

    /// Whether what is written to `stream` is coloured.
    pub(crate) fn is_colored(&self, stream: Stream) -> bool {
        match stream {
            Stream::Stdout => self.stdout_colored,
            Stream::Stderr => self.stderr_colored,
        }
    }
}

/// What the variables of an application start with.
fn variable_prefix(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase(),
            _ => '_',
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: Terminals = Terminals {
        stdout: true,
        stderr: true,
    };

    const NEITHER: Terminals = Terminals {
        stdout: false,
        stderr: false,
    };

    type Env<'a> = &'a [(&'a str, &'a str)];

    fn settings(flags: &Flags, env: &[(&str, &str)], terminals: Terminals) -> Settings {
        let env = |name: &str| {
            env.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        };

        Settings::new("my-tool", Accent::default(), flags, env, terminals)
    }

    /// Whether colour is used on a terminal, and elsewhere.
    fn colored(flag: Option<ColorChoice>, env: &[(&str, &str)]) -> (bool, bool) {
        let flags = Flags {
            color: flag,
            ..Flags::default()
        };

        (
            settings(&flags, env, BOTH).stderr_colored,
            settings(&flags, env, NEITHER).stderr_colored,
        )
    }

    const AUTO: (bool, bool) = (true, false);
    const ALWAYS: (bool, bool) = (true, true);
    const NEVER: (bool, bool) = (false, false);

    #[test]
    fn color_from_the_environment() {
        let cases: &[(Env, (bool, bool))] = &[
            (&[], AUTO),
            (&[("TERM", "xterm")], AUTO),
            (&[("TERM", "Dumb")], NEVER),
            (&[("NO_COLOR", "1")], NEVER),
            (&[("NO_COLOR", "0")], NEVER),
            (&[("NO_COLOR", "")], AUTO),
            (&[("CLICOLOR_FORCE", "1")], ALWAYS),
            (&[("FORCE_COLOR", "3")], ALWAYS),
            (&[("FORCE_COLOR", "0")], AUTO),
            (&[("FORCE_COLOR", "False")], AUTO),
            (&[("FORCE_COLOR", "")], AUTO),
            (&[("FORCE_COLOR", "1"), ("TERM", "dumb")], ALWAYS),
            (&[("FORCE_COLOR", "1"), ("NO_COLOR", "1")], NEVER),
        ];

        for (env, expected) in cases {
            assert_eq!(colored(None, env), *expected, "{env:?}");
        }
    }

    #[test]
    fn color_from_the_variable_of_the_application() {
        let cases = [
            (&["always", "1", "TRUE", " yes "][..], ALWAYS),
            (&["never", "0", "False", "no"][..], NEVER),
            (&["auto", "AUTO"][..], AUTO),
        ];

        for (values, expected) in cases {
            for value in values {
                // It wins over the variables shared between applications.
                for other in [("NO_COLOR", "1"), ("FORCE_COLOR", "1")] {
                    let env = [("MY_TOOL_COLOR", *value), other];
                    assert_eq!(colored(None, &env), expected, "{env:?}");
                }
            }
        }

        let env = [("MY_TOOL_COLOR", "auto"), ("TERM", "dumb")];
        assert_eq!(colored(None, &env), NEVER);

        for value in ["", "sometimes"] {
            let env = [("MY_TOOL_COLOR", value), ("NO_COLOR", "1")];
            assert_eq!(colored(None, &env), NEVER, "{env:?}");
        }
    }

    #[test]
    fn color_from_the_flag() {
        for (flag, value, expected) in [
            (ColorChoice::Always, "never", ALWAYS),
            (ColorChoice::Never, "always", NEVER),
            (ColorChoice::Auto, "always", AUTO),
        ] {
            let env = [("MY_TOOL_COLOR", value), ("NO_COLOR", "1")];
            assert_eq!(colored(Some(flag), &env), expected, "{flag:?}");
        }

        let dumb = [("TERM", "dumb")];
        assert_eq!(colored(Some(ColorChoice::Auto), &dumb), NEVER);
        assert_eq!(colored(Some(ColorChoice::Always), &dumb), ALWAYS);
    }

    #[test]
    fn color_is_decided_for_each_stream() {
        for (stdout, stderr) in [(true, false), (false, true)] {
            let terminals = Terminals { stdout, stderr };
            let settings = settings(&Flags::default(), &[], terminals);
            assert_eq!(settings.stdout_colored, stdout);
            assert_eq!(settings.stderr_colored, stderr);
        }
    }

    #[test]
    fn live_or_plain() {
        let cases: &[(bool, Env, bool)] = &[
            (false, &[], true),
            (true, &[], false),
            (false, &[("MY_TOOL_PLAIN", "1")], false),
            (false, &[("MY_TOOL_PLAIN", "0")], true),
            (false, &[("MY_TOOL_PLAIN", "false")], true),
            (false, &[("MY_TOOL_PLAIN", "")], true),
            (true, &[("MY_TOOL_PLAIN", "0")], false),
            (false, &[("TERM", "dumb")], false),
            (false, &[("NO_COLOR", "1")], true),
        ];

        for (plain, env, live) in cases {
            let flags = Flags {
                plain: *plain,
                ..Flags::default()
            };

            assert_eq!(settings(&flags, env, BOTH).live, *live, "{plain} {env:?}");
            assert!(!settings(&flags, env, NEITHER).live);
        }
    }

    #[test]
    fn live_only_needs_stderr_to_be_a_terminal() {
        for (stdout, stderr) in [(true, false), (false, true)] {
            let terminals = Terminals { stdout, stderr };
            assert_eq!(settings(&Flags::default(), &[], terminals).live, stderr);
        }
    }

    #[test]
    fn the_most_detailed_level_wins() {
        let mut flags = Flags::default();
        let level = |flags: &Flags| settings(flags, &[], BOTH).verbosity;

        assert_eq!(level(&flags), Verbosity::Normal);
        flags.quiet = true;
        assert_eq!(level(&flags), Verbosity::Quiet);
        flags.verbose = true;
        assert_eq!(level(&flags), Verbosity::Verbose);
        flags.debug = true;
        assert_eq!(level(&flags), Verbosity::Debug);
        flags.trace = true;
        assert_eq!(level(&flags), Verbosity::Trace);
    }

    #[test]
    fn variables_are_named_after_the_application() {
        assert_eq!(variable_prefix("kick"), "KICK");
        assert_eq!(variable_prefix("my-tool.v2 é"), "MY_TOOL_V2__");
    }

    #[cfg(feature = "clap")]
    mod arguments {
        use clap::{CommandFactory, Parser, Subcommand};

        use super::*;

        /// What the application is about.
        #[derive(Parser)]
        struct Args {
            #[command(flatten)]
            flags: Flags,
            #[command(subcommand)]
            command: Option<Command>,
        }

        #[derive(Subcommand)]
        enum Command {
            Run,
        }

        #[derive(Parser)]
        struct Undescribed {
            #[command(flatten)]
            _flags: Flags,
        }

        fn parse(args: &[&str]) -> Flags {
            Args::try_parse_from(args).unwrap().flags
        }

        #[test]
        fn are_optional() {
            assert_eq!(parse(&["app"]), Flags::default());
        }

        #[test]
        fn can_follow_a_subcommand() {
            let expected = Flags {
                color: Some(ColorChoice::Always),
                plain: true,
                quiet: true,
                verbose: true,
                debug: true,
                trace: true,
            };

            let args = [
                "app", "run", "--color", "always", "--plain", "-q", "-v", "--debug", "--trace",
            ];

            assert_eq!(parse(&args), expected);
        }

        #[test]
        fn leave_the_description_of_the_application() {
            let mut command = Undescribed::command();
            command.build();
            assert!(command.get_about().is_none());
            assert!(command.get_long_about().is_none());

            let mut command = Args::command();
            command.build();
            let about = command.get_about().map(ToString::to_string);
            assert_eq!(about.as_deref(), Some("What the application is about"));
            assert!(command.get_long_about().is_none());
        }
    }
}
