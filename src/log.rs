//! Log events from `tracing` and `log`.

use std::error::Error as StdError;
use std::fmt;
use std::future;
use std::pin::{Pin, pin};
use std::ptr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Context as Task, Poll};
use std::thread::{self, ThreadId};

use tracing_core::dispatcher::{self, DefaultGuard, Dispatch};
use tracing_core::field::Visit;
use tracing_core::span::{Attributes, Id, Record};
use tracing_core::subscriber::NoSubscriber;
use tracing_core::{Event, LevelFilter, Metadata, Subscriber};
#[cfg(feature = "log04")]
use tracing_log::{AsLog, LogTracer, NormalizeEvent};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::{LookupSpan, Registry};

use crate::describe::{Scope, text};
use crate::model::{Change, Field, Level, LogEvent, NodeId, Sink, Span};

/// The target of the spans which say what a scope is about.
const SCOPE_TARGET: &str = "fanfare::scope";

/// Makes `tracing` events part of the output of fanfare.
///
/// This is for applications with a subscriber of their own. Put it in there, and
/// connect it to the application with [`AppBuilder::logs`]. Events are dropped
/// while it isn't connected, or once the application is over.
///
/// An event is shown with the task or step whose [`Scope::span`] it happened in,
/// and outside of any if there is none.
///
/// It does not filter, so combine it with a filter such as [`Targets`]. One which
/// drops the spans of fanfare, which have the target `fanfare::scope` and the
/// level `error`, leaves events without the task they are from.
///
/// A clone is connected to the same application.
///
/// [`AppBuilder::logs`]: crate::AppBuilder::logs
/// [`Scope::span`]: crate::Scope::span
///
/// # Examples
///
/// ```
/// use fanfare::{App, LogLayer};
/// use tracing::Level;
/// use tracing_subscriber::filter::Targets;
/// use tracing_subscriber::prelude::*;
///
/// let filter = Targets::new()
///     .with_default(Level::WARN)
///     .with_target("app", Level::INFO);
///
/// let layer = LogLayer::new();
/// let subscriber = tracing_subscriber::registry().with(layer.clone().with_filter(filter));
/// tracing::subscriber::set_global_default(subscriber)?;
///
/// let app = App::builder("app").logs(&layer).start();
/// tracing::info!(target: "app", files = 3, "updated");
/// # drop(app);
/// # Ok::<_, Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Default)]
pub struct LogLayer(Arc<Connection>);

#[derive(Default)]
struct Connection {
    /// `None` until it is connected.
    sink: Mutex<Option<Weak<dyn Sink>>>,
    /// The threads which are handling an event.
    handling: Mutex<Vec<ThreadId>>,
    /// Has `tracing` know of more than one dispatcher, see
    /// [`LogLayer::for_threads`].
    _other: Option<Dispatch>,
}

impl LogLayer {
    /// Construct the layer.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::LogLayer;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let layer = LogLayer::new();
    /// let subscriber = tracing_subscriber::registry().with(layer.clone());
    /// # drop(subscriber);
    /// ```
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a layer for a subscriber which only some threads have.
    ///
    /// `tracing` remembers for each place which logs whether anybody is
    /// interested. As long as there is a single dispatcher, it only asks that of
    /// the thread which gets there first. If that thread has none, the event
    /// would then be lost to those which do. So this keeps another one around,
    /// which is never used.
    pub(crate) fn for_threads() -> Self {
        Self(Arc::new(Connection {
            _other: Some(Dispatch::new(NoSubscriber::new())),
            ..Connection::default()
        }))
    }

    /// Send events to `sink` from here on, for as long as something else keeps it.
    pub(crate) fn connect(&self, sink: Weak<dyn Sink>) {
        *lock(&self.0.sink) = Some(sink);
    }

    /// Handle an event, unless there is nobody to tell.
    ///
    /// What the same thread logs while an event is handled is dropped. It would
    /// otherwise lead to another event each time, or wait for a lock its own
    /// thread holds.
    fn handle(&self, f: impl FnOnce(&Arc<dyn Sink>)) {
        struct Handling<'a>(&'a Connection, ThreadId);

        impl Drop for Handling<'_> {
            fn drop(&mut self) {
                let Self(connection, thread) = self;
                lock(&connection.handling).retain(|id| id != thread);
            }
        }

        let thread = thread::current().id();

        // NB: Neither lock is held while anything else is called.
        {
            let mut handling = lock(&self.0.handling);

            if handling.contains(&thread) {
                return;
            }

            handling.push(thread);
        }

        let _handling = Handling(&self.0, thread);
        let sink = lock(&self.0.sink).as_ref().and_then(Weak::upgrade);

        if let Some(sink) = sink {
            f(&sink);
        }
    }
}

impl fmt::Debug for LogLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogLayer").finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the span of a scope is about.
///
/// It is an error since that is the only kind of value which a subscriber can get
/// back from a span as what it was.
#[derive(Clone, Debug)]
struct Origin {
    /// This also keeps its address from being used for another one.
    sink: Weak<dyn Sink>,
    node: Option<NodeId>,
}

impl Origin {
    fn is_from(&self, sink: &Arc<dyn Sink>) -> bool {
        ptr::addr_eq(self.sink.as_ptr(), Arc::as_ptr(sink))
    }
}

/// This is what other subscribers show.
impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.node {
            Some(node) => node.fmt(f),
            None => f.write_str("app"),
        }
    }
}

impl StdError for Origin {}

/// The span for events which are from the task or step of `scope`.
pub(crate) fn span(scope: &Scope) -> tracing::Span {
    let origin = Origin {
        sink: Arc::downgrade(scope.sink()),
        node: scope.node(),
    };

    // NB: The level is the one which the fewest filters drop.
    tracing::error_span!(
        target: SCOPE_TARGET,
        "fanfare",
        scope = &origin as &(dyn StdError + 'static)
    )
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

        let Some(span) = ctx.span(id) else {
            return;
        };

        let mut extensions = span.extensions_mut();

        match visitor.origin.take() {
            Some(origin) => _ = extensions.replace(origin),
            None => _ = extensions.replace(SpanFields(visitor.into_span_fields())),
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
        self.handle(|sink| {
            let forwarded = forwarded(event);
            let metadata = forwarded.as_ref().unwrap_or_else(|| event.metadata());

            let mut visitor = FieldVisitor {
                from_log: forwarded.is_some(),
                ..FieldVisitor::default()
            };

            event.record(&mut visitor);

            let mut node = None;
            let mut spans = Vec::new();

            let scope = ctx.event_scope(event);

            for span in scope.into_iter().flat_map(|scope| scope.from_root()) {
                let extensions = span.extensions();

                if let Some(origin) = extensions.get::<Origin>() {
                    if origin.is_from(sink) {
                        node = origin.node;
                    }

                    continue;
                }

                let fields = extensions.get::<SpanFields>();

                spans.push(Span {
                    name: span.name().to_owned(),
                    fields: fields.map(|f| f.0.clone()).unwrap_or_default(),
                });
            }

            sink.send(Change::Log {
                node,
                event: LogEvent {
                    level: from_tracing(*metadata.level()),
                    target: metadata.target().to_owned(),
                    message: visitor.message.unwrap_or_default(),
                    fields: visitor.fields,
                    spans,
                },
            });
        });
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
    /// Only a span of fanfare has it.
    origin: Option<Origin>,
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
        if let Some(origin) = value.downcast_ref::<Origin>() {
            self.origin = Some(origin.clone());
            return;
        }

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
            targets: targets
                .with_targets(wanted)
                .with_target(SCOPE_TARGET, LevelFilter::ERROR),
            invalid,
        }
    }

    /// What gives the events which are let through to `layer`, and the directives
    /// which make no sense.
    pub(crate) fn into_dispatch(self, layer: LogLayer) -> (Dispatch, Vec<String>) {
        let subscriber = Registry::default().with(self.targets).with(layer);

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

/// Where a thread logs to, if that isn't the same for the process.
#[derive(Clone, Default)]
pub(crate) struct Logs(Option<Dispatch>);

/// Leaves what was entered once dropped.
pub(crate) type Entered = Option<DefaultGuard>;

impl Logs {
    /// Log to `sink`, for as long as something else keeps it.
    pub(crate) fn new(filter: Filter, sink: Weak<dyn Sink>) -> Self {
        let layer = LogLayer::new();
        layer.connect(sink);
        // NB: Other threads can let more through.
        forward_log(LevelFilter::TRACE);
        Self(Some(filter.into_dispatch(layer).0))
    }

    /// Those of the current thread. There are none if it only has the dispatcher
    /// of the process, which every thread has anyway.
    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    pub(crate) fn current() -> Self {
        // NB: `tracing` doesn't tell which of them it is. But asking for it while
        // it is in use only gives the one of the process for as long as no thread
        // has one of its own, and otherwise one which does nothing.
        Self(dispatcher::get_default(|dispatch| {
            if is_none(dispatch) || !dispatcher::get_default(is_none) {
                return None;
            }

            Some(dispatch.clone())
        }))
    }

    pub(crate) fn enter(&self) -> Entered {
        self.0.as_ref().map(dispatcher::set_default)
    }

    /// Enter this whenever `future` is polled, and when it is dropped.
    pub(crate) fn follow<F>(&self, future: F) -> impl Future<Output = F::Output> + use<F>
    where
        F: Future,
    {
        let logs = self.clone();

        async move {
            let mut follow = Follow {
                logs,
                future: pin!(Some(future)),
            };

            future::poll_fn(move |cx| follow.poll(cx)).await
        }
    }
}

struct Follow<'a, F> {
    logs: Logs,
    /// Only `None` while this is dropped.
    future: Pin<&'a mut Option<F>>,
}

impl<F> Follow<'_, F>
where
    F: Future,
{
    fn poll(&mut self, cx: &mut Task<'_>) -> Poll<F::Output> {
        let _entered = self.logs.enter();

        match self.future.as_mut().as_pin_mut() {
            Some(future) => future.poll(cx),
            None => Poll::Pending,
        }
    }
}

impl<F> Drop for Follow<'_, F> {
    fn drop(&mut self) {
        let _entered = self.logs.enter();
        self.future.set(None);
    }
}

#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
fn is_none(dispatch: &Dispatch) -> bool {
    dispatch.is::<NoSubscriber>()
}

/// Have `log` forward to the `tracing` subscriber of each thread, unless the
/// process has a logger already.
#[cfg(feature = "log04")]
fn forward_log(level: LevelFilter) {
    _ = LogTracer::builder().with_max_level(level.as_log()).init();
}

#[cfg(not(feature = "log04"))]
fn forward_log(_: LevelFilter) {}

/// What an event which was forwarded from `log` is really about. Those all have
/// the same metadata, and this in fields.
#[cfg(feature = "log04")]
fn forwarded<'a>(event: &'a Event<'a>) -> Option<Metadata<'a>> {
    event.normalized_metadata()
}

#[cfg(not(feature = "log04"))]
fn forwarded<'a>(_: &'a Event<'a>) -> Option<Metadata<'a>> {
    None
}

/// Take in what is logged in the whole process, for as long as something else
/// keeps `sink`.
///
/// A subscriber or a logger which the process has already is left alone.
pub(crate) fn install(filter: Filter, sink: Weak<dyn Sink>) {
    let layer = LogLayer::new();
    layer.connect(sink);

    let (dispatch, invalid) = filter.into_dispatch(layer.clone());

    if dispatcher::set_global_default(dispatch).is_err() {
        return;
    }

    // NB: The level is only known once the subscriber is in place.
    forward_log(LevelFilter::current());

    for directive in invalid {
        let event = LogEvent {
            level: Level::Warn,
            target: String::from(module_path!()),
            message: format!("ignoring `{directive}` in RUST_LOG, expected `target=level`"),
            fields: Vec::new(),
            spans: Vec::new(),
        };

        layer.handle(|sink| sink.send(Change::Log { node: None, event }));
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[cfg(feature = "log04")]
    use log::Log;
    use tracing::subscriber::with_default;
    use tracing::{Dispatch, debug, error, info, info_span, trace, warn};

    use super::*;
    use crate::model::Ids;

    #[derive(Default)]
    struct Record {
        events: Mutex<Vec<(Option<NodeId>, LogEvent)>>,
        ids: Ids,
    }

    impl Sink for Record {
        fn send(&self, change: Change) {
            if let Change::Log { node, event } = change {
                self.events.lock().unwrap().push((node, event));
            }
        }

        fn ids(&self) -> &Ids {
            &self.ids
        }
    }

    fn layer(sink: &Arc<impl Sink + 'static>) -> LogLayer {
        let layer = LogLayer::for_threads();
        layer.connect(Arc::downgrade(sink) as _);
        layer
    }

    fn dispatch(filter: Filter, sink: &Arc<Record>) -> Dispatch {
        filter.into_dispatch(layer(sink)).0
    }

    fn messages(sink: &Record) -> Vec<(Option<NodeId>, String)> {
        let events = sink.events.lock().unwrap();
        let events = events.iter();
        events.map(|(node, e)| (*node, e.message.clone())).collect()
    }

    /// Everything logged by `f`, with a filter.
    fn filtered(filter: Filter, f: impl FnOnce()) -> Vec<LogEvent> {
        let sink = Arc::new(Record::default());
        tracing::dispatcher::with_default(&dispatch(filter, &sink), f);
        let events = std::mem::take(&mut *sink.events.lock().unwrap());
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

    #[cfg(feature = "log04")]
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
    fn event_belongs_to_the_innermost_scope_it_is_in() {
        let sink = Arc::new(Record::default());
        let outside = Scope::new(sink.clone());
        let (task, step) = (sink.ids.node(), sink.ids.node());

        with_default(Registry::default().with(layer(&sink)), || {
            info!("on its own");

            let _entered = span(&outside.with_node(task)).entered();
            info!("in the task");
            span(&outside.with_node(step)).in_scope(|| info!("in the step"));
            span(&outside).in_scope(|| info!("outside"));

            // That of something else says nothing about this.
            let other = Scope::new(Arc::new(Record::default())).with_node(step);
            span(&other).in_scope(|| info!("still in the task"));
        });

        let expected = [
            (None, "on its own"),
            (Some(task), "in the task"),
            (Some(step), "in the step"),
            (None, "outside"),
            (Some(task), "still in the task"),
        ];

        assert_eq!(
            messages(&sink),
            expected.map(|(node, message)| (node, message.to_owned()))
        );
    }

    #[test]
    fn layer_which_is_not_connected() {
        let layer = LogLayer::new();
        let first = Arc::new(Record::default());
        let second = Arc::new(Record::default());

        with_default(Registry::default().with(layer.clone()), || {
            info!("dropped");
            layer.connect(Arc::downgrade(&first) as _);
            info!("first");
            layer.connect(Arc::downgrade(&second) as _);
            info!("second");
        });

        assert_eq!(messages(&first), [(None, String::from("first"))]);
        assert_eq!(messages(&second), [(None, String::from("second"))]);

        let weak = Arc::downgrade(&second);
        drop(second);
        assert!(weak.upgrade().is_none());
        with_default(Registry::default().with(layer), || info!("dropped"));
    }

    #[test]
    fn filter_lets_the_spans_of_scopes_through() {
        for directives in [
            "off,app=info",
            "fanfare=off,app=info",
            "off,fanfare::scope=off,app",
        ] {
            let sink = Arc::new(Record::default());
            let node = sink.ids.node();
            let filter = Filter::new(["fanfare"], Level::Info, Some(directives));

            tracing::dispatcher::with_default(&dispatch(filter, &sink), || {
                let _span = span(&Scope::new(sink.clone()).with_node(node)).entered();
                info!(target: "app", "shown");
                error!(target: "fanfare::other", "not shown");
            });

            assert_eq!(messages(&sink), [(Some(node), String::from("shown"))]);
        }
    }

    #[test]
    fn filter_which_drops_the_spans_of_scopes() {
        let sink = Arc::new(Record::default());
        let scope = Scope::new(sink.clone()).with_node(sink.ids.node());
        let filter = Targets::new().with_target("app", LevelFilter::INFO);
        let layer = layer(&sink).with_filter(filter);

        with_default(Registry::default().with(layer), || {
            let _span = span(&scope).entered();
            info!(target: "app", "shown");
        });

        assert_eq!(messages(&sink), [(None, String::from("shown"))]);
    }

    #[cfg(feature = "log04")]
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
        struct Locked {
            layer: LogLayer,
            messages: Mutex<Vec<String>>,
            ids: Ids,
        }

        impl Sink for Locked {
            fn send(&self, change: Change) {
                let Change::Log { event, .. } = change else {
                    return;
                };

                let mut messages = self.messages.lock().unwrap();

                // NB: Not through `tracing`, which by itself drops what happens
                // in here when its subscriber is that of a thread.
                self.layer.handle(|_| panic!("it is dropped"));

                // That of another thread isn't.
                let mut is_handled = false;

                thread::scope(|threads| {
                    threads.spawn(|| self.layer.handle(|_| is_handled = true));
                });

                assert!(is_handled);
                messages.push(event.message);
            }

            fn ids(&self) -> &Ids {
                &self.ids
            }
        }

        let layer = LogLayer::new();

        let sink = Arc::new(Locked {
            layer: layer.clone(),
            messages: Mutex::default(),
            ids: Ids::default(),
        });

        layer.connect(Arc::downgrade(&sink) as _);

        with_default(Registry::default().with(layer), || {
            info!("first");
            info!("second");
        });

        assert_eq!(*sink.messages.lock().unwrap(), ["first", "second"]);
    }

    #[test]
    fn value_which_logs_does_not_deadlock() {
        /// Logs in a span when formatted, from a thread of its own since
        /// `tracing` drops it on this one.
        struct Logs {
            dispatch: Dispatch,
            span: tracing::Span,
        }

        impl fmt::Debug for Logs {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                thread::scope(|s| {
                    s.spawn(|| {
                        tracing::dispatcher::with_default(&self.dispatch, || {
                            info!(parent: &self.span, "formatting");
                        });
                    });
                });

                f.write_str("value")
            }
        }

        let sink = Arc::new(Record::default());
        let dispatch = dispatch(everything(), &sink);

        tracing::dispatcher::with_default(&dispatch, || {
            let span = info_span!("span", value = tracing::field::Empty);

            let value = Logs {
                dispatch: dispatch.clone(),
                span: span.clone(),
            };

            span.record("value", tracing::field::debug(&value));
            info!(parent: &span, "done");
        });

        let events = sink.events.lock().unwrap();
        assert_eq!(events[0].1.message, "formatting");
        assert_eq!(events[1].1.message, "done");
        assert_eq!(events[1].1.spans[0].fields, [field("value", "value")]);
    }
}
