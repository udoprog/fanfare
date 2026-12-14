use wasm_bindgen_futures::{JsFuture, spawn_local};
use yew::prelude::*;

use sockel::{
    Button, ButtonVariant, Card, CardGrid, Cluster, CodeSnippet, Gap, GridSize, Stack, TabItem,
    Tabs,
};

use crate::code::Rust;
use crate::scenes::Scenes;
use crate::{GITHUB, class};

const CARGO_ADD: &str = "cargo add fanfare";

const EXAMPLE: &str = r#"fn deploy(scope: &Scope) -> io::Result<()> {
    scope.step("deploying").run(|scope| {
        for (n, name) in SERVICES.iter().enumerate() {
            scope.progress(n, SERVICES.len());
            scope.activity(name);
            restart(name)?;
        }

        scope.result("all services restarted");
        Ok(())
    })
}"#;

struct Demo {
    tab: &'static str,
    title: &'static str,
    about: &'static str,
    code: &'static str,
}

const FIRST: Demo = Demo {
    tab: "Steps",
    title: "Wrap what you already do",
    about: "A step runs a closure and returns what it does. It fails if that is an error. The closure is given the scope of the step, and what is started from that is a part of it. A step which isn't needed is skipped, with the reason.",
    code: r#"fn release(
    scope: &Scope,
    key: Option<&str>,
) -> io::Result<()> {
    scope.step("releasing").run(|scope| {
        scope.step("packaging").run(package)?;
        let signing = scope.step("signing");

        let Some(key) = key else {
            signing.skip("no key");
            return Ok(());
        };

        signing.run(|_| sign(key))
    })
}"#,
};

const DEMOS: &[Demo] = &[
    FIRST,
    Demo {
        tab: "Progress",
        title: "Say how far it has come",
        about: "Progress is in items or bytes, with a total if there is one. It is fine to call it for every chunk of a download.",
        code: r#"fn download(
    scope: &Scope,
    mut from: impl Read,
    size: Option<u64>,
) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut chunk = [0; 8192];

    loop {
        let n = from.read(&mut chunk)?;

        if n == 0 {
            return Ok(data);
        }

        data.extend(chunk.iter().take(n));
        scope.progress_bytes(data.len() as u64, size);
    }
}"#,
    },
    Demo {
        tab: "Errors",
        title: "Hints come with the error",
        about: "Any error type works, including those of because and anyhow. An error is taken apart into what went wrong, why, and what can be done about it. Hints are kept in one place, by the type of the error.",
        code: r#"let errors = Errors::new().on(|error: &io::Error, report| {
    if error.kind() == io::ErrorKind::PermissionDenied {
        report.hint("check file or directory permissions");
    }
});

let report = errors.report(&error);

for hint in report.hints() {
    // ..
}"#,
    },
    Demo {
        tab: "Async",
        title: "Bring any runtime, or none",
        about: "A future can be a step too. Futures are only polled, so there is no runtime to depend on. A scope can be cloned and sent along with what is spawned or run on another thread, which then reports to the same step.",
        code: r#"async fn fetch(scope: Scope) -> io::Result<()> {
    let step = scope.step("fetching");

    step.run_async(async |scope| {
        let spawned = scope.clone();

        spawn(async move {
            spawned.activity("downloading");
        });

        Ok(())
    })
    .await
}"#,
    },
    Demo {
        tab: "Schedulers",
        title: "Start and end tasks by hand",
        about: "An application with a scheduler of its own starts a group, and tells its tasks what happened to them. A task which is dropped before it was ended is cancelled.",
        code: r#"let group = scope.group("ci", 2);

let test = group.task("test");
let clippy = group.task("clippy");

test.output("running 3 tests\n");
clippy.ok();

test.result("1 of 3 failed");
test.fail();"#,
    },
];

const ROLES: &[(&str, &str)] = &[
    (
        "Your application",
        "Says what it does: the steps, what came out of them, and why one was skipped.",
    ),
    (
        "The person running it",
        "Decides on colour, on live or plain output, and on how much to show. The flags for that are the same in every application, and with the clap feature they go right into its arguments.",
    ),
    (
        "fanfare",
        "Is in charge of layout, symbols and timing. There is nothing to configure, so applications built with it belong together.",
    ),
];

const HIGHLIGHTS: &[(&str, &str)] = &[
    (
        "Meaning, not formatting",
        "You say that a step was skipped because of something. There are no templates, styles or symbols in the API.",
    ),
    (
        "Outcomes are explicit",
        "A task or step is ok, failed, skipped or cancelled. Returning an error or panicking is enough for the right one.",
    ),
    (
        "Logs have a context",
        "Events from tracing and log are part of the output, those of dependencies included. Enter the span of a task, and they are shown with it.",
    ),
    (
        "Programs you run",
        "Pass on what a program printed as it is, in as many parts as it came.",
    ),
    (
        "Handles you pass around",
        "A function takes the scope it reports to, which works the same for an app, a task or a step. Libraries and other threads can be given one too.",
    ),
    (
        "It doesn't panic",
        "Lints keep unwrap, indexing which can fail and the like out of the library. Text which can't be formatted is cut short instead.",
    ),
];

#[derive(Properties, PartialEq)]
struct CommandProps {
    text: AttrValue,
}

/// A command with a button which copies it.
#[function_component]
fn Command(props: &CommandProps) -> Html {
    let label = use_state(|| "Copy");

    let onclick = {
        let label = label.clone();
        let text = props.text.clone();

        Callback::from(move |_: MouseEvent| {
            let Some(window) = web_sys::window() else {
                return;
            };

            let promise = window.navigator().clipboard().write_text(&text);
            let label = label.clone();

            spawn_local(async move {
                match JsFuture::from(promise).await {
                    Ok(_) => label.set("Copied"),
                    Err(_) => label.set("Press Ctrl+C"),
                }
            });
        })
    };

    html! {
        <Cluster nowrap=true>
            <CodeSnippet code={props.text.clone()} class={classes!(class::CODE, class::COMMAND)} />
            <Button {onclick}>{ *label }</Button>
        </Cluster>
    }
}

#[function_component]
fn Demos() -> Html {
    let selected = use_state(|| AttrValue::from(FIRST.tab));

    let demo = DEMOS
        .iter()
        .find(|demo| demo.tab == selected.as_str())
        .unwrap_or(&FIRST);

    let on_change = {
        let selected = selected.clone();
        Callback::from(move |value| selected.set(value))
    };

    let tabs = DEMOS
        .iter()
        .map(|demo| TabItem::new(demo.tab, demo.tab))
        .collect::<Vec<_>>();

    html! {
        <Stack gap={Gap::Wide}>
            <Tabs {tabs} value={(*selected).clone()} {on_change} label="What an application says" />
            <div class={class::SPLIT}>
                <Stack>
                    <h3 class={class::SUBHEADING}>{ demo.title }</h3>
                    <p class={class::QUIET}>{ demo.about }</p>
                </Stack>
                <Rust code={demo.code} />
            </div>
        </Stack>
    }
}

#[derive(Properties, PartialEq)]
struct SectionProps {
    title: &'static str,
    #[prop_or_default]
    id: Option<&'static str>,
    children: Html,
}

/// A part of the page under a heading.
#[function_component]
fn Section(props: &SectionProps) -> Html {
    html! {
        <section class={class::SECTION} id={props.id}>
            <Stack gap={Gap::Wide} class={class::PAGE}>
                <h2 class={class::HEADING}>{ props.title }</h2>
                { props.children.clone() }
            </Stack>
        </section>
    }
}

#[function_component]
pub fn Home() -> Html {
    html! {
        <main>
            <div class={classes!(class::BAND, class::LEAD)}>
                <section class={class::SECTION}>
                    <div class={classes!(class::PAGE, class::SPLIT, class::MIDDLE)}>
                        <Stack gap={Gap::Wide}>
                            <h1 class={class::TITLE}>{ "Say what your program is doing" }</h1>
                            <p class={class::PITCH}>
                                { "fanfare is an opinionated framework for command-line \
                                   applications in Rust. You describe the work: its steps, how far \
                                   they have come and how they ended. How that looks is not your \
                                   problem." }
                            </p>
                            <Cluster>
                                <Button variant={ButtonVariant::Primary} href="#tour">{ "See how it works" }</Button>
                                <Button variant={ButtonVariant::Ghost} href="#/manual/">{ "Read the manual" }</Button>
                            </Cluster>
                            <p class={class::QUIET}>
                                { "These are early days: the API can still change between 0.x releases." }
                            </p>
                        </Stack>
                        <Rust code={EXAMPLE} />
                    </div>
                </section>
            </div>

            <Section title="This is what comes out" id="look">
                <Scenes />
            </Section>

            <Section title="Your code stays about the work" id="tour">
                <Demos />
            </Section>

            <Section title="One look, which nobody has to design">
                <div class={class::SPLIT}>
                    <Stack>
                        <p class={class::QUIET}>
                            { "Most command-line tools start out with a println!, and then grow a \
                               spinner, a progress bar, colours, a check for whether there is a \
                               terminal, and a flag to turn it all off. Each one does it a little \
                               differently." }
                        </p>
                        <p class={class::QUIET}>
                            { "With fanfare that isn't part of the application. Its API is about \
                               what happened, and has no say in how it is shown. The look may \
                               change when the library finds a better one, without a change to your \
                               code." }
                        </p>
                        <p class={class::QUIET}>
                            { "If you want to design your own output, this is not the library for \
                               you." }
                        </p>
                    </Stack>
                    <dl class={class::TERMS}>
                        { for ROLES.iter().map(|(who, what)| html! {
                            <>
                                <dt class={class::TERM}>{ *who }</dt>
                                <dd class={class::MEANING}>{ *what }</dd>
                            </>
                        }) }
                    </dl>
                </div>
            </Section>

            <Section title="Made for real applications">
                <CardGrid size={GridSize::Wide}>
                    { for HIGHLIGHTS.iter().map(|(title, text)| html! {
                        <Card tag="li">
                            <Stack gap={Gap::Tight}>
                                <h3 class={class::SUBHEADING}>{ *title }</h3>
                                <p class={class::QUIET}>{ *text }</p>
                            </Stack>
                        </Card>
                    }) }
                </CardGrid>
            </Section>

            <div class={classes!(class::BAND, class::STRONG)}>
                <Section title="Where to go next" id="start">
                    <div class={class::SPLIT}>
                        <Stack>
                            <p class={class::QUIET}>
                                { "The " }
                                <a href="#/manual/">{ "manual" }</a>
                                { " explains what groups, tasks and steps are, and how they fit \
                                   together." }
                            </p>
                            <p class={class::QUIET}>
                                { "The source is on " }
                                <a href={GITHUB}>{ "GitHub" }</a>
                                { ", where every public item is documented with an example." }
                            </p>
                        </Stack>
                        <Stack>
                            <h3 class={class::SUBHEADING}>{ "Add it to your project" }</h3>
                            <Command text={CARGO_ADD} />
                        </Stack>
                    </div>
                </Section>
            </div>
        </main>
    }
}
