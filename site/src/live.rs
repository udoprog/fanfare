//! A terminal where `ship deploy` is run on the page, with the flags and the
//! Ctrl-C of the visitor.

use std::cell::OnceCell;
use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use fanfare::host::Host;
use fanfare::{App, Flags, Interrupt};
use futures_util::future::{AbortHandle, Abortable, Either, select};
use gloo_timers::future::TimeoutFuture;
use wasm_bindgen_futures::spawn_local;
use yew::prelude::*;

use sockel::class::VISUALLY_HIDDEN;
use sockel::{Button, ButtonVariant, Checkbox, Cluster, Stack, Terminal, TerminalHandle};

use crate::ship;

/// Enough for all that a run leaves behind, since nothing can be scrolled back.
const ROWS: u16 = 26;

/// How often what is running is redrawn, in milliseconds.
const LIVE_INTERVAL: u32 = 50;
/// How often plain output looks for something which has been running for long.
const PLAIN_INTERVAL: u32 = 1000;

const HIDE_CURSOR: &str = "\x1b[?25l";
const SHOW_CURSOR: &str = "\x1b[?25h";

/// What an application writes to and takes the time from.
struct Page {
    columns: u16,
    /// When it started, in milliseconds.
    started: f64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    written: String,
    redraw: Option<Arc<dyn Fn() + Send + Sync>>,
    is_live: bool,
}

impl Page {
    fn new(columns: u16) -> Self {
        Self {
            columns,
            started: now(),
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn interval(&self) -> u32 {
        if self.lock().is_live {
            LIVE_INTERVAL
        } else {
            PLAIN_INTERVAL
        }
    }

    fn redraw(&self) {
        let redraw = self.lock().redraw.clone();

        if let Some(redraw) = redraw {
            redraw();
        }
    }

    /// Show what was written since the last time.
    fn show(&self, terminal: &TerminalHandle) {
        let written = std::mem::take(&mut self.lock().written);
        terminal.write(&written);
    }
}

impl Host for Page {
    fn size(&self) -> Option<(u16, u16)> {
        Some((self.columns, ROWS))
    }

    fn now(&self) -> Duration {
        Duration::try_from_secs_f64((now() - self.started) / 1000.0).unwrap_or_default()
    }

    fn write(&self, text: &[u8]) {
        // A real terminal goes back to the start of the line by itself.
        let text = String::from_utf8_lossy(text).replace('\n', "\r\n");
        self.lock().written.push_str(&text);
    }

    fn start(&self, is_live: bool, redraw: Box<dyn Fn() + Send + Sync>) {
        let mut state = self.lock();
        state.is_live = is_live;
        state.redraw = Some(redraw.into());
    }
}

/// The time since the page was opened, in milliseconds.
fn now() -> f64 {
    web_sys::window()
        .and_then(|window| window.performance())
        .map_or(0.0, |performance| performance.now())
}

/// Show what `run` does in `page`, and redraw it for as long as it runs.
async fn show_in<T>(terminal: &TerminalHandle, page: &Page, run: impl Future<Output = T>) -> T {
    let mut run = pin!(run);

    let run = poll_fn(|cx| {
        let poll = run.as_mut().poll(cx);
        page.show(terminal);
        poll
    });

    let redraw = pin!(async {
        loop {
            TimeoutFuture::new(page.interval()).await;
            page.redraw();
            page.show(terminal);
        }
    });

    match select(run, redraw).await {
        Either::Left((output, _)) => output,
        Either::Right((never, _)) => never,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Flag {
    Quiet,
    Verbose,
    Plain,
}

impl Flag {
    const ALL: [Self; 3] = [Self::Quiet, Self::Verbose, Self::Plain];

    fn name(self) -> &'static str {
        match self {
            Self::Quiet => "--quiet",
            Self::Verbose => "--verbose",
            Self::Plain => "--plain",
        }
    }

    fn of(self, flags: &mut Flags) -> &mut bool {
        match self {
            Self::Quiet => &mut flags.quiet,
            Self::Verbose => &mut flags.verbose,
            Self::Plain => &mut flags.plain,
        }
    }

    fn is_set(self, flags: &Flags) -> bool {
        *self.of(&mut flags.clone())
    }
}

/// The prompt of a shell, with the command which is run next.
struct Prompt<'a>(&'a Flags);

impl fmt::Display for Prompt<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("\x1b[90m$\x1b[m ship deploy")?;

        for flag in Flag::ALL.into_iter().filter(|flag| flag.is_set(self.0)) {
            write!(f, " {}", flag.name())?;
        }

        Ok(())
    }
}

/// A run, which is given up once this is dropped.
struct Run {
    interrupt: Rc<OnceCell<Interrupt>>,
    is_interrupted: bool,
    handle: AbortHandle,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[derive(Properties, PartialEq)]
pub struct LiveProps {
    /// How wide the terminal of the next run is.
    pub columns: u16,
}

pub enum Msg {
    Set(Flag, bool),
    Run,
    Interrupt,
    Ended(ExitCode),
}

pub struct Live {
    terminal: TerminalHandle,
    flags: Flags,
    run: Option<Run>,
    /// What somebody who can't see the terminal is told.
    status: &'static str,
}

impl Live {
    fn terminal(columns: u16, flags: &Flags) -> TerminalHandle {
        let terminal = TerminalHandle::new(columns, ROWS);
        terminal.write(&Prompt(flags).to_string());
        terminal
    }

    fn start(&mut self, ctx: &Context<Self>) {
        let columns = ctx.props().columns;
        let interrupt = Rc::new(OnceCell::new());
        let (handle, registration) = AbortHandle::new_pair();

        self.terminal = Self::terminal(columns, &self.flags);
        self.terminal.write(&format!("{HIDE_CURSOR}\r\n"));
        self.status = "Running";

        self.run = Some(Run {
            interrupt: interrupt.clone(),
            is_interrupted: false,
            handle,
        });

        let run = {
            let terminal = self.terminal.clone();
            let flags = self.flags.clone();

            async move {
                let page = Arc::new(Page::new(columns));
                let app = App::builder("ship").host(page.clone());
                let run = ship::run(app, flags, |current| _ = interrupt.set(current));
                show_in(&terminal, &page, run).await
            }
        };

        let link = ctx.link().clone();

        spawn_local(async move {
            if let Ok(code) = Abortable::new(run, registration).await {
                link.send_message(Msg::Ended(code));
            }
        });
    }
}

impl Component for Live {
    type Message = Msg;
    type Properties = LiveProps;

    fn create(ctx: &Context<Self>) -> Self {
        let flags = Flags::default();

        Self {
            terminal: Self::terminal(ctx.props().columns, &flags),
            flags,
            run: None,
            status: "",
        }
    }

    fn changed(&mut self, ctx: &Context<Self>, _: &LiveProps) -> bool {
        // What a run has left behind stays until the next one.
        if self.status.is_empty() {
            self.terminal = Self::terminal(ctx.props().columns, &self.flags);
        }

        true
    }

    fn update(&mut self, ctx: &Context<Self>, msg: Msg) -> bool {
        match msg {
            Msg::Set(flag, is_set) => {
                if self.run.is_some() {
                    return false;
                }

                *flag.of(&mut self.flags) = is_set;
                let prompt = Prompt(&self.flags);
                self.terminal.write(&format!("\r\x1b[K{prompt}"));
            }
            Msg::Run => {
                if self.run.is_some() {
                    return false;
                }

                self.start(ctx);
            }
            Msg::Interrupt => {
                let Some(run) = &mut self.run else {
                    return false;
                };

                if let Some(interrupt) = run.interrupt.get() {
                    interrupt.set();
                    run.is_interrupted = true;
                }
            }
            Msg::Ended(code) => {
                let is_interrupted = self.run.take().is_some_and(|run| run.is_interrupted);

                self.status = match code {
                    _ if is_interrupted => "Stopped by Ctrl-C",
                    ExitCode::SUCCESS => "Ended",
                    _ => "Ended with an error",
                };

                let prompt = Prompt(&self.flags);
                self.terminal.write(&format!("{prompt}{SHOW_CURSOR}"));
            }
        }

        true
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        let link = ctx.link();
        let is_running = self.run.is_some();
        let can_interrupt = self.run.as_ref().is_some_and(|run| !run.is_interrupted);

        html! {
            <Stack>
                <Cluster>
                    <Button variant={ButtonVariant::Primary} unavailable={is_running}
                        onclick={link.callback(|_| Msg::Run)}>{ "Run" }</Button>
                    <Button unavailable={!can_interrupt}
                        onclick={link.callback(|_| Msg::Interrupt)}>{ "Ctrl-C" }</Button>
                    { for Flag::ALL.map(|flag| html! {
                        <Checkbox checked={flag.is_set(&self.flags)} disabled={is_running}
                            on_change={link.callback(move |is_set| Msg::Set(flag, is_set))}>
                            <code>{ flag.name() }</code>
                        </Checkbox>
                    }) }
                </Cluster>
                <Terminal handle={self.terminal.clone()} title="ship, running on this page" />
                <p class={VISUALLY_HIDDEN} role="status">{ self.status }</p>
            </Stack>
        }
    }
}
