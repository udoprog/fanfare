//! The example applications as they look when they run, each next to the code
//! which describes it. The recordings are made by the example `casts`, and the code
//! is taken from the example and shortened.

use std::rc::Rc;
use std::time::Duration;

use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::js_sys::Array;
use web_sys::{IntersectionObserver, IntersectionObserverEntry, IntersectionObserverInit};
use yew::prelude::*;

use sockel::{Cast, CastPlayer, Stack, use_breakpoint};

use crate::class;
use crate::code::Rust;
use crate::live::Live;
use crate::ship;

/// A run of an example, recorded for a wide and for a narrow window.
#[derive(Clone, Copy, PartialEq)]
struct Recording {
    title: &'static str,
    wide: &'static str,
    narrow: &'static str,
    /// What is shown until it is played, which is the end if left out.
    at: Option<Duration>,
}

macro_rules! recording {
    ($name:literal, $title:literal, $at:expr) => {
        Recording {
            title: $title,
            wide: include_str!(concat!("../casts/", $name, ".cast")),
            narrow: include_str!(concat!("../casts/", $name, "_narrow.cast")),
            at: $at,
        }
    };
}

const DEPLOY_ALL: Recording = recording!(
    "deploy_all",
    "examples/deploy_all.rs",
    Some(Duration::from_secs(4))
);

const DEPLOY: Recording = recording!(
    "deploy",
    "examples/deploy.rs in a terminal",
    Some(Duration::from_secs(5))
);

const DEPLOY_PLAIN: Recording = recording!(
    "deploy_plain",
    "examples/deploy.rs in a CI job",
    Some(Duration::from_secs(5))
);

const ASK: Recording = recording!("ask", "examples/ask.rs", Some(Duration::from_secs(3)));

const SERVE: Recording = recording!("serve", "examples/serve.rs", Some(Duration::from_secs(7)));

const DIFF: Recording = recording!("results_diff", "examples/results.rs", None);

const DEPLOY_ALL_CODE: &str = r#"scope
    .parallel("deploy")
    .at_once(args.at_once)
    .run(SERVICES.map(|s| (s.name, s)), deploy)

fn deploy(
    scope: &Scope,
    service: Service,
) -> Result<(), Error> {
    if service.state == State::Frozen {
        scope.skip_task("frozen until 2027-01-04");
        return Ok(());
    }

    scope
        .step("building")
        .run(|scope| build(scope, &service))?;
    scope.step("uploading").run(upload)?;
    // ..
}

Errors::new().on(|error: &Error, report| {
    if let Message::Compiling { name } =
        &error.message
    {
        report.hint(format!(
            "run `ship build {name}` to build \
             it on its own"
        ));
    }
})"#;

const DEPLOY_CODE: &str = r#"scope.step("migrating").skip("the schema is up to date");
scope.step("switching traffic").run(switch_traffic)?;

fn switch_traffic(scope: &Scope) -> Result<()> {
    scope.activity("waiting for 2 of 3 replicas");
    // ..
    scope
        .warning("one replica was slow to start")
        .hint("run `ship logs web` to see why");
    scope.result("revision 42");
    Ok(())
}"#;

const ASK_CODE: &str = r#"let confirm = scope.confirm(
    format!(
        "publish {} for everyone to see?",
        service.name
    ),
    "pass `--yes` to publish it without asking",
);

if !confirm.ask_async().await? {
    scope.skip_task("not to be published");
    return Ok(());
}

version = scope
    .input(
        "which version?",
        "pass `--yes` for the next one",
    )
    .default(version)
    .ask_async()
    .await?;"#;

const SERVE_CODE: &str = r#"fn serve(watch: &Watch, port: u16) -> Result<()> {
    watch
        .build("build")
        .run(|scope| build(scope, 48, "plain"))?;
    watch.serving(format_args!(
        "http://127.0.0.1:{port}"
    ));
    watch.forwarding(
        "/search",
        "http://127.0.0.1:7700",
    );
    watch.watching(["docs", "quill.toml"]);
    watch.waiting();

    for (millis, path, pages, theme) in CHANGES {
        // ..
        _ = watch
            .rebuild(
                "build",
                format_args!("{path} changed"),
            )
            .run(|scope| build(scope, pages, theme));
    }

    // ..
}"#;

const DIFF_CODE: &str = r#"fn diff(scope: &Scope) {
    let new = WEB
        .replace("replicas = 2", "replicas = 3");

    scope.print(Diff::changed(
        "services/web.toml",
        WEB,
        new,
    ));
    scope.print(Diff::created(
        "services/cache.toml",
        CACHE,
    ));
}"#;

/// Whether the element has been in view, half of it at least.
#[hook]
fn use_seen(node: NodeRef) -> bool {
    let seen = use_state_eq(|| false);

    {
        let seen = seen.clone();

        use_effect_with(node, move |node| {
            let callback = Closure::<dyn Fn(Array, IntersectionObserver)>::new(
                move |entries: Array, observer: IntersectionObserver| {
                    let is_in_view = entries
                        .iter()
                        .filter_map(|entry| entry.dyn_into::<IntersectionObserverEntry>().ok())
                        .any(|entry| entry.is_intersecting());

                    if is_in_view {
                        observer.disconnect();
                        seen.set(true);
                    }
                },
            );

            let options = IntersectionObserverInit::new();
            options.set_threshold(&0.5.into());

            let observer =
                IntersectionObserver::new_with_options(callback.as_ref().unchecked_ref(), &options)
                    .ok();

            if let Some((observer, element)) = observer.as_ref().zip(node.cast()) {
                observer.observe(&element);
            }

            move || {
                if let Some(observer) = observer {
                    observer.disconnect();
                }

                drop(callback);
            }
        });
    }

    *seen
}

#[derive(Properties, PartialEq)]
struct PlayerProps {
    recording: Recording,
    /// Play it once it is in view.
    #[prop_or_default]
    autoplay: bool,
}

#[function_component]
fn Player(props: &PlayerProps) -> Html {
    let Recording {
        title,
        wide,
        narrow,
        at,
    } = props.recording;

    let node = use_node_ref();
    let seen = use_seen(node.clone());
    let text = if use_breakpoint("phone") {
        wide
    } else {
        narrow
    };
    let cast = use_memo(text, |text| Cast::parse(text).ok().map(Rc::new));

    html! {
        <div ref={node}>
            if let Some(cast) = &*cast {
                <CastPlayer {cast} {title} {at} autoplay={props.autoplay && seen} />
            }
        </div>
    }
}

#[derive(Properties, PartialEq)]
struct WordsProps {
    title: &'static str,
    children: Html,
}

#[function_component]
fn Words(props: &WordsProps) -> Html {
    html! {
        <Stack>
            <h3 class={class::SUBHEADING}>{ props.title }</h3>
            <p class={class::QUIET}>{ props.children.clone() }</p>
        </Stack>
    }
}

fn without_imports(code: &'static str) -> &'static str {
    code.find("\npub ")
        .and_then(|at| code.get(at..))
        .unwrap_or(code)
        .trim()
}

#[function_component]
pub fn Scenes() -> Html {
    let is_wide = use_breakpoint("phone");
    let lean = classes!(class::SPLIT, class::LEAN);

    html! {
        <div class={class::PARTS}>
            <div class={lean.clone()}>
                <Stack>
                    <Words title="Many tasks at once">
                        { "Every service is a task. What is running stays at the bottom, and what \
                           is done moves up. One of them doesn't compile, so what the compiler \
                           printed is shown as it is, with the cause taken from the error and a \
                           hint for what to do about it." }
                    </Words>
                    <Player recording={DEPLOY_ALL} autoplay=true />
                </Stack>
                <Rust code={DEPLOY_ALL_CODE} />
            </div>

            <Stack>
                <div class={class::SPLIT}>
                    <Words title="Live in a terminal, plain everywhere else">
                        { "This is the same run twice. Without a terminal there is nothing to \
                           redraw, so a step is written once it is over, and the log of a CI job \
                           reads just as well. The application doesn't check for any of it." }
                    </Words>
                    <Rust code={DEPLOY_CODE} />
                </div>
                <div class={class::SPLIT}>
                    <Player recording={DEPLOY} />
                    <Player recording={DEPLOY_PLAIN} />
                </div>
            </Stack>

            <div class={lean.clone()}>
                <Stack>
                    <Words title="Questions which hold up nobody else">
                        { "One task asks, and what is drawn makes way for it. The others go on \
                           behind it, and are shown again once there is an answer. A secret is \
                           not shown while it is typed. Where nobody can answer, such as in CI, \
                           the error says what to do instead." }
                    </Words>
                    <Player recording={ASK} />
                </Stack>
                <Rust code={ASK_CODE} />
            </div>

            <div class={lean.clone()}>
                <Stack>
                    <Words title="Commands which keep running">
                        { "A watch builds again when something changes, and says what that was. \
                           When a build fails, the last line says that the last good one is still \
                           being served." }
                    </Words>
                    <Player recording={SERVE} />
                </Stack>
                <Rust code={SERVE_CODE} />
            </div>

            <div class={lean.clone()}>
                <Stack>
                    <Words title="Results which can be used">
                        { "Progress goes away once it has served its purpose, and what the command \
                           was run for stays. That goes to stdout, and a diff is a patch when it is \
                           written to a file." }
                    </Words>
                    <Player recording={DIFF} />
                </Stack>
                <Rust code={DIFF_CODE} />
            </div>

            <div class={lean}>
                <Stack>
                    <Words title="Run it yourself">
                        { "This one is no recording. It is an application built with fanfare, which \
                           runs on this page. Pick its flags, and interrupt it at any time to see \
                           what it makes of that." }
                    </Words>
                    <Live columns={if is_wide { 80 } else { 44 }} />
                </Stack>
                <Rust code={without_imports(ship::CODE)} />
            </div>
        </div>
    }
}
