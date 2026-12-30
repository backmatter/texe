//! TeX reads an argument as a whole before it looks at what is in it. The place that it
//! names is then behind the argument. Only what TeX has yet to read of it proves which
//! of several things in it is wrong. Without this proof, nothing is.

use super::cover::TAKING;
use super::source::{code, command};
use std::ops::Range;

/// What TeX has read last and reads next, as far as it comes from an argument or a macro
/// and not from the file itself.
#[derive(Debug, Default)]
pub(super) struct Around {
    read: String,
    unread: String,
}

/// A character that a cover hides.
const HIDDEN: char = '\u{1}';
/// Here TeX shows no more.
const CUT: char = '\u{2}';
/// Nothing else is likely to have so many equal characters.
const ENOUGH: usize = 16;
/// Characters outside of ASCII, which an engine can show as `^^c3`.
const OTHER: char = '\u{80}';

impl Around {
    /// The tokens as TeX shows them, those that it has read and the next ones. A list that
    /// is too long has `...` instead of its end, or before what TeX has read.
    pub fn new<'t>(read: &str, unread: impl IntoIterator<Item = &'t str>) -> Self {
        let mut next = String::new();
        for part in unread {
            let whole = part.strip_suffix("...");
            next += &tokens(whole.unwrap_or(part));
            next.extend(whole.map(|_| CUT));
        }
        Self {
            read: tokens(read),
            unread: next,
        }
    }

    /// What is unread, but not the copies of an argument for the table of contents or the
    /// head of a page, which say nothing.
    fn without_copies(&self, argument: &str) -> String {
        let copies = [argument, last_group(argument), behind_arguments(argument)];
        copies.iter().fold(self.unread.clone(), |unread, copy| {
            without(&unread, tokens(copy).trim_matches('\n'))
        })
    }

    /// Whether this part of an argument, with the word before a sign, can be what TeX has
    /// read last. Of a command, this says nothing.
    fn has_read(&self, argument: &str, from: usize, to: usize) -> bool {
        let shown = tokens(&argument[start_of_word(argument, from)..to]);
        // Something can have come between the word and what TeX has read before it.
        let read = self.read.trim_start_matches("...");
        argument[from..].starts_with('\\')
            || read.ends_with(&*shown)
            || read.len() > to - from && shown.ends_with(read)
            // What a table puts into a cell comes first.
            || read.is_empty() && shown == "&"
    }

    /// Whether TeX has stopped at this part of an argument. It has read the sign or the
    /// command, or also the arguments of the command, but not what is behind them.
    fn is_at(&self, unread: &str, argument: &str, from: usize, to: usize) -> bool {
        let is_sign = !argument[from..].starts_with('\\');
        let is_read = self.has_read(argument, from, to);
        let is_next = |behind: &str| {
            let (inner, outer) = behind.split_at(end_of_group(behind));
            let rest = fits(unread, &tokens(inner), 0).filter(|_| !unread.starts_with(CUT));
            rest.is_some_and(|rest| is_ahead(rest, outer, 0))
        };
        let behind = &argument[to..];
        let arguments = match &argument[from..to] {
            "\\verb" => behind_code(behind),
            _ => behind_arguments(behind),
        };
        // One of them can be without braces.
        let is_bare = arguments.len() == behind.trim_start_matches([' ', '*', '\n']).len();
        let is_later = |behind: &str| !is_sign && is_ahead(unread, behind, ENOUGH);
        let is_here = is_read && is_next(behind)
            || is_later(arguments)
            || is_bare && is_later(behind_token(arguments));
        is_here && !is_to_come(unread, argument, from, to)
    }
}

/// Whether TeX has yet to read this part of an argument.
fn is_to_come(unread: &str, argument: &str, from: usize, to: usize) -> bool {
    let from = start_of_word(argument, from);
    let least = tokens(&argument[from..to]).chars().count();
    find(unread, &tokens(&argument[from..]), least).is_some()
}

/// Where the word before a sign begins.
fn start_of_word(argument: &str, at: usize) -> usize {
    if argument[at..].starts_with('\\') {
        at
    } else {
        at - word_before(&argument[..at]).len()
    }
}

/// A text as TeX shows its tokens, but without spaces, with one `#` for each pair, and with
/// a line feed for the end of a paragraph.
fn tokens(text: &str) -> String {
    let mut found = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let hex = rest.strip_prefix("^^").and_then(|hex| hex.get(..2));
        let is_byte = hex.is_some_and(|hex| u8::from_str_radix(hex, 16).is_ok_and(|b| b > 127));
        if let Some(behind) = rest.strip_prefix("^^M") {
            rest = behind;
        } else if is_byte || !c.is_ascii() {
            rest = &rest[if is_byte { 4 } else { c.len_utf8() }..];
            if !found.ends_with(OTHER) {
                found.push(OTHER);
            }
        } else if c.is_whitespace() {
            let behind = rest.trim_start();
            let lines = rest[..rest.len() - behind.len()].matches('\n').count();
            found.extend((lines > 1).then_some('\n'));
            rest = behind;
        } else if command(rest) == Some("\\par") {
            found.push('\n');
            rest = &rest["\\par".len()..];
        } else {
            if c != '#' || !found.ends_with('#') {
                found.push(c);
            }
            rest = &rest[1..];
        }
    }
    found
}

/// What follows if some tokens begin with others. Where TeX shows no more, at least so
/// many of them must have been there.
fn fits<'t>(text: &'t str, start: &str, least: usize) -> Option<&'t str> {
    let (mut rest, mut start) = (text, start);
    let mut count = 0;
    while let Some(c) = start.chars().next() {
        if rest.starts_with(CUT) {
            return (count >= least).then_some(rest);
        }
        if c == HIDDEN {
            // Some of them can be spaces, which TeX does not show here.
            let behind = start.trim_start_matches(HIDDEN);
            let most = start.len() - behind.len();
            let ends = rest.char_indices().map(|(at, _)| at).chain([rest.len()]);
            let ends = ends.take(most + 1).collect::<Vec<_>>();
            let least = least.saturating_sub(count + most);
            let mut ends = ends.into_iter().rev();
            return ends.find_map(|end| fits(&rest[end..], behind, least));
        }
        rest = rest.strip_prefix(c)?;
        start = &start[c.len_utf8()..];
        count += 1;
    }
    Some(rest)
}

/// What follows the first place of some tokens in others.
fn find<'t>(text: &'t str, what: &str, least: usize) -> Option<&'t str> {
    let mut places = text.char_indices();
    places.find_map(|(at, _)| fits(&text[at..], what, least))
}

/// Some tokens without all places of others.
fn without(text: &str, what: &str) -> String {
    let mut found = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let behind = fits(rest, what, usize::MAX).filter(|_| !what.is_empty());
        rest = behind.unwrap_or_else(|| {
            found.push(c);
            &rest[c.len_utf8()..]
        });
    }
    found
}

/// Whether TeX has yet to read all parts of a text between its braces. A macro can put
/// something of its own between them. Where TeX does not show everything, only so many
/// characters prove it: a full stop is everywhere.
fn is_ahead(unread: &str, text: &str, least: usize) -> bool {
    let mut rest = unread;
    let mut count = 0;
    let parts = text.split(['{', '}']).map(tokens);
    for part in parts.filter(|part| !part.is_empty()) {
        let Some(behind) = find(rest, &part, least) else {
            return false;
        };
        count += part.chars().count();
        if behind.starts_with(CUT) {
            break;
        }
        rest = behind;
    }
    count >= least || !unread.contains(CUT)
}

/// The characters at the end of a text that TeX surely reads as they are.
fn word_before(text: &str) -> &str {
    let is_plain = |c: char| c.is_ascii_graphic() && !"\\{}$&#^_~%*]|".contains(c) || c == ' ';
    let from = text.trim_end_matches(is_plain).len();
    let Some(before) = text[..from].strip_suffix('\\') else {
        return &text[from..];
    };
    // The letters behind a backslash are a command, which can take the next one.
    let name = command(&text[before.len()..]).map_or(1, str::len);
    let behind = text.get(before.len() + name..).unwrap_or_default();
    behind.trim_start().get(1..).unwrap_or_default()
}

/// What is in the last argument, if a text has more than one.
fn last_group(text: &str) -> &str {
    let mut open = Vec::new();
    let mut signs = text.bytes().enumerate();
    while let Some((at, sign)) = signs.next() {
        match sign {
            b'\\' => drop(signs.next()),
            b'{' => open.push(at + 1),
            b'}' => drop(open.pop()),
            _ => {}
        }
    }
    &text[open.pop().unwrap_or(0)..]
}

/// Where the group ends that is open before a text.
fn end_of_group(text: &str) -> usize {
    let mut depth = 0;
    let mut signs = text.bytes().enumerate();
    while let Some((at, sign)) = signs.next() {
        match sign {
            b'\\' => drop(signs.next()),
            b'{' => depth += 1,
            b'}' if depth == 0 => return at,
            b'}' => depth -= 1,
            _ => {}
        }
    }
    text.len()
}

/// A text without the arguments at its beginning.
fn behind_arguments(text: &str) -> &str {
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches([' ', '*', '\n']);
        rest = if let Some(inner) = rest.strip_prefix('{') {
            inner[end_of_group(inner)..].strip_prefix('}').unwrap_or("")
        } else if let Some((_, behind)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            behind
        } else {
            return rest;
        };
    }
}

/// A text without the code of a `\verb` at its beginning.
fn behind_code(text: &str) -> &str {
    let code = text.strip_prefix('*').unwrap_or(text);
    let mark = code.chars().next();
    let rest = mark.and_then(|mark| code[mark.len_utf8()..].split_once(mark));
    rest.map_or("", |(_, behind)| behind)
}

/// A text without its first token.
fn behind_token(text: &str) -> &str {
    let first = text.chars().next().map_or(0, char::len_utf8);
    &text[command(text).map_or(first, str::len)..]
}

/// Which of these places on a line, each with its end, TeX complains about, by the text up
/// to the point where it is. What it has just read is the one. In an argument, it is the
/// one that `around` proves, as long as nothing else there `brings` the same.
pub(super) fn culprit(
    read: &str,
    places: &[(usize, usize)],
    around: Option<&Around>,
    is_wrong: impl Fn(usize) -> bool,
    brings: impl Fn(usize) -> bool,
) -> Option<usize> {
    let (last, to) = *places.last()?;
    let behind = read.get(to..).unwrap_or_default();
    if behind.trim().is_empty() || is_call(behind) && is_wrong(last) {
        return Some(last);
    }
    // TeX has said this name itself, and it is there only once.
    let is_name = read[last..].starts_with(|c: char| c.is_ascii_alphanumeric());
    if is_name && places.len() == 1 {
        return Some(last);
    }
    if let Some((from, end)) = last_argument(read).filter(|(_, end)| last < *end) {
        let owner = owner(&read[..from]).map_or(from, |(at, _)| at);
        if calls(read).any(|(at, _)| (owner..end).contains(&at) && brings(at)) {
            return None;
        }
        let around = around?;
        let found = only(&mut places.iter().copied(), read, (from, end), around);
        // TeX can read an argument again after something else, such as the title of a slide.
        // What needs a formula and is in none is wrong whenever this happens.
        let is_simple = |at: usize| match command(&read[at..]) {
            Some(name) => is_math(name),
            None => true,
        };
        let single = || {
            let mut all = places.iter().copied();
            let mut all = all.by_ref().filter(|(at, _)| *at >= from && is_wrong(*at));
            let (at, to) = all.next().filter(|_| all.next().is_none())?;
            let is_open = !around.unread.is_empty() || read[end + 1..].trim().is_empty();
            let argument = &read[from..end];
            let is_here = around.has_read(argument, at - from, to - from)
                && !is_to_come(&around.unread, argument, at - from, to - from);
            (is_open && is_here && is_simple(at)).then_some((at, to))
        };
        let (at, _) = found.or_else(single)?;
        return is_wrong(at).then_some(at);
    }
    // Without another command, nothing else can say it.
    (!behind.contains(['\\', '$']) && is_wrong(last)).then_some(last)
}

/// The one of these places at which TeX has stopped in an argument.
fn only(
    places: &mut dyn Iterator<Item = (usize, usize)>,
    read: &str,
    (from, end): (usize, usize),
    around: &Around,
) -> Option<(usize, usize)> {
    // It has read all of the argument and goes on in the file.
    if around.unread.is_empty() && !read[end + 1..].trim().is_empty() {
        return None;
    }
    // Who reads an environment as a whole leaves out its beginning and its end.
    let body = || {
        let (name, _) = read[from..].strip_prefix("\\begin{")?.split_once('}')?;
        let begin = from + "\\begin{}".len() + name.len();
        Some((begin, begin + read.get(begin..end)?.rfind("\\end")?))
    };
    let (from, end) = body().unwrap_or((from, end));
    let argument = &read[from..end];
    let unread = around.without_copies(argument);
    let is_at = |(at, to): &(usize, usize)| {
        *at >= from && *to <= end && around.is_at(&unread, argument, at - from, to - from)
    };
    let mut places = places.filter(is_at);
    let found = places.next()?;
    places.next().is_none().then_some(found)
}

/// The commands in whose arguments the end of a text is, from the outside. One is empty
/// if a brace only begins a group, and one of a definition is that which defines.
pub(super) fn users(text: &str) -> Vec<&str> {
    let (open, groups) = braces(text);
    let user = |brace: usize| {
        let (before, _) = head_of(text, brace, &groups)?;
        let head = without_parameters(before);
        let from = last_name(head)?;
        defining(head).or_else(|| (head.len() == before.len()).then(|| &head[from..]))
    };
    let users = open
        .into_iter()
        .map(|brace| user(brace).unwrap_or_default());
    users.collect()
}

/// The braces in a text that are open, and all others with their ends.
fn braces(text: &str) -> (Vec<usize>, Vec<(usize, usize)>) {
    let (mut open, mut groups) = (Vec::new(), Vec::new());
    let mut signs = text.bytes().enumerate();
    while let Some((at, sign)) = signs.next() {
        match sign {
            b'\\' => drop(signs.next()),
            b'{' => open.push(at),
            b'}' => groups.extend(open.pop().map(|from| (from, at))),
            _ => {}
        }
    }
    (open, groups)
}

/// What comes before the arguments with this brace, and which of them it begins. Nothing
/// if it is a group of its own.
fn head_of<'t>(text: &'t str, brace: usize, groups: &[(usize, usize)]) -> Option<(&'t str, usize)> {
    let (mut end, mut number) = (brace, 1);
    let mut before = text[..brace].trim_end_matches([' ', '*', '\n']);
    loop {
        let sign = before.len().checked_sub(1);
        let begin = if before.ends_with(']') {
            before.rfind('[')
        } else {
            let mut groups = groups.iter();
            let group = groups.find(|(_, end)| Some(*end) == sign);
            number += usize::from(group.is_some());
            group.map(|(from, _)| *from)
        };
        let Some(begin) = begin else {
            return Some((before, number));
        };
        // A group of its own often follows an argument and a space.
        if before.len() < end && before.ends_with('}') {
            return None;
        }
        end = begin;
        before = before[..begin].trim_end_matches([' ', '*', '\n']);
    }
}

/// A text without the parameters at its end, as in `\def\a#1#2`.
fn without_parameters(text: &str) -> &str {
    text.trim_end_matches(|c: char| c == '#' || c.is_ascii_digit())
}

/// Where the command at the end of a text begins.
fn last_name(text: &str) -> Option<usize> {
    let from = text.rfind('\\')?;
    (from + command(&text[from..])?.len() == text.len()).then_some(from)
}

/// The command that defines the one at the end of a text.
fn defining(text: &str) -> Option<&str> {
    let before = text[..last_name(text)?].trim_end();
    let found = &before[last_name(before)?..];
    is_defining(found).then_some(found)
}

/// Whether a command defines one, so that TeX does not use what is in its arguments.
fn is_defining(user: &str) -> bool {
    const PRIMITIVES: [&str; 4] = ["\\def", "\\gdef", "\\edef", "\\xdef"];
    const ENDS: [&str; 5] = [
        "newcommand",
        "providecommand",
        "robustcommand",
        "documentcommand",
        "mathoperator",
    ];
    let small = user.to_ascii_lowercase();
    PRIMITIVES.contains(&user) || ENDS.iter().any(|end| small.ends_with(end))
}

/// Where the arguments begin and end that TeX has read last, by the text up to it. One that
/// has begun on a line before begins with this one. TeX reads some environments
/// like an argument.
pub(super) fn last_argument(read: &str) -> Option<(usize, usize)> {
    last_braces(read).map(|(from, end)| (from.unwrap_or(0), end))
}

/// The same, without a beginning if this is not in the text.
fn last_braces(read: &str) -> Option<(Option<usize>, usize)> {
    let (mut open, mut closed) = (Vec::new(), Vec::new());
    let mut signs = read.bytes().enumerate();
    while let Some((at, sign)) = signs.next() {
        match sign {
            b'\\' => drop(signs.next()),
            b'{' => open.push(at),
            b'}' => closed.push((open.pop(), at)),
            _ => {}
        }
    }
    let &(from, end) = closed.last()?;
    if read[end..].contains(['\\', '$']) {
        return None;
    }
    let Some(mut from) = from else {
        return Some((None, end));
    };
    if read[..from].trim_end().ends_with("\\end") {
        let begin = format!("\\begin{}", &read[from..=end]);
        return Some((read[..from].rfind(&begin), end));
    }
    // It can be the second one of a command.
    loop {
        let before = read[..from].trim_end();
        let sign = before.len().checked_sub(1);
        let begin = if before.ends_with(']') {
            before.rfind('[').map(Some)
        } else {
            let mut closed = closed.iter();
            closed
                .find(|(_, end)| Some(*end) == sign)
                .map(|(from, _)| *from)
        };
        match begin {
            Some(None) => return Some((None, end)),
            Some(Some(begin)) if begin < from => from = begin,
            _ => return Some((Some(from), end)),
        }
    }
}

/// What TeX has read before it has only looked at the command at the end of a line, as a
/// macro does which can have an option: the line and how much of it. This one comes next.
pub(super) fn before_next(
    line: impl Fn(u32) -> Option<String>,
    (number, end): (u32, usize),
    is_next: impl Fn(&str) -> bool,
) -> Option<(u32, usize)> {
    let text = line(number)?;
    let read = text.get(..end)?.trim_end();
    let from = last_name(read).filter(|from| is_next(&read[*from..]))?;
    if !read[..from].trim().is_empty() {
        return Some((number, from));
    }
    let last = line(number.checked_sub(1)?)?;
    let last = code(&last).trim_end().len();
    Some(if last == 0 {
        (number, from)
    } else {
        (number - 1, last)
    })
}

/// What TeX has read up to a point on a line. If this ends with an argument that has begun
/// on a line before, the text begins there or before it.
pub(super) struct Seen {
    pub text: String,
    first: u32,
}

impl Seen {
    pub fn new(read: &str, number: u32, line: impl Fn(u32) -> Option<String>) -> Self {
        const MOST: u32 = 512;
        let on_line = |text: &str, first| Self {
            text: text.to_owned(),
            first,
        };
        let begins_before = |text: &str| matches!(last_braces(text), Some((None, _)));
        if !begins_before(read) || !is_whole(read) {
            return on_line(read, number);
        }
        let (mut text, mut first, mut count) = (read.to_owned(), number, 1);
        while begins_before(&text) {
            let from = first.saturating_sub(count).max(1);
            if from == first || count > MOST {
                return on_line(read, number);
            }
            let lines = (from..first).map(|number| line(number).unwrap_or_default());
            // A line with only a comment ends no paragraph.
            let lines = lines.map(|line| whole_line(&line));
            text.insert_str(0, &lines.collect::<String>());
            (first, count) = (from, count * 2);
        }
        Self { text, first }
    }

    /// The same without a cover.
    pub fn written(&self, line: impl Fn(u32) -> Option<String>) -> Option<String> {
        let lines = (self.first..).zip(self.text.split('\n'));
        let lines = lines.map(|(number, seen)| Some(line(number)?.get(..seen.len())?.to_owned()));
        Some(lines.collect::<Option<Vec<_>>>()?.join("\n"))
    }

    /// The line and the byte there of a place in the text.
    pub fn point(&self, at: usize) -> (u32, usize) {
        let before = &self.text[..at];
        let line = before.rfind('\n').map_or(0, |end| end + 1);
        let number = (self.first..).zip(before.split('\n')).last();
        (number.map_or(self.first, |(number, _)| number), at - line)
    }
}

/// A line without its comment. One with only a comment ends no paragraph.
pub(super) fn whole_line(line: &str) -> String {
    match code(line) {
        text if text.trim().is_empty() && text != line => format!("{HIDDEN}\n"),
        text => text.to_owned() + "\n",
    }
}

/// Whether TeX reads what ends here as a whole. In most environments, it does not.
fn is_whole(read: &str) -> bool {
    const WHOLE: [&str; 9] = [
        "frame", "tabularx", "tabulary", "align", "alignat", "flalign", "gather", "multline",
        "equation",
    ];
    let read = read.trim_end();
    let name = read.rfind("\\end{").map(|at| &read[at + "\\end{".len()..]);
    let name = name.and_then(|name| name.strip_suffix('}'));
    name.is_none_or(|name| name.contains('}') || WHOLE.contains(&name.trim_end_matches('*')))
}

/// Whether the end of a definition's text up to a point is in a formula of its own.
pub(super) fn is_in_formula(text: &str) -> bool {
    const ENVIRONMENTS: [&str; 9] = [
        "math",
        "displaymath",
        "equation",
        "align",
        "alignat",
        "flalign",
        "gather",
        "multline",
        "eqnarray",
    ];
    let (mut open, mut depth) = (None, 0_usize);
    // The text in `$\text{...}$` is in none.
    let (braces, groups) = braces(text);
    let is_text = |brace: &usize| {
        let head = head_of(text, *brace, &groups);
        head.is_some_and(|(before, number)| {
            last_name(before).is_some_and(|from| leaves_formula(&before[from..], number))
        })
    };
    let text = match braces.into_iter().rev().find(is_text) {
        Some(brace) => &text[brace + 1..],
        None => text,
    };
    let mut at = 0;
    while let Some(sign) = text[at..].chars().next() {
        let rest = &text[at..];
        let mut length = sign.len_utf8();
        if sign == '\\' {
            let name = command(rest).unwrap_or("\\");
            length = name.len();
            let environment = rest[length..].strip_prefix('{');
            let environment = environment.and_then(|name| name.split('}').next());
            let is_math = || {
                environment.is_some_and(|name| ENVIRONMENTS.contains(&name.trim_end_matches('*')))
            };
            match name {
                "\\(" | "\\[" => open = Some(name),
                "\\)" | "\\]" => open = None,
                "\\begin" if is_math() => depth += 1,
                "\\end" if is_math() => depth = depth.saturating_sub(1),
                _ => {}
            }
        } else if sign == '$' {
            let mark = if rest.starts_with("$$") && open != Some("$") {
                "$$"
            } else {
                "$"
            };
            length = mark.len();
            open = if open.is_none() { Some(mark) } else { None };
        }
        at += length;
    }
    open.is_some() || depth > 0 || users(text).contains(&"\\ensuremath")
}

/// Whether a command only works in a formula. TeX says `Missing $ inserted` also
/// for a command that does not work in one, so not to know is important here.
pub(super) fn is_math(name: &str) -> bool {
    const NAMES: &str = "frac dfrac tfrac cfrac binom sqrt sum prod coprod int iint iiint oint \
                         bigcup bigcap bigoplus bigotimes lim sup inf max min log ln exp sin cos \
                         tan infty partial nabla forall exists in notin subset subseteq supset \
                         supseteq cup cap setminus emptyset times cdot div pm mp leq geq le ge \
                         neq ne ll gg approx equiv sim simeq cong propto oplus otimes wedge vee \
                         neg to mapsto rightarrow leftarrow Rightarrow Leftarrow leftrightarrow \
                         Leftrightarrow longrightarrow implies iff cdots vdots ddots alpha beta \
                         gamma delta epsilon varepsilon zeta eta theta vartheta iota kappa lambda \
                         mu nu xi pi varpi rho varrho sigma varsigma tau upsilon phi varphi chi \
                         psi omega Gamma Delta Theta Lambda Xi Pi Sigma Upsilon Phi Psi Omega ell \
                         hbar Re Im aleph hat widehat bar overline tilde widetilde vec dot ddot \
                         mathbb mathbf mathrm mathcal mathfrak mathsf mathit mathscr left right \
                         langle rangle lfloor rfloor lceil rceil prime perp parallel mid";
    let name = name.strip_prefix('\\');
    NAMES.split_whitespace().any(|known| Some(known) == name)
}

/// The command directly before the arguments at the end of a text, and where these begin.
/// Options and other arguments can be between them.
fn owner(text: &str) -> Option<(usize, usize)> {
    let mut before = text.trim_end_matches([' ', '*', '\n']);
    while before.ends_with(']') {
        before = before[..before.rfind('[')?].trim_end_matches([' ', '*', '\n']);
    }
    last_name(before).map(|from| (from, before.len()))
}

/// Whether an environment has its title in an argument.
fn is_slide(environment: &str) -> bool {
    let names = ["{frame}", "{block}", "{alertblock}", "{exampleblock}"];
    names.iter().any(|name| environment.starts_with(name))
}

/// What happens to a text at a place in the arguments of commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Role {
    /// It is surely text for the page.
    Shown,
    /// Nobody knows.
    Unsure,
    /// It is a name such as the one in `\ref{a_b}`, or a macro does nothing with it.
    Hidden,
}

/// Whether an argument of a command is a name. Of `\textcolor{red}{...}`, only the first
/// one is, and what comes behind the option of `\hyperref` is text.
fn is_name_for(name: &str) -> bool {
    const PARTS: [&str; 19] = [
        "ref",
        "cite",
        "label",
        "gls",
        "input",
        "include",
        "graphics",
        "color",
        "bib",
        "url",
        "href",
        "hyper",
        "style",
        "package",
        "documentclass",
        "counter",
        "listing",
        "index",
        "detokenize",
    ];
    let small = name.to_ascii_lowercase();
    PARTS.iter().any(|part| small.contains(part))
        || small.starts_with("\\ac")
        || matches!(name, "\\begin" | "\\end")
}

/// Which argument of a command surely is text for the page.
fn text_argument(name: &str) -> Option<usize> {
    const NAMES: [&str; 3] = [
        "text intertext hbox sidenote marginnote subcaption makebox framebox enquote textquote \
         blockquote hl todo uline uuline sout so st ul shortstack centerline leftline rightline \
         uppercase lowercase MakeUppercase MakeLowercase reflectbox frametitle framesubtitle \
         subject keywords abstract addchap addsec minisec dedication item only uncover visible \
         onslide alert structure hyperref",
        "captionof parbox raisebox textcolor colorbox href hyperlink hypertarget foreignlanguage \
         scalebox rotatebox",
        "fcolorbox multicolumn multirow resizebox",
    ];
    if TAKING.contains(&name) || is_keeping(name) {
        return Some(1);
    }
    let known = name.strip_prefix('\\');
    let is_there = |names: &&str| names.split_whitespace().any(|name| Some(name) == known);
    NAMES.iter().position(is_there).map(|at| at + 1)
}

/// Whether TeX leaves a formula for the text in an argument of a command.
fn leaves_formula(name: &str, number: usize) -> bool {
    let is_box = matches!(
        name,
        "\\text" | "\\intertext" | "\\hbox" | "\\makebox" | "\\framebox" | "\\parbox"
    );
    (is_box || TAKING.contains(&name)) && text_argument(name) == Some(number)
}

/// Where the option of a command begins that is open at the end of a text, but in none of
/// its braces.
fn open_option(text: &str) -> Option<usize> {
    let mut open = Vec::new();
    let mut signs = text.bytes().enumerate();
    let mut depth = 0_usize;
    while let Some((at, sign)) = signs.next() {
        match sign {
            b'\\' => drop(signs.next()),
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b'[' if depth == 0 => open.push(at),
            b']' if depth == 0 => drop(open.pop()),
            _ => {}
        }
    }
    open.first().copied()
}

/// What happens to the text in an option. Most of them have names and settings.
fn role_of_option(text: &str, at: usize) -> Role {
    const NAMED: [&str; 11] = [
        "thm", "theo", "lem", "prop", "cor", "def", "rem", "example", "proof", "claim", "conj",
    ];
    let before = text[..at].trim_end_matches([' ', '*', '\n']);
    let is_setting = text[at..].contains('=');
    if let Some(name) = last_name(before).map(|from| &before[from..]) {
        return if name.to_ascii_lowercase().contains("cite") {
            // The text before a citation is shown.
            Role::Shown
        } else if is_name_for(name) {
            Role::Hidden
        } else if !is_setting && (TAKING.contains(&name) || is_keeping(name) || name == "\\item") {
            Role::Shown
        } else {
            Role::Unsure
        };
    }
    if !before.is_empty() && !before.ends_with(['}', ']']) {
        return Role::Shown;
    }
    let environment = before
        .rfind("\\begin{")
        .map(|at| &before[at + "\\begin{".len()..]);
    let environment = environment.and_then(|name| name.strip_suffix('}'));
    let is_named =
        environment.is_some_and(|name| NAMED.iter().any(|known| name.starts_with(known)));
    if is_named && !is_setting {
        Role::Shown
    } else {
        Role::Unsure
    }
}

/// Whether the end of a text is in a drawing, but not in the text of a node. There,
/// nearly everything is a name.
fn is_in_drawing(text: &str, open: &[usize]) -> bool {
    const PARTS: [&str; 7] = [
        "tikz", "pgf", "axis", "scope", "forest", "picture", "circuit",
    ];
    let is_drawn = |(at, to): (usize, usize)| {
        let behind = &text[to..];
        let is_open = match &text[at..to] {
            "\\begin" => {
                let name = behind
                    .strip_prefix('{')
                    .and_then(|name| name.split_once('}'));
                name.is_some_and(|(name, behind)| {
                    PARTS.iter().any(|part| name.contains(part))
                        && !behind.contains(&format!("\\end{{{name}}}"))
                })
            }
            "\\tikz" | "\\node" | "\\draw" | "\\path" | "\\coordinate" | "\\addplot" => {
                !behind.contains(';')
            }
            _ => false,
        };
        is_open.then_some(at)
    };
    let last = commands(text).filter_map(is_drawn).last();
    last.is_some_and(|at| {
        // `\node (a) {...}` and `node[above] {...}`
        let brace = open.iter().find(|brace| **brace > at);
        brace.is_none_or(|brace| {
            let mut before = text[at..*brace].trim_end();
            if before.ends_with(']') {
                before = before
                    .rfind('[')
                    .map_or(before, |at| before[..at].trim_end());
            }
            !(before.ends_with(')') || before.ends_with("node"))
        })
    })
}

/// The commands in a text that TeX uses there: not those which it defines.
fn calls(text: &str) -> impl DoubleEndedIterator<Item = (usize, usize)> + '_ {
    let all = commands(text).filter(|(at, to)| {
        // What ends an environment is never what somebody has to repair.
        text[*at..*to] != *"\\end" && !users(&text[..*at]).into_iter().any(is_defining)
    });
    all.collect::<Vec<_>>().into_iter()
}

/// All commands in a text, each with its end.
fn commands(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut from = 0;
    std::iter::from_fn(move || {
        let at = from + text[from..].find('\\')?;
        // The second character of `\\` begins no command.
        from = at + command(&text[at..])?.len();
        Some((at, from))
    })
}

/// The macros that the author has defined.
#[derive(Default)]
pub(super) struct Macros(Vec<Macro>);

struct Macro {
    name: String,
    file: String,
    /// Where the text begins in the file.
    from: usize,
    text: String,
    /// Where it begins behind what stands for an option.
    body: usize,
    /// The numbers of the arguments that have braces.
    arguments: Vec<usize>,
}

/// What some roles have in common.
fn same(roles: &[Role]) -> Role {
    let first = roles.first().copied().unwrap_or(Role::Hidden);
    let is_same = roles.iter().all(|role| *role == first);
    if is_same { first } else { Role::Unsure }
}

impl Macros {
    pub fn learn(&mut self, file: &str, text: &str) {
        let mut plain = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            let all = line.trim_end_matches(['\n', '\r']);
            let shown = code(all);
            plain.push_str(shown);
            plain.extend(std::iter::repeat_n(' ', all.len() - shown.len()));
            plain.push_str(&line[all.len()..]);
        }
        let found = commands(&plain).filter_map(|(at, to)| {
            let (name, arguments, body, text) = definition(&plain, &plain[at..to], to)?;
            Some(Macro {
                name: name.to_owned(),
                file: file.to_owned(),
                from: text.start,
                body: body - text.start,
                text: plain[text].to_owned(),
                arguments,
            })
        });
        self.0.extend(found);
    }

    /// Whether a macro, or another one that it uses, puts something into a text which is
    /// in no formula.
    pub fn brings(&self, name: &str, what: &str) -> bool {
        // In a definition, a `#` is a parameter.
        !what.starts_with('#') && self.finds(name, &|own| !self.shown(own, what).is_empty())
    }

    /// The same, but only if it surely is text for the page.
    pub fn shows(&self, name: &str, what: &str) -> bool {
        let is_text =
            |own: &Macro, at: usize| at >= own.body && self.role_at(own, at) == Role::Shown;
        let is_there = |own: &Macro| self.shown(own, what).iter().any(|at| is_text(own, *at));
        !what.starts_with('#') && self.finds(name, &is_there)
    }

    fn finds(&self, name: &str, is_there: &dyn Fn(&Macro) -> bool) -> bool {
        let mut names = vec![name];
        let mut next = 0;
        while let Some(&name) = names.get(next) {
            next += 1;
            for own in self.0.iter().filter(|own| own.name == name) {
                if is_there(own) {
                    return true;
                }
                let is_hidden = own.body > 0 && self.role_at(own, 0) == Role::Hidden;
                for (at, to) in commands(&own.text) {
                    let name = &own.text[at..to];
                    let is_new = !names.contains(&name) && self.0.iter().any(|m| m.name == name);
                    if is_new && !is_in_formula(&own.text[..at]) && !(at < own.body && is_hidden) {
                        names.push(name);
                    }
                }
            }
        }
        false
    }

    /// What happens to a text at its end.
    pub fn role(&self, text: &str) -> Role {
        self.role_in(text, &mut Vec::new())
    }

    fn role_in<'t>(&'t self, text: &'t str, seen: &mut Vec<&'t str>) -> Role {
        let (open, groups) = braces(text);
        let begins = [0].into_iter().chain(open.iter().map(|at| at + 1));
        let ends = open.iter().copied().chain([text.len()]);
        let options = begins.zip(ends).filter_map(|(from, end)| {
            let at = from + open_option(&text[from..end])?;
            Some(role_of_option(&text[..end], at))
        });
        let mut other = options.max().unwrap_or(Role::Shown);
        if is_in_drawing(text, &open) {
            other = other.max(Role::Unsure);
        }
        let mut role = |brace: usize| {
            // Behind other arguments and a space, it can be one more of them.
            let Some((before, number)) = head_of(text, brace, &groups) else {
                return Role::Unsure;
            };
            // What a definition has is no use of it.
            if defining(without_parameters(before)).is_some() {
                return Role::Unsure;
            }
            let Some(name) = last_name(before).map(|from| &before[from..]) else {
                return Role::Shown;
            };
            if self.0.iter().any(|own| own.name == name) {
                return self.role_of(name, number, seen);
            }
            let has_option = text[before.len()..brace].contains('[');
            let is_name = is_name_for(name) && number == 1;
            if is_name && !(name == "\\hyperref" && has_option) {
                Role::Hidden
            } else if text_argument(name) == Some(number) || is_slide(&text[before.len()..]) {
                Role::Shown
            } else {
                Role::Unsure
            }
        };
        let roles = open.into_iter().map(&mut role);
        roles.max().unwrap_or(Role::Shown).max(other)
    }

    /// What a macro does with its argument.
    fn role_of<'t>(&'t self, name: &'t str, number: usize, seen: &mut Vec<&'t str>) -> Role {
        if seen.contains(&name) {
            return Role::Unsure;
        }
        seen.push(name);
        let mut roles = Vec::new();
        for own in self.0.iter().filter(|own| own.name == name) {
            roles.push(match own.arguments.get(number - 1) {
                Some(number) => self.role_of_parameter(own, *number, seen),
                None => Role::Unsure,
            });
        }
        seen.pop();
        same(&roles)
    }

    fn role_of_parameter<'t>(
        &'t self,
        own: &'t Macro,
        number: usize,
        seen: &mut Vec<&'t str>,
    ) -> Role {
        let sign = format!("#{number}");
        let places = own.text.match_indices(&sign);
        let roles = places.map(|(at, _)| match &own.text[..at] {
            before if is_in_formula(before) => Role::Hidden,
            before if before.contains("\\if") => Role::Unsure,
            before => self.role_in(before, seen),
        });
        // It can be both, as in `\ref{#1} (#1)`.
        same(&roles.collect::<Vec<_>>())
    }

    /// What happens to a place in the definition of a macro. Before its text is what
    /// stands for an option that is not there.
    fn role_at(&self, own: &Macro, at: usize) -> Role {
        if at < own.body {
            self.role_of_parameter(own, 1, &mut Vec::new())
        } else if is_in_formula(&own.text[..at]) {
            Role::Hidden
        } else {
            self.role(&own.text[..at])
        }
    }

    /// Where a macro can show a sign or a command outside of its formulas and names.
    fn shown(&self, own: &Macro, what: &str) -> Vec<usize> {
        let text = &own.text;
        let mut found = Vec::new();
        if what.is_empty() {
            return found;
        }
        if what.starts_with('\\') {
            let same = commands(text).filter(|(at, to)| text[*at..*to] == *what);
            found.extend(same.map(|(at, _)| at));
        } else {
            let same = text.match_indices(what).map(|(at, _)| at);
            found.extend(same.filter(|at| !is_escaped(&text[..*at])));
        }
        found.retain(|at| self.role_at(own, *at) != Role::Hidden);
        found
    }

    /// The only place that can have brought this, and that is surely wrong: the file and
    /// the byte there.
    pub fn place(&self, name: &str, what: &str) -> Option<(&str, usize)> {
        let mut all = self.0.iter().filter(|own| own.name == name);
        let own = all.next().filter(|_| all.next().is_none())?;
        let mut places = self.shown(own, what).into_iter();
        let at = places.next().filter(|_| places.next().is_none())?;
        let mut inner = commands(&own.text).map(|(at, to)| &own.text[at..to]);
        let is_only = !inner.any(|inner| inner != name && self.brings(inner, what))
            && at >= own.body
            && self.role_at(own, at) == Role::Shown
            && !own.text[..at].contains("\\if");
        is_only.then_some((&own.file, own.from + at))
    }
}

/// The name of the macro that a command defines before a place, the numbers of its
/// arguments with braces, where its text begins, and where all of it is.
fn definition<'t>(
    text: &'t str,
    user: &str,
    to: usize,
) -> Option<(&'t str, Vec<usize>, usize, Range<usize>)> {
    let skip = |at: usize, signs: &[char]| text.len() - text[at..].trim_start_matches(signs).len();
    let is_same = matches!(user, "\\let" | "\\LetLtxMacro") || user.ends_with("CommandCopy");
    if !is_same && !is_defining(user) {
        return None;
    }
    let at = skip(to, &[' ', '*', '\n', '{']);
    // `\csname` begins a name that nobody can see here.
    let name = command(&text[at..]).filter(|name| *name != "\\csname")?;
    let mut at = skip(at + name.len(), &[' ', '}', '\n', '=']);
    let token = |at: usize| command(&text[at..]).map(|name| at..at + name.len());
    if is_same {
        let at = skip(at, &['{', ' ']);
        return Some((name, Vec::new(), at, token(at)?));
    }
    let group = |at: usize| (at + 2 + end_of_group(&text[at + 1..])).min(text.len());
    if user.ends_with("def") {
        let brace = at + text[at..].find('{')?;
        return Some((name, (1..10).collect(), brace, brace..group(brace)));
    }
    let mut arguments = Vec::new();
    if user.to_ascii_lowercase().ends_with("documentcommand") && text[at..].starts_with('{') {
        // What stands for an option that is not there is in braces of its own.
        let mut depth = 0;
        let kinds = text[at..group(at)].bytes().filter(|sign| {
            depth += i32::from(*sign == b'{') - i32::from(*sign == b'}');
            depth == 1 && sign.is_ascii_alphabetic()
        });
        let kinds = (1..).zip(kinds).filter(|(_, kind)| *kind == b'm');
        arguments.extend(kinds.map(|(number, _)| number));
        at = skip(group(at), &[' ', '\n']);
    }
    let from = at;
    let mut options = 0;
    while text[at..].starts_with('[') {
        let end = at + text[at..].find(']')?;
        if let Ok(count) = text[at + 1..end].trim().parse::<usize>()
            && options == 0
        {
            arguments = (1..=count.min(9)).collect();
        }
        options += 1;
        at = skip(end + 1, &[' ', '\n']);
    }
    if options > 1 {
        arguments.retain(|number| *number > 1);
    }
    if !text[at..].starts_with('{') {
        return Some((name, arguments, at, token(at)?));
    }
    // What stands for an option that is not there can be shown as well.
    Some((name, arguments, at, from..group(at)))
}

/// The macro of the paper that has used something which is not on the line: one with it
/// in its definition, as `uses` tells, or a command behind which there is
/// nothing else that could.
pub(super) fn last_call(
    read: &str,
    around: Option<&Around>,
    uses: impl Fn(&str) -> bool,
    is_wrong: impl Fn(usize) -> bool,
) -> Option<(usize, usize)> {
    let calls = calls(read).collect::<Vec<_>>();
    let is_last = |&&(_, to): &&(usize, usize)| is_call(&read[to..]);
    let is_simple = |&&(_, to): &&(usize, usize)| {
        let behind = read[to..].trim_end();
        behind.is_ascii() && !behind.contains(['\\', '$', ' '])
    };
    let is_user = |&&(from, to): &&(usize, usize)| is_wrong(from) && uses(&read[from..to]);
    let last = calls.iter().rev().filter(is_last);
    let found = { last.clone() }.find(is_user).copied();
    let inside = || {
        let mut calls = calls.iter().copied();
        let mut calls = calls.by_ref().filter(|(from, to)| uses(&read[*from..*to]));
        only(&mut calls, read, last_argument(read)?, around?).filter(|(from, _)| is_wrong(*from))
    };
    let found = found.or_else(inside);
    found.or_else(|| {
        let mut last = last.filter(|call| is_simple(call) && is_wrong(call.0));
        last.next().copied()
    })
}

/// The command that begins a script without braces, such as the one of `x^\sqrt{2}`.
/// Others can stand there: `takes` tells which ones have an argument.
pub(super) fn bare_script(
    read: &str,
    around: Option<&Around>,
    takes: impl Fn(&str) -> bool,
) -> Option<(usize, usize)> {
    let name = |at: usize| command(&read[at..]).unwrap_or_default();
    let places = read.match_indices('\\').map(|(at, _)| at);
    let mut places: Vec<_> = places.map(|at| (at, at + name(at).len())).collect();
    places.retain(|&(at, _)| {
        let before = read[..at].trim_end();
        before
            .strip_suffix(['^', '_'])
            .is_some_and(|text| !is_escaped(text))
    });
    let (last, end) = *places.last()?;
    let found = if is_call(&read[end..]) {
        last
    } else {
        culprit(read, &places, around, |at| takes(name(at)), |_| false)?
    };
    Some((found, found + name(found).len()))
}

/// Whether TeX keeps what is in the arguments of a command until `\maketitle`.
pub(super) fn is_keeping(name: &str) -> bool {
    const PARTS: [&str; 9] = [
        "title",
        "author",
        "date",
        "thanks",
        "institut",
        "affil",
        "address",
        "email",
        "publishers",
    ];
    let small = name.to_ascii_lowercase();
    name != "\\maketitle" && PARTS.iter().any(|part| small.contains(part))
}

/// Whether a command shows what TeX has kept.
pub(super) fn is_showing(name: &str) -> bool {
    name.to_ascii_lowercase().contains("title")
}

/// Which of these places are in an argument that TeX has kept and reads now, such as the
/// one of `\title`. The text is all of what comes before. Nobody knows this if something
/// else there `brings` the same.
pub(super) fn kept(
    text: &str,
    places: impl Iterator<Item = (usize, usize)>,
    around: &Around,
    brings: impl Fn(usize) -> bool,
) -> Option<Vec<usize>> {
    let mut groups = Vec::new();
    let (mut depth, mut first) = (0, 0);
    let mut signs = text.char_indices();
    while let Some((at, sign)) = signs.next() {
        match sign {
            '\\' => drop(signs.next()),
            '{' => {
                first = if depth == 0 { at + 1 } else { first };
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                groups.extend((depth == 0).then_some((first, at)));
            }
            _ => {}
        }
    }
    groups.retain(|(from, _)| {
        // The definition of a macro is no use of what is in it.
        let paragraph = text[..*from].rfind("\n\n").unwrap_or(0);
        let users = users(&text[paragraph..*from]);
        !users.iter().any(|user| is_defining(user))
            && users.last().is_some_and(|user| is_keeping(user))
    });
    let is_doubted =
        |&(from, end): &(usize, usize)| calls(&text[from..end]).any(|(at, _)| brings(from + at));
    if groups.iter().any(is_doubted) {
        return None;
    }
    let is_kept = |&(at, to): &(usize, usize)| {
        let group = groups.partition_point(|(_, end)| *end < to);
        let group = groups.get(group).filter(|(from, _)| *from <= at);
        group.is_some_and(|&(from, end)| {
            let argument = &text[from..end];
            let unread = around.without_copies(argument);
            around.is_at(&unread, argument, at - from, to - from)
        })
    };
    Some(places.filter(is_kept).map(|(at, _)| at).collect())
}

/// A `\verb` in an argument, where TeX has stopped at a sign of its text. A cover hides
/// this in `read`, but not in `written`.
pub(super) fn verb(read: &str, written: &str, sign: &str, around: &Around) -> Option<usize> {
    let argument = last_argument(read)?;
    let begin = |at: usize| {
        let begin = written[..at].rfind("\\verb")?;
        let code = &written[begin + "\\verb".len()..at];
        let code = code.strip_prefix('*').unwrap_or(code);
        let mark = code.chars().next()?;
        (code.matches(mark).count() == 1).then_some(begin)
    };
    let mut places = written
        .match_indices(sign)
        .map(|(at, _)| (at, at + sign.len()))
        .filter(|(at, to)| {
            read.get(*at..*to)
                .is_some_and(|sign| sign.starts_with(HIDDEN))
        })
        .filter(|(at, _)| begin(*at).is_some());
    begin(only(&mut places, written, argument, around)?.0)
}

/// Whether the text behind a command only has its arguments, also as in `\frac12`.
pub(super) fn is_call(behind: &str) -> bool {
    if behind.len() < 3 && behind.chars().all(|letter| letter.is_ascii_digit()) {
        return true;
    }
    let mut depth = 0;
    let mut letters = behind.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '{' | '[' => depth += 1,
            '}' | ']' if depth > 0 => depth -= 1,
            '\\' if depth > 0 => drop(letters.next()),
            '*' | ' ' => {}
            _ if depth > 0 => {}
            _ => return false,
        }
    }
    true
}

/// Whether the text before a sign makes it a character, as in `\&`.
pub(super) fn is_escaped(before: &str) -> bool {
    (before.len() - before.trim_end_matches('\\').len()) % 2 == 1
}

/// Whether an environment has begun in an argument that TeX has read, up to a place.
pub(super) fn is_in_environment(read: &str, at: usize) -> bool {
    let from = last_argument(read).map_or(0, |(from, _)| from);
    let text = read.get(from..at).unwrap_or_default();
    // This one has text in it.
    let text = text.strip_prefix("\\begin{frame}").unwrap_or(text);
    text.matches("\\begin{").count() > text.matches("\\end{").count()
}

/// Whether a row has all its cells before this `&`. Only a formula with rows is read as a
/// whole, so in other tables it is the one where TeX is.
pub(super) fn is_extra_cell(read: &str, at: usize) -> bool {
    if last_argument(read).is_none_or(|(_, end)| at > end) {
        return true;
    }
    let text = &read[..at];
    let begin = text.rfind("\\begin{").map(|from| from + "\\begin{".len());
    let row = |from: usize| &text[from..][text[from..].rfind("\\\\").unwrap_or(0)..];
    begin.is_some_and(|from| {
        let cells = row(from).match_indices('&');
        let cells = cells.filter(|(at, _)| !is_escaped(&row(from)[..*at]));
        let name = text[from..].split('}').next().unwrap_or_default();
        matches!(name, "split" | "cases") && cells.count() == 1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What TeX complains about: the text from there on.
    fn found<'t>(read: &'t str, what: &str, around: (&str, &str)) -> Option<&'t str> {
        let places = read.match_indices(what);
        let places: Vec<_> = places.map(|(at, _)| (at, at + what.len())).collect();
        let around = Around::new(around.0, [around.1]);
        let is_wrong = |at: usize| Macros::default().role(&read[..at]) == Role::Shown;
        let at = culprit(read, &places, Some(&around), is_wrong, |_| false);
        at.map(|at| &read[at..])
    }

    #[test]
    fn what_tex_has_just_read_is_the_one() {
        assert_eq!(found("a_b and c_", "_", ("", "")), Some("_"));
        assert_eq!(found("a_b \\emph{c} \\x", "_", ("", "")), None);
        let read = "\\emph{a_b} and c";
        assert_eq!(found(read, "_", ("c", "")), None);
        assert_eq!(culprit(read, &[(7, 8)], None, |_| true, |_| false), None);
    }

    #[test]
    fn what_is_unread_proves_the_place_in_an_argument() {
        let end = "\\check@icr \\egroup \\fi ";
        let at = |read, before: &str, behind: &str| {
            found(read, "_", (before, &format!("{behind}{end}")))
        };
        let note = "\\emph{See \\ref{a_b} for c_d  and \\cite{e_f}.}";
        assert_eq!(
            at(note, "a} for c_", "d and \\cite {e_f}."),
            Some(&note[note.find("_d").unwrap()..])
        );
        // Nobody has to write a key in another way.
        assert_eq!(at(note, "a_", "b} for c_d and \\cite {e_f}."), None);
        // A macro has the sign.
        assert_eq!(at("\\emph{\\x{} and c_d}", "c_", "d{} and c_d"), None);
        assert_eq!(at("\\emph{\\ref{c_d} \\x}", "c_", "d"), None);
        // Whatever `\x` has, this one is wrong as well.
        assert_eq!(at("\\emph{c_d and \\x}", "c_", "d"), Some("_d and \\x}"));
        let twice = "\\emph{\\textbf{a_b} \\textbf{a_b}}";
        assert_eq!(
            at(twice, "a_", "b\\fi } \\textbf {a_b}"),
            Some(&twice[twice.find('_').unwrap()..])
        );
        assert_eq!(
            at(twice, "a_", "b\\fi }"),
            Some(&twice[twice.rfind('_').unwrap()..])
        );
        // Nobody knows which one, because TeX shows no more.
        assert_eq!(found(twice, "_", ("a_", "b...")), None);
        let copy = "\\section{A b_c}";
        assert_eq!(at(copy, "A b_", "c}\\toc {A b_c}"), Some("_c}"));
        let two = "\\hyperref[a_b]{our a_b}";
        assert_eq!(at(two, "our a_", "b"), Some("_b}"));
    }

    #[test]
    fn a_command_can_have_read_its_arguments() {
        let read = "\\emph{$\\bar{a}$ \\bar{b} \\c}";
        let bar = |behind| found(read, "\\bar", ("", behind));
        assert_eq!(bar("\\relax \\c \\fi "), Some("\\bar{b} \\c}"));
        assert_eq!(bar("{b} \\c \\fi "), Some("\\bar{b} \\c}"));
        assert_eq!(bar("\\relax \\fi "), None);
        assert_eq!(
            bar("{a}$ \\bar {b} \\c \\fi "),
            Some("\\bar{a}$ \\bar{b} \\c}")
        );
    }

    #[test]
    fn a_macro_can_have_the_same() {
        let read = "\\footnote{In \\data{tab:train_set} and train_set.}";
        let places = [read.find('_').unwrap(), read.rfind('_').unwrap()].map(|at| (at, at + 1));
        let around = Around::new("train_", ["set.\\egroup"]);
        let last = |brings: bool| culprit(read, &places, Some(&around), |_| true, |_| brings);
        assert_eq!(last(false), Some(places[1].0));
        assert_eq!(last(true), None);
    }

    #[test]
    fn one_mistake_needs_no_place_in_what_comes_next() {
        let slide = "\\begin{frame}{My train_set}Text \\ref{a_b}.\\end{frame}";
        let around = ("{My train_", "set\\ifnum \\x");
        assert!(found(slide, "_", around).unwrap().starts_with("_set}"));
        assert_eq!(found(slide, "_", ("{My test_", "set\\ifnum \\x")), None);
        let two = "\\begin{frame}{My train_set}Text train_set.\\end{frame}";
        assert_eq!(found(two, "_", around), None);
    }

    #[test]
    fn a_short_end_proves_nothing_where_tex_shows_no_more() {
        let read = "\\footnote{On $\\alpha$. It is $\\alpha$.}";
        assert_eq!(
            found(read, "\\alpha", ("", " It. It is a long tex...")),
            None
        );
        assert!(is_ahead("a. b\u{2}", ".", 0));
        assert!(!is_ahead("a. b\u{2}", ".", ENOUGH));
        assert!(!is_ahead("a. b\u{2}", "", ENOUGH));
        assert!(is_ahead("a. b", ".", ENOUGH));
    }

    #[test]
    fn a_macro_shows_what_is_in_no_formula_and_no_key() {
        let mut macros = Macros::default();
        let text = "\\newcommand{\\key}{Table~\\ref{tab:a_b}} % \\x_1\n\
                    \\newcommand*\\one[1][x]{\\key \\(x_1\\) $$y_2$$ #1 and a_b}\n\
                    \\def\\two#1{\\textbf{\\one}}\n\
                    \\newcommand{\\R}{\\ensuremath{\\mathbb{R}}}\n\
                    \\NewDocumentCommand{\\both}{m o}{c_d \\one}\n\
                    \\let\\same\\two\n";
        macros.learn("a.tex", text);
        assert!(!macros.brings("\\key", "_"));
        macros.learn(
            "b.tex",
            "\\newcommand{\\see}[1]{See~\\nameref{#1}}\\newcommand{\\go}[2][x]{\\see{#2} (#1)}\
             \\newcommand{\\pair}[2]{\\see{#1} #2}\\newcommand{\\twice}[1]{\\see{#1} (#1)}\
             \\NewDocumentCommand\\new{o m m}{#1 \\see{#2} #3}",
        );
        for key in ["\\see{a", "\\go[b]{a", "\\pair{a", "\\new[b]{a", "\\ref{a"] {
            assert_eq!(macros.role(key), Role::Hidden, "{key}");
        }
        for text in [
            "\\pair{b}{a",
            "\\twice{a",
            "\\new{b}{a",
            "\\emph{a",
            "\\see{b} a",
            "\\see{b} {a",
        ] {
            assert_ne!(macros.role(text), Role::Hidden, "{text}");
        }
        assert!(!macros.brings("\\R", "\\mathbb"));
        for name in ["\\one", "\\two", "\\both", "\\same"] {
            assert!(macros.brings(name, "_"), "{name}");
        }
        let at = text.find("_b}\n\\def").unwrap();
        assert_eq!(macros.place("\\one", "_"), Some(("a.tex", at)));
        // It can be in the other one.
        assert_eq!(macros.place("\\both", "_"), None);
    }

    #[test]
    fn a_key_is_never_shown() {
        for key in [
            "\\ref{a",
            "\\gls[x]{a",
            "\\hyperref[a",
            "\\textcolor{a",
            "\\myref{b, a",
        ] {
            assert_eq!(Macros::default().role(key), Role::Hidden, "{key}");
        }
        for text in [
            "\\hyperref[a]{b",
            "\\textcolor{red}{a",
            "\\cite[see a",
            "\\emph{a",
            "\\ref{a} b",
        ] {
            assert_eq!(Macros::default().role(text), Role::Shown, "{text}");
        }
    }

    #[test]
    fn only_what_is_surely_text_is_wrong() {
        let mut macros = Macros::default();
        let text = "\\newcommand{\\tab}[1]{Table~\\ref{tab:#1}}\n\
                    \\newcommand{\\result}[1]{\\tab{train_set} (#1)}\n\
                    \\newcommand{\\var}[1]{\\ensuremath{#1}}\n\
                    \\newcommand{\\value}[1]{\\var{x_1} for #1}\n\
                    \\newcommand{\\both}[1]{\\ref{#1} (#1)}\n\
                    \\newcommand{\\code}{\\texttt{\\detokenize{a_b}}}\n\
                    \\newcommand{\\cond}{\\ifmmode x_1\\else y\\fi}\n";
        macros.learn("a.tex", text);
        for name in ["\\result", "\\value"] {
            assert!(!macros.brings(name, "_"), "{name}");
        }
        assert!(!macros.brings("\\code", "_"));
        assert!(macros.brings("\\cond", "_"));
        assert_eq!(macros.place("\\cond", "_"), None);
        let more = "\\newcommand{\\note}[1]{$x \\text{ (#1)}$}\\NewCommandCopy{\\same}{\\note}\n\
                    \\NewDocumentCommand{\\wrap}{O{default} m}{Result: #2}\n\
                    \\newcommand{\\ds}{\\tab{a_b} ($\\text{c_d}$)}\n";
        macros.learn("b.tex", more);
        assert_eq!(macros.role("\\note{a"), Role::Shown);
        assert_eq!(macros.role("\\wrap{a"), Role::Shown);
        let at = more.find("_d").unwrap();
        assert_eq!(macros.place("\\ds", "_"), Some(("b.tex", at)));
        for text in [
            "\\result{a",
            "\\textbf{\\result{a",
            "\\begin{frame}{a",
            "{\\small a",
        ] {
            assert_eq!(macros.role(text), Role::Shown, "{text}");
        }
        for text in [
            "\\both{a",
            "\\SI{\\textbf{a",
            "\\newcommand{\\x}{a",
            "\\def\\x#1{a",
        ] {
            assert_eq!(macros.role(text), Role::Unsure, "{text}");
        }
        for text in [
            "\\crefrange{a}{a",
            "\\fcolorbox{a}{a",
            "\\colorlet{a}{a",
            "\\cites{a}{a",
        ] {
            assert_eq!(macros.role(text), Role::Unsure, "{text}");
        }
        for text in ["\\var{a", "\\tab{a", "\\textbf{\\tab{a"] {
            assert_eq!(macros.role(text), Role::Hidden, "{text}");
        }
    }

    #[test]
    fn only_some_commands_keep_their_arguments() {
        let around = Around::new("train_", ["set\\egroup"]);
        let find = |text: &str, brings: bool| {
            let places = text.match_indices('_').map(|(at, _)| (at, at + 1));
            let is_shown = |at: usize| Macros::default().role(&text[..at]) == Role::Shown;
            let places = places.filter(|(at, _)| is_shown(*at));
            kept(text, places, &around, |_| brings)
        };
        assert_eq!(find("\\title{On train_set}", false).unwrap().len(), 1);
        assert_eq!(
            find("\\input{train_set}\n\\title{\\x}", false),
            Some(vec![])
        );
        assert_eq!(
            find("\\title{\\x}\\author{\\cite{train_set}}", false),
            Some(vec![])
        );
        assert_eq!(find("\\title{\\x}\\author{train_set}", true), None);
    }

    #[test]
    fn hidden_characters_can_be_any() {
        assert!(fits("a|b_c|d", "a\u{1}\u{1}\u{1}\u{1}\u{1}\u{1}d", 0).is_some());
        assert!(fits("a|b_c|e", "a\u{1}\u{1}\u{1}\u{1}\u{1}\u{1}d", 0).is_none());
        assert_eq!(tokens("a  ##1\n\n\\foo b ^^c3^^a9 é"), "a#1\n\\foob\u{80}");
        assert_eq!(word_before("\\foo bar a"), "ar a");
        assert_eq!(word_before("$x$ big "), " big ");
    }

    #[test]
    fn a_definition_can_have_a_formula() {
        assert!(is_in_formula("}{$"));
        assert!(!is_in_formula("$\\text{a"));
        assert!(is_in_formula("$\\text{a $"));
        assert!(is_in_formula("\\emph{$\\sqrt{"));
        assert!(is_in_formula("}[1]{\\ensuremath{\\bar"));
        assert!(!is_in_formula("}{\\$ $x$ "));
    }

    #[test]
    fn an_argument_can_begin_on_a_line_before() {
        let lines = ["\\emph{old_x}", "\\emph{a_b % c_d", "and", "$x_1$}"];
        let line = |number: u32| {
            lines
                .get(number as usize - 1)
                .map(|line| (*line).to_owned())
        };
        let seen = Seen::new(lines[3], 4, line);
        let at = seen.text.find("_b").unwrap();
        assert_eq!(seen.point(at), (2, 7));
        assert_eq!(Seen::new("a}", 1, line).text, "a}");
        assert_eq!(Seen::new("\\end{center}", 4, line).text, "\\end{center}");
    }

    #[test]
    fn names_in_options_and_drawings_are_never_blamed() {
        let macros = Macros::default();
        for text in [
            "See \\cite[p.~1] {train",
            "\\includegraphics[width=1cm]\n  {train",
            "\\crefrange{sec:a} {train",
            "\\begin{frame}[label=train",
            "\\todo[inline, color=my",
            "\\begin{tikzpicture}\\node (train",
            "\\begin{tikzpicture}\\foreach \\i in {a",
            "\\resizebox{1cm}{!}{\\begin{tikzpicture}[x=1cm]\\node (train",
            "\\tikz \\node (train",
            "\\begin{tcolorbox}[title={A [b] c",
        ] {
            assert_ne!(macros.role(text), Role::Shown, "{text}");
        }
        for text in [
            "\\begin{thm}[For $x_1$ and test",
            "\\section[short",
            "\\item[a",
            "\\cite[p. a",
            "in [0, 1) the train",
            "\\begin{tikzpicture}\\node (a) {the train",
            "\\begin{tikzpicture}\\draw (a) -- (b) node[above] {the \\emph{train",
            "\\begin{tikzpicture}\\node (a) {b};\\end{tikzpicture} the train",
            "\\begin{frame}[label=a]{My train",
        ] {
            assert_eq!(macros.role(text), Role::Shown, "{text}");
        }
    }

    #[test]
    fn what_stands_for_an_option_is_no_text_of_the_macro() {
        let mut macros = Macros::default();
        macros.learn(
            "a.tex",
            "\\newcommand{\\vecof}[2][x_1]{$#1$ for #2}\n\\newcommand{\\tab}[2][tab:a_b]{\\ref{#1} (#2)}\n\\newcommand{\\named}[2][a_b]{#1 and #2}\n\\newcommand{\\range}[1]{\\crefrange{a}{b_c} (#1)}\n\\newcommand{\\boxed}[1]{$x = \\parbox{2cm}{#1}$}",
        );
        for name in ["\\vecof", "\\tab"] {
            assert!(!macros.brings(name, "_"), "{name}");
            assert_eq!(macros.place(name, "_"), None, "{name}");
        }
        assert!(macros.brings("\\named", "_"));
        assert_eq!(macros.place("\\named", "_"), None);
        assert!(macros.brings("\\range", "_"));
        assert!(!macros.shows("\\range", "_"));
        assert_eq!(macros.role("\\boxed{a"), Role::Shown);
    }

    #[test]
    fn a_macro_is_only_named_with_a_reason() {
        let uses = |name: &str| name == "\\R";
        let around = Around::new("", ["set is a \\emph {set}."]);
        let call =
            |read| last_call(read, Some(&around), uses, |_| true).map(|(from, to)| &read[from..to]);
        assert_eq!(call("\\footnote{Here \\R is a \\emph{set}.}"), Some("\\R"));
        assert_eq!(call("\\footnote{Here is a set.}"), None);
        assert_eq!(call("\\R and \\footnote{Here is a set.}"), None);
        assert_eq!(call("a \\\\ \\norm{x}"), Some("\\norm"));
        assert_eq!(call("\\emph{a} b"), None);
    }
}
