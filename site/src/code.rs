//! Rust as it is shown on the page, highlighted.

use std::rc::Rc;

use yew::prelude::*;

use sockel::{CodeSnippet, CodeSpan, CodeToken};

use crate::class;

const KEYWORDS: &[&str] = &[
    "async", "await", "else", "fn", "for", "if", "in", "let", "loop", "match", "move", "mut",
    "return", "use", "while",
];

#[derive(Properties, PartialEq)]
pub struct RustProps {
    pub code: &'static str,
}

#[function_component]
pub fn Rust(props: &RustProps) -> Html {
    html! {
        <CodeSnippet code={props.code} spans={highlight(props.code)} class={class::CODE} />
    }
}

/// Finds comments, strings, keywords, types and calls, which is all that the
/// examples on the page are made of.
fn highlight(code: &str) -> Rc<[CodeSpan]> {
    let mut spans = Vec::new();
    let mut rest = code;

    while let Some(c) = rest.chars().next() {
        let start = code.len().saturating_sub(rest.len());

        let (len, token) = if rest.starts_with("//") {
            (
                rest.find('\n').unwrap_or(rest.len()),
                Some(CodeToken::Comment),
            )
        } else if c == '"' {
            (string(rest), Some(CodeToken::String))
        } else if c.is_alphabetic() || c == '_' {
            word(rest)
        } else if c.is_numeric() {
            (c.len_utf8(), Some(CodeToken::Number))
        } else {
            (c.len_utf8(), None)
        };

        if let Some(token) = token {
            spans.push(CodeSpan::new(start..start.saturating_add(len), token));
        }

        rest = rest.get(len..).unwrap_or_default();
    }

    spans.into()
}

/// The length of the string `code` starts with.
fn string(code: &str) -> usize {
    let mut escaped = false;

    for (at, c) in code.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return at.saturating_add(1),
            _ => {}
        }
    }

    code.len()
}

/// The length of the word `code` starts with, and what it is.
fn word(code: &str) -> (usize, Option<CodeToken>) {
    let len = code
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(code.len());

    let (word, rest) = code.split_at_checked(len).unwrap_or((code, ""));

    let token = if KEYWORDS.contains(&word) {
        Some(CodeToken::Keyword)
    } else if word.starts_with(char::is_uppercase) {
        Some(CodeToken::Type)
    } else if rest.starts_with('(') || rest.starts_with("!(") {
        Some(CodeToken::Function)
    } else {
        None
    };

    (len, token)
}
