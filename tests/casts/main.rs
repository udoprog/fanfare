//! Whether the casts on the site and the output in the manual are what the example
//! applications show.

mod cast;
mod manual;
mod simulation;

use self::cast::CASTS;

macro_rules! committed {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_str!(concat!("../../site/casts/", $name, ".cast")))),*]
    };
}

const COMMITTED: [(&str, &str); CASTS.len()] = committed![
    "check",
    "deploy",
    "deploy_narrow",
    "deploy_plain",
    "deploy_plain_narrow",
    "deploy_all",
    "deploy_all_narrow",
    "deploy_all_plain",
    "download",
    "logs",
    "results_diff",
    "results_diff_narrow",
    "results_table",
    "serve",
    "serve_narrow",
];

#[test]
fn are_up_to_date() {
    let pairs = CASTS.iter().zip(COMMITTED);

    let outdated = pairs.filter_map(|(cast, (name, committed))| {
        assert_eq!(cast.name, name, "they are in the same order");
        (cast.make().cast() != committed).then_some(name)
    });

    let outdated = outdated.collect::<Vec<_>>();

    assert!(
        outdated.is_empty(),
        "out of date: {}\n\nMake them again with:\n    cargo run --all-features --example casts",
        outdated.join(", "),
    );
}
