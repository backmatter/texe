//! What TeX does not read as text: verbatim parts, code, addresses, and what it
//! skips.
//!
//! A brace or a `$` there says nothing about the text around it, and a `%` begins
//! no comment. So the diagnostics never see it: [`Covers::cover`] puts signs without
//! a meaning in its place. Each has as many bytes as the character that it covers,
//! so all places stay the same.

use super::source::{code, command};

/// Environments whose text TeX does not read as usual.
const VERBATIM: [&str; 21] = [
    "verbatim",
    "verbatim*",
    "Verbatim",
    "Verbatim*",
    "BVerbatim",
    "LVerbatim",
    "lstlisting",
    "minted",
    "comment",
    "filecontents",
    "filecontents*",
    "luacode",
    "luacode*",
    "tcblisting",
    "Highlighting",
    "boxedverbatim",
    "verbatimtab",
    "asy",
    "pycode",
    "sageblock",
    "sagesilent",
];

/// How an environment of the author begins one of them.
const BEGINNING: [&str; 6] = [
    "\\verbatim",
    "\\Verbatim",
    "\\VerbatimEnvironment",
    "\\lstlisting",
    "\\minted",
    "\\comment",
];

/// Commands that define another one of them, with its name as their argument.
const DEFINING: [&str; 5] = [
    "\\lstnewenvironment",
    "\\DefineVerbatimEnvironment",
    "\\newtcblisting",
    "\\DeclareTCBListing",
    "\\excludecomment",
];

/// Commands after which a character such as `|` has code between two of it.
const MARKING: [&str; 3] = [
    "\\MakeShortVerb",
    "\\DefineShortVerb",
    "\\lstMakeShortInline",
];

/// Commands that end this.
const UNMARKING: [&str; 3] = [
    "\\DeleteShortVerb",
    "\\UndefineShortVerb",
    "\\lstDeleteShortInline",
];

/// Commands whose settings are no text, even if they have a `$` in them, and how many
/// arguments they have at least.
const SETTING: [(&str, usize); 6] = [
    ("\\lstset", 1),
    ("\\lstdefinestyle", 2),
    ("\\lstdefinelanguage", 2),
    ("\\lstnewenvironment", 3),
    ("\\fvset", 1),
    ("\\setminted", 1),
];

/// Commands with such settings as their option, besides those of [`inline`].
const OPTIONS: [&str; 5] = [
    "\\lstinputlisting",
    "\\inputminted",
    "\\mint",
    "\\VerbatimInput",
    "\\verbatiminput",
];

/// Commands with the code of a character, after a backquote.
const CODES: [&str; 7] = [
    "\\catcode",
    "\\lccode",
    "\\uccode",
    "\\sfcode",
    "\\mathcode",
    "\\delcode",
    "\\char",
];

/// Commands that surely read their text before they do anything with it. A `%` in an
/// address there begins a comment. The braces behind others can be a group.
pub(super) const TAKING: [&str; 32] = [
    "\\textbf",
    "\\textit",
    "\\texttt",
    "\\textsc",
    "\\textsf",
    "\\textsl",
    "\\textrm",
    "\\textmd",
    "\\textup",
    "\\textnormal",
    "\\emph",
    "\\underline",
    "\\mbox",
    "\\fbox",
    "\\footnote",
    "\\footnotetext",
    "\\marginpar",
    "\\caption",
    "\\title",
    "\\subtitle",
    "\\author",
    "\\date",
    "\\thanks",
    "\\part",
    "\\chapter",
    "\\section",
    "\\subsection",
    "\\subsubsection",
    "\\paragraph",
    "\\subparagraph",
    "\\textsuperscript",
    "\\textsubscript",
];

/// What a paper covers besides that which every paper does.
#[derive(Default)]
pub(super) struct Covers {
    environments: Vec<String>,
    marks: Vec<char>,
    /// Those of a preamble, which are marks in the other files as well.
    shared: Vec<char>,
    /// Those that are marks only in a part of the paper.
    unmarked: Vec<char>,
}

/// What the lines before have left.
struct State {
    until: Option<Until>,
    /// Whether each open brace surely is in the argument of a command.
    braces: Vec<bool>,
    /// What stands around code from here on.
    marks: Vec<char>,
}

/// Where the text goes on that is covered at the end of a line.
enum Until {
    /// Such as `\end{verbatim}`.
    End(String),
    /// The end of `alltt`, in which commands and braces still work.
    AllTt,
    /// The end of some arguments.
    Groups(Groups),
    /// `\fi`, behind the ends of so many other conditionals.
    Fi(usize),
    /// Nowhere: the document has ended.
    Never,
}

/// The arguments of a command that are covered.
#[derive(Clone, Copy)]
struct Groups {
    /// How many braces are open.
    open: usize,
    /// How many arguments have not ended.
    left: usize,
    /// Whether there can be one more: `\lstdefinelanguage{a}[b]{c}{...}`.
    more: bool,
}

impl Covers {
    /// Learn what a file of the paper defines.
    pub fn learn(&mut self, text: &str) {
        let lines: Vec<_> = text.lines().map(code).collect();
        let loads =
            |line: &&str| line.contains("\\usepackage") || line.contains("\\RequirePackage");
        let mut is_preamble = lines.iter().any(loads);
        for (number, line) in lines.iter().enumerate() {
            is_preamble &= !line.contains("\\begin{document}");
            for (at, name) in commands(line) {
                let rest = line[at + name.len()..].trim_start_matches('*');
                let (option, rest) = option(rest);
                let argument = rest.trim_start_matches('{');
                if DEFINING.contains(&name) {
                    let found = argument.split('}').next().unwrap_or_default();
                    self.environments.push(found.trim().to_owned());
                } else if matches!(name, "\\newenvironment" | "\\renewenvironment") {
                    // Its text can go on for some lines.
                    let next = lines[number + 1..].iter().take(20).copied();
                    let text: Vec<_> = std::iter::once(rest).chain(next).collect();
                    self.environments.extend(code_environment(&text.join("\n")));
                } else if name == "\\newminted" {
                    let language = argument.split('}').next().unwrap_or_default();
                    let own = option.map(str::to_owned);
                    let found = own.unwrap_or_else(|| format!("{language}code"));
                    self.environments.push(format!("{found}*"));
                    self.environments.push(found);
                } else if MARKING.contains(&name) {
                    let mark = mark(rest).map(|(mark, _)| mark);
                    self.marks.extend(mark);
                    self.shared.extend(mark.filter(|_| is_preamble));
                } else if UNMARKING.contains(&name) {
                    self.unmarked.extend(mark(rest).map(|(mark, _)| mark));
                }
            }
        }
    }

    /// The same text with signs for all that TeX does not read as text.
    pub fn cover(&self, text: &str) -> String {
        let mut to = String::with_capacity(text.len());
        // What this text marks itself is a mark only behind that place. With a mark
        // that ends in some file, nobody knows where it is one in the others.
        let mut own = Self::default();
        own.learn(text);
        let elsewhere = |mark: &&char| !own.marks.contains(mark) && !self.unmarked.contains(mark);
        let mut state = State {
            until: None,
            braces: Vec::new(),
            marks: self.shared.iter().filter(elsewhere).copied().collect(),
        };
        let mut from = 0;
        for all in text.split_inclusive('\n') {
            from += all.len();
            let line = all.trim_end_matches(['\n', '\r']);
            if line.trim().is_empty() {
                state.braces.clear();
            }
            // An empty line there ends no paragraph.
            if line.is_empty() && !matches!(state.until, None | Some(Until::AllTt)) {
                to.push(sign(1));
            }
            self.line(line, &text[from..], &mut state, &mut to);
            to.push_str(&all[line.len()..]);
        }
        to
    }

    fn line(&self, line: &str, next: &str, state: &mut State, to: &mut String) {
        let mut at = 0;
        // Whether a brace here surely begins an argument. TeX has read an address in
        // it as text. Behind an argument, as in `\textbf{a} {\small b}`, a brace can
        // begin a group as well.
        let mut takes = false;
        // How many braces are open around the option of a command.
        let mut option_in = None;
        loop {
            if let Some(until) = &mut state.until {
                let end = until.find(&line[at..]);
                let covered = &line[at..at + end.unwrap_or(line.len() - at)];
                match until {
                    Until::AllTt => hide_signs(covered, to),
                    Until::Groups(_) => {
                        let text = code(covered);
                        hide_signs(text, to);
                        to.push_str(&covered[text.len()..]);
                    }
                    _ => hide(covered, to),
                }
                let Some(end) = end else { return };
                at += end;
                state.until = None;
            }
            let rest = &line[at..];
            let Some(c) = rest.chars().next() else { return };
            let length = c.len_utf8();
            match c {
                '%' => {
                    to.push_str(rest);
                    return;
                }
                '\\' => {
                    (at, takes) = self.command(line, at, next, state, to);
                    continue;
                }
                '{' => {
                    let inside = state.braces.last() == Some(&true);
                    state.braces.push(takes || inside);
                    takes = false;
                }
                '}' => {
                    state.braces.pop();
                    takes = false;
                }
                '[' if takes => {
                    option_in = Some(state.braces.len());
                    takes = false;
                }
                ']' => {
                    takes = option_in == Some(state.braces.len());
                    option_in = option_in.filter(|_| !takes);
                }
                c if state.marks.contains(&c) => {
                    let end = rest[length..].find(c);
                    let end = end.map_or(rest.len(), |end| length + end + length);
                    hide(&rest[..end], to);
                    at += end;
                    takes = false;
                    continue;
                }
                '*' => {}
                _ => takes = false,
            }
            to.push_str(&rest[..length]);
            at += length;
        }
    }
    /// Read a command with what belongs to it. Returns the place behind it, and whether
    /// a brace there surely begins an argument.
    fn command(
        &self,
        line: &str,
        at: usize,
        next: &str,
        state: &mut State,
        to: &mut String,
    ) -> (usize, bool) {
        let mut name = command(&line[at..]).unwrap_or("\\");
        // The mark of `\verb@code@` is a letter in packages.
        for verb in ["\\verb", "\\Verb", "\\lstinline"] {
            let behind = line[at..].strip_prefix(verb);
            let code = behind.and_then(|behind| behind.strip_prefix('@'));
            if code.is_some_and(|code| code.contains('@')) {
                name = verb;
            }
        }
        let from = at + name.len();
        let behind = &line[from..];
        if let ("\\begin" | "\\end", Some((environment, length))) = (name, argument(behind)) {
            to.push_str(&line[at..from + length]);
            let begins = name == "\\begin";
            let options = self.environment(environment, begins, &behind[length..], state, to);
            return (from + length + options, false);
        }
        to.push_str(name);
        // `\let\ifdraft\iffalse` only gives it another name.
        let is_named = || {
            let words = ["\\let", "\\def"];
            words.iter().any(|word| line[..at].contains(word))
        };
        let is_mark = MARKING.contains(&name);
        if is_skipping(name, behind) && !is_named() && Until::Fi(0).ends_in(behind, next) {
            state.until = Some(Until::Fi(0));
        } else if let Some(groups) = settings(name, behind, next) {
            state.until = Some(Until::Groups(groups));
        } else if OPTIONS.contains(&name) {
            let end = behind.len() - option(behind.trim_start()).1.len();
            hide_option(&behind[..end], to);
            return (from + end, false);
        } else if is_mark || UNMARKING.contains(&name) {
            if let Some((mark, end)) = mark(behind) {
                state.marks.retain(|other| *other != mark);
                state.marks.extend(is_mark.then_some(mark));
                // The mark itself stands behind the option.
                let option = option(behind.trim_start_matches('*').trim_start()).1.len();
                hide_option(&behind[..behind.len() - option], to);
                to.push_str(&behind[behind.len() - option..end]);
                return (from + end, false);
            }
        } else if CODES.contains(&name) {
            let sign_behind = behind.trim_start().strip_prefix('`');
            if let Some(c) = sign_behind.filter(|c| c.starts_with(is_sign)) {
                let end = behind.len() - c.len();
                to.push_str(&behind[..end]);
                to.push(sign(1));
                return (from + end + 1, false);
            }
        } else if !is_defined(&line[..at]) {
            // In an argument, TeX has read this as text, with its braces and comments.
            let is_read = state.braces.last() == Some(&true);
            let text = if is_read { code(behind) } else { behind };
            if let Some((begin, end)) = inline(name, text) {
                hide_option(&text[..begin], to);
                if is_read {
                    hide_signs(&text[begin..end], to);
                } else {
                    hide(&text[begin..end], to);
                }
                // The `}` of the address comes before the text of the link.
                let is_brace = text[end..].starts_with('}');
                state.braces.extend(is_brace.then_some(true));
                return (from + end, false);
            }
        }
        (from, TAKING.contains(&name))
    }

    /// Read what is behind the beginning or end of an environment. Returns how much of
    /// it that was.
    fn environment(
        &self,
        name: &str,
        begins: bool,
        behind: &str,
        state: &mut State,
        to: &mut String,
    ) -> usize {
        let is_own = || self.environments.iter().any(|other| other == name);
        if !begins {
            // In a brace, it is a part of a definition.
            let is_end = name == "document" && state.braces.is_empty();
            state.until = is_end.then_some(Until::Never);
        } else if name == "alltt" {
            state.until = Some(Until::AllTt);
        } else if VERBATIM.contains(&name) || is_own() {
            state.until = Some(Until::End(format!("\\end{{{name}}}")));
            if let (Some(option), rest) = option(behind) {
                to.push('[');
                hide_values(option, to);
                to.push(']');
                return behind.len() - rest.len();
            }
        }
        0
    }
}

/// The commands on a line, with their places.
fn commands(line: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        at += line[at..].find('\\')?;
        let name = command(&line[at..])?;
        let from = at;
        at += name.len();
        Some((from, name))
    })
}

/// Whether a byte of a line is in the code of a command such as `\verb`, also where
/// TeX has read this as text.
pub(super) fn is_code(line: &str, at: usize) -> bool {
    commands(line).any(|(from, name)| {
        let behind = from + name.len();
        let code = inline(name, &line[behind..]);
        code.is_some_and(|(from, to)| (behind + from..behind + to).contains(&at))
    })
}

/// The name of an environment whose definition begins one with code.
fn code_environment(definition: &str) -> Option<String> {
    let (name, mut rest) = group(definition)?;
    loop {
        let (option, behind) = option(rest.trim_start());
        rest = behind;
        if option.is_none() {
            break;
        }
    }
    let (begin, _) = group(rest)?;
    let is_code = commands(begin).any(|(at, command)| {
        // `\comment{...}` is a command of the author.
        let has_text = command == "\\comment" && begin[at + command.len()..].starts_with('{');
        BEGINNING.contains(&command) && !has_text
    });
    is_code.then(|| name.trim().to_owned())
}

/// The character that a command such as `\MakeShortVerb{\|}` is about, and where the
/// argument ends.
fn mark(rest: &str) -> Option<(char, usize)> {
    let text = option(rest.trim_start_matches('*').trim_start()).1;
    let text = text.trim_start();
    let inside = text.strip_prefix('{').map(str::trim_start);
    let name = inside.unwrap_or(text);
    let name = name.strip_prefix('\\').unwrap_or(name);
    let is_mark = |c: &char| !c.is_whitespace() && !c.is_alphanumeric() && !matches!(c, '{' | '}');
    let mark = name.chars().next().filter(is_mark)?;
    let behind = &name[mark.len_utf8()..];
    let behind = match inside {
        Some(_) => behind.trim_start().strip_prefix('}')?,
        None => behind,
    };
    Some((mark, rest.len() - behind.len()))
}

/// Whether the next command on a line gets its meaning there, or gives it to another
/// one, as in `\let\code\verb`.
fn is_defined(before: &str) -> bool {
    let is_defining = |text: &str| {
        let words = ["\\let", "\\def", "\\newcommand", "\\renewcommand"];
        words.iter().any(|word| text.ends_with(word))
    };
    let text = before.trim_end_matches(['=', ' ', '{', '*']);
    let last = text.rfind('\\').map(|at| text.split_at(at));
    let first = last.filter(|(_, name)| command(name) == Some(name));
    is_defining(text) || first.is_some_and(|(first, _)| is_defining(first.trim_end()))
}

/// Whether TeX skips what is behind a command: `\iffalse`, or `\if0` alone.
fn is_skipping(name: &str, rest: &str) -> bool {
    let zero = rest.trim_start().strip_prefix('0');
    name == "\\iffalse"
        || name == "\\if" && zero.is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

impl Until {
    /// Whether the end is in the rest of a line or in the text behind it.
    fn ends_in(mut self, line: &str, next: &str) -> bool {
        let mut lines = std::iter::once(line).chain(next.lines());
        lines.any(|line| self.find(line).is_some())
    }

    /// Where the covered part ends, if it is in this text.
    fn find(&mut self, text: &str) -> Option<usize> {
        let open = match self {
            Self::End(end) => return text.find(end.as_str()),
            Self::AllTt => return text.find("\\end{alltt}"),
            Self::Never => return None,
            Self::Groups(groups) => return end_of_groups(code(text), groups),
            Self::Fi(open) => open,
        };
        let text = code(text);
        let mut before = "";
        for (at, name) in commands(text) {
            match name {
                "\\fi" | "\\else" if *open == 0 => return Some(at),
                "\\fi" => *open -= 1,
                // The name is new, so it is no conditional yet.
                _ if before == "\\newif" => {}
                _ if is_conditional(name, &text[at + name.len()..]) => *open += 1,
                _ => {}
            }
            before = name;
        }
        None
    }
}

/// The arguments of a command of [`SETTING`], if all of them have an end.
fn settings(name: &str, behind: &str, next: &str) -> Option<Groups> {
    let (_, left) = *SETTING.iter().find(|(other, _)| *other == name)?;
    let groups = Groups {
        open: 0,
        left,
        more: name == "\\lstdefinelanguage",
    };
    // They can begin on the next line.
    let text = code(behind).trim();
    let text = if text.is_empty() { next } else { text };
    let begins = text.trim_start().starts_with(['{', '[']);
    (begins && Until::Groups(groups).ends_in(behind, next)).then_some(groups)
}

/// Where the arguments of a command end. Before each can be an option.
fn end_of_groups(text: &str, groups: &mut Groups) -> Option<usize> {
    let mut escaped = false;
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '{' => groups.open += 1,
            '}' => {
                groups.open = groups.open.saturating_sub(1);
                if groups.open > 0 {
                    continue;
                }
                groups.left = groups.left.saturating_sub(1);
                let more = groups.more && text[at + 1..].trim_start().starts_with(['{', '[']);
                if groups.left == 0 && !more {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether a command needs a `\fi`. Those of packages such as `etoolbox` have their
/// cases in braces.
fn is_conditional(name: &str, rest: &str) -> bool {
    let Some(kind) = name.strip_prefix("\\if") else {
        return false;
    };
    match kind {
        "defined" | "csname" => true,
        "f" | "thenelse" | "undef" | "blank" | "toggle" => false,
        _ => !kind.starts_with("def") && !kind.starts_with("cs") && !rest.starts_with('{'),
    }
}

const ADDRESSES: [&str; 4] = ["\\url", "\\href", "\\nolinkurl", "\\path"];

/// The bytes behind a command such as `\verb` that are no text.
fn inline(name: &str, rest: &str) -> Option<(usize, usize)> {
    let is_address = ADDRESSES.contains(&name);
    if !is_address && !["\\verb", "\\Verb", "\\lstinline", "\\mintinline"].contains(&name) {
        return None;
    }
    let mut text = rest.trim_start_matches('*');
    if name != "\\verb" {
        text = option(text.trim_start()).1.trim_start();
    }
    if name == "\\mintinline" {
        text = text[argument(text)?.1..].trim_start();
    }
    let from = rest.len() - text.len();
    let mark = text.chars().next()?;
    if name != "\\verb" && mark == '{' {
        let mut depth = 0;
        let end = text.char_indices().find(|(_, c)| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            depth == 0
        });
        return end.map(|(end, _)| (from + 1, from + end));
    }
    // A definition can have the bare name of the command, and TikZ has a `\path`
    // with its own text behind it.
    let is_mark = match name {
        "\\path" => "|!+\"/=".contains(mark),
        "\\href" => false,
        "\\url" | "\\nolinkurl" => "|!+\"/@*~$&^_<>-?".contains(mark),
        _ => !mark.is_alphabetic() && !mark.is_whitespace() && !matches!(mark, '\\' | '}'),
    };
    let length = mark.len_utf8();
    let end = text[length..].find(mark);
    if !is_mark || is_address && end.is_none() {
        return None;
    }
    let end = end.map_or(text.len(), |end| length + end + length);
    Some((from, from + end))
}

/// An option in brackets, and the text behind it. A `]` can be in its braces.
fn option(text: &str) -> (Option<&str>, &str) {
    let end = text.starts_with('[').then(|| end_of(&text[1..], ']'));
    match end.flatten() {
        Some(end) => (Some(&text[1..=end]), &text[end + 2..]),
        None => (None, text),
    }
}

/// What is in the braces with which a text begins, and the text behind them.
fn group(text: &str) -> Option<(&str, &str)> {
    let inside = text.trim_start().strip_prefix('{')?;
    let end = end_of(inside, '}')?;
    Some((&inside[..end], &inside[end + 1..]))
}

/// Where a character is that is not in braces.
fn end_of(text: &str, last: char) -> Option<usize> {
    let mut depth = 0;
    let mut escaped = false;
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            c if c == last && depth == 0 => return Some(at),
            '{' => depth += 1,
            '}' if depth == 0 => return None,
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// An argument in braces, and how long it is with them.
fn argument(text: &str) -> Option<(&str, usize)> {
    let inside = text.trim_start().strip_prefix('{')?;
    let (argument, rest) = inside.split_once('}')?;
    Some((argument, text.len() - rest.len()))
}

/// Cover the values of the option in a text, if it has one.
fn hide_option(text: &str, to: &mut String) {
    let from = text.find('[').unwrap_or(text.len());
    to.push_str(&text[..from]);
    if let (Some(option), rest) = option(&text[from..]) {
        to.push('[');
        hide_values(option, to);
        to.push(']');
        to.push_str(rest);
    } else {
        to.push_str(&text[from..]);
    }
}

fn hide(text: &str, to: &mut String) {
    to.extend(text.chars().map(|c| sign(c.len_utf8())));
}

/// Hide only the characters that are no commands in `alltt`.
fn hide_signs(text: &str, to: &mut String) {
    to.extend(text.chars().map(|c| if is_sign(c) { sign(1) } else { c }));
}

fn is_sign(c: char) -> bool {
    matches!(c, '$' | '%' | '&' | '#' | '^' | '_' | '~')
}

/// Hide the signs in the options of code, but not those in its caption, which is text.
fn hide_values(options: &str, to: &mut String) {
    let mut rest = options;
    while !rest.is_empty() {
        let end = end_of(rest, ',').map_or(rest.len(), |end| end + 1);
        let (one, behind) = rest.split_at(end);
        match one.split('=').next().unwrap_or_default().trim() {
            "caption" | "title" => to.push_str(one),
            _ => hide_signs(one, to),
        }
        rest = behind;
    }
}

/// The signs by their bytes. None is a letter or a space.
const SIGNS: [char; 4] = ['\u{1}', '\u{80}', '\u{E000}', '\u{F0000}'];

fn sign(bytes: usize) -> char {
    SIGNS[bytes - 1]
}

#[cfg(test)]
mod tests {
    use super::Covers;

    /// The text with `~` for each character that is covered.
    fn cover(text: &str) -> String {
        let mut covers = Covers::default();
        covers.learn(text);
        let covered = covers.cover(text);
        assert_eq!(covered.len(), text.len());
        for (one, other) in text.char_indices().zip(covered.char_indices()) {
            assert_eq!(one.0, other.0);
        }
        covered.replace(super::SIGNS, "~")
    }

    #[test]
    #[allow(clippy::too_many_lines)] // One example after the other.
    fn what_tex_does_not_read_is_covered() {
        for (text, covered) in [
            (r"a \verb|{%| {b}", r"a \verb~~~~ {b}"),
            (r"\verb*§a§ {", r"\verb*~~~ {"),
            (r"\verb{a{ }", r"\verb~~~ }"),
            (r"\verb|open", r"\verb~~~~~"),
            (r"\lstinline{a{$}b} $", r"\lstinline{~~~~~} $"),
            (r"\lstinline[a=b]!$! $", r"\lstinline[a=b]~~~ $"),
            (r"\mintinline{py}|$| $", r"\mintinline{py}~~~ $"),
            (r"\url{a%20_b} % c", r"\url{~~~~~~} % c"),
            (r"\href{a%b}{a_b}", r"\href{~~~}{a_b}"),
            // Here the `%` hides the braces.
            (r"\footnote{\url{a%b}}", r"\footnote{\url{a%b}}"),
            (r"{\small \url{a%b}}", r"{\small \url{~~~}}"),
            (r"\newcommand\verb{a}", r"\newcommand\verb{a}"),
            (r"% \verb|a|", r"% \verb|a|"),
            (
                r"\begin{verbatim}1%\end{verbatim} {",
                r"\begin{verbatim}~~\end{verbatim} {",
            ),
            (
                "\\begin{minted}[a]{c}\n$é\n x\n\\end{minted} $",
                "\\begin{minted}[a]~~~\n~~\n~~\n\\end{minted} $",
            ),
            (
                "\\iffalse {\n\\ifx a\\fi $ \\iff\n\\fi $",
                "\\iffalse~~\n~~~~~~~~~~~~~~~~\n\\fi $",
            ),
            (r"\iffalse $ \else a\fi", r"\iffalse~~~\else a\fi"),
            ("\\if0\n$\n\\fi $", "\\if~\n~\n\\fi $"),
            (r"\if0\a $\fi", r"\if0\a $\fi"),
            (
                "\\let\\ifa\\iffalse\n$\\ifa a\\fi",
                "\\let\\ifa\\iffalse\n$\\ifa a\\fi",
            ),
            // Without its end, nobody knows what the author wants to skip.
            ("\\iffalse {\n$", "\\iffalse {\n$"),
            (
                r"\path[->](a) edge node{$x$} (b)",
                r"\path[->](a) edge node{$x$} (b)",
            ),
            (r"\path|a_b| \path{a_b}", r"\path~~~~~ \path{~~~}"),
            (
                "\\newenvironment{own}\n{\\Verbatim}{}\n\\begin{own}$\\end{own}",
                "\\newenvironment{own}\n{\\Verbatim}{}\n\\begin{own}~\\end{own}",
            ),
            (
                "\\newenvironment{own}{\\small}{}\n\\begin{own}$\\end{own}",
                "\\newenvironment{own}{\\small}{}\n\\begin{own}$\\end{own}",
            ),
            ("\\end{document} {\n}", "\\end{document}~~\n~"),
            (
                "\\lstnewenvironment{code}{}{}\n\\begin{code}$\\end{code}",
                "\\lstnewenvironment{code}{}{}\n\\begin{code}~\\end{code}",
            ),
            ("\\MakeShortVerb{\\|}\n|$| $", "\\MakeShortVerb{\\|}\n~~~ $"),
            (
                "$|$ \\MakeShortVerb\\| |$| \\DeleteShortVerb\\| $|$",
                "$|$ \\MakeShortVerb\\| ~~~ \\DeleteShortVerb\\| $|$",
            ),
            // These braces can be groups, and then the `%` is a part of the address.
            (r"\textbf{a} {\url{b%c}}", r"\textbf{a} {\url{~~~}}"),
            (r"\begin{a}{\url{b%c}}", r"\begin{a}{\url{~~~}}"),
            (r"\item{\url{b%c}}", r"\item{\url{~~~}}"),
            (r"\a[b]{\url{b%c}}", r"\a[b]{\url{~~~}}"),
            (r"\section[b]{\url{b%c}}", r"\section[b]{\url{b%c}}"),
            (r"\emph{\url{b$c} \url{b%c}}", r"\emph{\url{b~c} \url{b%c}}"),
            (
                "\\MakeShortVerb \\|\n$a +b$ |$| \\DeleteShortVerb { \\| } $|$",
                "\\MakeShortVerb \\|\n$a +b$ ~~~ \\DeleteShortVerb { \\| } $|$",
            ),
            (
                "\\lstMakeShortInline[a=b] |$a +b$ |$|",
                "\\lstMakeShortInline[a=b] |$a +b$ ~~~",
            ),
            (
                "\\begin{lstlisting}[a={$,&}, caption={a_b}, c=$]\n$\\end{lstlisting}",
                "\\begin{lstlisting}[a={~,~}, caption={a_b}, c=~]\n~\\end{lstlisting}",
            ),
            (r"\lstinline[a=b] |a $b| $", r"\lstinline[a=b] ~~~~~~ $"),
            (r"\lstinline {a$} $", r"\lstinline {~~} $"),
            (r"\url|a%$| \url {a%b} $", r"\url~~~~~ \url {~~~} $"),
            (r"\let\address\url $a$", r"\let\address\url $a$"),
            (r"\def\url#1{$#1$}", r"\def\url#1{$#1$}"),
            (
                "\\lstset{a=$, % {\n  b={{$}{a}}} $",
                "\\lstset{a=~, % {\n  b={{~}{a}}} $",
            ),
            (r"\lstdefinestyle{a}{b=$} $", r"\lstdefinestyle{a}{b=~} $"),
            (r"\catcode`$=12 \char`\$ $", r"\catcode`~=12 \char`\$ $"),
            (
                "\\specialcomment{note}{a}{b}\n\\begin{note}$\\end{note}",
                "\\specialcomment{note}{a}{b}\n\\begin{note}$\\end{note}",
            ),
            (
                "\\begin{lstlisting}[a={b[0]}]\n{\n\\end{lstlisting} {",
                "\\begin{lstlisting}[a={b[0]}]\n~\n\\end{lstlisting} {",
            ),
            (
                "\\begin{alltt}\n\\a{b}_$%\n\n\\end{alltt} $",
                "\\begin{alltt}\n\\a{b}~~~\n\n\\end{alltt} $",
            ),
            (
                "\\newenvironment{own}{\\small}{}\n\\newcommand{\\comment}[1]{}\n\\begin{own}$",
                "\\newenvironment{own}{\\small}{}\n\\newcommand{\\comment}[1]{}\n\\begin{own}$",
            ),
            (
                r"\iffalse \iftoggle{a}{b}{c}\newif\ifa \\fi\fi $",
                r"\iffalse~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~\fi $",
            ),
            (
                r"\newcommand\x{\end{document}} $",
                r"\newcommand\x{\end{document}} $",
            ),
        ] {
            assert_eq!(cover(text), covered, "{text}");
        }
    }

    #[test]
    fn a_mark_of_a_preamble_is_one_in_the_other_files() {
        let marks = "\\MakeShortVerb{\\|}";
        let mut covers = Covers::default();
        covers.learn(&format!("{marks} |$|"));
        assert_eq!(covers.cover("$|$"), "$|$");
        covers.learn(&format!("\\usepackage{{shortvrb}}\n{marks}"));
        assert_eq!(covers.cover("|$|"), "\u{1}\u{1}\u{1}");
    }

    #[test]
    fn empty_lines_that_are_covered_end_no_paragraph() {
        let text = "\\begin{comment}\n\n\\end{comment}\n\n";
        let covered = Covers::default().cover(text);
        let blank: Vec<_> = covered.lines().map(|line| line.trim().is_empty()).collect();
        assert_eq!(blank, [false, false, false, true]);
    }
}
