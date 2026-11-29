// SPDX-License-Identifier: GPL-3.0-or-later

//! Keeps the catalogues and the code together: every message the code marks
//! for translation has a translation in every catalogue, and no catalogue
//! keeps a message that nothing uses. It stands in for `xgettext`, which
//! does not read Rust in the gettext of the target distributions.
//!
//! The messages are found by their calls: the first argument (the first two
//! of `trc`, `trn` and `trnf`) of the functions of this crate, which must be
//! string literals.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Functions whose arguments are messages, and how many leading literals
/// each takes: (name, literals, whether the first one is a context).
const CALLS: &[(&str, usize, bool)] = &[
    ("tr", 1, false),
    ("trf", 1, false),
    ("mark", 1, false),
    ("translations", 1, false),
    ("trc", 2, true),
    ("trn", 2, false),
    ("trnf", 2, false),
];

type Message = (Option<String>, String);

fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

/// Reads a string literal at the start of `text` (after white space):
/// the string and what follows it.
fn literal(text: &str) -> Option<(String, &str)> {
    let text = text.trim_start();
    let mut chars = text.strip_prefix('"')?.char_indices();
    let body = &text[1..];
    let mut value = String::new();
    while let Some((index, character)) = chars.next() {
        match character {
            '"' => return Some((value, &body[index + 1..])),
            '\\' => match chars.next()?.1 {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                '"' => value.push('"'),
                '\\' => value.push('\\'),
                '\'' => value.push('\''),
                'u' => {
                    let rest = &body[index..];
                    let open = rest.find('{')?;
                    let close = rest.find('}')?;
                    let code = u32::from_str_radix(&rest[open + 1..close], 16).ok()?;
                    value.push(char::from_u32(code)?);
                    for _ in 0..close - 1 {
                        chars.next();
                    }
                }
                // A line continued with a backslash: the white space that
                // starts the next line is not part of the string.
                '\n' => {
                    let mut ahead = chars.clone();
                    while ahead.next().is_some_and(|(_, next)| next.is_whitespace()) {
                        chars.next();
                    }
                }
                _ => return None,
            },
            other => value.push(other),
        }
    }
    None
}

fn messages_in(source: &str, found: &mut BTreeSet<Message>) {
    for &(name, literals, has_context) in CALLS {
        let call = format!("{name}(");
        let mut from = 0;
        while let Some(offset) = source[from..].find(&call) {
            let start = from + offset;
            from = start + call.len();
            // `attr(` is not `tr(`.
            let before = source[..start].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let Some((first, rest)) = literal(&source[from..]) else {
                continue;
            };
            if literals == 1 {
                found.insert((None, first));
                continue;
            }
            let Some((second, _)) = rest.trim_start().strip_prefix(',').and_then(literal) else {
                continue;
            };
            if has_context {
                found.insert((Some(first), second));
            } else {
                // The plural is looked up by its singular.
                found.insert((None, first));
            }
        }
    }
}

#[expect(
    clippy::expect_used,
    reason = "a helper of the tests below: an unreadable source must fail them"
)]
fn used_messages() -> BTreeSet<Message> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for entry in fs::read_dir(&crates)
        .expect("the crates directory")
        .filter_map(Result::ok)
    {
        // This crate's own sources only show the calls in examples and tests.
        if entry.file_name() != "hwpulse-i18n" {
            rust_files(&entry.path().join("src"), &mut files);
        }
    }
    let mut found = BTreeSet::new();
    for file in files {
        let source = fs::read_to_string(&file).expect("a readable source file");
        messages_in(&source, &mut found);
    }
    found
}

#[test]
fn literals_are_read_like_rust_does() {
    assert_eq!(literal(r#" "plain", x)"#), Some(("plain".into(), ", x)")));
    assert_eq!(
        literal(r#""a \"b\" \\ \u{b0}C""#),
        Some(("a \"b\" \\ °C".into(), ""))
    );
    assert_eq!(
        literal("\"one \\\n      two\""),
        Some(("one two".into(), ""))
    );
    assert_eq!(literal("name)"), None);
}

#[test]
fn calls_are_found_with_their_context_and_plural() {
    let source = r#"
        let a = tr("One");
        let b = hwpulse_i18n::trc("state", "Open");
        let c = trnf("{} value", "{} values", n, &[&n]);
        let d = attr("Not this");
        let e = tr(variable);
        const F: &str = mark(
            "Split over lines",
        );
    "#;
    let mut found = BTreeSet::new();
    messages_in(source, &mut found);
    let expected: BTreeSet<Message> = [
        (None, "One".to_owned()),
        (Some("state".to_owned()), "Open".to_owned()),
        (None, "{} value".to_owned()),
        (None, "Split over lines".to_owned()),
    ]
    .into();
    assert_eq!(found, expected);
}

#[test]
fn every_message_is_translated_and_none_is_stale() {
    let used = used_messages();
    let mut problems = Vec::new();
    for language in hwpulse_i18n::languages() {
        for (context, message) in &used {
            if !hwpulse_i18n::is_translated(language, context.as_deref(), message) {
                problems.push(format!("{language}.po misses {context:?} {message:?}"));
            }
        }
        for (context, message) in hwpulse_i18n::messages(language) {
            if !used.contains(&(context.map(str::to_owned), message.to_owned())) {
                problems.push(format!(
                    "{language}.po keeps unused {context:?} {message:?}"
                ));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} problems:\n{}",
        problems.len(),
        problems.join("\n")
    );
}
