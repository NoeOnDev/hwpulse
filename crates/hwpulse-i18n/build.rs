// SPDX-License-Identifier: GPL-3.0-or-later

//! Compiles `po/*.po` into the crate: one sorted table per language, looked
//! up with a binary search (docs/adr/0029-translations.md). Nothing is read
//! at run time, and no gettext tool is needed to build.
//!
//! The subset of the PO format that is understood: comments, the `fuzzy`
//! flag (the entry is skipped), `msgctxt`, `msgid`, `msgid_plural`, `msgstr`,
//! `msgstr[N]`, strings continued on the next lines and the escapes `\n`,
//! `\t`, `\"` and `\\`. An entry without a translation is skipped, so the
//! English text shows.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

/// Separates the context from the message in a key, as in MO files.
const CONTEXT_SEPARATOR: char = '\u{4}';

#[derive(Default)]
struct Entry {
    context: Option<String>,
    id: String,
    forms: BTreeMap<usize, String>,
    fuzzy: bool,
}

/// Which string of the entry the continuation lines belong to.
#[derive(Clone, Copy)]
enum Field {
    None,
    Context,
    Id,
    Plural,
    Form(usize),
}

fn unquote(text: &str, file: &Path, line: usize) -> Result<String, Box<dyn Error>> {
    let inner = text
        .trim()
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .ok_or_else(|| format!("{}:{line}: expected a quoted string", file.display()))?;
    let mut unquoted = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            unquoted.push(character);
            continue;
        }
        match chars.next() {
            Some('n') => unquoted.push('\n'),
            Some('t') => unquoted.push('\t'),
            Some('"') => unquoted.push('"'),
            Some('\\') => unquoted.push('\\'),
            other => {
                return Err(
                    format!("{}:{line}: unsupported escape \\{other:?}", file.display()).into(),
                );
            }
        }
    }
    Ok(unquoted)
}

fn finish(entry: Entry, table: &mut BTreeMap<String, Vec<String>>) {
    // The header (empty msgid), fuzzy entries and missing translations.
    if entry.id.is_empty() || entry.fuzzy || entry.forms.values().any(String::is_empty) {
        return;
    }
    let key = match entry.context {
        Some(context) => format!("{context}{CONTEXT_SEPARATOR}{}", entry.id),
        None => entry.id,
    };
    table.insert(key, entry.forms.into_values().collect());
}

fn parse(file: &Path) -> Result<BTreeMap<String, Vec<String>>, Box<dyn Error>> {
    let text = fs::read_to_string(file)?;
    let mut table = BTreeMap::new();
    let mut entry = Entry::default();
    let mut field = Field::None;
    let mut started = false;
    for (index, raw) in text.lines().enumerate() {
        let number = index + 1;
        let line = raw.trim();
        if line.is_empty() {
            if started {
                finish(std::mem::take(&mut entry), &mut table);
            }
            started = false;
            field = Field::None;
            continue;
        }
        if let Some(comment) = line.strip_prefix('#') {
            if comment.starts_with(',') && comment.contains("fuzzy") {
                entry.fuzzy = true;
            }
            continue;
        }
        // A new entry that no blank line separates from the one before.
        let opens = line.starts_with("msgctxt")
            || (line.starts_with("msgid") && !line.starts_with("msgid_plural"));
        if opens && !entry.forms.is_empty() {
            finish(std::mem::take(&mut entry), &mut table);
        }
        started = true;
        if line.starts_with('"') {
            let more = unquote(line, file, number)?;
            match field {
                Field::Context => entry
                    .context
                    .get_or_insert_with(String::new)
                    .push_str(&more),
                Field::Id => entry.id.push_str(&more),
                Field::Form(form) => entry.forms.entry(form).or_default().push_str(&more),
                // The plural msgid is the English text: not kept.
                Field::Plural => {}
                Field::None => {
                    return Err(
                        format!("{}:{number}: string outside an entry", file.display()).into(),
                    );
                }
            }
        } else if let Some(rest) = line.strip_prefix("msgctxt") {
            entry.context = Some(unquote(rest, file, number)?);
            field = Field::Context;
        } else if let Some(rest) = line.strip_prefix("msgid_plural") {
            unquote(rest, file, number)?;
            field = Field::Plural;
        } else if let Some(rest) = line.strip_prefix("msgid") {
            entry.id = unquote(rest, file, number)?;
            field = Field::Id;
        } else if let Some(rest) = line.strip_prefix("msgstr[") {
            let (form, rest) = rest
                .split_once(']')
                .ok_or_else(|| format!("{}:{number}: malformed msgstr[N]", file.display()))?;
            let form: usize = form.parse()?;
            entry.forms.insert(form, unquote(rest, file, number)?);
            field = Field::Form(form);
        } else if let Some(rest) = line.strip_prefix("msgstr") {
            entry.forms.insert(0, unquote(rest, file, number)?);
            field = Field::Form(0);
        } else {
            return Err(format!("{}:{number}: not understood: {line}", file.display()).into());
        }
    }
    if started {
        finish(entry, &mut table);
    }
    Ok(table)
}

fn main() -> Result<(), Box<dyn Error>> {
    let po_dir = Path::new("po");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=po");
    let mut files: Vec<PathBuf> = fs::read_dir(po_dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "po"))
        .collect();
    files.sort();

    let mut code = String::from("static CATALOGS: &[Catalog] = &[\n");
    for file in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        let language = file
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| format!("{}: the file name is the language code", file.display()))?;
        writeln!(code, "    Catalog {{ language: {language:?}, entries: &[")?;
        // A BTreeMap of strings iterates in byte order, the order the
        // lookup's binary search compares with.
        for (key, forms) in parse(file)? {
            writeln!(code, "        ({key:?}, &{forms:?}),")?;
        }
        code.push_str("    ] },\n");
    }
    code.push_str("];\n");
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    fs::write(out_dir.join("catalogs.rs"), code)?;
    Ok(())
}
