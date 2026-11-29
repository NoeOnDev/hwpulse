// SPDX-License-Identifier: GPL-3.0-or-later
// The Spanish catalogue against the messages of the code (pure JavaScript,
// run with `node --test`).
//
// Stands in for xgettext and msgcmp, which a development machine may not
// have: it finds the messages of the extension by their `_()`, `N_()` and
// `ngettext()` calls and fails when the catalogue lacks one of them or keeps
// one that nothing uses. Like xgettext, it only sees string literals (also
// several joined by `+`): a text passed in a variable must be marked with
// `N_()` where it is written.

import assert from 'node:assert/strict';
import {readFileSync, readdirSync} from 'node:fs';
import {test} from 'node:test';

const EXTENSION = new URL('../hwpulse@noeondev.github.io/', import.meta.url);
const CATALOGUE = new URL('../po/es.po', import.meta.url);

/** The functions that mark a message, and whether they take a plural. */
const CALLS = new Map([['_', false], ['N_', false], ['ngettext', true]]);

const STRING_ESCAPES = {n: '\n', t: '\t', r: '\r', b: '\b', f: '\f', v: '\v', 0: '\0'};

/** Words and signs after which a `/` starts a regular expression. */
const BEFORE_REGEXP_WORDS = new Set([
    'return', 'typeof', 'case', 'in', 'of', 'delete', 'void', 'throw', 'new', 'else', 'do', 'instanceof', 'yield',
    'await',
]);
const BEFORE_REGEXP_SIGNS = '(,=:[!&|?{};+-*%<>~^';

/** A name, keyword or number, read from `lastIndex`. */
const WORD = /[\w$]+/y;

const isQuote = character => character === '\'' || character === '"';

/** The index of the first character at or after `at` that is neither blank nor in a comment. */
function skipBlank(source, at) {
    let i = at;
    while (i < source.length) {
        if (/\s/.test(source[i])) {
            i++;
        } else if (source.startsWith('//', i)) {
            const end = source.indexOf('\n', i);
            i = end < 0 ? source.length : end;
        } else if (source.startsWith('/*', i)) {
            const end = source.indexOf('*/', i + 2);
            i = end < 0 ? source.length : end + 2;
        } else {
            break;
        }
    }
    return i;
}

/** Reads the quoted string that starts at `at`: its text, and the index after its closing quote. */
function readString(source, at) {
    const quote = source[at];
    let text = '';
    let i = at + 1;
    while (source[i] !== quote) {
        if (i >= source.length || source[i] === '\n')
            throw new SyntaxError('a string does not end');
        if (source[i] !== '\\') {
            text += source[i++];
            continue;
        }
        const escape = source[i + 1];
        if (escape === 'u' && source[i + 2] === '{') {
            const close = source.indexOf('}', i);
            text += String.fromCodePoint(parseInt(source.slice(i + 3, close), 16));
            i = close + 1;
        } else if (escape === 'u') {
            text += String.fromCharCode(parseInt(source.slice(i + 2, i + 6), 16));
            i += 6;
        } else if (escape === 'x') {
            text += String.fromCharCode(parseInt(source.slice(i + 2, i + 4), 16));
            i += 4;
        } else {
            // A backslash before a line break only continues the string.
            text += escape === '\n' ? '' : STRING_ESCAPES[escape] ?? escape;
            i += 2;
        }
    }
    return {text, end: i + 1};
}

/**
 * Reads the string literals joined by `+` that start at `at`, as one text:
 * `{text, end}`, with `end` at what follows them, or null if no string
 * starts there.
 */
function readLiteral(source, at) {
    let i = skipBlank(source, at);
    if (!isQuote(source[i]))
        return null;
    let text = '';
    for (;;) {
        const part = readString(source, i);
        text += part.text;
        i = skipBlank(source, part.end);
        const next = source[i] === '+' ? skipBlank(source, i + 1) : -1;
        if (next < 0 || !isQuote(source[next]))
            return {text, end: i};
        i = next;
    }
}

/**
 * Reads the arguments of a marking call whose `(` is at `open`:
 * `{msgid, plural}`, `{problem}` when the message is not written as
 * xgettext needs it, or null when the argument is not a text (a variable
 * holding one that was marked elsewhere).
 */
function readCall(source, open, takesPlural) {
    const start = skipBlank(source, open + 1);
    if (source[start] === '`')
        return {problem: 'the message is a template literal, not a plain string'};
    const first = readLiteral(source, start);
    if (first === null)
        return null;
    if (!takesPlural) {
        if (source[first.end] !== ')' && source[first.end] !== ',')
            return {problem: 'the message is part of an expression, not a plain string'};
        return {msgid: first.text, plural: null};
    }
    const second = source[first.end] === ',' ? readLiteral(source, first.end + 1) : null;
    if (second === null || source[second.end] !== ',')
        return {problem: 'the singular and the plural must be plain strings, followed by the number'};
    return {msgid: first.text, plural: second.text};
}

/** The index after the regular expression that starts at `at`, or after its `/` if it is a division. */
function skipRegexp(source, at) {
    let inClass = false;
    for (let i = at + 1; i < source.length && source[i] !== '\n'; i++) {
        if (source[i] === '\\') {
            i++;
        } else if (source[i] === '[') {
            inClass = true;
        } else if (source[i] === ']') {
            inClass = false;
        } else if (source[i] === '/' && !inClass) {
            const flags = source.slice(i + 1).match(/^[a-z]*/)[0];
            return i + 1 + flags.length;
        }
    }
    return at + 1;
}

/**
 * The messages a JavaScript source marks for translation, in order:
 * `{messages: [{msgid, plural, file, line}], problems: [string]}`. Comments,
 * other strings and regular expressions are skipped; the expressions inside
 * template literals are read.
 */
function scanMessages(source, file) {
    const messages = [];
    const problems = [];
    const lineOf = at => source.slice(0, at).split('\n').length;

    // Reads code from `from`: to the end, or in a template literal to the
    // `}` that closes its `${`. Returns the index after what it read.
    const scanCode = (from, inTemplate) => {
        let depth = 0;
        // The last thing read: tells a regular expression from a division
        // and a function from a method of the same name.
        let previous = '';
        let i = skipBlank(source, from);
        while (i < source.length) {
            const character = source[i];
            if (isQuote(character)) {
                i = readString(source, i).end;
                previous = 'value';
            } else if (character === '`') {
                i = scanTemplate(i + 1);
                previous = 'value';
            } else if (character === '/' &&
                (previous === '' || BEFORE_REGEXP_WORDS.has(previous) || BEFORE_REGEXP_SIGNS.includes(previous))) {
                i = skipRegexp(source, i);
                previous = 'value';
            } else if (/[\w$]/.test(character)) {
                WORD.lastIndex = i;
                const [word] = WORD.exec(source);
                const open = skipBlank(source, i + word.length);
                if (CALLS.has(word) && previous !== '.' && source[open] === '(') {
                    const call = readCall(source, open, CALLS.get(word));
                    if (call?.problem)
                        problems.push(`${file}:${lineOf(i)}: ${call.problem}`);
                    else if (call)
                        messages.push({...call, file, line: lineOf(i)});
                }
                i += word.length;
                previous = word;
            } else {
                if (character === '{') {
                    depth++;
                } else if (character === '}') {
                    if (depth === 0 && inTemplate)
                        return i + 1;
                    depth--;
                }
                i++;
                previous = character;
            }
            i = skipBlank(source, i);
        }
        return i;
    };
    const scanTemplate = from => {
        let i = from;
        while (i < source.length && source[i] !== '`') {
            if (source[i] === '\\')
                i += 2;
            else if (source.startsWith('${', i))
                i = scanCode(i + 2, true);
            else
                i++;
        }
        return i + 1;
    };
    try {
        scanCode(0, false);
    } catch (error) {
        problems.push(`${file}: ${error.message}`);
    }
    return {messages, problems};
}

const PO_ESCAPES = {n: '\n', t: '\t', r: '\r', '"': '"', '\\': '\\'};

/**
 * The entries of a PO file: `{header, entries: [{msgid, plural, msgstr,
 * line}]}`, where `msgstr` has one text per plural form (one without
 * plural) and `header` is the text of the entry with the empty `msgid`.
 * Fuzzy and obsolete entries are left out: gettext does not use them.
 */
function parsePo(text) {
    const entries = [];
    let header = '';
    let entry = null;
    // What a line with only a string continues: 'msgid', 'plural' or the
    // index of a plural form.
    let target = null;
    const finish = () => {
        if (entry?.msgid === '')
            header = entry.msgstr[0] ?? '';
        else if (entry?.msgid !== undefined && !entry.fuzzy)
            entries.push({msgid: entry.msgid, plural: entry.plural, msgstr: entry.msgstr, line: entry.line});
        entry = null;
        target = null;
    };
    text.split('\n').forEach((raw, index) => {
        const line = raw.trim();
        if (line === '') {
            finish();
            return;
        }
        if (line.startsWith('#~'))
            return;
        entry ??= {msgid: undefined, plural: null, msgstr: [], fuzzy: false, line: index + 1};
        if (line.startsWith('#')) {
            if (line.startsWith('#,') && /\bfuzzy\b/.test(line))
                entry.fuzzy = true;
            return;
        }
        const match = line.match(/^(?:(msgid|msgid_plural|msgstr)(?:\[(\d+)\])?\s+)?"(.*)"$/);
        if (!match)
            throw new SyntaxError(`es.po:${index + 1}: this line is not part of a message`);
        const [, keyword, form, quoted] = match;
        const value = quoted.replace(/\\(.)/g, (_escape, character) => PO_ESCAPES[character] ?? character);
        if (keyword === 'msgid') {
            entry.msgid = value;
            entry.line = index + 1;
            target = 'msgid';
        } else if (keyword === 'msgid_plural') {
            entry.plural = value;
            target = 'plural';
        } else if (keyword === 'msgstr') {
            target = Number(form ?? 0);
            entry.msgstr[target] = value;
        } else if (target === null) {
            throw new SyntaxError(`es.po:${index + 1}: a string that continues nothing`);
        } else if (typeof target === 'number') {
            entry.msgstr[target] += value;
        } else {
            entry[target] += value;
        }
    });
    finish();
    return {header, entries};
}

const placeholders = text => text.split('{}').length - 1;
const quote = text => JSON.stringify(text);

const scanned = readdirSync(EXTENSION)
    .filter(name => name.endsWith('.js'))
    .sort()
    .map(name => scanMessages(readFileSync(new URL(name, EXTENSION), 'utf8'), name));
const used = scanned.flatMap(source => source.messages);
const catalogue = parsePo(readFileSync(CATALOGUE, 'utf8'));

test('the scanner reads messages like xgettext', () => {
    const source = [
        'const a = _(\'It\\\'s "one"\');',
        'const b = N_("two\\n" +',
        '    \'lines\'); // _(\'in a comment\')',
        '/* _(\'in a block comment\') */',
        'const c = ngettext(\'One row\', \'{} rows\', n);',
        'const d = `${_(\'in a template\')} _(\'template text\')`;',
        'const e = \'a string with _("a call") in it\';',
        'const f = /_\\(\'in a regexp\'\\)/.test(x) ? this.ngettext(one, many, n) : _(variable);',
        'const g = _(`a template`);',
        'const h = _(\'joined \' + name);',
    ].join('\n');
    const {messages, problems} = scanMessages(source, 'x.js');
    assert.deepEqual(messages.map(({msgid, plural, line}) => [msgid, plural, line]), [
        ['It\'s "one"', null, 1],
        ['two\nlines', null, 2],
        ['One row', '{} rows', 5],
        ['in a template', null, 6],
    ]);
    assert.deepEqual(problems.map(problem => problem.split(':').slice(0, 2).join(':')), ['x.js:9', 'x.js:10']);
});

test('the parser reads a catalogue like msgfmt', () => {
    const {header, entries} = parsePo([
        '# A comment.',
        'msgid ""',
        'msgstr ""',
        '"Language: es\\n"',
        '',
        '#: x.js:1',
        'msgid "Say \\"hi\\""',
        'msgstr ""',
        '"Di «hola»\\n"',
        '"dos veces"',
        '',
        '#, fuzzy',
        'msgid "Guessed"',
        'msgstr "Adivinado"',
        '',
        'msgid "One row"',
        'msgid_plural "{} rows"',
        'msgstr[0] "Una fila"',
        'msgstr[1] "{} filas"',
        '',
        '#~ msgid "Gone"',
        '#~ msgstr "Ya no"',
    ].join('\n'));
    assert.equal(header, 'Language: es\n');
    assert.deepEqual(entries, [
        {msgid: 'Say "hi"', plural: null, msgstr: ['Di «hola»\ndos veces'], line: 7},
        {msgid: 'One row', plural: '{} rows', msgstr: ['Una fila', '{} filas'], line: 16},
    ]);
});

test('the code writes its messages as plain strings', () => {
    assert.deepEqual(scanned.flatMap(source => source.problems), []);
    assert.ok(used.length > 0, 'no message found in the extension');
});

test('the catalogue is Spanish, in UTF-8 and with two plural forms', () => {
    assert.match(catalogue.header, /^Language: es$/m);
    assert.match(catalogue.header, /^Content-Type: text\/plain; charset=UTF-8$/m);
    assert.match(catalogue.header, /^Plural-Forms: nplurals=2; plural=\(n != 1\);$/m);
    const count = new Map();
    for (const {msgid} of catalogue.entries)
        count.set(msgid, (count.get(msgid) ?? 0) + 1);
    const repeated = catalogue.entries.filter(entry => count.get(entry.msgid) > 1);
    assert.deepEqual(repeated.map(entry => `es.po:${entry.line}: ${quote(entry.msgid)} is there more than once`), []);
});

test('every message of the code has a Spanish translation', () => {
    const translated = new Map(catalogue.entries.map(entry => [entry.msgid, entry]));
    const missing = [];
    for (const {msgid, plural, file, line} of used) {
        const entry = translated.get(msgid);
        const forms = plural === null ? 1 : 2;
        if (!entry)
            missing.push(`${file}:${line}: ${quote(msgid)} is not in es.po`);
        else if (entry.plural !== plural)
            missing.push(`${file}:${line}: ${quote(msgid)} has another plural in es.po:${entry.line}`);
        else if (entry.msgstr.length !== forms || entry.msgstr.some(text => !text))
            missing.push(`${file}:${line}: ${quote(msgid)} is not translated in es.po:${entry.line}`);
    }
    assert.deepEqual([...new Set(missing)], []);
});

test('the catalogue has no message that the code does not use', () => {
    const inCode = new Set(used.map(message => message.msgid));
    const unused = catalogue.entries.filter(entry => !inCode.has(entry.msgid));
    assert.deepEqual(unused.map(entry => `es.po:${entry.line}: ${quote(entry.msgid)} is not in the code`), []);
});

test('the translations keep the placeholders of their messages', () => {
    const wrong = [];
    for (const {msgid, plural, msgstr, line} of catalogue.entries) {
        msgstr.forEach((text, form) => {
            const source = form === 0 ? msgid : plural ?? msgid;
            if (placeholders(text) !== placeholders(source))
                wrong.push(`es.po:${line}: ${quote(text)} has other {} than ${quote(source)}`);
        });
    }
    assert.deepEqual(wrong, []);
});
