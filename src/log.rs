//! Log events from `tracing` and `log`.

use std::cell::Cell;
use std::error::Error as StdError;
use std::fmt;

use because::Context as _;
use tracing_core::dispatcher::{self, Dispatch};
use tracing_core::field::Visit;
use tracing_core::span::{Attributes, Id, Record};
use tracing_core::subscriber::NoSubscriber;
use tracing_core::{Event, LevelFilter, Subscriber};
use tracing_log::{AsLog, LogTracer, NormalizeEvent};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::{LookupSpan, Registry};

use crate::describe::text;
use crate::error::{Error, Message};
use crate::model::{Current, Field, Level, LogEvent, Span};

/// Makes `tracing` events part of the output of fanfare.
///
/// Each event is shown with the task or step it happened in. While fanfare is
/// not running there is nowhere to show them, and they are dropped.
///
/// This is for applications with a subscriber of their own. It does not filter,
/// so combine it with a filter such as [`Targets`].
///
/// # Examples
///
/// ```
/// use fanfare::LogLayer;
/// use tracing::Level;
/// use tracing_subscriber::filter::Targets;
/// use tracing_subscriber::prelude::*;
///
/// let filter = Targets::new()
///     .with_default(Level::WARN)
///     .with_target("app", Level::INFO);
///
/// let subscriber = tracing_subscriber::registry().with(LogLayer::new().with_filter(filter));
///
/// tracing::subscriber::with_default(subscriber, || {
///     tracing::info!(target: "app", files = 3, "updated");
/// });
/// ```
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct LogLayer;

impl LogLayer {
    /// Construct the layer.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::LogLayer;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let subscriber = tracing_subscriber::registry().with(LogLayer::new());
    /// # drop(subscriber);
    /// ```
    pub fn new() -> Self {
        Self
    }
}

// NB: Formatting a value can run any code, which can log an event of its own.
// Values are therefore never formatted while the extensions of a span are
// locked.
impl<S> Layer<S> for LogLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let mut visitor = FieldVisitor::default();
        attrs.record(&mut visitor);

        if let Some(span) = ctx.span(id) {
            span.extensions_mut()
                .replace(SpanFields(visitor.into_span_fields()));
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let mut visitor = FieldVisitor::default();
        values.record(&mut visitor);

        let Some(span) = ctx.span(id) else {
            return;
        };

        let mut extensions = span.extensions_mut();

        // It is missing if the span is older than the layer.
        let Some(SpanFields(fields)) = extensions.get_mut::<SpanFields>() else {
            extensions.replace(SpanFields(visitor.into_span_fields()));
            return;
        };

        for field in visitor.into_span_fields() {
            match fields.iter_mut().find(|f| f.name == field.name) {
                Some(existing) => existing.value = field.value,
                None => fields.push(field),
            }
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        // Events which come from `log` all have the same metadata, and what they
        // are really about in fields.
        let normalized = event.normalized_metadata();
        let metadata = normalized.as_ref().unwrap_or_else(|| event.metadata());

        let mut visitor = FieldVisitor {
            from_log: normalized.is_some(),
            ..FieldVisitor::default()
        };

        event.record(&mut visitor);

        let spans = ctx
            .event_scope(event)
            .into_iter()
            .flat_map(|scope| scope.from_root())
            .map(|span| Span {
                name: span.name().to_owned(),
                fields: span
                    .extensions()
                    .get::<SpanFields>()
                    .map(|SpanFields(fields)| fields.clone())
                    .unwrap_or_default(),
            })
            .collect();

        forward(LogEvent {
            level: from_tracing(*metadata.level()),
            target: metadata.target().to_owned(),
            message: visitor.message.unwrap_or_default(),
            fields: visitor.fields,
            spans,
        });
    }
}

thread_local! {
    static FORWARDING: Cell<bool> = const { Cell::new(false) };
}

/// Send an event to what is current.
///
/// What is logged while an event is handled is dropped. It would otherwise lead
/// to another event each time, or wait for a lock its own thread holds.
fn forward(event: LogEvent) {
    struct Reset;

    impl Drop for Reset {
        fn drop(&mut self) {
            _ = FORWARDING.try_with(|cell| cell.set(false));
        }
    }

    if !matches!(FORWARDING.try_with(|cell| cell.replace(true)), Ok(false)) {
        return;
    }

    let _reset = Reset;

    if let Some(current) = Current::get() {
        current.log(event);
    }
}

/// The fields of a span, kept in its extensions.
struct SpanFields(Vec<Field>);

#[derive(Default)]
struct FieldVisitor {
    /// Leave out the fields which `tracing-log` adds.
    from_log: bool,
    message: Option<String>,
    fields: Vec<Field>,
}

impl FieldVisitor {
    fn push(&mut self, field: &tracing_core::Field, value: String) {
        let name = field.name();

        if self.from_log && name.starts_with("log.") {
            return;
        }

        if name == "message" {
            self.message = Some(value);
            return;
        }

        self.fields.push(Field {
            name: name.strip_prefix("r#").unwrap_or(name).to_owned(),
            value,
        });
    }

    /// A span has no message, so there it is a field like any other.
    fn into_span_fields(self) -> Vec<Field> {
        let message = self.message.map(|value| Field {
            name: String::from("message"),
            value,
        });

        message.into_iter().chain(self.fields).collect()
    }
}

impl Visit for FieldVisitor {
    fn record_debug(&mut self, field: &tracing_core::Field, value: &dyn fmt::Debug) {
        self.push(field, text(format_args!("{value:?}")));
    }

    fn record_str(&mut self, field: &tracing_core::Field, value: &str) {
        self.push(field, value.to_owned());
    }

    fn record_error(&mut self, field: &tracing_core::Field, value: &(dyn StdError + 'static)) {
        let mut out = text(value);
        let mut source = value.source();

        while let Some(error) = source {
            out.push_str(": ");
            out.push_str(&text(error));
            source = error.source();
        }

        self.push(field, out);
    }
}

fn from_tracing(level: tracing_core::Level) -> Level {
    match level {
        tracing_core::Level::TRACE => Level::Trace,
        tracing_core::Level::DEBUG => Level::Debug,
        tracing_core::Level::INFO => Level::Info,
        tracing_core::Level::WARN => Level::Warn,
        tracing_core::Level::ERROR => Level::Error,
    }
}

fn to_filter(level: Level) -> LevelFilter {
    match level {
        Level::Trace => LevelFilter::TRACE,
        Level::Debug => LevelFilter::DEBUG,
        Level::Info => LevelFilter::INFO,
        Level::Warn => LevelFilter::WARN,
        Level::Error => LevelFilter::ERROR,
    }
}

/// Which events are let through.
#[derive(Debug)]
pub(crate) struct Filter {
    targets: Targets,
    /// The directives which make no sense.
    invalid: Vec<String>,
}

impl Filter {
    /// Let through `level` from `crates`, which are those of the application,
    /// and warnings from everything else.
    ///
    /// `directives` is what `RUST_LOG` holds: `level`, `target` or
    /// `target=level`, separated by commas. Each one replaces what there is for
    /// the same target. One without a target is about everything, so it replaces
    /// what there is for `crates` as well.
    pub(crate) fn new<I>(crates: I, level: Level, directives: Option<&str>) -> Self
    where
        I: IntoIterator<Item: AsRef<str>>,
    {
        let mut default = None;
        let mut wanted = Vec::new();
        let mut invalid = Vec::new();

        let directives = directives.unwrap_or_default().split(',').map(str::trim);

        for directive in directives.filter(|d| !d.is_empty()) {
            match parse_directive(directive) {
                Some((Some(target), level)) => wanted.push((target, level)),
                Some((None, level)) => default = Some(level),
                None => invalid.push(directive.to_owned()),
            }
        }

        let mut targets = Targets::new().with_default(default.unwrap_or(LevelFilter::WARN));

        if default.is_none() {
            // The name of a package can have dashes, while targets are paths.
            targets = targets.with_targets(
                crates
                    .into_iter()
                    .map(|name| (name.as_ref().replace('-', "_"), to_filter(level))),
            );
        }

        Self {
            targets: targets.with_targets(wanted),
            invalid,
        }
    }

    /// What takes in the events which are let through, and the directives which
    /// make no sense.
    pub(crate) fn into_dispatch(self) -> (Dispatch, Vec<String>) {
        let subscriber = Registry::default().with(self.targets).with(LogLayer::new());

        (subscriber.into(), self.invalid)
    }
}

/// Filtering by span or by pattern, as `EnvFilter` and `env_logger` can, is not
/// supported.
fn parse_directive(directive: &str) -> Option<(Option<&str>, LevelFilter)> {
    let (target, level) = match directive.split_once('=') {
        Some((target, level)) => (target.trim(), Some(level.trim())),
        None => (directive, None),
    };

    let is_target = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.');

    if target.is_empty() || !target.chars().all(is_target) {
        return None;
    }

    match level {
        // NB: An empty level would parse as `error`.
        Some("") => None,
        Some(level) => Some((Some(target), level.parse().ok()?)),
        None => Some(match target.parse() {
            Ok(level) => (None, level),
            Err(..) => (Some(target), LevelFilter::TRACE),
        }),
    }
}

/// The dispatcher of the current thread, unless it is the one of the process,
/// which every thread has anyway.
pub(crate) fn scoped_dispatch() -> Option<Dispatch> {
    // NB: `tracing` doesn't tell which of them it is. But asking for it while it
    // is in use only gives the one of the process for as long as no thread has
    // one of its own, and otherwise one which does nothing.
    dispatcher::get_default(|dispatch| {
        if is_none(dispatch) || !dispatcher::get_default(is_none) {
            return None;
        }

        Some(dispatch.clone())
    })
}

fn is_none(dispatch: &Dispatch) -> bool {
    dispatch.is::<NoSubscriber>()
}

/// Have `log` forward to the `tracing` subscriber of each thread, unless the
/// process has a logger already.
pub(crate) fn forward_log() {
    _ = LogTracer::builder()
        .with_max_level(LevelFilter::TRACE.as_log())
        .init();
}

/// Take in what is logged through `tracing` and `log` in the whole process.
///
/// The default sink should be set before this, since it warns about directives
/// of the filter which are ignored.
///
/// # Errors
///
/// Errors if the process has a subscriber or a logger already.
pub(crate) fn install(filter: Filter) -> Result<(), Error> {
    let (dispatch, invalid) = filter.into_dispatch();
    dispatcher::set_global_default(dispatch).context(Message::InstallSubscriber)?;

    // NB: The level is only known once the subscriber is in place.
    LogTracer::builder()
        .with_max_level(LevelFilter::current().as_log())
        .init()
        .context(Message::InstallLogger)?;

    for directive in invalid {
        forward(LogEvent {
            level: Level::Warn,
            target: String::from(module_path!()),
            message: format!("ignoring `{directive}` in RUST_LOG, expected `target=level`"),
            fields: Vec::new(),
            spans: Vec::new(),
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use log::Log;
    use tracing::subscriber::with_default;
    use tracing::{Dispatch, debug, error, info, info_span, trace, warn};

    use super::*;
    use crate::model::{Change, NodeId, Sink};

    #[derive(Default)]
    struct Record(Mutex<Vec<(Option<NodeId>, LogEvent)>>);

    impl Sink for Record {
        fn send(&self, change: Change) {
            if let Change::Log { node, event } = change {
                self.0.lock().unwrap().push((node, event));
            }
        }
    }

    fn dispatch(filter: Filter) -> Dispatch {
        filter.into_dispatch().0
    }

    /// Everything logged by `f`, with a filter.
    fn filtered(filter: Filter, f: impl FnOnce()) -> Vec<LogEvent> {
        let sink = Arc::new(Record::default());
        let _entered = Current::new(sink.clone(), None).enter();
        tracing::dispatcher::with_default(&dispatch(filter), f);
        let events = std::mem::take(&mut *sink.0.lock().unwrap());
        events.into_iter().map(|(_, event)| event).collect()
    }

    fn events(f: impl FnOnce()) -> Vec<LogEvent> {
        filtered(everything(), f)
    }

    fn everything() -> Filter {
        Filter::new([""; 0], Level::Info, Some("trace"))
    }

    /// The least important level let through for a target.
    fn level(filter: &Filter, target: &str) -> LevelFilter {
        use tracing::Level;

        [
            Level::TRACE,
            Level::DEBUG,
            Level::INFO,
            Level::WARN,
            Level::ERROR,
        ]
        .into_iter()
        .find(|level| filter.targets.would_enable(target, level))
        .map_or(LevelFilter::OFF, LevelFilter::from_level)
    }

    fn field(name: &str, value: &str) -> Field {
        Field {
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }

    fn log_record(target: &str, level: log::Level, message: &str) {
        LogTracer::new().log(
            &log::Record::builder()
                .target(target)
                .level(level)
                .module_path(Some("module"))
                .file(Some("file.rs"))
                .line(Some(1))
                .args(format_args!("{message}"))
                .build(),
        );
    }

    #[test]
    fn event_is_taken_apart() {
        let events = events(|| {
            info!(target: "app::git", files = 3, name = "a b", path = ?"x", r#type = true, "updated {}", "repo");
        });

        let expected = LogEvent {
            level: Level::Info,
            target: String::from("app::git"),
            message: String::from("updated repo"),
            fields: vec![
                field("files", "3"),
                field("name", "a b"),
                field("path", "\"x\""),
                field("type", "true"),
            ],
            spans: Vec::new(),
        };

        assert_eq!(events, [expected]);
    }

    #[test]
    fn levels() {
        let events = events(|| {
            trace!("");
            debug!("");
            info!("");
            warn!("");
            error!("");
        });

        let levels = events.iter().map(|e| e.level).collect::<Vec<_>>();

        assert_eq!(
            levels,
            [
                Level::Trace,
                Level::Debug,
                Level::Info,
                Level::Warn,
                Level::Error
            ]
        );
    }

    #[test]
    fn event_without_a_message() {
        let events = events(|| info!(files = 3));
        assert_eq!(events[0].message, "");
        assert_eq!(events[0].fields, [field("files", "3")]);
    }

    #[test]
    fn error_has_its_causes() {
        #[derive(Debug)]
        struct Outer(io::Error);

        impl fmt::Display for Outer {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("reading config")
            }
        }

        impl StdError for Outer {
            fn source(&self) -> Option<&(dyn StdError + 'static)> {
                Some(&self.0)
            }
        }

        let events = events(|| {
            let error = Outer(io::Error::other("disk on fire"));
            error!(error = &error as &(dyn StdError + 'static), "failed");
        });

        let expected = field("error", "reading config: disk on fire");
        assert_eq!(events[0].fields, [expected]);
    }

    #[test]
    fn failing_to_format_is_not_a_panic() {
        struct Broken;

        impl fmt::Debug for Broken {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("half")?;
                Err(fmt::Error)
            }
        }

        let events = events(|| info!(value = ?Broken, "kept"));
        assert_eq!(events[0].message, "kept");
        assert_eq!(events[0].fields, [field("value", "half")]);
    }

    #[test]
    fn spans_are_outermost_first() {
        let events = events(|| {
            let outer = info_span!("outer", repo = "a", changed = tracing::field::Empty);
            let _outer = outer.enter();

            {
                let _inner = info_span!("inner", message = "hello").entered();
                info!("first");
            }

            outer.record("changed", 1);
            outer.record("changed", 2);
            info!("second");
            info!(parent: None, "third");
        });

        let outer = Span {
            name: String::from("outer"),
            fields: vec![field("repo", "a")],
        };

        let inner = Span {
            name: String::from("inner"),
            fields: vec![field("message", "hello")],
        };

        assert_eq!(events[0].spans, [outer, inner]);

        let outer = Span {
            name: String::from("outer"),
            fields: vec![field("repo", "a"), field("changed", "2")],
        };

        assert_eq!(events[1].spans, [outer]);
        assert_eq!(events[2].spans, []);
    }

    #[test]
    fn event_belongs_to_the_current_node() {
        let sink = Arc::new(Record::default());
        let outside = Current::new(sink.clone(), None);
        let step = NodeId::next();

        with_default(Registry::default().with(LogLayer::new()), || {
            // There is nowhere to send this.
            info!("dropped");

            let _entered = outside.clone().enter();
            info!("outside");

            let _entered = outside.with_node(step).enter();
            info!("inside");
        });

        let events = sink.0.lock().unwrap();
        let events = events
            .iter()
            .map(|(node, event)| (*node, event.message.as_str()))
            .collect::<Vec<_>>();

        assert_eq!(events, [(None, "outside"), (Some(step), "inside")]);
    }

    #[test]
    fn log_events_are_taken_in() {
        let filter = Filter::new(["app"], Level::Info, None);

        let events = filtered(filter, || {
            let _span = info_span!(target: "app", "request").entered();
            log_record("reqwest::connect", log::Level::Info, "filtered");
            log_record("reqwest::connect", log::Level::Warn, "slow");
            log_record("app", log::Level::Info, "started");
        });

        let event = |level, target: &str, message: &str| LogEvent {
            level,
            target: target.to_owned(),
            message: message.to_owned(),
            fields: Vec::new(),
            spans: vec![Span {
                name: String::from("request"),
                fields: Vec::new(),
            }],
        };

        assert_eq!(
            events,
            [
                event(Level::Warn, "reqwest::connect", "slow"),
                event(Level::Info, "app", "started"),
            ]
        );
    }

    #[test]
    fn filter_applies_to_events() {
        let filter = Filter::new(["app"], Level::Info, Some("app::git=debug"));

        let events = filtered(filter, || {
            debug!(target: "app", "no");
            info!(target: "app", "app");
            debug!(target: "app::git", "git");
            info!(target: "hyper_util", "no");
            error!(target: "hyper_util", "hyper");
        });

        let messages = events.iter().map(|e| &e.message).collect::<Vec<_>>();
        assert_eq!(messages, ["app", "git", "hyper"]);
    }

    #[test]
    fn filter_without_directives() {
        for (wanted, expected) in [
            (Level::Info, LevelFilter::INFO),
            (Level::Debug, LevelFilter::DEBUG),
            (Level::Trace, LevelFilter::TRACE),
        ] {
            for directives in [None, Some(""), Some(" , ")] {
                let filter = Filter::new(["my-app", "other"], wanted, directives);
                assert_eq!(level(&filter, "my_app::cli"), expected);
                assert_eq!(level(&filter, "other"), expected);
                assert_eq!(level(&filter, "reqwest"), LevelFilter::WARN);
                assert!(filter.invalid.is_empty());
            }
        }
    }

    #[test]
    fn directive_wins_for_the_same_target() {
        let filter = Filter::new(["kick"], Level::Info, Some("kick=debug"));
        assert_eq!(level(&filter, "kick"), LevelFilter::DEBUG);
        assert_eq!(level(&filter, "hyper"), LevelFilter::WARN);

        let filter = Filter::new(["kick"], Level::Trace, Some("kick=error"));
        assert_eq!(level(&filter, "kick"), LevelFilter::ERROR);

        let filter = Filter::new(["kick"], Level::Info, Some("kick"));
        assert_eq!(level(&filter, "kick"), LevelFilter::TRACE);
    }

    #[test]
    fn directives_for_other_targets() {
        let directives = Some("hyper=trace, notify=off");
        let filter = Filter::new(["kick"], Level::Info, directives);
        assert_eq!(level(&filter, "kick"), LevelFilter::INFO);
        assert_eq!(level(&filter, "hyper"), LevelFilter::TRACE);
        assert_eq!(level(&filter, "notify"), LevelFilter::OFF);
        assert_eq!(level(&filter, "reqwest"), LevelFilter::WARN);
    }

    #[test]
    fn directive_without_a_target_is_about_everything() {
        for (directives, expected) in [
            ("debug", LevelFilter::DEBUG),
            ("ERROR", LevelFilter::ERROR),
            ("off", LevelFilter::OFF),
        ] {
            let filter = Filter::new(["kick"], Level::Info, Some(directives));
            assert_eq!(level(&filter, "kick"), expected);
            assert_eq!(level(&filter, "hyper"), expected);
        }

        let filter = Filter::new(["kick"], Level::Info, Some("kick=trace,error"));
        assert_eq!(level(&filter, "kick"), LevelFilter::TRACE);
        assert_eq!(level(&filter, "hyper"), LevelFilter::ERROR);
    }

    #[test]
    fn invalid_directives_are_ignored() {
        let directives = Some("kick=loud,kick[span]=debug,hyper=,=info,a=b=c,notify=debug");
        let filter = Filter::new(["kick"], Level::Info, directives);

        assert_eq!(
            filter.invalid,
            ["kick=loud", "kick[span]=debug", "hyper=", "=info", "a=b=c"]
        );

        assert_eq!(level(&filter, "kick"), LevelFilter::INFO);
        assert_eq!(level(&filter, "hyper"), LevelFilter::WARN);
        assert_eq!(level(&filter, "notify"), LevelFilter::DEBUG);
    }

    #[test]
    fn logging_while_an_event_is_handled_does_not_deadlock() {
        struct Locked(Mutex<Vec<String>>);

        impl Sink for Locked {
            fn send(&self, change: Change) {
                let Change::Log { event, .. } = change else {
                    return;
                };

                let mut messages = self.0.lock().unwrap();

                // NB: Not through `tracing`, which by itself drops what happens
                // in here when its subscriber is that of a thread.
                forward(LogEvent {
                    message: String::from("nested"),
                    ..event.clone()
                });

                messages.push(event.message);
            }
        }

        let sink = Arc::new(Locked(Mutex::default()));
        let _entered = Current::new(sink.clone(), None).enter();

        with_default(Registry::default().with(LogLayer::new()), || {
            info!("first");
            info!("second");
        });

        assert_eq!(*sink.0.lock().unwrap(), ["first", "second"]);
    }

    #[test]
    fn value_which_logs_does_not_deadlock() {
        /// Logs in a span when formatted, from a thread of its own since
        /// `tracing` drops it on this one.
        struct Logs {
            dispatch: Dispatch,
            current: Current,
            span: tracing::Span,
        }

        impl fmt::Debug for Logs {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                thread::scope(|s| {
                    s.spawn(|| {
                        let _entered = self.current.clone().enter();

                        tracing::dispatcher::with_default(&self.dispatch, || {
                            info!(parent: &self.span, "formatting");
                        });
                    });
                });

                f.write_str("value")
            }
        }

        let sink = Arc::new(Record::default());
        let current = Current::new(sink.clone(), None);
        let dispatch = dispatch(everything());

        tracing::dispatcher::with_default(&dispatch, || {
            let span = info_span!("span", value = tracing::field::Empty);

            let value = Logs {
                dispatch: dispatch.clone(),
                current: current.clone(),
                span: span.clone(),
            };

            span.record("value", tracing::field::debug(&value));
            let _entered = current.enter();
            info!(parent: &span, "done");
        });

        let events = sink.0.lock().unwrap();
        assert_eq!(events[0].1.message, "formatting");
        assert_eq!(events[1].1.message, "done");
        assert_eq!(events[1].1.spans[0].fields, [field("value", "value")]);
    }
}
