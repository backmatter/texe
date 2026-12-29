//! What TeX does not read as text: verbatim parts, code, addresses, and what it
//! skips.
//!
//! A brace or a `$` there says nothing about the text around it, and a `%` begins
//! no comment. So the diagnostics never see it: [`Covers::cover`] puts signs without
//! a meaning in its place. Each has as many bytes as the character that it covers,
//! so all places stay the same.

use super::source::{code, command};

/// Environments whose text TeX does not read as usual.
const VERBATIM: [&str; 22] = [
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
    "alltt",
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
const BEGINNING: [&str; 7] = [
    "\\verbatim",
    "\\Verbatim",
    "\\VerbatimEnvironment",
    "\\lstlisting",
    "\\minted",
    "\\comment",
    "\\alltt",
];

/// Commands that define another one of them, with its name as their argument.
const DEFINING: [&str; 6] = [
    "\\lstnewenvironment",
    "\\DefineVerbatimEnvironment",
    "\\newtcblisting",
    "\\DeclareTCBListing",
    "\\specialcomment",
    "\\excludecomment",
];

/// Commands after which a character such as `|` has code between two of it.
const MARKING: [&str; 3] = [
    "\\MakeShortVerb",
    "\\DefineShortVerb",
    "\\lstMakeShortInline",
];

/// What a paper covers besides that which every paper does.
#[derive(Default)]
pub(super) struct Covers {
    environments: Vec<String>,
    marks: Vec<char>,
}

/// Where the text goes on that is covered at the end of a line.
enum Until {
    /// Such as `\end{verbatim}`.
    End(String),
    /// `\fi`, behind the ends of so many other conditionals.
    Fi(usize),
    /// Nowhere: the document has ended.
    Never,
}

impl Covers {
    /// Learn what a file of the paper defines.
    pub fn learn(&mut self, text: &str) {
        let lines: Vec<_> = text.lines().map(code).collect();
        for (number, line) in lines.iter().enumerate() {
            for (at, _) in line.match_indices('\\') {
                let Some(name) = command(&line[at..]) else {
                    continue;
                };
                let rest = line[at + name.len()..].trim_start_matches('*');
                let (option, rest) = option(rest);
                let argument = rest.trim_start_matches('{');
                if DEFINING.contains(&name) {
                    let found = argument.split('}').next().unwrap_or_default();
                    self.environments.push(found.trim().to_owned());
                } else if matches!(name, "\\newenvironment" | "\\renewenvironment") {
                    // Its text can go on for some lines.
                    let next = lines[number + 1..].iter().take(3).copied();
                    let is_code = std::iter::once(argument).chain(next).any(|line| {
                        let mut places = line.match_indices('\\');
                        places.any(|(at, _)| {
                            command(&line[at..]).is_some_and(|name| BEGINNING.contains(&name))
                        })
                    });
                    let found = argument.split('}').next().filter(|_| is_code);
                    self.environments.extend(found.map(str::to_owned));
                } else if name == "\\newminted" {
                    let language = argument.split('}').next().unwrap_or_default();
                    let own = option.map(str::to_owned);
                    let found = own.unwrap_or_else(|| format!("{language}code"));
                    self.environments.push(format!("{found}*"));
                    self.environments.push(found);
                } else if MARKING.contains(&name) {
                    let mark = argument.trim_start_matches('\\').chars().next();
                    self.marks.extend(mark);
                }
            }
        }
    }

    /// The same text with signs for all that TeX does not read as text.
    pub fn cover(&self, text: &str) -> String {
        let mut to = String::with_capacity(text.len());
        let mut until = None;
        // Whether each open brace is in the argument of a command.
        let mut braces: Vec<bool> = Vec::new();
        let mut from = 0;
        for all in text.split_inclusive('\n') {
            from += all.len();
            let line = all.trim_end_matches(['\n', '\r']);
            if line.trim().is_empty() {
                braces.clear();
            }
            // An empty line there ends no paragraph.
            if line.is_empty() && until.is_some() {
                to.push(sign(1));
            }
            self.line(line, &text[from..], &mut until, &mut braces, &mut to);
            to.push_str(&all[line.len()..]);
        }
        to
    }

    fn line(
        &self,
        line: &str,
        next: &str,
        until: &mut Option<Until>,
        braces: &mut Vec<bool>,
        to: &mut String,
    ) {
        let mut at = 0;
        // Whether a brace here would begin an argument.
        let mut takes = false;
        loop {
            if let Some(end) = until {
                let end = end.find(&line[at..]);
                hide(&line[at..at + end.unwrap_or(line.len() - at)], to);
                let Some(end) = end else { return };
                at += end;
                *until = None;
            }
            let rest = &line[at..];
            let Some(c) = rest.chars().next() else { return };
            let mut length = c.len_utf8();
            match c {
                '%' => {
                    to.push_str(rest);
                    return;
                }
                '\\' => {
                    let name = command(rest).unwrap_or("\\");
                    length = name.len();
                    let behind = &rest[length..];
                    if let ("\\begin" | "\\end", Some((name, argument))) = (name, argument(behind))
                    {
                        length += argument;
                        if rest.starts_with("\\end") {
                            *until = (name == "document").then_some(Until::Never);
                        } else if VERBATIM.contains(&name)
                            || self.environments.iter().any(|other| other == name)
                        {
                            length = rest.len() - option(&rest[length..]).1.len();
                            *until = Some(Until::End(format!("\\end{{{name}}}")));
                        }
                    } else if is_skipping(name, behind)
                        // `\let\ifdraft\iffalse` only gives it another name.
                        && !["\\let", "\\def"].iter().any(|word| line[..at].contains(word))
                        && Until::Fi(0).ends_in(behind, next)
                    {
                        *until = Some(Until::Fi(0));
                    } else if let Some((from, end)) = inline(name, behind)
                        // In an argument, TeX has read the address as text.
                        && (!ADDRESSES.contains(&name) || braces.last() != Some(&true))
                    {
                        to.push_str(&rest[..length + from]);
                        hide(&behind[from..end], to);
                        at += length + end;
                        takes = true;
                        continue;
                    }
                    takes = true;
                }
                '{' => {
                    braces.push(takes || braces.last() == Some(&true));
                    takes = false;
                }
                '}' => {
                    braces.pop();
                    takes = true;
                }
                c if self.marks.contains(&c) => {
                    let end = rest[length..].find(c);
                    let end = end.map_or(rest.len(), |end| length + end + length);
                    hide(&rest[..end], to);
                    at += end;
                    continue;
                }
                ']' | '*' => takes = true,
                c => takes &= c.is_whitespace(),
            }
            to.push_str(&rest[..length]);
            at += length;
        }
    }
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
            Self::Never => return None,
            Self::Fi(open) => open,
        };
        for (at, _) in code(text).match_indices('\\') {
            match command(&text[at..]) {
                Some("\\fi" | "\\else") if *open == 0 => return Some(at),
                Some("\\fi") => *open -= 1,
                // These are no conditionals of TeX.
                Some("\\iff" | "\\ifthenelse") => {}
                Some(name) if name.starts_with("\\if") => *open += 1,
                _ => {}
            }
        }
        None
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
        text = option(text).1;
    }
    if name == "\\mintinline" {
        text = &text[argument(text)?.1..];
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
    let is_mark = !mark.is_alphanumeric() && !mark.is_whitespace() && !matches!(mark, '\\' | '}');
    if !is_mark || is_address && (name, mark) != ("\\path", '|') {
        return None;
    }
    let length = mark.len_utf8();
    let end = text[length..].find(mark);
    let end = end.map_or(text.len(), |end| length + end + length);
    Some((from, from + end))
}

/// An option in brackets, and the text behind it.
fn option(text: &str) -> (Option<&str>, &str) {
    let inside = text.strip_prefix('[');
    match inside.and_then(|rest| rest.split_once(']')) {
        Some((option, rest)) => (Some(option), rest),
        None => (None, text),
    }
}

/// An argument in braces, and how long it is with them.
fn argument(text: &str) -> Option<(&str, usize)> {
    let inside = text.trim_start().strip_prefix('{')?;
    let (argument, rest) = inside.split_once('}')?;
    Some((argument, text.len() - rest.len()))
}

fn hide(text: &str, to: &mut String) {
    to.extend(text.chars().map(|c| sign(c.len_utf8())));
}

/// A sign with so many bytes. None is a letter or a space.
fn sign(bytes: usize) -> char {
    ['\u{1}', '\u{80}', '\u{E000}', '\u{F0000}'][bytes - 1]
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
        let signs = ['\u{1}', '\u{80}', '\u{E000}', '\u{F0000}'];
        covered.replace(signs, "~")
    }

    #[test]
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
            (r"\newcommand\verb{a}", r"\newcommand\verb~~~"),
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
        ] {
            assert_eq!(cover(text), covered, "{text}");
        }
    }

    #[test]
    fn empty_lines_that_are_covered_end_no_paragraph() {
        let text = "\\begin{comment}\n\n\\end{comment}\n\n";
        let covered = Covers::default().cover(text);
        let blank: Vec<_> = covered.lines().map(|line| line.trim().is_empty()).collect();
        assert_eq!(blank, [false, false, false, true]);
    }
}
