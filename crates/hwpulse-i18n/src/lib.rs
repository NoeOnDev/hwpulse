// SPDX-License-Identifier: GPL-3.0-or-later

//! Interface texts of HwPulse.
//!
//! The code carries the English text of every message; the translations
//! live in `po/<language>.po` and are compiled into this crate by its build
//! script, so a binary needs no file at run time and a lookup allocates
//! nothing (docs/adr/0029-translations.md).
//!
//! A binary calls [`init`] once at start-up, which picks the language from
//! the environment like gettext does. Until then, and in the tests, every
//! message is the English one.
//!
//! ```
//! use hwpulse_i18n::{tr, trf, trn};
//!
//! assert_eq!(tr("Processor"), "Processor");
//! assert_eq!(trf("Battery: {}", &[&"MX Keys"]), "Battery: MX Keys");
//! assert_eq!(trn("{} value", "{} values", 2), "{} values");
//! ```
//!
//! The first argument of [`tr`], [`trc`], [`trn`], [`trf`], [`trnf`],
//! [`mark`] and [`translations`] must be a string literal: `tests/catalog.rs` finds the messages
//! by those calls and fails when a catalogue misses one or keeps one that
//! nothing uses.

use std::fmt::{Display, Write as _};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The translations of one language, sorted by key.
struct Catalog {
    language: &'static str,
    /// Key (the message, or context, `\u{4}` and message) and its forms:
    /// one, or one per plural form.
    entries: &'static [(&'static str, &'static [&'static str])],
}

include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));

/// The language of the messages in the code.
const SOURCE_LANGUAGE: &str = "en";
/// Separates the context from the message in a key, as in MO files.
const CONTEXT_SEPARATOR: u8 = 4;
/// No catalogue: the English text of the code.
const NO_CATALOG: usize = usize::MAX;

static ACTIVE: AtomicUsize = AtomicUsize::new(NO_CATALOG);

fn active() -> Option<&'static Catalog> {
    CATALOGS.get(ACTIVE.load(Ordering::Relaxed))
}

/// Picks the language from the environment, as gettext does: `LANGUAGE` (a
/// list, most wanted first) when the locale is not `C`, else the locale of
/// `LC_ALL`, `LC_MESSAGES` or `LANG`. Without a catalogue for any of them,
/// the messages stay in English.
pub fn init() {
    let variable = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(variable);
    let wanted = variable("LANGUAGE");
    let index = choose(locale.as_deref(), wanted.as_deref());
    ACTIVE.store(index.unwrap_or(NO_CATALOG), Ordering::Relaxed);
}

/// Uses the catalogue of `language` (`es`, `es_MX.UTF-8`…); `en`, or a
/// language without a catalogue, selects the English text of the code.
/// Returns whether the language is available.
pub fn set_language(language: &str) -> bool {
    let index = catalog_for(language);
    ACTIVE.store(index.unwrap_or(NO_CATALOG), Ordering::Relaxed);
    index.is_some() || primary(language) == SOURCE_LANGUAGE
}

/// The language in use: `en` or the code of a catalogue.
pub fn language() -> &'static str {
    active().map_or(SOURCE_LANGUAGE, |catalog| catalog.language)
}

/// The languages with a catalogue, besides English.
pub fn languages() -> impl Iterator<Item = &'static str> {
    CATALOGS.iter().map(|catalog| catalog.language)
}

/// Every message of the catalogue of `language` (context and message), for
/// checking the catalogues against the code.
pub fn messages(language: &str) -> impl Iterator<Item = (Option<&'static str>, &'static str)> {
    CATALOGS
        .iter()
        .filter(move |catalog| catalog.language == language)
        .flat_map(|catalog| catalog.entries)
        .map(
            |(key, _)| match key.split_once(char::from(CONTEXT_SEPARATOR)) {
                Some((context, message)) => (Some(context), message),
                None => (None, *key),
            },
        )
}

/// Whether the catalogue of `language` translates the message.
pub fn is_translated(language: &str, context: Option<&str>, message: &str) -> bool {
    CATALOGS
        .iter()
        .filter(|catalog| catalog.language == language)
        .any(|catalog| lookup(catalog, context, message).is_some())
}

/// `es_MX.UTF-8@euro` → `es_MX`.
fn territory(locale: &str) -> &str {
    let end = locale.find(['.', '@']).unwrap_or(locale.len());
    &locale[..end]
}

/// `es_MX.UTF-8` → `es`.
fn primary(locale: &str) -> &str {
    let name = territory(locale);
    let end = name.find('_').unwrap_or(name.len());
    &name[..end]
}

fn catalog_for(locale: &str) -> Option<usize> {
    let position = |name: &str| CATALOGS.iter().position(|catalog| catalog.language == name);
    position(territory(locale)).or_else(|| position(primary(locale)))
}

/// The catalogue for a locale and a `LANGUAGE` list, or `None` for English.
fn choose(locale: Option<&str>, wanted: Option<&str>) -> Option<usize> {
    let locale = locale?;
    // gettext ignores LANGUAGE in the C locale, and only in that one:
    // `C.UTF-8` follows it.
    if matches!(locale, "C" | "POSIX") {
        return None;
    }
    for candidate in wanted
        .unwrap_or(locale)
        .split(':')
        .filter(|name| !name.is_empty())
    {
        if let Some(index) = catalog_for(candidate) {
            return Some(index);
        }
        // English is wanted before any language that has a catalogue.
        if primary(candidate) == SOURCE_LANGUAGE {
            return None;
        }
    }
    None
}

fn lookup(
    catalog: &'static Catalog,
    context: Option<&str>,
    message: &str,
) -> Option<&'static [&'static str]> {
    let index = match context {
        None => catalog
            .entries
            .binary_search_by(|(key, _)| (*key).cmp(message)),
        // Compared byte by byte, without building the key.
        Some(context) => catalog.entries.binary_search_by(|(key, _)| {
            let wanted = context
                .bytes()
                .chain(std::iter::once(CONTEXT_SEPARATOR))
                .chain(message.bytes());
            key.bytes().cmp(wanted)
        }),
    };
    index.ok().map(|index| catalog.entries[index].1)
}

/// Which plural form a count takes. Every language with a catalogue so far
/// has two, like English; a language with other rules gets its own arm.
fn plural_form(_language: &str, count: u64) -> usize {
    usize::from(count != 1)
}

/// The translation of a message, or the message itself.
pub fn tr(message: &'static str) -> &'static str {
    translate(message).unwrap_or(message)
}

/// Like [`tr`], for a message whose English text means different things in
/// different places (`context` tells them apart; it is not shown).
pub fn trc(context: &str, message: &'static str) -> &'static str {
    active()
        .and_then(|catalog| lookup(catalog, Some(context), message))
        .and_then(|forms| forms.first().copied())
        .unwrap_or(message)
}

/// The form of a message for `count` things: `singular` or `plural` in
/// English, whichever form the language uses otherwise.
pub fn trn(singular: &'static str, plural: &'static str, count: u64) -> &'static str {
    let english = if count == 1 { singular } else { plural };
    active()
        .and_then(|catalog| {
            let forms = lookup(catalog, None, singular)?;
            forms.get(plural_form(catalog.language, count)).copied()
        })
        .unwrap_or(english)
}

/// [`tr`], then [`fill`]: `trf("Battery: {}", &[&name])`.
pub fn trf(message: &'static str, arguments: &[&dyn Display]) -> String {
    fill(tr(message), arguments)
}

/// [`trn`], then [`fill`]: `trnf("{} value", "{} values", count, &[&count])`.
pub fn trnf(
    singular: &'static str,
    plural: &'static str,
    count: u64,
    arguments: &[&dyn Display],
) -> String {
    fill(trn(singular, plural, count), arguments)
}

/// Marks a message for translation without translating it: for constants
/// and tables, whose text goes through [`tr`] or [`translate`] when shown.
pub const fn mark(message: &'static str) -> &'static str {
    message
}

/// The translation of a message that is not a literal (one that [`mark`]
/// declared, for instance), or `None` if the language has none.
pub fn translate(message: &str) -> Option<&'static str> {
    active()
        .and_then(|catalog| lookup(catalog, None, message))
        .and_then(|forms| forms.first().copied())
}

/// A message in every language: the English text and each catalogue's
/// translation. For recognising a text that another process translated (a
/// state the daemon sends as text, say), whatever language it started in.
pub fn translations(message: &'static str) -> impl Iterator<Item = &'static str> {
    let translated = CATALOGS
        .iter()
        .filter_map(move |catalog| lookup(catalog, None, message)?.first().copied());
    std::iter::once(message).chain(translated)
}

/// Replaces the placeholders of a template: `{}` takes the next argument
/// and `{0}`, `{1}`… the one at that position, so a translation can change
/// their order. `{{` and `}}` are literal braces. A placeholder without an
/// argument stays as it is.
pub fn fill(template: &str, arguments: &[&dyn Display]) -> String {
    let mut filled = String::with_capacity(template.len() + 16);
    let mut next = 0;
    let mut rest = template;
    while let Some(start) = rest.find(['{', '}']) {
        filled.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if rest[start..].starts_with("{{") || rest[start..].starts_with("}}") {
            filled.push_str(&rest[start..=start]);
            rest = &after[1..];
            continue;
        }
        let placeholder = rest[start..]
            .starts_with('{')
            .then(|| after.find('}'))
            .flatten()
            .map(|end| (&after[..end], &after[end + 1..]));
        let argument = placeholder.and_then(|(name, _)| {
            if name.is_empty() {
                next += 1;
                arguments.get(next - 1)
            } else {
                name.parse::<usize>()
                    .ok()
                    .and_then(|position| arguments.get(position))
            }
        });
        if let (Some(argument), Some((_, tail))) = (argument, placeholder) {
            // Writing to a String cannot fail.
            let _ = write!(filled, "{argument}");
            rest = tail;
        } else {
            filled.push_str(&rest[start..=start]);
            rest = after;
        }
    }
    filled.push_str(rest);
    filled
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST: Catalog = Catalog {
        language: "xx",
        entries: &[
            ("Battery: {}", &["Pila: {}"]),
            ("Open", &["Abrir"]),
            ("state\u{4}Open", &["Abierto"]),
            ("{} value", &["{} valor", "{} valores"]),
        ],
    };

    #[test]
    fn fill_replaces_in_order_and_by_position() {
        assert_eq!(fill("{} of {}", &[&1, &"two"]), "1 of two");
        assert_eq!(fill("{1} before {0}", &[&"a", &"b"]), "b before a");
        assert_eq!(fill("100 %", &[]), "100 %");
        assert_eq!(fill("{{}} and {}", &[&7]), "{} and 7");
        assert_eq!(fill("missing {} {}", &[&"one"]), "missing one {}");
        assert_eq!(
            fill("odd {name} and } alone", &[&1]),
            "odd {name} and } alone"
        );
        assert_eq!(fill("ñ {} ü", &[&"é"]), "ñ é ü");
    }

    #[test]
    fn lookup_finds_plain_and_context_messages() {
        assert_eq!(lookup(&TEST, None, "Open"), Some(&["Abrir"][..]));
        assert_eq!(lookup(&TEST, Some("state"), "Open"), Some(&["Abierto"][..]));
        assert_eq!(lookup(&TEST, Some("other"), "Open"), None);
        assert_eq!(lookup(&TEST, None, "Closed"), None);
        assert_eq!(lookup(&TEST, None, "{} value").map(<[_]>::len), Some(2));
    }

    #[test]
    fn catalogs_are_sorted_for_the_binary_search() {
        for catalog in CATALOGS.iter().chain(std::iter::once(&TEST)) {
            assert!(
                catalog
                    .entries
                    .windows(2)
                    .all(|pair| pair[0].0.as_bytes() < pair[1].0.as_bytes()),
                "{} is not sorted",
                catalog.language
            );
        }
    }

    #[test]
    fn language_follows_the_environment_like_gettext() {
        let spanish = catalog_for("es");
        assert!(
            spanish.is_some(),
            "the Spanish catalogue is part of the crate"
        );
        assert_eq!(choose(Some("es_MX.UTF-8"), None), spanish);
        assert_eq!(choose(Some("es_ES.UTF-8"), Some("es_ES:en")), spanish);
        assert_eq!(choose(Some("en_US.UTF-8"), Some("es")), spanish);
        // English first in the list, or no catalogue: the text of the code.
        assert_eq!(choose(Some("es_MX.UTF-8"), Some("en_US:es")), None);
        assert_eq!(choose(Some("de_DE.UTF-8"), None), None);
        assert_eq!(choose(Some("en_US.UTF-8"), None), None);
        // LANGUAGE does not count in the C locale, nor without a locale.
        assert_eq!(choose(Some("C"), Some("es")), None);
        assert_eq!(choose(Some("POSIX"), Some("es")), None);
        assert_eq!(choose(Some("C.UTF-8"), Some("es")), spanish);
        assert_eq!(choose(Some("C.UTF-8"), None), None);
        assert_eq!(choose(None, Some("es")), None);
    }

    #[test]
    fn without_init_messages_are_the_english_ones() {
        assert_eq!(tr("Processor"), "Processor");
        assert_eq!(trc("state", "Open"), "Open");
        assert_eq!(trn("{} value", "{} values", 1), "{} value");
        assert_eq!(trnf("{} value", "{} values", 3, &[&3]), "3 values");
        assert_eq!(translate("Processor"), None);
        assert_eq!(mark("Processor"), "Processor");
    }
}
