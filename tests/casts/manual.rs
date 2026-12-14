//! Whether the manual shows what the example applications print.
//!
//! Every block of `text` in it is a part of what one of them does. A `console` is
//! from a real terminal instead, for what the simulation can't do: it has no keyboard,
//! so nobody can answer a question or press Ctrl-C.

use crate::cast::{CASTS, MANUAL};

macro_rules! chapters {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_str!(concat!("../../manual/", $name, ".md")))),*]
    };
}

const CHAPTERS: [(&str, &str); 14] = chapters![
    "README",
    "getting-started",
    "tasks",
    "feedback",
    "parallel",
    "errors",
    "logs",
    "results",
    "diagnostics",
    "questions",
    "watching",
    "settings",
    "testing",
    "look",
];

#[test]
fn output_is_up_to_date() {
    let runs = CASTS.iter().chain(&MANUAL);
    let views = runs.flat_map(|cast| cast.make().views());

    // What an example logs comes from a module of this test, and not from its crate.
    let views = views.map(|view| format!("\n{}", view.replace("casts::cast::", "")));
    let views = views.collect::<Vec<_>>();

    let mut outdated = String::new();

    for (name, chapter) in CHAPTERS {
        for block in blocks(chapter, "text") {
            let lines = format!("\n{block}");

            if !views.iter().any(|view| view.contains(&lines)) {
                outdated.push_str(&format!("\nmanual/{name}.md:\n{block}"));
            }
        }
    }

    assert!(outdated.is_empty(), "no example prints this:\n{outdated}");
}

#[test]
fn starts_with_the_example() {
    let example = include_str!("../../examples/start.rs");
    let (_, code) = example.split_once("\n\n").unwrap();
    let chapter = include_str!("../../manual/getting-started.md");
    assert!(blocks(chapter, "rust").contains(&code));
}

/// The fenced blocks in a language.
fn blocks<'a>(chapter: &'a str, language: &str) -> Vec<&'a str> {
    let start = format!("\n```{language}\n");
    let parts = chapter.split(&start).skip(1);
    parts
        .map(|rest| rest.split_once("```\n").unwrap().0)
        .collect()
}
