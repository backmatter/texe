//! TeX reads an argument as a whole before it looks at what is in it. The place that it
//! names is then behind the argument, and only the text can show which of several
//! things in it is wrong. Without a proof, nothing is.

use super::cover::TAKING;
use super::source::{code, command};

/// Which of these places on a line TeX complains about, by the text up to the point where
/// it is. What it has just read is the one. In an argument, it is the first one that
/// is wrong by itself, because TeX has stopped there.
pub(super) fn culprit(
    read: &str,
    places: &[usize],
    length: usize,
    is_wrong: impl Fn(usize) -> bool,
) -> Option<usize> {
    let behind = |at: usize| read.get(at + length..).unwrap_or_default();
    let last = *places.last()?;
    if behind(last).trim().is_empty() || is_call(behind(last)) && is_wrong(last) {
        return Some(last);
    }
    // A command is wrong wherever TeX reads it, but not a sign.
    let is_sign = !read[last..].starts_with('\\');
    let users = |from: usize, at: usize| {
        let mut users = users(&read[from..at]);
        users.retain(|user| is_sign || is_defining(user));
        users
    };
    let is_key = |from: usize, at: usize| {
        users(from, at).iter().any(|user| is_key(user))
            || read[at..].starts_with('#') && defining(without_parameters(&read[..at])).is_some()
    };
    if let Some((from, _)) = last_argument(read).filter(|(_, end)| last < *end) {
        let inside = places.iter().filter(|at| **at >= from);
        let mut inside = inside.filter(|at| !is_key(from, **at) && is_wrong(**at));
        let first = *inside.next()?;
        // Nobody knows what another command does with its argument.
        let is_clear = || {
            let users = users(from, first);
            users.iter().all(|user| is_of_text(user))
        };
        return (inside.next().is_none() || is_clear()).then_some(first);
    }
    // Without another command, nothing else can say it.
    (!behind(last).contains(['\\', '$']) && !is_key(0, last) && is_wrong(last)).then_some(last)
}

/// The commands in whose arguments the end of a text is, from the outside. One is empty
/// if a brace only begins a group, and one of a definition is that which defines.
pub(super) fn users(text: &str) -> Vec<&str> {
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
    let user = |brace: usize| {
        let mut end = brace;
        let mut before = text[..brace].trim_end_matches([' ', '*', '\n']);
        loop {
            let sign = before.len().checked_sub(1);
            let begin = if before.ends_with(']') {
                before.rfind('[')
            } else {
                let mut groups = groups.iter();
                groups
                    .find(|(_, end)| Some(*end) == sign)
                    .map(|(from, _)| *from)
            };
            let Some(begin) = begin else { break };
            // A group often follows an argument and a space.
            if before.len() < end {
                return "";
            }
            end = begin;
            before = before[..begin].trim_end_matches([' ', '*', '\n']);
        }
        let head = without_parameters(before);
        match last_name(head) {
            Some(from) => defining(head)
                .or_else(|| (head.len() == before.len()).then(|| &head[from..]))
                .unwrap_or_default(),
            None => "",
        }
    };
    open.into_iter().map(user).collect()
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

/// Whether the argument of a command is no text for the page, but a key, the name of a file,
/// a definition or a formula.
fn is_key(user: &str) -> bool {
    const KEYS: [&str; 20] = [
        "\\begin",
        "\\end",
        "\\label",
        "\\input",
        "\\include",
        "\\includegraphics",
        "\\includepdf",
        "\\includestandalone",
        "\\subfile",
        "\\import",
        "\\subimport",
        "\\graphicspath",
        "\\detokenize",
        "\\ensuremath",
        "\\string",
        "\\bibliography",
        "\\addbibresource",
        "\\index",
        "\\url",
        "\\path",
    ];
    let small = user.to_ascii_lowercase();
    KEYS.contains(&user)
        || is_defining(user)
        || small.ends_with("ref") && small != "\\hyperref"
        || small.starts_with("\\gls")
        || small.contains("cite")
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

/// Whether the definition of a command does this with its argument.
pub(super) fn defines_key(definition: &str) -> bool {
    let mut places = definition.match_indices("#1").map(|(at, _)| at);
    places.any(|at| {
        let before = &definition[..at];
        is_in_formula(before) || users(before).iter().any(|user| is_key(user))
    })
}

/// Whether a command surely puts its argument on the page. An empty name is a group.
fn is_of_text(user: &str) -> bool {
    user.is_empty() || TAKING.contains(&user)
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
            let lines = lines.map(|line| code(&line).to_owned() + "\n");
            text.insert_str(0, &lines.collect::<String>());
            (first, count) = (from, count * 2);
        }
        Self { text, first }
    }

    /// The line and the byte there of a place in the text.
    pub fn point(&self, at: usize) -> (u32, usize) {
        let before = &self.text[..at];
        let line = before.rfind('\n').map_or(0, |end| end + 1);
        let number = (self.first..).zip(before.split('\n')).last();
        (number.map_or(self.first, |(number, _)| number), at - line)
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
    let dollars = text.match_indices('$');
    let dollars = dollars.filter(|(at, _)| !is_escaped(&text[..*at]));
    dollars.count() % 2 == 1 || users(text).contains(&"\\ensuremath")
}

/// The macro of the paper that has used something which is not on the line: one with it
/// in its definition, as `uses` tells, or a command behind which there is
/// nothing else that could.
pub(super) fn last_call(
    read: &str,
    uses: impl Fn(&str) -> bool,
    is_wrong: impl Fn(usize) -> bool,
) -> Option<(usize, usize)> {
    let mut calls = Vec::new();
    let mut signs = read.char_indices();
    while let Some((at, sign)) = signs.next() {
        if sign == '\\' {
            let Some(name) = command(&read[at..]) else {
                break;
            };
            // The second character of `\\` begins no command.
            let _ = signs.nth(name.chars().count() - 2);
            // What ends an environment is never what somebody has to repair.
            if name != "\\end" && !users(&read[..at]).iter().any(|user| is_defining(user)) {
                calls.push((at, at + name.len()));
            }
        }
    }
    let is_last = |&&(_, to): &&(usize, usize)| is_call(&read[to..]);
    let is_simple = |&&(_, to): &&(usize, usize)| {
        let behind = read[to..].trim_end();
        behind.is_ascii() && !behind.contains(['\\', '$', ' '])
    };
    let is_user = |&&(from, to): &&(usize, usize)| is_wrong(from) && uses(&read[from..to]);
    let last = calls.iter().rev().filter(is_last);
    let from = last_argument(read);
    let inside = |(at, _): &&(usize, usize)| from.is_some_and(|(from, _)| *at >= from);
    let found = { last.clone() }.find(is_user);
    let found = found.or_else(|| calls.iter().filter(inside).find(is_user));
    let found = found.or_else(|| { last }.find(|call| is_simple(call) && is_wrong(call.0)));
    found.copied()
}

/// The command that begins a script without braces, such as the one of `x^\sqrt{2}`.
/// Others can stand there: `takes` tells which ones have an argument.
pub(super) fn bare_script(read: &str, takes: impl Fn(&str) -> bool) -> Option<(usize, usize)> {
    let name = |at: usize| command(&read[at..]).unwrap_or_default();
    let mut places: Vec<_> = read.match_indices('\\').map(|(at, _)| at).collect();
    places.retain(|&at| {
        let before = read[..at].trim_end();
        before
            .strip_suffix(['^', '_'])
            .is_some_and(|text| !is_escaped(text))
    });
    let last = *places.last()?;
    let length = name(last).len();
    let found = if is_call(&read[last + length..]) {
        last
    } else {
        culprit(read, &places, length, |at| takes(name(at)))?
    };
    Some((found, found + name(found).len()))
}

/// A `\verb` in an argument that TeX has read, where it cannot change how TeX reads its
/// text, if this has one of these signs. A cover hides it in `read`.
pub(super) fn verb(read: &str, written: &str, signs: &[char]) -> Option<usize> {
    let (from, _) = last_argument(read)?;
    let mut places = read.match_indices("\\verb").map(|(at, _)| at);
    places.find(|&at| {
        let has = || {
            let (_, text) = written.get(at..)?.split_at_checked("\\verb".len())?;
            let text = text.strip_prefix('*').unwrap_or(text);
            let mark = text.chars().next().filter(|c| !c.is_alphabetic())?;
            let text = text[mark.len_utf8()..].split(mark).next()?;
            Some(text.contains(signs))
        };
        at >= from && has() == Some(true)
    })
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

    fn found(read: &str, what: &str, is_wrong: impl Fn(usize) -> bool) -> Option<usize> {
        let places: Vec<_> = read.match_indices(what).map(|(at, _)| at).collect();
        culprit(read, &places, what.len(), is_wrong)
    }

    #[test]
    fn in_an_argument_the_first_wrong_one_counts() {
        assert_eq!(found("a_b and c_", "_", |_| false), Some(9));
        assert_eq!(
            found("$a_1$ \\emph{c_d and $e_f$}", "_", |at| at < 15),
            Some(13)
        );
        assert_eq!(found("a_b \\emph{$c_d$}", "_", |at| at < 5), None);
        assert_eq!(found("a_b \\emph{c} \\x", "_", |_| true), None);
        assert_eq!(found("\\begin{a}a & b\\end{a}", "&", |_| true), Some(11));
        assert_eq!(found("\\x[a_b]{c} {d}", "_", |_| true), Some(4));
    }

    #[test]
    fn a_key_is_no_text() {
        fn first<'t>(read: &'t str, what: &str) -> Option<&'t str> {
            found(read, what, |_| true).map(|at| &read[at..])
        }
        let note = "\\footnote{See \\ref{a_b} for c_d.}";
        assert_eq!(first(note, "_"), Some("_d.}"));
        assert_eq!(first("\\emph{\\ref{a_b}}", "_"), None);
        assert_eq!(first("\\emph{\\detokenize{A&B}, C&D}", "&"), Some("&D}"));
        assert_eq!(first("\\emph{\\textbf{a_b}, c_d}", "_"), Some("_b}, c_d}"));
        let defines = "\\emph{\\newcommand{\\x}[1]{a #1} b #2 #3}";
        assert_eq!(first(defines, "#"), Some("#2 #3}"));
        assert_eq!(first("\\emph{\\def\\x#1{a #1} b #2}", "#"), Some("#2}"));
        // Another command can do anything with it.
        assert_eq!(first("\\emph{\\own{a_b}, c_d}", "_"), None);
        assert_eq!(first("\\emph{\\own{a_b}}", "_"), Some("_b}}"));
    }

    #[test]
    fn a_macro_can_have_a_key() {
        assert!(defines_key("}[1]{\\ensuremath{#1}}"));
        assert!(defines_key("}[1]{\\texttt{\\detokenize{#1}}}"));
        assert!(defines_key("}[1]{Figure~\\ref{fig:#1}}"));
        assert!(!defines_key("}[1]{$x$ \\textbf{#1}}"));
        let group = "\\emph{\\ref{a_b} {\\small c_d} and \\x{e_f}}";
        assert_eq!(found(group, "_", |_| true), group.find("_d"));
    }

    #[test]
    fn a_definition_can_have_a_formula() {
        assert!(is_in_formula("}{$"));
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
        let at = found(&seen.text, "_", |_| true).unwrap();
        assert_eq!(seen.point(at), (2, 7));
        assert_eq!(Seen::new("a}", 1, line).text, "a}");
        assert_eq!(Seen::new("\\end{center}", 4, line).text, "\\end{center}");
    }

    #[test]
    fn a_macro_is_only_named_with_a_reason() {
        let uses = |name: &str| name == "\\R";
        let call = |read| last_call(read, uses, |_| true).map(|(from, to)| &read[from..to]);
        assert_eq!(call("\\footnote{Here \\R is a \\emph{set}.}"), Some("\\R"));
        assert_eq!(call("\\footnote{Here is a set.}"), None);
        assert_eq!(call("\\R and \\footnote{Here is a set.}"), None);
        assert_eq!(call("a \\\\ \\norm{x}"), Some("\\norm"));
        assert_eq!(call("\\emph{a} b"), None);
    }
}
