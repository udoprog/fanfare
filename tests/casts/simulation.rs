//! Runs an application where time is simulated, and records what it writes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::future::poll_fn;
use std::pin::pin;
use std::process;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use std::time::Duration;

use fanfare::host::{self, Host};
use tokio::runtime;
use tokio::time::{Instant, sleep};

/// How often what is running is redrawn. Durations and the spinner change no more
/// often than this.
const LIVE_INTERVAL: Duration = Duration::from_millis(100);
/// How often plain output looks for something which has been running for long.
const PLAIN_INTERVAL: Duration = Duration::from_secs(1);
/// How long a thread really waits for its turn before something must be wrong.
const STUCK: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub struct Screen {
    pub columns: u16,
    pub rows: u16,
    /// Whether what is written goes to a terminal, or somewhere it is only shown
    /// as it arrives, such as the log of a CI job.
    pub is_terminal: bool,
}

/// Run something which uses threads.
pub fn run<T>(screen: Screen, f: impl FnOnce() -> T) -> (T, Written) {
    let threads = Arc::new(Threads {
        screen: Recording::new(screen),
        state: Mutex::new(State::default()),
        changed: Condvar::new(),
        redraw: Mutex::new(None),
    });

    threads.lock().members.insert(thread::current().id());
    let output = host::run_in(threads.clone(), f);
    let written = threads.screen.written();
    (output, written)
}

/// Run a future which waits with `tokio`.
pub fn run_async<T>(screen: Screen, future: impl Future<Output = T>) -> (T, Written) {
    // NB: The clock of a paused runtime goes on to what is waited for next once
    // there is nothing else to do.
    let runtime = runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap();

    runtime.block_on(async {
        let paused = Arc::new(Paused {
            screen: Recording::new(screen),
            started: Instant::now(),
        });

        let mut future = pin!(future);
        let output = poll_fn(|cx| host::run_in(paused.clone(), || future.as_mut().poll(cx))).await;

        (output, paused.screen.written())
    })
}

struct Recording {
    screen: Screen,
    events: Mutex<Vec<(Duration, String)>>,
}

/// What was written, and when.
pub struct Written {
    screen: Screen,
    events: Vec<(Duration, String)>,
}

impl Recording {
    fn new(screen: Screen) -> Self {
        // Hides the cursor, which otherwise sits below what is drawn.
        let hide = (Duration::ZERO, String::from("\x1b[?25l"));

        Self {
            screen,
            events: Mutex::new(vec![hide]),
        }
    }

    fn size(&self) -> Option<(u16, u16)> {
        let Screen { columns, rows, .. } = self.screen;
        self.screen.is_terminal.then_some((columns, rows))
    }

    fn write(&self, now: Duration, text: &[u8]) {
        // The terminal does this for a program.
        let text = str::from_utf8(text).unwrap().replace('\n', "\r\n");
        let mut events = self.events.lock().unwrap();

        match events.last_mut() {
            Some((at, last)) if *at == now => last.push_str(&text),
            _ => events.push((now, text)),
        }
    }

    fn written(&self) -> Written {
        Written {
            screen: self.screen,
            events: self.events.lock().unwrap().clone(),
        }
    }
}

impl Written {
    /// What somebody sees, without colours: all of it if nothing is redrawn, and
    /// otherwise what there is each time that happens.
    #[allow(dead_code)]
    pub fn views(&self) -> Vec<String> {
        let text = self.events.iter().map(|(_, text)| text.as_str());
        let text = text.collect::<String>().replace("\r\n", "\n");
        text.split("\x1b[J").map(without_escapes).collect()
    }

    /// The second version of <https://docs.asciinema.org/manual/asciicast/v2/>.
    pub fn cast(&self) -> String {
        let Screen { columns, rows, .. } = self.screen;
        let mut out = format!("{{\"version\": 2, \"width\": {columns}, \"height\": {rows}}}\n");

        for (at, text) in &self.events {
            let (secs, millis) = (at.as_secs(), at.subsec_millis());
            write!(out, "[{secs}.{millis:03}, \"o\", \"").unwrap();

            for c in text.chars() {
                match c {
                    '"' | '\\' => out.extend(['\\', c]),
                    '\r' => out.push_str("\\r"),
                    '\n' => out.push_str("\\n"),
                    c if c.is_control() => write!(out, "\\u{:04x}", u32::from(c)).unwrap(),
                    c => out.push(c),
                }
            }

            out.push_str("\"]\n");
        }

        out
    }
}

/// Lets one thread run at a time, until it waits. Time goes on once all of them
/// do, to when the first of them has waited for long enough. The one which started
/// to wait first goes first if there are several, so it is the same each time.
///
/// It doesn't know about a thread which waits in any other way, such as for one
/// which was started by the application itself. That is fine if it is over by then.
struct Threads {
    screen: Recording,
    state: Mutex<State>,
    changed: Condvar,
    redraw: Mutex<Option<Redraw>>,
}

type Redraw = Arc<dyn Fn() + Send + Sync>;

/// Something a thread waits for, which no two do.
type Ticket = u64;

#[derive(Default)]
struct State {
    now: Duration,
    /// Whose turn it is, or was if that thread is over.
    turn: Option<Ticket>,
    last: Ticket,
    waiting: BTreeSet<(Duration, Ticket)>,
    /// When to redraw next, and how often.
    redraw: Option<(Duration, Duration)>,
    members: HashSet<ThreadId>,
    /// Threads which are not over, and which thread started them.
    spawned: HashMap<Ticket, ThreadId>,
    /// Those which wait until the ones they started are over.
    joining: HashMap<ThreadId, Ticket>,
}

impl State {
    fn ticket(&mut self) -> Ticket {
        self.last = self.last.saturating_add(1);
        self.last
    }

    fn wait(&mut self, until: Duration) -> Ticket {
        let ticket = self.ticket();
        self.waiting.insert((until, ticket));
        ticket
    }

    /// Returns whether the thread was still waiting for its first turn.
    fn forget(&mut self, spawned: Ticket) -> bool {
        self.spawned.remove(&spawned);
        let waiting = self.waiting.len();
        self.waiting.retain(|(_, ticket)| *ticket != spawned);
        self.waiting.len() < waiting
    }

    fn has_spawned(&self, thread: ThreadId) -> bool {
        self.spawned.values().any(|parent| *parent == thread)
    }
}

impl Threads {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Let the next thread go. Nobody else runs while this redraws.
    fn pass(&self) {
        let mut state = self.lock();

        while let Some(&(at, ticket)) = state.waiting.first() {
            match &mut state.redraw {
                Some((next, interval)) if *next < at => {
                    let now = *next;
                    *next = next.saturating_add(*interval);
                    state.now = now;
                    drop(state);

                    let redraw = self.redraw.lock().unwrap().clone();
                    redraw.iter().for_each(|redraw| redraw());
                    state = self.lock();
                }
                _ => {
                    state.waiting.pop_first();
                    state.now = at;
                    state.turn = Some(ticket);
                    self.changed.notify_all();
                    return;
                }
            }
        }
    }

    fn wait_for_turn(&self, ticket: Ticket) {
        let (state, timeout) = self
            .changed
            .wait_timeout_while(self.lock(), STUCK, |state| state.turn != Some(ticket))
            .unwrap();

        drop(state);

        if timeout.timed_out() {
            // NB: A panic would wait for threads which never end.
            eprintln!("a thread waits for something the simulation doesn't know about");
            process::exit(1);
        }
    }
}

impl Host for Threads {
    fn size(&self) -> Option<(u16, u16)> {
        self.screen.size()
    }

    fn now(&self) -> Duration {
        self.lock().now
    }

    fn write(&self, text: &[u8]) {
        let now = self.now();
        self.screen.write(now, text);
    }

    fn start(&self, is_live: bool, redraw: Box<dyn Fn() + Send + Sync>) {
        let interval = interval(is_live);
        self.lock().redraw = Some((interval, interval));
        *self.redraw.lock().unwrap() = Some(redraw.into());
    }

    fn wait(&self, timeout: Duration) {
        let ticket = {
            let mut state = self.lock();
            let until = state.now.saturating_add(timeout);
            state.wait(until)
        };

        self.pass();
        self.wait_for_turn(ticket);
    }

    fn spawn(&self) -> u64 {
        let mut state = self.lock();
        let now = state.now;
        let ticket = state.wait(now);
        state.spawned.insert(ticket, thread::current().id());
        ticket
    }

    fn enter(&self, id: u64) {
        {
            let mut state = self.lock();

            // NB: What was to run in a thread can also be called by one which runs
            // already, and is then no thread of its own.
            if !state.members.insert(thread::current().id()) {
                state.forget(id);
                return;
            }
        }

        self.wait_for_turn(id);
    }

    fn exit(&self, id: u64) {
        {
            let mut state = self.lock();

            let Some(&parent) = state.spawned.get(&id) else {
                return;
            };

            // NB: One which never ran has no turn to give away.
            if state.forget(id) {
                return;
            }

            state.members.remove(&thread::current().id());

            if !state.has_spawned(parent)
                && let Some(ticket) = state.joining.remove(&parent)
            {
                let now = state.now;
                state.waiting.insert((now, ticket));
            }
        }

        self.pass();
    }

    fn join(&self) {
        let thread = thread::current().id();

        let ticket = {
            let mut state = self.lock();

            if !state.has_spawned(thread) {
                return;
            }

            let ticket = state.ticket();
            state.joining.insert(thread, ticket);
            ticket
        };

        self.pass();
        self.wait_for_turn(ticket);
    }
}

/// Leaves the time to `tokio`.
struct Paused {
    screen: Recording,
    started: Instant,
}

impl Host for Paused {
    fn size(&self) -> Option<(u16, u16)> {
        self.screen.size()
    }

    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    fn write(&self, text: &[u8]) {
        self.screen.write(self.now(), text);
    }

    fn start(&self, is_live: bool, redraw: Box<dyn Fn() + Send + Sync>) {
        tokio::spawn(async move {
            loop {
                sleep(interval(is_live)).await;
                redraw();
            }
        });
    }
}

fn without_escapes(text: &str) -> String {
    let mut parts = text.split("\x1b[");
    let mut out = parts.next().unwrap_or_default().to_owned();

    for part in parts {
        // NB: What an escape does is said by the first letter in it.
        let (_, rest) = part.split_once(|c: char| c.is_ascii_alphabetic()).unwrap();
        out.push_str(rest);
    }

    out.replace('\r', "")
}

fn interval(is_live: bool) -> Duration {
    if is_live {
        LIVE_INTERVAL
    } else {
        PLAIN_INTERVAL
    }
}
