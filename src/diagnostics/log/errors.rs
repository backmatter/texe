//! What stopped TeX.

use super::{Files, between, continuation, file_and_line, sentence, unwrap_log};
use crate::diagnostics::{Diagnostic, Paper, Span, packages};

/// An error as the log has it.
#[derive(Debug, Default)]
struct Fact {
    text: String,
    /// The file as TeX names it.
    file: Option<String>,
    line: Option<u32>,
    /// The first line of the context up to where TeX was, which can be in a
    /// macro, such as `\R ->\mathbbb`.
    first: String,
    /// The same for the line of the source.
    source: Option<String>,
    /// The file of the paper that TeX was in, by the parentheses of the log.
    inside: String,
}

/// Where an error is in the paper.
struct Point {
    file: String,
    line: u32,
    /// How far TeX had read the line, in bytes.
    end: Option<usize>,
}

/// The errors of an engine that has failed, at least one.
pub(crate) fn errors(paper: &Paper<'_>, log: &str, stdout: &str, stderr: &str) -> Vec<Diagnostic> {
    let log = unwrap_log(log);
    let mut list = Vec::new();
    let mut files = Files::new(paper);
    for fact in facts(&log, &mut files) {
        super::add(&mut list, explain(paper, &fact));
    }
    if list.is_empty() {
        let words = |text: &str| {
            let mut lines = text.lines().map(str::trim);
            let line = lines.rfind(|line| !line.is_empty() && !line.starts_with("This is "));
            line.map(str::to_string)
        };
        let text = words(stderr).or_else(|| words(stdout));
        let text = text.or_else(|| words(&log)).unwrap_or_default();
        let found = of_the_system(&text).unwrap_or_else(|| {
            let message = match &*text {
                "" => "the engine stopped without saying why".to_string(),
                text => format!("the engine stopped: {}", sentence(text)),
            };
            let help = "run `texe build --verbose` to see all that the engine says";
            Diagnostic::error("engine", message).help(help)
        });
        list.push(found);
    }
    list
}

fn facts(log: &str, files: &mut Files<'_>) -> Vec<Fact> {
    let lines = log.lines().collect::<Vec<_>>();
    let mut facts: Vec<Fact> = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let Some((mut fact, mut next)) = begin(&lines, index) else {
            files.read(lines[index]);
            index += 1;
            continue;
        };
        fact.inside = files.current().to_string();
        // Behind the message come advice and the context, each up to a pair of
        // lines that show how far TeX has read.
        let mut context = Vec::new();
        while let Some(line) = lines.get(next) {
            if let Some((number, text)) = source_line(line) {
                fact.line = fact.line.or(Some(number));
                fact.source = Some(text.to_string());
                next += 2;
                break;
            }
            if begin(&lines, next).is_some() || line.starts_with("Here is how much") {
                break;
            }
            context.push(*line);
            next += 1;
            if context.len() > 60 {
                break;
            }
        }
        if let Some(first) = context
            .iter()
            .find(|line| line.starts_with('<') || line.starts_with('\\') && line.contains("->"))
        {
            fact.first = (*first).to_string();
        }
        index = next.max(index + 1);
        // Nobody answers a question about a missing file, and so TeX stops.
        let stopped = fact.text.starts_with("Emergency stop");
        if let Some(cause) = facts.last_mut().filter(|_| stopped) {
            cause.line = cause.line.or(fact.line);
            cause.file = cause.file.take().or(fact.file);
        } else if !stopped || facts.is_empty() {
            facts.push(fact);
        }
    }
    facts
}

/// The beginning of an error, and the line after its message.
fn begin(lines: &[&str], index: usize) -> Option<(Fact, usize)> {
    let line = lines[index];
    if line.contains("==>") {
        return None;
    }
    let (file, number, text) = if let Some(text) = line.strip_prefix('!') {
        (None, None, text.trim())
    } else {
        let (file, number, text) = file_and_line(line)?;
        let remark = [" Warning:", " Info:"];
        if remark.iter().any(|word| text.contains(word)) || text.is_empty() {
            return None;
        }
        (Some(file.to_string()), Some(number), text)
    };
    let mut text = text.to_string();
    let mut next = index + 1;
    // Only LaTeX and packages have messages of more than one line.
    if text.contains(" Error:") {
        while let Some(line) = lines.get(next).filter(|line| {
            let advice = ["See the ", "Type ", "For immediate help"];
            !line.trim().is_empty()
                && source_line(line).is_none()
                && !advice.iter().any(|start| line.starts_with(start))
        }) {
            text.push(' ');
            text.push_str(continuation(line).unwrap_or(line.trim()));
            next += 1;
        }
    } else if text.starts_with("Emergency stop")
        && let Some(reason) = lines[next..]
            .iter()
            .take(8)
            .find(|line| line.starts_with("*** ("))
        && reason.contains("no legal \\end found")
    {
        text = reason.trim_matches(['*', ' ', '(', ')']).to_string();
    }
    let fact = Fact {
        text,
        file,
        line: number,
        ..Fact::default()
    };
    Some((fact, next))
}

/// `l.4 Let $x \in \R`.
fn source_line(line: &str) -> Option<(u32, &str)> {
    let rest = line.strip_prefix("l.")?;
    let digits = rest.find(|letter: char| !letter.is_ascii_digit());
    let (number, text) = rest.split_at(digits.unwrap_or(rest.len()));
    Some((number.parse().ok()?, text.strip_prefix(' ').unwrap_or(text)))
}

/// How far TeX has read a line, from the part of it that the log shows.
fn read_up_to(line: &str, shown: &str) -> Option<usize> {
    if let Some(end) = shown.strip_prefix("...") {
        let mut found = line.match_indices(end);
        let (from, _) = found.next().filter(|_| !end.is_empty())?;
        return found.next().is_none().then_some(from + end.len());
    }
    let shown = shown.trim_end_matches("^^M");
    line.starts_with(shown).then_some(shown.len())
}

fn explain(paper: &Paper<'_>, fact: &Fact) -> Diagnostic {
    let named = fact.file.as_deref();
    let own = match named {
        Some(name) => paper.own(name),
        None => Some(fact.inside.clone()),
    };
    // Without a line, TeX is at the end of the file.
    let end = own.as_ref().filter(|_| named.is_none());
    let line = fact.line.or_else(|| end.map(|file| paper.last_line(file)));
    let mut notes = Vec::new();
    let point = if let (Some(file), Some(line)) = (own, line) {
        let shown = fact.source.as_deref();
        let end = shown.and_then(|shown| read_up_to(&paper.line(&file, line)?, shown));
        Some(Point { file, line, end })
    } else {
        // The place in a package tells an author little. The line that loads
        // the package is in the paper.
        let (name, line) = (named.unwrap_or_default(), fact.line.unwrap_or(0));
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
        if !name.is_empty() {
            notes.push(format!("found while reading {name}:{line}"));
        }
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let load = paper.before(&fact.inside, u32::MAX, stem);
        load.map(|span| Point {
            file: span.file,
            line: span.line,
            end: None,
        })
    };
    let words = Words {
        paper,
        fact,
        point: point.as_ref(),
    };
    let mut found = words.explain();
    if found.file.is_none()
        && let Some(point) = &point
    {
        found = found.at(paper.whole(&point.file, point.line), "");
        (found.file, found.line) = (Some(point.file.clone()), Some(point.line));
    }
    found.notes.extend(notes);
    found.tex = Some(fact.text.clone());
    found
}

/// Mistakes that are not in the paper.
fn of_the_system(text: &str) -> Option<Diagnostic> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("minted executable is unavailable or disabled") {
        return Some(
            Diagnostic::error(
                "external-command-unavailable",
                "`minted` cannot run the program that colors its code",
            )
            .help(
                "`minted` runs a program of its own: allow this with `shell_escape = true` under \
                 `[toolchain]` in texe.toml if you trust the document, and check that the \
                 program is installed",
            ),
        );
    }
    if ["shell escape", "shell-escape", "write18"]
        .iter()
        .any(|word| lower.contains(word))
    {
        return Some(
            Diagnostic::error(
                "shell-escape-blocked",
                "the document asks TeX to run another program, which texe does not allow",
            )
            .help(
                "read what the document runs, and set `shell_escape = true` under `[toolchain]` \
                 in texe.toml only if you trust it",
            ),
        );
    }
    if lower.contains("permission denied") {
        return Some(
            Diagnostic::error("file-access", sentence(text))
                .help("check who may read and write the file"),
        );
    }
    if lower.contains("no space left") || lower.contains("disk full") {
        return Some(
            Diagnostic::error("disk-full", "there is no free space on the disk")
                .help("free some space, such as with `texe storage`, and build again"),
        );
    }
    None
}

struct Words<'a> {
    paper: &'a Paper<'a>,
    fact: &'a Fact,
    point: Option<&'a Point>,
}

impl Words<'_> {
    fn explain(&self) -> Diagnostic {
        let text = &*self.fact.text;
        if let Some(found) = of_the_system(text) {
            return found;
        }
        if let Some((head, said)) = text.split_once(" Error:") {
            let said = said.trim();
            let mut head = head.split_whitespace();
            let kinds = ["Package", "Class", "Module"];
            let package = head.any(|word| kinds.contains(&word)).then(|| head.next());
            let package = package.flatten();
            if let Some(found) = self.of_latex(said) {
                return found;
            }
            return match package {
                Some("fontspec") if said.contains("requires either XeTeX or LuaTeX") => {
                    Diagnostic::error("package-error", "`fontspec` does not work with pdfLaTeX")
                        .help(
                            "write `engine = \"lualatex\"` or `engine = \"xelatex\"` under \
                             `[toolchain]` in texe.toml, or remove the package",
                        )
                }
                Some(package) if let Some(found) = self.of_package(package, said) => found,
                Some(package) => {
                    Diagnostic::error("package-error", format!("{package}: {}", sentence(said)))
                }
                None => Diagnostic::error("latex-error", sentence(said)),
            };
        }
        self.of_tex(text)
            .unwrap_or_else(|| Diagnostic::error("latex-error", sentence(text)))
    }

    /// The last place of something up to where TeX was.
    fn back(&self, what: &str) -> Option<Span> {
        let point = self.point?;
        let here = self.paper.line(&point.file, point.line);
        let is_here = here.is_some_and(|line| super::super::source::code(&line).contains(what));
        let here = is_here.then(|| {
            let end = point.end;
            self.paper.on_line(&point.file, point.line, what, end)
        });
        here.flatten()
            .or_else(|| self.paper.before(&point.file, point.line, what))
    }

    /// The last command that TeX has read on the line.
    fn last_command(&self) -> Option<Span> {
        let point = self.point?;
        let line = self.paper.line(&point.file, point.line)?;
        let read = line.get(..point.end?)?.trim_end();
        let from = read.rfind('\\')?;
        let name = command(&read[from..])?;
        self.paper
            .on_line(&point.file, point.line, name, Some(from + name.len()))
    }

    #[allow(clippy::too_many_lines)] // One mistake after the other.
    fn of_tex(&self, text: &str) -> Option<Diagnostic> {
        let user = |before: &str| command(&text[text.find(before)? + before.len()..]);
        Some(if text.starts_with("Undefined control sequence") {
            self.undefined()
        } else if text.starts_with("Missing $ inserted") {
            self.math()
        } else if text.starts_with("Double su") {
            let kind = if text.contains("superscript") {
                ("superscript", "^")
            } else {
                ("subscript", "_")
            };
            Diagnostic::error(
                "double-script",
                format!("two {}s follow the same symbol", kind.0),
            )
            .at(self.back(kind.1), format!("a second {}", kind.0))
            .help("use braces to say what belongs together: `x_{a_b}` or `{x_a}_b`")
        } else if text.starts_with("Extra alignment tab") {
            Diagnostic::error(
                "too-many-columns",
                "this row has more cells than the table has columns",
            )
            .at(self.back("&"), "a cell too many begins here")
            .help(
                "remove an `&`, add a column where the table begins, or end the row before with \
                 `\\\\`; write `\\&` for the character itself",
            )
        } else if text.starts_with("Misplaced alignment tab") {
            let here = self.back("&");
            Diagnostic::error(
                "misplaced-ampersand",
                "`&` only works in a table or a matrix",
            )
            .at(here.clone(), "no table is open here")
            .help("write `\\&` for the character itself")
            .fix("show the character", here, "\\&")
        } else if text.starts_with("Misplaced \\") {
            let rules = [
                "\\hline",
                "\\toprule",
                "\\midrule",
                "\\bottomrule",
                "\\cline",
            ];
            let rule = rules.iter().find_map(|name| {
                let point = self.point?;
                let span = self
                    .paper
                    .on_line(&point.file, point.line, name, point.end)?;
                Some((*name, span))
            });
            let (name, span) = rule?;
            Diagnostic::error(
                "misplaced-table-command",
                format!("`{name}` must come directly after the end of a row"),
            )
            .at(Some(span), "the row before has not ended")
            .help("end the row before with `\\\\`")
        } else if text.contains("macro parameter character #") {
            let here = self.back("#");
            Diagnostic::error(
                "misplaced-parameter",
                "`#` only works in the definition of a command",
            )
            .at(here.clone(), "no definition is open here")
            .help("write `\\#` for the character itself")
            .fix("show the character", here, "\\#")
        } else if text.starts_with("Paragraph ended before ")
            || text.starts_with("File ended while scanning ")
        {
            let user = user("before ").or_else(|| user("of "));
            self.unclosed(user, text.starts_with("Paragraph"))
        } else if text.starts_with("Too many }'s") {
            Diagnostic::error("unmatched-brace", "this `}` closes nothing")
                .at(self.back("}"), "there is no `{` before it")
                .help("remove the `}`, or add the missing `{`")
        } else if text.starts_with("Extra }, or forgotten") || text.starts_with("Missing } ") {
            Diagnostic::error(
                "mismatched-group",
                "a group ends that has not begun, or another one is still open",
            )
            .help(
                "look for a missing or extra `{`, `}`, `$`, `\\begin` or `\\end` before this place",
            )
        } else if text.starts_with("Missing number") {
            Diagnostic::error("not-a-number", "expected a number or a length")
                .at(self.last_command(), "")
        } else if text.starts_with("Illegal unit") {
            Diagnostic::error("not-a-number", "a length has no unit")
                .at(self.last_command(), "")
                .help(
                    "write a unit after the number: `pt`, `mm`, `cm`, `in`, `em`, `ex`, or a \
                     length such as `\\textwidth`",
                )
        } else if text.starts_with("Missing delimiter") {
            Diagnostic::error(
                "missing-delimiter",
                "a delimiter must follow `\\left`, `\\right` or `\\big`",
            )
            .help("write one such as `(`, `]`, `\\{` or `|`, or `.` for an invisible one")
        } else if text.starts_with("Extra \\right") || text.starts_with("Missing \\right") {
            Diagnostic::error(
                "unmatched-delimiter",
                "`\\left` and `\\right` do not belong together",
            )
            .help("every `\\left` needs a `\\right`; use `\\right.` if nothing should show")
        } else if text.starts_with("Display math should end with $$") {
            Diagnostic::error(
                "unclosed-math",
                "a displayed formula ends with only one `$`",
            )
            .at(self.back("$$"), "it begins with `$$`")
            .help("write `\\[` before the formula and `\\]` after it")
        } else if text.starts_with("Use of ") {
            let name = user("Use of ").unwrap_or("a command");
            Diagnostic::error(
                "wrong-argument",
                format!("`{name}` is used in a form that it does not know"),
            )
            .at(self.back(name), "")
            .help("compare the arguments with the definition or the manual of the command")
        } else if text.starts_with("TeX capacity exceeded") {
            Diagnostic::error("runaway-document", "the document never ends")
                .note(sentence(text))
                .help(
                    "look for a command or a file that uses itself, such as \
                     `\\newcommand{\\a}{\\a}`",
                )
        } else if text.starts_with("Incomplete \\if") {
            let conditional = user("Incomplete ").unwrap_or("\\if");
            let line = text.split("line ").nth(1);
            let line = line.and_then(|line| line.trim_end_matches('.').parse().ok());
            let begin = line
                .zip(self.point)
                .and_then(|(line, at)| self.paper.on_line(&at.file, line, conditional, None));
            Diagnostic::error(
                "unclosed-conditional",
                format!("`{conditional}` has no matching `\\fi`"),
            )
            .at(begin, "TeX skips everything after this")
            .help("add the missing `\\fi`")
        } else if text.contains("no legal \\end found") {
            Diagnostic::error(
                "missing-end-document",
                "the document ends without `\\end{document}`",
            )
            .help("add `\\end{document}` as the last line, and look for an open `{` before it")
        } else if let Some(name) = between(text, "find file `", "'") {
            self.missing_file(name)
        } else if let Some(name) = between(text, "write on file `", ".aux'")
            && let found = missing_include(self.paper, &format!("{name}.tex"))
            && found.file.is_some()
        {
            // `\include` opens the auxiliary file first. It cannot if the
            // directory is missing too.
            found
        } else if text.starts_with("Font ") && text.contains("not loadable") {
            let name = between(text, "=", " at ").or(between(text, "=", " not "))?;
            self.missing_font(name)
        } else {
            return None;
        })
    }

    #[allow(clippy::too_many_lines)] // One mistake after the other.
    fn of_latex(&self, text: &str) -> Option<Diagnostic> {
        Some(
            if text.starts_with("File `") && text.contains("not found") {
                self.missing_file(between(text, "`", "'")?)
            } else if text.starts_with("Undefined control sequence") {
                self.undefined()
            } else if let Some(end) = between(text, "ended by \\end{", "}") {
                self.other_end(text, end)
            } else if let Some(name) = between(text, "Environment ", " undefined") {
                self.environment(name)
            } else if let Some(rest) = text.split_once("Unicode character ").map(|(_, rest)| rest) {
                // `α (U+03B1)`, or without the character in an old format.
                let letter = rest.chars().next().unwrap_or_default();
                let point = between(rest, "(", ")").unwrap_or_default();
                Diagnostic::error(
                    "unsupported-character",
                    format!("the font of the document has no character `{letter}` ({point})"),
                )
                .at(self.back(&letter.to_string()), "this character")
                .help(
                    "use the engine `lualatex` or `xelatex` with a font that has it, or a package \
                 for its language; `\\DeclareUnicodeCharacter` gives a single one a meaning",
                )
            } else if text.starts_with("Missing \\begin{document}") {
                Diagnostic::error(
                    "text-before-document",
                    "there is text before `\\begin{document}`",
                )
                .help("move it behind `\\begin{document}`, or look for a mistake in a command here")
            } else if text.starts_with("There's no line here to end") {
                Diagnostic::error("no-line-to-end", "`\\\\` has no line to end")
                    .at(
                        self.back("\\\\"),
                        "no text comes before this in the paragraph",
                    )
                    .help("leave an empty line for a new paragraph, or use `\\vspace` for space")
            } else if text.contains("perhaps a missing \\item") {
                Diagnostic::error(
                    "missing-item",
                    "a list has something before its first `\\item`, or none at all",
                )
                .help("begin each entry with `\\item`")
            } else if text.starts_with("Command ") && text.contains("already defined") {
                let name = between(text, "Command ", " already")?;
                Diagnostic::error("command-exists", format!("`{name}` is defined already"))
                .at(self.back(name), "a second definition")
                .help(format!(
                    "choose another name, or replace the old one with `\\renewcommand{{{name}}}`"
                ))
            } else if let Some(name) = between(text, "Option clash for package ", ".") {
                Diagnostic::error(
                    "option-clash",
                    format!("the package `{name}` is loaded twice with different options"),
                )
                .at(self.back(name), "loaded again here")
                .help(format!(
                    "load it once with all options, or write \
                 `\\PassOptionsToPackage{{...}}{{{name}}}` before `\\documentclass`"
                ))
            } else if let Some(option) = between(text, "Unknown option `", "'") {
                let package = text.split_once("package `").and_then(|(_, rest)| {
                    let (package, _) = rest.split_once('\'')?;
                    Some(package)
                })?;
                Diagnostic::error(
                    "unknown-option",
                    format!("the package `{package}` has no option `{option}`"),
                )
                .at(self.back(option), "this option")
                .help(format!(
                    "see the documentation of `{package}` for its options"
                ))
            } else if let Some(option) = between(text, "Unknown float option `", "'") {
                let found = Diagnostic::error(
                    "unknown-option",
                    format!("a figure or table cannot have the place `{option}`"),
                )
                .at(self.back(&format!("[{option}]")), "this place");
                if option == "H" {
                    self.load(found, "float", "H")
                } else {
                    found.help("use some of `h`, `t`, `b`, `p` and `!`")
                }
            } else if let Some((_, end)) = text.split_once("Unknown graphics extension: ") {
                let end = end.trim_end_matches('.');
                Diagnostic::error(
                    "unknown-picture-format",
                    format!("a picture cannot be a `{end}` file"),
                )
                .at(self.back(end), "")
                .help("convert it to PDF, PNG or JPEG")
            } else if text.contains("in array arg") || text.starts_with("Illegal pream-token") {
                Diagnostic::error(
                    "unknown-column-type",
                    "a table has a column of an unknown type",
                )
                .help("the usual types are `l`, `c`, `r` and `p{3cm}`")
            } else if text.starts_with("Can be used only in preamble") {
                Diagnostic::error(
                    "only-in-preamble",
                    "this command only works before `\\begin{document}`",
                )
                .help("move it before `\\begin{document}`")
            } else if text.starts_with("\\caption outside float") {
                Diagnostic::error(
                "caption-outside-float",
                "`\\caption` needs a figure or a table",
            )
            .at(self.back("\\caption"), "no `figure` or `table` is open")
            .help(
                "put it into `\\begin{figure}...\\end{figure}`, or use `\\captionof{figure}{...}` \
                 of the package `caption`",
            )
            } else if text.starts_with("Too many unprocessed floats") {
                Diagnostic::error(
                    "too-many-floats",
                    "too many figures and tables wait for a page",
                )
                .help("write `\\clearpage` between them, or let them stand anywhere with `[htbp]`")
            } else if text.starts_with("Not in outer par mode") {
                Diagnostic::error(
                    "float-inside-box",
                    "a figure, table or margin note cannot stand inside a box or another figure",
                )
                .help("move it out of the `minipage`, `figure` or box around it")
            } else if let Some(name) = between(text, "No counter '", "'") {
                Diagnostic::error("undefined-counter", format!("there is no counter `{name}`"))
                    .at(self.back(name), "this counter")
                    .help(format!("define it with `\\newcounter{{{name}}}`"))
            } else if let Some(name) = between(text, "Undefined color `", "'") {
                Diagnostic::error("undefined-color", format!("there is no color `{name}`"))
                    .at(self.back(name), "this color")
                    .help(format!(
                        "define it with `\\definecolor{{{name}}}{{RGB}}{{0,0,0}}`; the options \
                     `dvipsnames` and `svgnames` of `xcolor` add more names"
                    ))
            } else if text.starts_with("Bad math environment delimiter") {
                Diagnostic::error(
                    "math-mode-mismatch",
                    "a formula begins inside another one, or ends where none is open",
                )
                .help("remove the `\\(`, `\\[`, `\\)` or `\\]` that has no partner")
            } else if text.contains("allowed only in math mode") {
                let name = command(text)?;
                Diagnostic::error(
                    "math-outside-math-mode",
                    format!("`{name}` only works in a formula"),
                )
                .at(self.back(name), "this text is not in a formula")
                .help("put the formula between `$` and `$`, or `\\[` and `\\]`")
            } else if text.starts_with("\\verb ") {
                Diagnostic::error("unclosed-verb", "`\\verb` does not end on its line")
                .at(self.back("\\verb"), "the text begins here")
                .help(
                    "repeat the character behind `\\verb` after the text; it cannot stand in an \
                     argument of another command",
                )
            } else {
                self.missing_font(between(text, "The font \"", "\"")?)
            },
        )
    }

    /// Options and keys that a package does not know.
    fn of_package(&self, package: &str, text: &str) -> Option<Diagnostic> {
        let option = between(text, "Unknown option '", "'");
        let option = option.or_else(|| between(text, "Unknown option `", "'"));
        let undefined = || text.split_once(" undefined").map(|(key, _)| key.trim());
        let (package, option) = match package {
            "keyval" | "xkeyval" => (self.loaded(), undefined()?),
            _ if option.is_some() => (Some(package.to_string()), option?),
            _ => {
                // `I do not know the key '/tikz/colour', to which you passed 'red'`
                // and `The key 'siunitx/per-mod' is unknown`.
                let unknown = text.contains("not know the key") || text.contains("unknown");
                let key = text.split_once("key ").filter(|_| unknown)?.1;
                let key = key.trim_start_matches(['`', '\'']).split('\'').next()?;
                let (family, name) = key.rsplit_once('/').unwrap_or(("", key));
                let message = match family.trim_start_matches('/') {
                    "" => format!("there is no key `{name}`"),
                    family => format!("there is no key `{name}` in `{family}`"),
                };
                return Some(
                    Diagnostic::error("unknown-key", message)
                        .at(self.back(name), "this key")
                        .help("check the spelling, or load the package or library that defines it"),
                );
            }
        };
        let (message, help) = match package {
            Some(package) => (
                format!("the package `{package}` has no option `{option}`"),
                format!("see the documentation of `{package}` for its options"),
            ),
            None => (
                format!("there is no option `{option}`"),
                "check the spelling of the option".to_string(),
            ),
        };
        Some(
            Diagnostic::error("unknown-option", message)
                .at(self.back(option), "this option")
                .help(help),
        )
    }

    /// The package that the line loads with options.
    fn loaded(&self) -> Option<String> {
        let point = self.point?;
        let line = self.paper.line(&point.file, point.line)?;
        let rest = line.split_once("\\usepackage[")?.1.split_once("]{")?.1;
        Some(rest.split_once('}')?.0.to_string())
    }

    fn undefined(&self) -> Diagnostic {
        let shown = [
            &*self.fact.first,
            self.fact.source.as_deref().unwrap_or_default(),
        ];
        let mut shown = shown.into_iter().filter(|text| !text.is_empty());
        let shown = shown.next().unwrap_or_default().trim_end();
        let name = shown.rfind('\\').and_then(|from| command(&shown[from..]));
        let Some(name) = name else {
            return Diagnostic::error("undefined-command", "a command is not defined").help(
                "check the spelling of the commands here, and load the packages that define them",
            );
        };
        let mut found = Diagnostic::error("undefined-command", format!("`{name}` is not defined"));
        // The macro that uses it, if the paper defines that one.
        let user = self
            .fact
            .first
            .split_once("->")
            .map(|(user, _)| user.trim());
        let user = user.and_then(command);
        let mut wrong = None;
        if let Some(user) = user {
            let files = [&self.fact.inside, &self.paper.entry];
            let inside = files.into_iter().find_map(|file| {
                let mut places = self.paper.all(file, name).into_iter();
                places.find(|span| {
                    let line = self.paper.line(file, span.line).unwrap_or_default();
                    line.contains(user) && line.contains('\\')
                })
            });
            if let Some(inside) = inside {
                found = found
                    .at(self.back(user), format!("`{user}` uses it"))
                    .related(
                        Some(inside.clone()),
                        format!("in the definition of `{user}`"),
                    );
                wrong = Some(inside);
            }
        } else {
            wrong = self.back(name);
            found = found.at(wrong.clone(), "no command has this name");
        }
        if wrong.is_none() {
            found = found.note(format!("`{name}` is not in the source: a package uses it"));
        }
        let plain = name.trim_start_matches('\\');
        if let Some(package) = packages::of_command(plain) {
            return self.load(found, package, "it");
        }
        let known = packages::common().chain(packages::commands());
        match packages::nearest(plain, known).filter(|_| plain.len() > 3) {
            Some(near) => {
                let needs = packages::of_command(near)
                    .map(|package| format!(" (`\\{near}` needs the package `{package}`)"));
                let needs = needs.unwrap_or_default();
                found
                    .fix(format!("use `\\{near}`"), wrong, format!("\\{near}"))
                    .help(format!("did you mean `\\{near}`?{needs}"))
            }
            None => found.help(format!(
                "check the spelling, load the package that defines it, or define it with \
                 `\\newcommand{{{name}}}{{...}}`"
            )),
        }
    }

    /// Say that a package defines something.
    fn load(&self, found: Diagnostic, package: &str, what: &str) -> Diagnostic {
        let load = format!("\\usepackage{{{package}}}");
        let what = if what == "it" {
            what.to_string()
        } else {
            format!("`{what}`")
        };
        found
            .help(format!(
                "the package `{package}` defines {what}: add `{load}`"
            ))
            .fix(
                format!("load `{package}`"),
                self.paper.preamble_end(),
                load + "\n",
            )
    }

    fn math(&self) -> Diagnostic {
        // TeX has just read the character or the command that needs a formula.
        let read = self.fact.source.as_deref().unwrap_or_default().trim_end();
        let message = "this only works in a formula";
        if let Some(sign) = ["_", "^"].into_iter().find(|sign| read.ends_with(sign)) {
            let here = self.back(sign);
            let plain = if sign == "_" { "\\_" } else { "\\^{}" };
            return Diagnostic::error(
                "math-outside-math-mode",
                format!("`{sign}` only works in a formula"),
            )
            .at(here.clone(), "this text is not in a formula")
            .help(format!(
                "write `$...$` around the formula, or `{plain}` for the character itself"
            ))
            .fix("show the character", here, plain);
        }
        let last = self.last_command();
        let name = read.rfind('\\').and_then(|from| command(&read[from..]));
        let is_last = name.filter(|name| read.ends_with(name) && last.is_some());
        let message = is_last.map_or(message.to_string(), |name| {
            format!("`{name}` only works in a formula")
        });
        let last = is_last.and(last);
        if last.is_none() && read.is_empty() {
            // An empty line, or the end of the paragraph.
            let open = self.point;
            let open = open.and_then(|at| self.paper.open_math(&at.file, at.line));
            return Diagnostic::error("unclosed-math", "a formula begins, but does not end")
                .at(open, "this `$` has no partner")
                .help("close the formula in the same paragraph, or write `\\$` for a dollar sign");
        }
        Diagnostic::error("math-outside-math-mode", message)
            .at(last, "this text is not in a formula")
            .help(
                "put the formula between `$` and `$`, or `\\[` and `\\]`, and look for a `$` \
                 without a partner",
            )
    }

    fn unclosed(&self, user: Option<&str>, paragraph: bool) -> Diagnostic {
        let Some(at) = self.point else {
            return Diagnostic::error("unclosed-brace", "a `{` has no matching `}`")
                .help("add the missing `}`");
        };
        // TeX notices the end of a file when it is back in the one before.
        let mut open = self.paper.open_braces(&at.file, at.line);
        if open.is_empty() && !paragraph {
            let files = self.paper.files(&["tex"]).into_iter();
            let mut files = files.map(|file| self.paper.open_braces(&file, u32::MAX));
            open = files.find(|open| !open.is_empty()).unwrap_or_default();
        }
        // The user can be something inside of LaTeX.
        let mut braces = open.iter().rev();
        let brace = braces.find(|(_, command)| command.as_deref() == user && user.is_some());
        let brace = brace.or(open.first()).cloned();
        let command = match &brace {
            Some((_, command)) => command.as_deref(),
            None => user.filter(|user| !user.contains('@')),
        };
        let message = match command {
            Some(command) => format!("the argument of `{command}` is never closed"),
            None => "a `{` has no matching `}`".to_string(),
        };
        let found = Diagnostic::error("unclosed-brace", message);
        let Some((brace, _)) = brace else {
            return found.help("add the missing `}`");
        };
        if let Some(percent) = self.paper.hidden_brace(&brace) {
            return found
                .at(
                    Some(percent.clone()),
                    "this `%` begins a comment, which hides the `}`",
                )
                .related(Some(brace), "the `{` without a `}`")
                .help("write `\\%` for the character itself")
                .fix("show the character", Some(percent), "\\%");
        }
        let gave_up = if paragraph {
            "a paragraph ends here, which an argument cannot contain"
        } else {
            "TeX has read up to here"
        };
        let end = self.paper.whole(&at.file, at.line);
        let end = end.filter(|end| end.file != brace.file || end.line != brace.line);
        found
            .at(Some(brace), "this `{` has no matching `}`")
            .related(end, gave_up)
            .help("add the missing `}`")
    }

    /// `\begin{a} on input line 4 ended by \end{b}`.
    fn other_end(&self, text: &str, end: &str) -> Diagnostic {
        let begin = between(text, "\\begin{", "}").unwrap_or_default();
        let here = self.back(&format!("\\end{{{end}}}"));
        if begin == "document" {
            return Diagnostic::error(
                "mismatched-environment",
                format!("`\\end{{{end}}}` ends an environment that has not begun"),
            )
            .at(here, "no such environment is open")
            .help(format!("remove it, or add `\\begin{{{end}}}` before it"));
        }
        let line = text.split_once("on input line ").map(|(_, rest)| rest);
        let line = line.and_then(|rest| rest.split(' ').next()?.parse().ok());
        let start = self.point.zip(line).and_then(|(at, line)| {
            let what = format!("\\begin{{{begin}}}");
            self.paper.on_line(&at.file, line, &what, None)
        });
        let found = Diagnostic::error(
            "mismatched-environment",
            format!("the environment `{begin}` ends with `\\end{{{end}}}`"),
        )
        .related(start, format!("`{begin}` begins here"));
        if end == "document" {
            return found
                .at(here, "the document ends while it is open")
                .help(format!("add `\\end{{{begin}}}` where it should end"));
        }
        found
            .at(here.clone(), format!("`\\end{{{begin}}}` was expected"))
            .help(format!(
                "write `\\end{{{begin}}}` here, or add the missing `\\begin` or `\\end` between \
                 them"
            ))
            .fix(
                format!("end `{begin}` here"),
                here,
                format!("\\end{{{begin}}}"),
            )
    }

    fn environment(&self, name: &str) -> Diagnostic {
        let begin = self.back(&format!("\\begin{{{name}}}"));
        let found = Diagnostic::error(
            "undefined-environment",
            format!("there is no environment `{name}`"),
        )
        .at(begin.clone(), "no environment has this name");
        if let Some(package) = packages::of_environment(name) {
            return self.load(found, package, "it");
        }
        match packages::nearest(name, packages::environments()) {
            Some(near) => found.help(format!("did you mean `{near}`?")).fix(
                format!("use `{near}`"),
                begin,
                format!("\\begin{{{near}}}"),
            ),
            None => found.help(format!(
                "check the spelling, load the package that defines it, or define it with \
                 `\\newenvironment{{{name}}}` or `\\newtheorem{{{name}}}`"
            )),
        }
    }

    fn missing_font(&self, name: &str) -> Diagnostic {
        let name = name.trim();
        Diagnostic::error("font-not-found", format!("there is no font `{name}`"))
            .at(self.back(name), "this font")
            .help("check its name, or put the font file into the project")
    }

    fn missing_file(&self, name: &str) -> Diagnostic {
        if let Some(figure) = name.strip_suffix("-eps-converted-to.pdf") {
            // The one case where it matters that programs are not allowed.
            return Diagnostic::error(
                "shell-escape-blocked",
                format!("the EPS figure `{figure}.eps` could not be converted to PDF"),
            )
            .at(self.back(figure), "this figure")
            .note("TeX runs `epstopdf` for it, and texe does not allow other programs by default")
            .help(
                "convert the figure to PDF once and use that, or set `shell_escape = true` under \
                 `[toolchain]` in texe.toml",
            );
        }
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        // The source seldom has the extension that TeX has added.
        let at = self.back(name).or_else(|| self.back(stem));
        missing_file(self.paper, name, at)
    }
}

/// A file that the document asks for and no package has.
pub(crate) fn unresolved(paper: &Paper<'_>, name: &str) -> Diagnostic {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let files = paper.files(&["tex", "sty", "cls"]);
    let mut files = std::iter::once(&paper.entry).chain(&files);
    let at = files.find_map(|file| {
        let find = |what: &str| paper.before(file, u32::MAX, what);
        find(name).or_else(|| find(stem))
    });
    missing_file(paper, name, at)
}

/// The document has made no page, and so there is no PDF.
pub(crate) fn no_pages(paper: &Paper<'_>) -> Diagnostic {
    let begin = paper.before(&paper.entry, u32::MAX, "\\begin{document}");
    Diagnostic::error("no-pages", "the document has no pages")
        .at(begin, "nothing after this makes a page")
        .help("write some text between `\\begin{document}` and `\\end{document}`")
}

/// Where one of some commands has `name` in its argument.
fn argument(paper: &Paper<'_>, commands: &[&str], name: &str) -> Option<Span> {
    let files = paper.files(&["tex", "sty", "cls"]);
    let mut files = std::iter::once(&paper.entry).chain(&files);
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    files.find_map(|file| {
        let calls = commands.iter().flat_map(|command| paper.all(file, command));
        let mut names = calls.filter_map(|call| paper.on_line(file, call.line, stem, None));
        names.next()
    })
}

pub(crate) fn missing_bibliography(paper: &Paper<'_>, name: &str) -> Diagnostic {
    let commands = ["\\bibliography", "\\addbibresource", "\\nobibliography"];
    let found = Diagnostic::error(
        "file-not-found",
        format!("there is no bibliography `{name}`"),
    )
    .at(argument(paper, &commands, name), "this file");
    let files = paper.files(&["bib"]);
    match packages::nearest(name, files.iter().map(|name| &**name)) {
        Some(near) => found.help(format!("did you mean `{near}`?")),
        None => found.help(
            "put the file into the project, or name its directory under `[bibliography].roots` \
             in texe.toml",
        ),
    }
}

/// A file of `\include`. TeX goes on without it, and the PDF lacks its text.
pub(super) fn missing_include(paper: &Paper<'_>, name: &str) -> Diagnostic {
    missing_file(paper, name, argument(paper, &["\\include"], name))
}

pub(crate) fn missing_style(paper: &Paper<'_>, name: &str) -> Diagnostic {
    Diagnostic::error(
        "file-not-found",
        format!("there is no bibliography style `{name}`"),
    )
    .at(
        argument(paper, &["\\bibliographystyle"], name),
        "this style",
    )
    .help(
        "check the name; a style of your own belongs in the project, or in a directory under \
         `[bibliography].roots` in texe.toml",
    )
}

/// Say that nobody has a file, and what the name could mean.
fn missing_file(paper: &Paper<'_>, name: &str, at: Option<Span>) -> Diagnostic {
    let (stem, end) = name.rsplit_once('.').unwrap_or((name, ""));
    let (code, kind) = match end {
        "sty" => ("package-not-found", "package"),
        "cls" => ("class-not-found", "document class"),
        _ => ("file-not-found", "file"),
    };
    let shown = if kind == "file" { name } else { stem };
    let found = Diagnostic::error(code, format!("there is no {kind} `{shown}`")).at(
        at.clone(),
        format!("this {}", kind.rsplit(' ').next().unwrap_or(kind)),
    );
    if kind != "file" {
        let known = packages::KNOWN.split_whitespace();
        return match packages::nearest(stem, known).filter(|_| stem.len() > 2) {
            Some(near) => {
                found
                    .help(format!("did you mean `{near}`?"))
                    .fix(format!("use `{near}`"), at, near)
            }
            None => found.help(format!(
                "check the spelling; no package of this TeX Live snapshot has it, so put \
                 `{name}` into the project if it is your own"
            )),
        };
    }
    // The same name in another directory, in other letters or with another
    // extension is more likely than a misspelled one.
    let bare = |name: &str| {
        let last = name.rsplit('/').next().unwrap_or(name);
        let stem = last.rsplit_once('.').map_or(last, |(stem, _)| stem);
        stem.to_ascii_lowercase()
    };
    let names = paper.files(match end {
        "tex" => &["tex"],
        "bib" => &["bib"],
        _ => &[
            "pdf", "png", "jpg", "jpeg", "eps", "svg", "tex", "csv", "txt",
        ],
    });
    let moved = names.iter().find(|other| bare(other) == bare(name));
    let near = moved.map(|name| &**name);
    let near = near.or_else(|| packages::nearest(name, names.iter().map(|name| &**name)));
    match near.filter(|near| *near != name) {
        Some(near) => found.help(format!("did you mean `{near}`?")),
        None => found.help(
            "check the name, in which large and small letters differ; files outside of the \
             paper's directory need their directory under `[inputs].roots` in texe.toml",
        ),
    }
}

/// The command at the beginning of a text.
fn command(text: &str) -> Option<&str> {
    let name = text.strip_prefix('\\')?;
    let letter = |letter: char| letter.is_ascii_alphabetic() || letter == '@';
    let end = name.find(|c| !letter(c)).unwrap_or(name.len());
    let end = if end == 0 {
        name.chars().next()?.len_utf8()
    } else {
        end
    };
    Some(&text[..=end])
}
