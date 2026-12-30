//! What stopped TeX.

use super::{Files, between, continuation, file_and_line, sentence, unwrap_log};
use crate::diagnostics::argument::{self, Around, is_extra_cell, is_in_environment};
use crate::diagnostics::source::{code, command};
use crate::diagnostics::structure::{LINES, Point as Place, Structure, arity};
use crate::diagnostics::{Diagnostic, Paper, Span, cover, packages};

/// For something that is outside of a formula only because TeX pairs the `$` in
/// another way than the author.
const LOOK_FOR_DOLLAR: &str = "look for a `$` without a partner in this paragraph";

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
    /// What TeX had read of each argument and macro, the innermost first, and what comes
    /// behind it. Nothing if the log does not show all of them.
    around: Option<Vec<(String, String)>>,
    /// The token that TeX has put back before its repair.
    again: Option<String>,
    /// The command that TeX has only looked at, and reads again before it goes on in the file.
    next: Option<String>,
    /// The file of the paper that TeX was in, by the parentheses of the log.
    inside: String,
    /// The files of the paper that TeX had read until then.
    read: Vec<String>,
    /// The beginning of the argument or text that has no end, as TeX shows it behind
    /// `Runaway argument?`.
    open: Option<String>,
}

/// Where an error is in the paper.
struct Point {
    file: String,
    line: u32,
    /// How far TeX had read the line, in bytes.
    end: Option<usize>,
    /// What tells the place in an argument.
    around: Option<Around>,
    /// Whether TeX is in another file, which this line has loaded.
    loads: bool,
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
    let mut open = None;
    while index < lines.len() {
        if let Some(what) = lines[index].strip_prefix("Runaway ") {
            // The text is no part of the log, whatever parentheses it has.
            let rest = lines[index + 1..].iter().take(5);
            let text =
                rest.take_while(|line| file_and_line(line).is_none() && !line.starts_with('!'));
            let text = text.copied().collect::<Vec<_>>();
            index += 1 + text.len();
            let text = text.join(" ");
            // Only an argument has its brace, and a definition its parameters.
            open = Some(match text.split_once("->") {
                Some((_, text)) if what.starts_with("definition") => format!("{{{text}"),
                _ if what.starts_with("text") => format!("{{{text}"),
                _ => text,
            });
            continue;
        }
        let Some((mut fact, mut next)) = begin(&lines, index) else {
            files.read(lines[index]);
            index += 1;
            continue;
        };
        fact.inside = files.current().to_string();
        fact.read.clone_from(&files.seen);
        fact.open = open.take();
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
            if context.len() > 200 {
                break;
            }
        }
        if let Some(first) = context.iter().find(|line| {
            // A long macro has `...` instead of its beginning.
            let is_macro = line.contains("->") || line.contains(" ...");
            line.starts_with('<') || line.starts_with('\\') && is_macro
        }) {
            fact.first = (*first).to_string();
        }
        fact.around = around(&context);
        let mut lines = context.iter();
        fact.again = lines
            .find(|line| line.starts_with("<to be read again>"))
            .and_then(|_| lines.next())
            .map(|token| token.trim().to_string());
        // An error of TeX itself can be about the only one.
        let mut back = context.iter().zip(context.iter().skip(1));
        let is_back = |(line, _): &(&&str, &&str)| line.starts_with("<to be read again>");
        let is_of_latex = fact.text.contains(" Error:");
        let first = back.by_ref().find(is_back).filter(|_| is_of_latex);
        let last = back.rfind(is_back).or(first);
        fact.next = last.map(|(_, token)| token.trim().to_string());
        index = next;
        // Nobody answers a question about a missing file, and so TeX stops.
        let stopped = fact.text.starts_with("Emergency stop");
        if let Some(cause) = facts.last_mut().filter(|_| stopped) {
            cause.line = cause.line.or(fact.line);
            cause.file = cause.file.take().or(fact.file);
        } else if fact.text.starts_with("job aborted")
            && facts.last().is_some_and(|cause| {
                ["File ended while ", "Incomplete \\if"]
                    .iter()
                    .any(|start| cause.text.starts_with(start))
            })
        {
            // TeX has already said that it has read all of the file.
        } else {
            facts.push(fact);
        }
    }
    facts
}

/// What TeX has read and what comes next in each argument, with nothing for one that is in
/// a macro. Each has two lines, and the second one begins below the end of the first.
fn around(context: &[&str]) -> Option<Vec<(String, String)>> {
    // These are not in the paper.
    const OTHERS: [&str; 4] = [
        "<inserted text>",
        "<to be read again>",
        "<recently read>",
        "<template>",
    ];
    /// What is in no source.
    const NOTHING: &str = "\u{2}";
    let mut levels = Vec::new();
    let mut lines = context.iter().peekable();
    while let Some(line) = lines.next() {
        // TeX has left out some of them.
        if *line == "..." && !levels.is_empty() {
            levels.push((String::new(), "...".to_string()));
            break;
        }
        let behind = lines.next_if(|line| line.is_empty() || line.starts_with(' '));
        // LaTeX keeps a text such as that of a slide in a macro of its own.
        let own = line.split_once("->").filter(|(name, _)| {
            let name = name.trim_end();
            levels.is_empty() && name.starts_with('\\') && name.contains('@') && !name.contains('#')
        });
        let is_macro = line.contains("->") || line.contains(" ...");
        if line.starts_with('\\') && is_macro && own.is_none() {
            if levels.is_empty() {
                levels.push((NOTHING.to_string(), String::new()));
            }
        } else if let Some((_, read)) = own.or_else(|| line.strip_prefix('<')?.split_once("> "))
            && !OTHERS.iter().any(|list| line.starts_with(list))
        {
            let behind = behind.map_or("", |line| line.trim_start());
            levels.push((read.to_string(), behind.to_string()));
        }
    }
    let is_unknown = levels.is_empty() && context.contains(&"...");
    (!is_unknown).then_some(levels)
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
    } else if text.starts_with("Emergency stop") {
        let mut reasons = lines[next..].iter().take(8);
        let reason = reasons.find(|line| line.starts_with("*** ("));
        // LuaTeX gives no reason, but shows that it is behind the main file.
        let is_behind = lines.get(next).is_some_and(|line| line.starts_with("<*>"));
        if reason.map_or(is_behind, |reason| reason.contains("no legal \\end found")) {
            text = "job aborted, no legal \\end found".to_string();
        }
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
        let end = shown.and_then(|shown| read_up_to(&paper.written(&file, line)?, shown));
        let before = end.and_then(|end| {
            let is_next = |name: &str| fact.next.as_deref() == Some(name);
            argument::before_next(|line| paper.line(&file, line), (line, end), is_next)
        });
        let (line, end) = before.map_or((line, end), |(line, end)| (line, Some(end)));
        let around = fact.around.as_ref().map(|levels| {
            let read = levels.first().map_or("", |(read, _)| read);
            Around::new(read, levels.iter().map(|(_, unread)| &**unread))
        });
        Some(Point {
            file,
            line,
            end,
            around,
            loads: false,
        })
    } else {
        // The place in a package tells an author little. The line that loads
        // the package is in the paper.
        let (name, line) = (named.unwrap_or_default(), fact.line.unwrap_or(0));
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
        if !name.is_empty() {
            notes.push(format!("found while reading {name}:{line}"));
        }
        // LaTeX has written the lists itself.
        let (stem, end) = name.rsplit_once('.').unwrap_or((name, ""));
        let load = match end {
            "toc" => "\\tableofcontents",
            "lof" => "\\listoffigures",
            "lot" => "\\listoftables",
            "bbl" => "\\bibliography",
            _ => stem,
        };
        let load = paper.before(&fact.inside, u32::MAX, load);
        load.map(|span| Point {
            file: span.file,
            line: span.line,
            end: None,
            around: None,
            loads: true,
        })
    };
    let words = Words {
        paper,
        fact,
        point: point.as_ref(),
        structure: Structure::new(paper, point.as_ref().map_or("", |point| &point.file)),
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
    /// What the file of the point is made of.
    structure: Structure<'a>,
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

    /// Where TeX was, for the outline of the file.
    fn here(&self) -> Option<Place> {
        let point = self.point?;
        let end = point.end.or_else(|| {
            let line = self.paper.line(&point.file, point.line)?;
            Some(line.len())
        });
        Some((point.line, end.unwrap_or(0)))
    }

    /// The mistake that the source proves, whatever TeX calls it.
    fn mistake(&self) -> Option<Diagnostic> {
        self.structure.mistake(self.here()?, &self.fact.text)
    }

    /// Something that TeX has read last. If the line does not have it, TeX was
    /// at the end of an argument or a formula, and this can be before it in the
    /// same paragraph. It must be the only one there.
    fn back(&self, what: &str) -> Option<Span> {
        self.find(
            what,
            |places| (places.len() == 1).then_some(0),
            |_, _, _| true,
        )
    }

    /// The same for something that needs a formula, where TeX is in none.
    fn outside_math(&self, what: &str) -> Option<Span> {
        let is_text = |_: &str, _, at| self.structure.is_text(at);
        // TeX stops at once, or at the end of the argument that has it.
        if let Some(point) = self.point.filter(|point| !point.loads)
            && let Some(end) = point.end
        {
            let (at, around) = ((point.line, end), point.around.as_ref());
            return self.paper.culprit(&point.file, at, what, around, is_text);
        }
        self.find(what, |places| (places.len() == 1).then_some(0), is_text)
    }

    /// Whether a `#` is in a text that LaTeX puts into a definition of its own.
    fn is_hash_in_latex(&self, text: &str) -> bool {
        let name = text.split_once("arameter number in definition of ");
        let name = name.and_then(|(_, name)| name.split_whitespace().next());
        name.is_some_and(|name| !self.paper.is_defined(name)) && self.hash().is_some()
    }

    /// The `#` in a text. TeX has read the digit behind it as well.
    fn hash(&self) -> Option<Span> {
        let digit = self.fact.again.as_deref();
        let digit = digit.filter(|token| token.bytes().all(|c| c.is_ascii_digit()));
        let found = self.back(&format!("#{}", digit.unwrap_or_default()))?;
        Some(Span {
            end_column: found.column + 1,
            ..found
        })
    }

    /// The same for an `&`, as `is_wrong` tells it from the text that TeX has read.
    fn cell(&self, is_wrong: impl Fn(&str, usize) -> bool) -> Option<Span> {
        let is_wrong = |read: &str, at, _| is_wrong(read, at);
        self.find("&", |places| (places.len() == 1).then_some(0), is_wrong)
    }

    /// The same for something at which TeX stops each time, so that it is the
    /// first one.
    fn first(&self, what: &str) -> Option<Span> {
        self.find(what, |_| Some(0), |_, _, _| true)
    }

    fn find(
        &self,
        what: &str,
        which: impl Fn(&[Span]) -> Option<usize>,
        is_wrong: impl Fn(&str, usize, Place) -> bool,
    ) -> Option<Span> {
        let point = self.point?;
        // A sign is in the file that TeX reads, and not on this line.
        if point.loads && what.starts_with(['_', '^', '&', '#']) {
            return None;
        }
        let from = self.structure.paragraph(point.line);
        let mut places = self.paper.all(&point.file, what);
        places.retain(|place| {
            // The definition of a macro is no use of what is in it.
            let is_defined = || self.paper.is_in_definition(place) == Some(true);
            place.line == point.line || (from..point.line).contains(&place.line) && !is_defined()
        });
        if let Some(end) = point.end {
            let (at, around) = ((point.line, end), point.around.as_ref());
            let found = self.paper.culprit(&point.file, at, what, around, &is_wrong);
            // TeX stops at a sign as soon as it reads it. If it is not here, a macro has it.
            let is_here = places.iter().any(|place| place.line == point.line);
            if found.is_some() || is_here || !what.starts_with('\\') {
                return found;
            }
            places.retain(|place| {
                let line = self.paper.line(&point.file, place.line).unwrap_or_default();
                let at = line.char_indices().nth(place.column as usize - 1);
                at.is_some_and(|(at, _)| is_wrong(&line, at, (place.line, at)))
            });
        }
        let here = places.iter().filter(|place| place.line == point.line);
        let here = here.cloned().collect::<Vec<_>>();
        if here.is_empty() {
            return places.get(which(&places)?).cloned();
        }
        here.get(which(&here)?).cloned()
    }

    /// A command in the argument that TeX has read last, without a `\protect`.
    fn unprotected(&self, name: &str) -> Option<Span> {
        let point = self.point?;
        let is_wrong = |_: &str, _, (number, from): Place| {
            let line = self.paper.line(&point.file, number).unwrap_or_default();
            let last = number.checked_sub(1);
            let last = last.and_then(|last| self.paper.line(&point.file, last));
            let before = line[..from].trim_end();
            let last = last.as_deref().filter(|_| before.is_empty());
            !last.unwrap_or(before).trim_end().ends_with("\\protect")
        };
        let (at, around) = ((point.line, point.end?), point.around.as_ref());
        self.paper.culprit(&point.file, at, name, around, is_wrong)
    }

    /// The last command that TeX has read on the line.
    fn last_command(&self) -> Option<Span> {
        let point = self.point?;
        let line = self.paper.line(&point.file, point.line)?;
        let read = line.get(..point.end?)?.trim_end();
        let from = read.rfind('\\')?;
        let name = command(&read[from..])?;
        let at = (point.line, from + name.len());
        self.paper
            .culprit(&point.file, at, name, None, |_, _, _| true)
    }

    /// The macro that has used something that needs a formula and is not on the line.
    fn last_call(&self, what: &str) -> Option<(String, Span)> {
        let point = self.point?;
        let seen = self.paper.seen(&point.file, point.line, point.end?)?;
        let uses = |name: &str| self.paper.macros().brings(name, what);
        let is_wrong = |at| self.structure.is_text(seen.point(at));
        let (from, to) = argument::last_call(&seen.text, point.around.as_ref(), uses, is_wrong)?;
        let (line, at) = seen.point(from);
        let span = self.paper.part(&point.file, line, at, at + to - from)?;
        Some((seen.text[from..to].to_string(), span))
    }

    /// The last argument in braces that TeX has read, or still reads.
    fn last_argument(&self) -> Option<Span> {
        let point = self.point?;
        let line = self.paper.line(&point.file, point.line)?;
        let read = line.get(..point.end?)?.trim_end();
        let inside = read.trim_end_matches('}');
        let from = inside.rfind('{')? + 1;
        // One that has ended before something else is no part of the mistake.
        if inside[from..].contains('}') {
            return None;
        }
        let to = line[from..].find('}').map_or(line.len(), |end| from + end);
        let argument = self.paper.part(&point.file, point.line, from, to);
        argument.filter(|_| from < to)
    }

    #[allow(clippy::too_many_lines)] // One mistake after the other.
    fn of_tex(&self, text: &str) -> Option<Diagnostic> {
        let user = |before: &str| command(&text[text.find(before)? + before.len()..]);
        // TeX says these where it cannot go on, and the mistake can be before.
        let is_open = [
            "Missing $",
            "Missing }",
            "Missing \\",
            "Extra }",
            "Extra \\",
            "Extra alignment",
            "Misplaced",
            "Paragraph ended",
            "File ended",
            "job aborted",
        ];
        // An argument without its `}` is a mistake of its own.
        let is_argument = || {
            let is_scan = text.starts_with("Paragraph ended") || text.starts_with("File ended");
            is_scan && self.opened().is_some_and(|(.., is_brace)| is_brace)
        };
        if is_open.iter().any(|start| text.starts_with(start))
            && !is_argument()
            && let Some(found) = self.mistake()
        {
            return Some(found);
        }
        Some(if text.starts_with("Undefined control sequence") {
            self.undefined()
        } else if text.starts_with("Missing $ inserted") {
            self.verb().unwrap_or_else(|| self.math())
        } else if text.contains("eqno' in math mode")
            && let Some(found) = self.open_in_formula()
        {
            found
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
            .at(self.second_script(kind.1), format!("a second {}", kind.0))
            .help("use braces to say what belongs together: `x_{a_b}` or `{x_a}_b`")
        } else if text.starts_with("Extra alignment tab") {
            Diagnostic::error(
                "too-many-columns",
                "this row has more cells than the table has columns",
            )
            .at(self.cell(is_extra_cell), "a cell too many begins here")
            .help(
                "remove an `&`, add a column where the table begins, or end the row before with \
                 `\\\\`; write `\\&` for the character itself",
            )
        } else if text.starts_with("Misplaced alignment tab") {
            let here = self.cell(|read, at| !is_in_environment(read, at));
            let here = here.or_else(|| self.kept("&"));
            Diagnostic::error(
                "misplaced-ampersand",
                "`&` only works in a table or a matrix",
            )
            .at(here.clone(), "no table is open here")
            .help("write `\\&` for the character itself")
            .fix("show the character", here, "\\&")
        } else if text.starts_with("Misplaced \\") {
            self.misplaced(text)
        } else if text.contains("macro parameter character #") || self.is_hash_in_latex(text) {
            let here = self.hash();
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
            self.unclosed(user, text.starts_with("Paragraph"))?
        } else if text.starts_with("Missing { inserted") {
            self.without_braces()
        } else if text.starts_with("Please use \\mathaccent")
            && let Some(found) = self.letter()
        {
            found
        } else if text.starts_with("Too many }'s") {
            Diagnostic::error("unmatched-brace", "this `}` closes nothing")
                .at(self.back("}"), "there is no `{` before it")
                .help("remove the `}`, or add the missing `{`")
        } else if text.starts_with("Extra }, or forgotten $")
            && let Some((open, mark)) = self.here().and_then(|at| self.structure.unclosed_math(at))
        {
            self.open_formula(open, mark)
        } else if text.starts_with("Extra }")
            && let Some(brace) = self.here().and_then(|at| self.structure.stray_brace(at))
        {
            Diagnostic::error("unmatched-brace", "this `}` closes nothing")
                .at(Some(brace), "there is no `{` before it")
                .help("remove the `}`, or add the missing `{`")
        } else if text.starts_with("Missing } inserted")
            && let Some(found) = self.open_in_formula()
        {
            found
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
                .at(self.last_argument(), "this is none")
                .help("write a number, or for a length a number with its unit, such as `2cm`")
        } else if text.starts_with("Illegal unit") {
            Diagnostic::error("not-a-number", "a length has no unit")
                .at(self.last_argument(), "this needs a unit")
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
            .at(
                self.point
                    .and_then(|at| self.paper.before(&at.file, at.line, "$$")),
                "it begins with `$$`",
            )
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
            self.endless(text)
        } else if text.starts_with("Incomplete \\if") {
            let conditional = user("Incomplete ").unwrap_or("\\if");
            let line = text.split("line ").nth(1);
            let line = line.and_then(|line| line.trim_end_matches('.').parse().ok());
            let begin = line
                .zip(self.point)
                .and_then(|(line, at)| self.paper.on_line(&at.file, line, conditional));
            Diagnostic::error(
                "unclosed-conditional",
                format!("`{conditional}` has no matching `\\fi`"),
            )
            .at(begin, "TeX skips everything after this")
            .help("add the missing `\\fi`")
        } else if text.contains("no legal \\end found") {
            let entry = &self.paper.entry;
            if let Some(end) = self.paper.before(entry, u32::MAX, "\\end{document}") {
                return Some(
                    Diagnostic::error(
                        "unexpected-end",
                        "the document ends while TeX still looks for the end of something",
                    )
                    .related(Some(end), "TeX has not come to this, or has skipped it")
                    .help("look for a missing `}`, `\\end` or `\\fi`"),
                );
            }
            Diagnostic::error(
                "missing-end-document",
                "the document ends without `\\end{document}`",
            )
            .help("add `\\end{document}` as the last line, and look for an open `{` before it")
        } else if let Some(name) = between(text, "Unable to load picture or PDF file '", "'") {
            // The words of XeTeX, also for a file that it cannot read.
            if self.paper.own(name).is_some() {
                return None;
            }
            self.missing_file(name)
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
        let is_open = [
            " ended by \\end{",
            "Lonely \\item",
            "Not in outer par mode",
            "invalid in math mode",
            "Erroneous nesting of equation structures",
            "Bad math environment delimiter",
            "allowed only in math mode",
        ];
        // TeX names both environments, so that only one of another name between
        // them says more.
        let is_told = between(text, " ended by \\end{", "}").is_some_and(|end| {
            let begin = between(text, "\\begin{", "}").unwrap_or_default();
            self.structure.outline.has_wrong_pair(begin, end)
        });
        if is_open.iter().any(|part| text.contains(part))
            && !is_told
            && let Some(found) = self.mistake()
        {
            return Some(found);
        }
        Some(
            if text.starts_with("File `") && text.contains("not found") {
                let name = between(text, "`", "'")?;
                match name.strip_suffix(".def").zip(self.loaded()) {
                    // `inputenc` looks for its option as a file.
                    Some((option, package)) if matches!(&*package, "inputenc" | "fontenc") => {
                        self.unknown_option(Some(&package), option)
                    }
                    _ => self.missing_file(name),
                }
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
            } else if text.starts_with("Lonely \\item") {
                if let Some(at) = self.here()
                    && let Some(found) = self.structure.stray_end(at, is_list)
                {
                    return Some(found);
                }
                Diagnostic::error("wrong-place", "`\\item` only works in a list")
                    .at(self.back("\\item"), "no list is open here")
                    .help("put the entries between `\\begin{itemize}` and `\\end{itemize}`")
            } else if text.contains("perhaps a missing \\item") {
                self.no_item()
            } else if text.contains("invalid in math mode") {
                self.not_in_a_formula(command(text.strip_prefix("Command ")?.trim())?)
            } else if text.starts_with("Erroneous nesting of equation structures") {
                Diagnostic::error(
                    "math-mode-mismatch",
                    "a formula environment is inside of another one",
                )
                .help(
                    "use `aligned`, `gathered` or `split` inside of a formula, or only the inner \
                     one",
                )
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
                .at(self.loads(name), "loaded again here")
                .help(format!(
                    "load it once with all options, or write \
                 `\\PassOptionsToPackage{{...}}{{{name}}}` before `\\documentclass`"
                ))
            } else if let Some(option) = between(text, "Unknown option `", "'") {
                self.unknown_option(Some(between(text, "package `", "'")?), option)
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
                self.column_type(text)
            } else if text.starts_with("Can be used only in preamble") {
                Diagnostic::error(
                    "only-in-preamble",
                    "this command only works before `\\begin{document}`",
                )
                .help("move it before `\\begin{document}`")
            } else if text.starts_with("\\caption outside float") {
                if let Some(at) = self.here()
                    && let Some(found) = self.structure.stray_end(at, is_float)
                {
                    return Some(found);
                }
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
                // The one that is open can be in a file before this one.
                let files = self.fact.read.iter().rev();
                let mut open = files.filter_map(|file| {
                    let here = self.point.filter(|at| at.file == *file);
                    let line = here.map_or(u32::MAX, |at| at.line);
                    Structure::new(self.paper, file).open_environment(line, is_float)
                });
                if let Some(found) = open.next() {
                    return Some(found);
                }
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
            } else if let Some(found) = self.begins_formula(text) {
                found
            } else if text.starts_with("Bad math environment delimiter") {
                Diagnostic::error(
                    "math-mode-mismatch",
                    "a formula begins inside another one, or ends where none is open",
                )
                .help("remove the `\\(`, `\\[`, `\\)` or `\\]` that has no partner")
            } else if text.contains("allowed only in math mode") {
                let command = command(text)?;
                let environment = between(text, "\\begin{", "}");
                let name = environment.unwrap_or(command);
                let here = self.outside_math(command);
                // A macro of the paper can use it.
                let user = here
                    .as_ref()
                    .map_or_else(|| self.last_call(command), |_| None);
                let is_own = |(user, _): &(String, Span)| self.paper.is_defined(user);
                let kept = user.as_ref().filter(|user| !is_own(user));
                let kept = kept.and_then(|_| self.kept(command));
                if let Some((user, call)) = user.filter(|_| kept.is_none()) {
                    return Some(self.in_call(command, &user, call));
                }
                Diagnostic::error(
                    "math-outside-math-mode",
                    format!("`{name}` only works in a formula"),
                )
                .at(here.or(kept), "this text is not in a formula")
                .help(if self.here().is_some_and(|at| self.is_shifted(at)) {
                    LOOK_FOR_DOLLAR
                } else {
                    "put the formula between `$` and `$`, or `\\[` and `\\]`"
                })
            } else if text.starts_with("\\verb ") {
                let here = self.back("\\verb");
                let line = |at: &Span| self.paper.written(&at.file, at.line);
                let ends = |at: &Span| Some(verb_ends(&line(at)?, at.end_column as usize - 1));
                if here.as_ref().and_then(ends) == Some(true) {
                    return Some(verb_in_argument(here));
                }
                Diagnostic::error("unclosed-verb", "`\\verb` does not end on its line")
                .at(here, "the text begins here")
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
        Some(self.unknown_option(package.as_deref(), option))
    }

    fn unknown_option(&self, package: Option<&str>, option: &str) -> Diagnostic {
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
        Diagnostic::error("unknown-option", message)
            .at(self.back(option), "this option")
            .help(help)
    }

    /// The last line that loads a package or class. TeX can have gone on to the
    /// next one.
    fn loads(&self, name: &str) -> Option<Span> {
        let point = self.point?;
        let here = self.back(name);
        here.or_else(|| self.paper.before(&point.file, point.line, name))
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
        // The package `url` says it in this way.
        if let Some((user, _)) = shown.split_once(" used in a moving argument") {
            let user = user.rsplit_once("->").map_or(user, |(_, user)| user);
            return Diagnostic::error(
                "wrong-place",
                format!("`{user}` does not work in a heading or a caption without `\\protect`"),
            )
            .at(self.unprotected(user), "nothing protects this one")
            .help(MOVING);
        }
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
            .or(self.fact.first.split_once(" ..."))
            .map(|(user, _)| user.trim());
        let user = user.and_then(command);
        let mut wrong = None;
        if let Some(user) = user {
            let files = [&self.fact.inside, &self.paper.entry];
            let inside = files.into_iter().find_map(|file| {
                let mut places = self.paper.all(file, name).into_iter();
                places.find(|span| {
                    let line = self.paper.line(file, span.line);
                    line.is_some_and(|line| line.contains(user))
                })
            });
            if let Some(inside) = inside {
                found = found
                    .at(self.first(user), format!("`{user}` uses it"))
                    .related(
                        Some(inside.clone()),
                        format!("in the definition of `{user}`"),
                    );
                wrong = Some(inside);
            }
        } else {
            wrong = self.first(name);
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
        let read = self.fact.source.as_deref().unwrap_or_default().trim_end();
        let help = "close the formula in the same paragraph, or write `\\$` for a dollar sign";
        // The character or the command that needs a formula. TeX is in none if it stops at
        // this, whatever the source looks like.
        let again = self.fact.again.as_deref();
        let sign = ["_", "^"].into_iter().find(|sign| match again {
            Some(token) => token == *sign,
            None => read.ends_with(sign),
        });
        let name = match again {
            Some(token) => command(token),
            None => None,
        };
        let is_math = |name: &&str| argument::is_math(name);
        let name = name.filter(is_math);
        let is_text = sign.is_some() || name.is_some();
        // It can be in the definition of the last command, of which TeX can have read the
        // argument already, as in `\frac12`.
        let last = || command(&read[read.rfind('\\')?..]).filter(is_math);
        let name = name.or_else(|| last().filter(|_| sign.is_none()));
        let is_text = is_text || name.is_some_and(|name| read.ends_with(name));
        let last = match name {
            Some(name) => self.outside_math(name),
            None => self.last_command(),
        };
        let name = name.filter(|_| is_text || last.is_some());
        let open = self.here().filter(|_| !is_text);
        let open = open.and_then(|at| self.structure.unclosed_math(at));
        let outside = |name: &str, here: Option<Span>| {
            let is_shifted = self.here().is_some_and(|at| self.is_shifted(at));
            Diagnostic::error(
                "math-outside-math-mode",
                format!("`{name}` only works in a formula"),
            )
            .at(here, "this text is not in a formula")
            .help(if is_shifted {
                LOOK_FOR_DOLLAR
            } else {
                "put the formula between `$` and `$`, or `\\[` and `\\]`"
            })
        };
        // A macro can have it.
        let what = sign.or(name).filter(|_| again.is_some());
        let what = what.filter(|what| self.outside_math(what).is_none());
        let mut kept = None;
        if let Some((what, (name, call))) =
            what.and_then(|what| Some((what, self.last_call(what)?)))
        {
            if !self.paper.is_defined(&name) {
                kept = self.kept(what);
            }
            if kept.is_none() {
                return self.in_call(what, &name, call);
            }
            if sign.is_none() {
                return outside(what, kept);
            }
        }
        let script = sign.map(|sign| (sign, kept.or_else(|| self.outside_math(sign))));
        if let Some((sign, here)) = script.filter(|_| open.is_none()) {
            let plain = if sign == "_" { "\\_" } else { "\\^{}" };
            let found = Diagnostic::error(
                "math-outside-math-mode",
                format!("`{sign}` only works in a formula"),
            )
            .at(here.clone(), "this text is not in a formula");
            // With one `$` too few, the formula has the wrong end.
            if self.here().is_some_and(|at| self.is_shifted(at)) {
                return found.help(LOOK_FOR_DOLLAR);
            }
            return found
                .help(format!(
                    "write `$...$` around the formula, or `{plain}` for the character itself"
                ))
                .fix("show the character", here, plain);
        }
        if let Some((open, mark)) = open {
            return self.open_formula(open, mark);
        }
        if read.is_empty() {
            // An empty line, or the end of the paragraph.
            return Diagnostic::error("unclosed-math", "a formula begins, but does not end")
                .help(help);
        }
        // Inside of a formula, TeX says the same for what ends it.
        let at = last.as_ref().and_then(|span| {
            let line = self.paper.line(&span.file, span.line)?;
            let mut letters = line.char_indices();
            Some((span.line, letters.nth(span.column as usize - 1)?.0))
        });
        let is_text = is_text
            || at.or(self.here()).is_some_and(|at| {
                !self.structure.is_math(at) || self.structure.is_in_text_argument(at)
            });
        match name.filter(|_| is_text) {
            Some(name) => outside(name, last),
            None => Diagnostic::error(
                "math-mode-mismatch",
                "a formula begins or ends where TeX does not expect it",
            )
            .help(
                "look before this place for a `$` without a partner, and for something that only \
                 works in a formula or only outside of one",
            ),
        }
    }

    /// Something that needs a formula in an argument that TeX has kept, such as the one of
    /// `\title`.
    fn kept(&self, what: &str) -> Option<Span> {
        let point = self.point?;
        let around = point.around.as_ref()?;
        let line = self.paper.line(&point.file, point.line)?;
        let read = line.get(..point.end?)?;
        let call = command(&read[read.rfind('\\')?..])?;
        if !argument::is_showing(call) {
            return None;
        }
        let is_text = |file: &str, at| Structure::new(self.paper, file).is_text(at);
        let paper = self.paper;
        paper.kept(&point.file, (point.line, point.end?), what, around, is_text)
    }

    /// Something that needs a formula is not on the line, but this command has brought it.
    fn in_call(&self, token: &str, name: &str, call: Span) -> Diagnostic {
        const NO_FORMULA: &str = "this text is not in a formula";
        let error = |what: &str| {
            Diagnostic::error(
                "math-outside-math-mode",
                format!("{what} only works in a formula"),
            )
        };
        let is_sign = matches!(token, "_" | "^");
        // Nobody knows the insides of a command.
        let is_known = || {
            let files = self.paper.files(&["tex", "sty", "cls"]);
            let mut files = files.iter();
            argument::is_math(token) || files.any(|file| !self.paper.all(file, token).is_empty())
        };
        let is_shown = is_sign || token.len() > 2 && token.starts_with('\\') && is_known();
        let is_shifted = self.here().is_some_and(|at| self.is_shifted(at));
        let brings = self.paper.macros().brings(name, token);
        if !is_shown || !brings && argument::is_math(name) {
            let found = error(&if argument::is_math(name) {
                format!("`{name}`")
            } else {
                format!("something in `{name}`")
            });
            return found.at(Some(call), NO_FORMULA).help(if is_shifted {
                LOOK_FOR_DOLLAR
            } else {
                "put the formula between `$` and `$`, or `\\[` and `\\]`"
            });
        }
        let found = error(&format!("`{token}`"));
        if !brings {
            return found
                .at(Some(call), format!("something that `{name}` shows has it"))
                .help(format!(
                    "look for a `{token}` that is not between `$` and `$` in the text that \
                     `{name}` shows"
                ));
        }
        let found = found.at(
            Some(call),
            format!("`{name}` uses it, and this text is not in a formula"),
        );
        let inside = self.paper.used(name, token);
        let found = match &inside {
            Some(_) => found.related(inside, format!("in the definition of `{name}`")),
            None => found,
        };
        if is_shifted {
            return found.help(LOOK_FOR_DOLLAR);
        }
        found.help(match token {
            "_" | "^" => format!(
                "write `{}` in the definition for the character itself, or put the formula there \
                 between `$` and `$`",
                if token == "_" { "\\_" } else { "\\^{}" }
            ),
            _ => format!(
                "put `{name}` between `$` and `$`, or do this with the formula in its definition"
            ),
        })
    }

    /// Whether text can be outside of a formula because a `$` is missing before it. TeX
    /// was in the text, so the source must have pairs of `$` before this place.
    fn is_shifted(&self, at: Place) -> bool {
        self.structure.is_shifted(at.0) && !self.structure.is_math(at)
    }

    /// With more than one `$` in the paragraph, only the author knows which of
    /// them has no partner.
    fn open_formula(&self, open: Span, mark: &str) -> Diagnostic {
        let found = Diagnostic::error("unclosed-math", "a formula begins, but does not end");
        let dollars = self.structure.dollars(open.line);
        if mark == "$" && dollars > 1 {
            return found
                .at(Some(open), "TeX is in the formula that begins here")
                .help(
                    "look for a `$` without a partner in this paragraph: it can be before this \
                     one, because TeX pairs them from the beginning",
                );
        }
        found
            .at(Some(open), format!("this `{mark}` has no partner"))
            .help("close the formula in the same paragraph, or write `\\$` for a dollar sign")
    }

    /// An environment that is a formula of its own begins where none can.
    fn begins_formula(&self, text: &str) -> Option<Diagnostic> {
        if !text.starts_with("Bad math environment delimiter")
            && !text.contains("allowed only in paragraph mode")
        {
            return None;
        }
        let at = self.here()?;
        let line = self.paper.text(&self.point?.file)?;
        let line = line.lines().nth(at.0 as usize - 1)?.trim_start();
        let name = between(line.strip_prefix("\\begin")?, "{", "}")?;
        let here = self.back(&format!("\\begin{{{name}}}"));
        let from = here.as_ref().map_or(at, |here| (here.line, 0));
        let open = self.structure.unclosed_math(from);
        if let Some((open, mark)) = open {
            let label = format!("`{name}` does not work in a formula");
            return Some(self.open_formula(open, mark).related(here, label));
        }
        let message = format!("`{name}` does not work in a formula or in a line of text");
        let found = Diagnostic::error("math-mode-mismatch", message);
        Some(found.at(here, "this begins a formula of its own").help(
            "end the formula or the box before it, or use `aligned`, `gathered` or `split` inside \
             of a formula",
        ))
    }

    /// `Command \item invalid in math mode`.
    fn not_in_a_formula(&self, name: &str) -> Diagnostic {
        let here = self.back(name);
        let open = self.here().and_then(|at| {
            // An `\item` can begin a line in the middle of the formula.
            let end = here.as_ref().map_or(at, |here| (here.line, 0));
            self.structure
                .unclosed_math(at)
                .or(self.structure.unclosed_math(end))
        });
        if let Some((open, mark)) = open {
            let label = format!("`{name}` does not work in a formula");
            return self.open_formula(open, mark).related(here, label);
        }
        Diagnostic::error(
            "wrong-place",
            format!("`{name}` does not work in a formula"),
        )
        .at(here, "a formula is open here")
        .help("end the formula before it")
    }

    /// The second of two scripts. TeX has read a formula with rows before it
    /// looks at its scripts.
    fn second_script(&self, mark: &str) -> Option<Span> {
        let read = self.fact.source.as_deref().unwrap_or_default();
        if read.trim_end().ends_with(mark) {
            return self.back(mark);
        }
        self.structure.second_script(self.here()?, mark)
    }

    /// A letter such as `ü` that TeX has just read in a formula. It is an accent for
    /// TeX, or a command.
    fn letter(&self) -> Option<Diagnostic> {
        let at = self.point?;
        let line = self.paper.line(&at.file, at.line)?;
        let end = at.end?;
        let last = line.get(..end)?.chars().next_back();
        let letter = last.filter(|c| !c.is_ascii() && c.is_alphabetic())?;
        let from = end - letter.len_utf8();
        let here = self.paper.part(&at.file, at.line, from, end);
        let message = format!("`{letter}` is text, which a formula cannot have");
        let found = Diagnostic::error("wrong-place", message)
            .at(here, "a formula is open here")
            .help("write text in a formula as `\\text{...}`, with `\\usepackage{amsmath}`");
        Some(found)
    }

    /// A command that needs a group has none.
    fn without_braces(&self) -> Diagnostic {
        if let Some(found) = self.letter() {
            return found;
        }
        let seen = self.point.and_then(|point| {
            let seen = self.paper.seen(&point.file, point.line, point.end?)?;
            Some((point, seen))
        });
        let script = seen.as_ref().and_then(|(point, seen)| {
            let takes = |name: &str| arity(name) != usize::MAX;
            let around = point.around.as_ref();
            let (from, to) = argument::bare_script(&seen.text, around, takes)?;
            let before = seen.text[..from].trim_end();
            let (line, at) = seen.point(from);
            let here = self.paper.part(&point.file, line, at, at + to - from)?;
            Some((&before[before.len() - 1..], &seen.text[from..to], here))
        });
        if let Some((mark, name, here)) = script {
            return Diagnostic::error(
                "missing-left-brace",
                format!("the script behind `{mark}` starts with `{name}` and has no braces"),
            )
            .at(Some(here), "this needs braces around it")
            .help(format!(
                "put `{name}` and its argument in braces: `{mark}{{{name} ...}}`"
            ));
        }
        Diagnostic::error("missing-left-brace", "a `{` is missing before this place")
            .help("the command before this place takes its text in braces")
    }

    fn no_item(&self) -> Diagnostic {
        let list = self
            .here()
            .and_then(|at| self.structure.innermost(at, is_list));
        let name = list
            .as_ref()
            .map_or("a list".to_owned(), |(name, _)| format!("the `{name}`"));
        Diagnostic::error(
            "missing-item",
            format!("{name} has something before its first `\\item`, or none at all"),
        )
        .at(list.map(|(_, span)| span), "it begins here")
        .help("begin each entry with `\\item`")
    }

    /// `Illegal pream-token (z)`, or `Illegal character in array arg`.
    fn column_type(&self, text: &str) -> Diagnostic {
        let table = self
            .here()
            .and_then(|at| self.structure.table_without_columns(at));
        if let Some((name, span)) = table {
            return Diagnostic::error(
                "unknown-column-type",
                format!("the `{name}` does not say which columns it has"),
            )
            .at(Some(span), "its columns are missing")
            .help(format!(
                "write a letter for each column, as in `\\begin{{{name}}}{{lcr}}`"
            ));
        }
        let letter = between(text, "pream-token (", ")");
        let letter = letter.filter(|letter| letter.chars().count() == 1);
        let message = match letter {
            Some(letter) => format!("there is no column type `{letter}`"),
            None => "a table has a column of an unknown type".to_string(),
        };
        Diagnostic::error("unknown-column-type", message)
            .help("the usual types are `l`, `c`, `r` and `p{3cm}`")
    }

    /// `Misplaced \noalign` is for a line between the rows, and `Misplaced
    /// \omit` for something that must begin a cell.
    fn misplaced(&self, text: &str) -> Diagnostic {
        let code = "misplaced-table-command";
        let last = self.last_command().and_then(|span| {
            let line = self.paper.line(&span.file, span.line)?;
            let at = line.char_indices().nth(span.column as usize - 1)?.0;
            Some((command(&line[at..])?.to_string(), (span.line, at), span))
        });
        let last = last.filter(|(name, ..)| LINES.contains(&&**name) || name == "\\multicolumn");
        // `\bottomrule ->\noalign` names the command, and of the lines only
        // `\cline` begins with an `\omit`.
        let named = self.fact.first.split_once("->");
        let named = named.map(|(name, _)| name.trim());
        let named = named.filter(|name| LINES.contains(name));
        let named = named.or_else(|| text.contains("omit").then_some("\\cline"));
        let open = || self.structure.open_rule(self.here()?, named);
        let Some((name, at, span)) = last.or_else(open) else {
            return Diagnostic::error(code, sentence(text)).help(
                "look for a missing `\\\\` at the end of the row before, or for a command that \
                 only works in a table",
            );
        };
        let is_entry = || !self.paper.all(&span.file, "\\begin{document}").is_empty();
        if !self.structure.is_in_table(at) && !is_entry() {
            // Another file can have begun it.
            return Diagnostic::error(
                code,
                format!("`{name}` only works in a table, directly after the end of a row"),
            )
            .at(Some(span), "no row has ended before this")
            .help("end the row before with `\\\\`, if this is in a table");
        }
        if !self.structure.is_in_table(at) {
            return Diagnostic::error(code, format!("`{name}` only works in a table"))
                .at(Some(span), "no table is open here")
                .help("put it between the `\\begin` and `\\end` of a table");
        }
        if name == "\\multicolumn" {
            return Diagnostic::error(code, "`\\multicolumn` must be the first thing in its cell")
                .at(Some(span), "something comes before this")
                .help("write an `&` before it, or end the row before with `\\\\`");
        }
        let end = self.structure.row_is_open(at);
        let end = end.then(|| self.structure.end_of_row(at)).flatten();
        Diagnostic::error(
            code,
            format!("`{name}` must come directly after the end of a row"),
        )
        .at(Some(span), "the row before has not ended")
        .help("end the row before with `\\\\`")
        .fix("end the row", end, " \\\\")
    }

    /// TeX has reached one of its limits. Some of them only a command without
    /// an end reaches, and others a large picture as well.
    fn endless(&self, text: &str) -> Diagnostic {
        let nested = [
            "input stack",
            "text input levels",
            "grouping levels",
            "parameter stack",
            "semantic nest",
            "save size",
            "expansion depth",
        ];
        let last = self.last_command().and_then(|span| {
            let line = self.paper.line(&span.file, span.line)?;
            let at = line.char_indices().nth(span.column as usize - 1)?.0;
            Some((command(&line[at..])?.to_string(), span))
        });
        let itself = last.and_then(|(name, here)| {
            let itself = self.paper.uses_itself(&here.file, &name)?;
            Some((name, itself, here))
        });
        let limit = sentence(text);
        if let Some((name, itself, here)) = itself {
            return Diagnostic::error(
                "runaway-document",
                format!("`{name}` never ends, because it uses itself"),
            )
            .at(Some(itself), "here it begins again")
            .related(Some(here), "TeX was here")
            .note(limit)
            .help(format!(
                "take `{name}` out of its own definition, or let a condition end it"
            ));
        }
        let look =
            "look for a command or a file that uses itself, such as `\\newcommand{\\a}{\\a}`";
        if nested.iter().any(|part| text.contains(part)) {
            return Diagnostic::error("runaway-document", "the document never ends")
                .note(limit)
                .help(look);
        }
        Diagnostic::error(
            "tex-capacity",
            "the document needs more memory than TeX has",
        )
        .note(limit)
        .help(format!(
            "{look}; a large picture or table can need this much, too: put it into a file of \
                 its own, or use the engine `lualatex`, which has no such limit"
        ))
    }

    /// `Paragraph ended before \a was complete`, or the same for a file.
    /// Without a proof in the source, the words of TeX say more.
    fn unclosed(&self, user: Option<&str>, paragraph: bool) -> Option<Diagnostic> {
        let at = self.point?;
        let Some((file, begin, is_brace)) = self.opened() else {
            // TeX has read no brace of the source here.
            return self.wrong_columns(user);
        };
        if !is_brace && let Some(found) = self.open_bracket(&file, begin) {
            return Some(found);
        }
        // This is what TeX has read, and the others are around it.
        let last = if file == at.file { at.line } else { u32::MAX };
        let mut open = Structure::new(self.paper, &file).open_braces(last);
        open.retain(|(brace, _)| *brace >= begin);
        let is_closed = is_brace && open.first().is_none_or(|(brace, _)| *brace != begin);
        if is_closed {
            // The source seems to have an end of it, so it says nothing about it.
            let user = Structure::new(self.paper, &file).user_at(begin);
            open = vec![(begin, user)];
        }
        // The user can be something inside of LaTeX.
        let mut braces = open.iter().rev();
        let brace = braces.find(|(_, command)| command.as_deref() == user && user.is_some());
        let Some(found) = brace.or(open.first()) else {
            return self.wrong_columns(user);
        };
        // A comment can hide the end of a brace while another one stays open.
        let near = open.iter().filter(|(brace, _)| brace.0 == found.0.0);
        let comment = self.paper.hiding(&file, found.0, near.count(), is_brace);
        let comment = comment.filter(|_| !is_closed);
        let is_hidden =
            |brace| comment.is_none() && self.paper.hiding(&file, brace, 1, is_brace).is_some();
        let structure = Structure::new(self.paper, &file);
        let taken = structure.taken_brace(found.0);
        // One in another paragraph is a mistake of its own.
        let taken = taken.filter(|((line, _), _)| structure.paragraph(*line) <= found.0.0);
        let taken = taken.filter(|((line, from), _)| {
            let text = self.paper.written(&file, *line);
            !text.is_some_and(|text| cover::is_code(&text, *from))
        });
        let taken = taken.filter(|(brace, _)| match comment {
            Some(_) => brace.0 == found.0.0,
            None => !is_hidden(*brace),
        });
        let first = open.first().filter(|_| is_hidden(found.0)).cloned();
        let ((line, from), command) = first.or(taken).unwrap_or_else(|| found.clone());
        let brace = self.paper.part(&file, line, from, from + 1)?;
        let message = match (command.as_deref(), paragraph) {
            (Some(command), true) => {
                format!("the argument of `{command}` does not end in its paragraph")
            }
            (Some(command), false) => format!("the argument of `{command}` is never closed"),
            (None, true) => "a `{` has no matching `}` in its paragraph".to_string(),
            (None, false) => "a `{` has no matching `}`".to_string(),
        };
        let found = Diagnostic::error("unclosed-brace", message);
        if let Some((percent, is_sign)) = comment {
            let found = found
                .at(
                    Some(percent.clone()),
                    "this `%` begins a comment, which hides the `}`",
                )
                .related(Some(brace), "the `{` without a `}`");
            // It would show the backslash.
            let is_literal = match command.as_deref() {
                Some("\\url") => !self.paper.has_package("hyperref"),
                user => user == Some("\\path"),
            };
            if is_literal {
                return Some(found.help(
                    "in an argument, an address cannot have a `%`: define it in the preamble \
                     with `\\urldef{\\address}\\url{...}`, and write `\\address` here",
                ));
            }
            return Some(if is_sign {
                found.help("write `\\%` for the character itself").fix(
                    "show the character",
                    Some(percent),
                    "\\%",
                )
            } else {
                found.help("put the `}` before the comment")
            });
        }
        let gave_up = if paragraph {
            "the paragraph ends here, but not the argument"
        } else {
            "TeX has read up to here"
        };
        let end = self.paper.whole(&at.file, at.line);
        let end = end.filter(|end| end.file != brace.file || end.line > brace.line);
        let found = found
            .at(Some(brace), "this `{` has no matching `}`")
            .related(end, gave_up);
        Some(found.help(if paragraph {
            "add the missing `}`, or remove the empty line from the argument"
        } else {
            "add the missing `}`"
        }))
    }

    /// The file and the place where TeX has begun to read what it has not found the end
    /// of: at a `{`, or behind a command, so that no brace before it matters.
    fn opened(&self) -> Option<(String, Place, bool)> {
        let at = self.point?;
        let shown = self.fact.open.as_deref()?.trim();
        let is_paragraph = self.fact.text.starts_with("Paragraph");
        // TeX notices the end of a file when it is back in the one before.
        let others = self.fact.read.iter().rev();
        let others = others.filter(|file| !is_paragraph && **file != at.file);
        let mut found: Vec<(&String, Place)> = Vec::new();
        for file in std::iter::once(&at.file).chain(others) {
            if found.iter().any(|(known, _)| *known == file) {
                continue;
            }
            let last = if *file == at.file { at.line } else { u32::MAX };
            let all = self.paper.shown(file, shown, last, is_paragraph);
            found.extend(all.into_iter().map(|place| (file, place)));
        }
        let from = self.structure.paragraph(at.line);
        if is_paragraph && found.iter().any(|(_, place)| place.0 >= from) {
            found.retain(|(_, place)| place.0 >= from);
        }
        // Two titles can begin with the same words, and one of them is right.
        if found.len() > 1 {
            found.retain(|(file, place)| {
                let last = if **file == at.file { at.line } else { u32::MAX };
                let open = Structure::new(self.paper, file).open_braces(last);
                open.iter().any(|(brace, _)| brace == place)
            });
        }
        let [(file, found)] = found[..] else {
            return None;
        };
        // In `\item[{a} b`, TeX looks for the `]`.
        let written = self.paper.written(file, found.0)?;
        let is_option = written.get(..found.1)?.trim_end().ends_with('[');
        let is_brace = shown.starts_with('{') && !is_option && !ends(shown);
        Some((file.clone(), found, is_brace))
    }

    /// An option that TeX has begun to read behind this `[`, without a `]` up to its end.
    fn open_bracket(&self, file: &str, from: Place) -> Option<Diagnostic> {
        let at = self.point?;
        let (line, start) = from;
        let written = self.paper.written(file, line)?;
        let start = written.get(..start)?.trim_end().strip_suffix('[')?.len();
        let lines = if file == at.file { at.line } else { u32::MAX };
        let mut depth = 0_u32;
        for number in line..=lines {
            let Some(text) = self.paper.line(file, number) else {
                break;
            };
            let mut signs = code(&text).bytes().enumerate();
            while let Some((at, sign)) = signs.next() {
                match sign {
                    b'\\' => drop(signs.next()),
                    _ if (number, at) <= (line, start) => {}
                    b'{' => depth += 1,
                    // With an end here, TeX looks for something else.
                    b'}' => depth = depth.checked_sub(1)?,
                    b']' if depth == 0 => return None,
                    _ => {}
                }
            }
        }
        // An open brace in it is what hides the `]`.
        (depth == 0).then_some(())?;
        let text = self.paper.line(file, line)?;
        let user = code(&text).get(..start)?.trim_end();
        let user = user.rfind('\\').and_then(|at| match command(&user[at..])? {
            "\\begin" => Some(user[at..].to_string()),
            name => (at + name.len() == user.len()).then(|| name.to_string()),
        });
        let message = match user {
            Some(user) => format!("the option of `{user}` does not end"),
            None => "a `[` has no matching `]`".to_string(),
        };
        Some(
            Diagnostic::error("unclosed-bracket", message)
                .at(
                    self.paper.part(file, line, start, start + 1),
                    "this `[` has no matching `]`",
                )
                .help("add the missing `]`"),
        )
    }

    /// The `{` in a formula that is still open where the formula ends.
    fn open_in_formula(&self) -> Option<Diagnostic> {
        let at = self.point?;
        let ((line, from), user) = self.structure.open_in_formula(self.here()?)?;
        let message = match user {
            Some(user) => format!("the argument of `{user}` is never closed"),
            None => "a `{` has no matching `}`".to_string(),
        };
        Some(
            Diagnostic::error("unclosed-brace", message)
                .at(
                    self.paper.part(&at.file, line, from, from + 1),
                    "this `{` has no matching `}`",
                )
                .help("add the missing `}` before the end of the formula"),
        )
    }

    /// `\verb` in an argument, where TeX has read its text as if it was no code.
    fn verb(&self) -> Option<Diagnostic> {
        let (point, around) = self.point.and_then(|at| Some((at, at.around.as_ref()?)))?;
        let seen = self.paper.seen(&point.file, point.line, point.end?)?;
        let written = seen.written(|line| self.paper.written(&point.file, line))?;
        let signs = ["_", "^"].into_iter();
        let mut begins =
            signs.filter_map(|sign| argument::verb(&seen.text, &written, sign, around));
        let (line, at) = seen.point(begins.next()?);
        let verb = self.paper.part(&point.file, line, at, at + "\\verb".len());
        Some(verb_in_argument(verb))
    }

    /// `\cline{2}` without its last column.
    fn wrong_columns(&self, user: Option<&str>) -> Option<Diagnostic> {
        let user = user?;
        let name = ["\\cline", "\\cmidrule"]
            .into_iter()
            .find(|name| user.contains(&name[1..]))?;
        let is_wrong = |columns: &str| !columns.contains('-');
        let call = self
            .structure
            .wrong_argument(self.here()?, name, is_wrong)?;
        Some(
            Diagnostic::error(
                "wrong-argument",
                format!("`{name}` needs a first and a last column"),
            )
            .at(Some(call), "its argument is not of this kind")
            .help(format!(
                "write both, such as `{name}{{2-3}}` or `{name}{{2-2}}`"
            )),
        )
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
        // The line can be in another file than the end.
        let start = self.point.zip(line).and_then(|(at, line)| {
            let what = format!("\\begin{{{begin}}}");
            let here = self.paper.on_line(&at.file, line, &what);
            here.or_else(|| {
                let files = self.fact.read.iter();
                let mut places = files.filter_map(|file| self.paper.on_line(file, line, &what));
                places.next().filter(|_| places.next().is_none())
            })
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
        let end = name.rsplit_once('.').map(|(_, end)| end);
        let at = if matches!(end, Some("sty" | "cls")) {
            self.loads(stem)
        } else {
            self.back(name).or_else(|| self.back(stem))
        };
        missing_file(self.paper, name, at)
    }
}

/// What to do with an address that LaTeX writes to other places.
const MOVING: &str = "write `\\protect\\url{...}`; for an address with a `%` or `#`, define it in the \
                      preamble with `\\urldef{\\address}\\url{...}`, and write `\\protect\\address` here";

/// Whether the `{` at the beginning of a text has its `}` in it.
fn ends(text: &str) -> bool {
    let mut depth = 0;
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '\\' => drop(letters.next()),
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return true;
        }
    }
    false
}

fn is_list(name: &str) -> bool {
    ["itemize", "enumerate", "description"].contains(&name)
}

fn is_float(name: &str) -> bool {
    ["figure", "table"].contains(&name.trim_end_matches('*'))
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
        let mut names = calls.filter_map(|call| paper.on_line(file, call.line, stem));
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

/// Whether the text of a `\verb` has its last letter on the line. `from` counts the
/// letters before its first one.
fn verb_ends(line: &str, from: usize) -> bool {
    let mut letters = line.chars().skip(from).skip_while(|c| *c == '*');
    letters
        .next()
        .is_some_and(|mark| letters.any(|c| c == mark))
}

/// `\verb` in an argument, where it cannot change how TeX reads its text.
fn verb_in_argument(here: Option<Span>) -> Diagnostic {
    Diagnostic::error(
        "unclosed-verb",
        "`\\verb` does not work in an argument of another command",
    )
    .at(here, "")
    .help("write `\\texttt{...}` with `\\_`, `\\%` and so on for the special characters")
}
