//! The files of the paper, as far as diagnostics need them.
#![allow(clippy::cast_possible_truncation)] // No paper has 2^32 lines.

use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use super::argument::{self, Around, Macros, Role, Seen, culprit, is_escaped};
use super::cover::Covers;
use super::structure::Structure;
use super::{Diagnostic, Span};
use crate::build::generated::{self, MAX_METADATA};

/// The text of a file in the project. It follows no links, because a log
/// decides what to read.
pub(super) fn text(project_root: &Path, file: &str) -> Option<String> {
    let bytes = generated::read(
        project_root,
        project_root,
        &project_root.join(file),
        MAX_METADATA,
    );
    String::from_utf8(bytes.ok()?).ok()
}

/// The lines that diagnostics are about.
#[derive(Debug, Clone, Default)]
pub(crate) struct Sources {
    lines: BTreeMap<(String, u32), String>,
}

impl Sources {
    pub(crate) fn read(project_root: &Path, diagnostics: &[Diagnostic]) -> Self {
        let mut wanted: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        for one in diagnostics {
            let spans = one.related.iter().map(|related| related.span.clone());
            for span in spans.chain(one.span()) {
                wanted.entry(span.file).or_default().push(span.line);
            }
        }
        let mut lines = BTreeMap::new();
        for (file, numbers) in wanted {
            let Some(text) = text(project_root, &file) else {
                continue;
            };
            let text = text.lines().collect::<Vec<_>>();
            for number in numbers {
                if let Some(line) = text.get((number as usize).wrapping_sub(1)) {
                    lines.insert((file.clone(), number), (*line).to_string());
                }
            }
        }
        Self { lines }
    }

    pub(super) fn line(&self, file: &str, line: u32) -> Option<&str> {
        let line = self.lines.get(&(file.to_string(), line))?;
        Some(line)
    }
}

/// How the names that an engine gives to files lead to files of the project.
pub(crate) struct Names<'a> {
    pub(crate) project_root: &'a Path,
    /// Where a name can begin, the most likely directory first.
    pub(crate) roots: Vec<PathBuf>,
    /// The main file, and the directory in which texe can have a copy of it
    /// with more citations. The lines of both are the same.
    pub(crate) entry: PathBuf,
    pub(crate) generated: PathBuf,
}

impl Names<'_> {
    /// The path from the project's root. A file from elsewhere keeps its name.
    pub(crate) fn in_project(&self, name: &str) -> String {
        let path = Path::new(name);
        let mut places = self.roots.iter().map(|root| root.join(path));
        let known = if path.is_absolute() {
            Some(path.to_path_buf())
        } else {
            places.find(|place| place.is_file())
        };
        let own = |path: &Path| relative(self.project_root, path);
        let Some(path) = known.and_then(|path| own(&path)) else {
            return name.replace('\\', "/");
        };
        let copies = own(&self.generated).unwrap_or_default();
        let is_copy = Path::new(&path).starts_with(copies)
            && Path::new(&path).file_name() == self.entry.file_name();
        own(&self.entry).filter(|_| is_copy).unwrap_or(path)
    }
}

/// The source of a paper, for a search for the places of mistakes.
pub(crate) struct Paper<'a> {
    names: &'a Names<'a>,
    /// The main file, by its path from the project's root.
    pub(super) entry: String,
    covers: OnceCell<Covers>,
    /// Covered, if they have TeX code.
    texts: RefCell<BTreeMap<String, Option<Rc<str>>>>,
    /// Where the lines of these files begin.
    starts: RefCell<BTreeMap<String, Rc<Vec<usize>>>>,
    macros: OnceCell<Macros>,
}

impl<'a> Paper<'a> {
    pub(crate) fn new(names: &'a Names<'a>, entry: &Path) -> Self {
        Self {
            names,
            entry: entry.to_string_lossy().replace('\\', "/"),
            covers: OnceCell::new(),
            texts: RefCell::default(),
            starts: RefCell::default(),
            macros: OnceCell::new(),
        }
    }

    /// The path from the project's root, if this is one of the paper's files.
    pub(super) fn own(&self, name: &str) -> Option<String> {
        let file = self.names.in_project(name.trim_matches('"'));
        let inside = Path::new(&file).is_relative() && !file.starts_with(".texe/");
        (inside && self.names.project_root.join(&file).is_file()).then_some(file)
    }

    pub(super) fn text(&self, file: &str) -> Option<Rc<str>> {
        let root = self.names.project_root;
        let covers = self.covers.get_or_init(|| {
            let mut covers = Covers::default();
            let files = self.files(&["tex", "sty", "cls"]).into_iter();
            for text in files.filter_map(|file| text(root, &file)) {
                covers.learn(&text);
            }
            covers
        });
        let mut texts = self.texts.borrow_mut();
        let read = || {
            let text = text(root, file)?;
            let is_code = Path::new(file).extension().is_none_or(|end| end != "bib");
            Some(if is_code { covers.cover(&text) } else { text }.into())
        };
        texts.entry(file.to_string()).or_insert_with(read).clone()
    }

    pub(super) fn line(&self, file: &str, line: u32) -> Option<String> {
        let text = self.text(file)?;
        let from = *self.starts(file).get(line.checked_sub(1)? as usize)?;
        text[from..].lines().next().map(str::to_string)
    }

    /// A line as the author has written it, which is also what a log shows. It is as
    /// long as the covered one.
    pub(super) fn written(&self, file: &str, line: u32) -> Option<String> {
        let text = text(self.names.project_root, file)?;
        let line = text.lines().nth(line.checked_sub(1)? as usize)?;
        Some(line.to_string())
    }

    fn starts(&self, file: &str) -> Rc<Vec<usize>> {
        if let Some(known) = self.starts.borrow().get(file) {
            return known.clone();
        }
        let found = Rc::new(self.text(file).map_or_else(Vec::new, |text| starts(&text)));
        let mut known = self.starts.borrow_mut();
        known.insert(file.to_string(), found.clone());
        found
    }

    /// The first `what` on a line.
    pub(super) fn on_line(&self, file: &str, line: u32, what: &str) -> Option<Span> {
        let text = self.line(file, line)?;
        let from = *places(code(&text), what).first()?;
        span(file, line, &text, from, from + what.len())
    }

    /// The `what` that TeX has stopped at, if it has read the line up to `end`: `is_wrong`
    /// tells it by the text that TeX has read, the byte in it and the place.
    pub(super) fn culprit(
        &self,
        file: &str,
        (line, end): (u32, usize),
        what: &str,
        around: Option<&Around>,
        is_wrong: impl Fn(&str, usize, (u32, usize)) -> bool,
    ) -> Option<Span> {
        let seen = self.seen(file, line, end)?;
        let found = places(&seen.text, what).into_iter();
        let found: Vec<_> = found.map(|at| (at, at + what.len())).collect();
        let is_for_formula = !what.starts_with('\\') || argument::is_math(what);
        let is_wrong = |at| {
            is_wrong(&seen.text, at, seen.point(at))
                && match self.macros().role(&seen.text[..at]) {
                    Role::Shown => true,
                    // An unknown command is wrong everywhere.
                    Role::Unsure => !is_for_formula,
                    Role::Hidden => false,
                }
        };
        let brings = |at: usize| {
            let name = command(&seen.text[at..]).unwrap_or_default();
            self.macros().brings(name, what) && Structure::new(self, file).is_text(seen.point(at))
        };
        let found = culprit(&seen.text, &found, around, is_wrong, brings)?;
        let (line, from) = seen.point(found);
        self.part(file, line, from, from + what.len())
    }

    /// The macros that the author has defined.
    pub(super) fn macros(&self) -> &Macros {
        self.macros.get_or_init(|| {
            let mut macros = Macros::default();
            for file in self.files(&["tex", "sty", "cls"]) {
                macros.learn(&file, &self.text(&file).unwrap_or_default());
            }
            macros
        })
    }

    /// What TeX has read up to a point.
    pub(super) fn seen(&self, file: &str, line: u32, end: usize) -> Option<Seen> {
        let text = self.line(file, line)?;
        let lines = |number| self.line(file, number);
        Some(Seen::new(text.get(..end)?, line, lines))
    }

    /// Whether a place is behind the name in the definition of a command.
    pub(super) fn is_in_definition(&self, place: &Span) -> Option<bool> {
        let line = self.line(&place.file, place.line)?;
        let (at, _) = line.char_indices().nth(place.column as usize - 1)?;
        Some(
            DEFINING
                .iter()
                .any(|word| !places(&line[..at], word).is_empty()),
        )
    }

    /// The only place in the definition of a macro that can have brought something which
    /// needs a formula.
    pub(super) fn used(&self, name: &str, what: &str) -> Option<Span> {
        let (file, at) = self.macros().place(name, what)?;
        let text = self.text(file)?;
        let line = u32::try_from(text[..at].matches('\n').count()).ok()? + 1;
        let from = at - text[..at].rfind('\n').map_or(0, |end| end + 1);
        self.part(file, line, from, from + what.len())
    }

    /// Whether the author has defined a command.
    pub(super) fn is_defined(&self, name: &str) -> bool {
        self.defined(name, |_| Some(0)).is_some()
    }

    /// The place that somebody looks for on the line behind the name of a new command.
    fn defined(
        &self,
        name: &str,
        find: impl Fn(&str) -> Option<usize>,
    ) -> Option<(String, u32, usize)> {
        let defines = |line: &str| {
            let line = code(line);
            places(line, name).into_iter().find_map(|at| {
                let head = line[..at].trim_end_matches(['{', '*', ' ']);
                let is_new = DEFINING.iter().any(|word| head.ends_with(word));
                let end = at + name.len();
                find(&line[end..]).filter(|_| is_new).map(|at| end + at)
            })
        };
        let files = self.files(&["tex", "sty", "cls"]).into_iter();
        let mut found = files.filter_map(|file| {
            let text = self.text(&file)?;
            let (number, at) = (1..)
                .zip(text.lines())
                .find_map(|(number, line)| Some((number, defines(line)?)))?;
            Some((file, number, at))
        });
        found.next()
    }

    /// Something that needs a formula in an argument that TeX has kept until now, such as
    /// the one of `\title`. It is before this place, or in another file.
    pub(super) fn kept(
        &self,
        near: &str,
        (last, end): (u32, usize),
        what: &str,
        around: &Around,
        is_text: impl Fn(&str, (u32, usize)) -> bool,
    ) -> Option<Span> {
        let mut found = Vec::new();
        for file in self.files(&["tex", "sty", "cls"]) {
            let last = if file == near { last } else { u32::MAX };
            let line = |number| {
                let line = self.line(&file, number).filter(|_| number <= last)?;
                let end = if number == last { end } else { line.len() };
                Some(line[..end.min(line.len())].to_string())
            };
            let lines = (1..).map_while(line);
            let lines = lines.map(|line| argument::whole_line(&line));
            let lines = lines.collect::<Vec<_>>();
            let starts = lines.iter().scan(0, |at, line| {
                *at += line.len();
                Some(*at - line.len())
            });
            let starts = starts.collect::<Vec<_>>();
            let point = |at: usize| {
                let line = starts.partition_point(|start| *start <= at);
                (line as u32, at - starts[line - 1])
            };
            let all = lines.iter().zip(&starts).flat_map(|(line, start)| {
                let all = places(line, what).into_iter();
                all.map(move |at| (start + at, start + at + what.len()))
            });
            let all = all.filter(|(at, _)| is_text(&file, point(*at)));
            let text = lines.concat();
            let all = all.filter(|(at, _)| {
                let line = text[..*at].rfind("\n\n").unwrap_or(0);
                self.macros().role(&text[line..*at]) == Role::Shown
            });
            let brings = |at: usize| {
                let name = command(&text[at..]).unwrap_or_default();
                self.macros().brings(name, what) && is_text(&file, point(at))
            };
            let all = argument::kept(&text, all, around, brings)?;
            let spans = all.into_iter().filter_map(|at| {
                let (line, at) = point(at);
                self.part(&file, line, at, at + what.len())
            });
            found.extend(spans);
        }
        found.pop().filter(|_| found.is_empty())
    }

    /// Whether the paper loads a package.
    pub(super) fn has_package(&self, name: &str) -> bool {
        let loads = |line: &str| {
            let line = code(line);
            ["\\usepackage", "\\RequirePackage"]
                .iter()
                .any(|c| line.contains(c))
                && line.split(['{', '}', ',', ' ']).any(|word| word == name)
        };
        let files = self.files(&["tex", "sty", "cls"]);
        let mut texts = files.iter().filter_map(|file| self.text(file));
        texts.any(|text| text.lines().any(loads))
    }

    /// The last `what` up to a line.
    pub(super) fn before(&self, file: &str, line: u32, what: &str) -> Option<Span> {
        let text = self.text(file)?;
        let lines = text.lines().take(line as usize).collect::<Vec<_>>();
        let mut lines = lines.iter().enumerate().rev();
        lines.find_map(|(index, text)| {
            let from = *places(code(text), what).last()?;
            span(file, index as u32 + 1, text, from, from + what.len())
        })
    }

    /// All places of `what` in a file.
    pub(super) fn all(&self, file: &str, what: &str) -> Vec<Span> {
        let text = self.text(file);
        let lines = text.iter().flat_map(|text| text.lines()).enumerate();
        lines
            .flat_map(|(index, text)| {
                let found = places(code(text), what).into_iter();
                found.filter_map(move |from| {
                    span(file, index as u32 + 1, text, from, from + what.len())
                })
            })
            .collect()
    }

    /// The part of a line between two byte offsets.
    pub(super) fn part(&self, file: &str, line: u32, from: usize, to: usize) -> Option<Span> {
        span(file, line, &self.line(file, line)?, from, to)
    }

    /// A line without its indentation.
    pub(super) fn whole(&self, file: &str, line: u32) -> Option<Span> {
        let text = self.line(file, line)?;
        let text = text.trim_end();
        let from = text.len() - text.trim_start().len();
        (from < text.len()).then(|| span(file, line, text, from, text.len()))?
    }

    /// Where a line for the preamble can go.
    pub(super) fn preamble_end(&self) -> Option<Span> {
        let mut end = self.before(&self.entry, u32::MAX, "\\begin{document}")?;
        end.column = 1;
        end.end_column = 1;
        Some(end)
    }

    pub(super) fn last_line(&self, file: &str) -> u32 {
        self.text(file)
            .map_or(0, |_| self.starts(file).len() as u32)
    }

    /// Where a command of the author has itself in its own definition, if this
    /// is on one line.
    pub(super) fn uses_itself(&self, near: &str, name: &str) -> Option<Span> {
        let files = [near, &self.entry];
        files.into_iter().find_map(|file| {
            let mut places = self.all(file, name).into_iter().peekable();
            while let Some(place) = places.next() {
                let line = self.line(file, place.line)?;
                let at = line.char_indices().nth(place.column as usize - 1)?.0;
                let head = line[..at].trim_end_matches(['{', '*', ' ']);
                let defines = DEFINING.iter().any(|word| head.ends_with(word));
                let next = places
                    .peek()
                    .filter(|next| defines && next.line == place.line);
                if let Some(next) = next {
                    let from = line.char_indices().nth(next.column as usize - 1)?.0;
                    // It must be in the braces of the definition.
                    let between = &line[at + name.len()..from];
                    let between = between.strip_prefix('}').unwrap_or(between);
                    let is_inside = between.matches('{').count() > between.matches('}').count();
                    return is_inside.then(|| next.clone());
                }
            }
            None
        })
    }

    /// The places in a file up to a line that have the text which TeX shows as the
    /// beginning of an argument. TeX has read it to the end of the paragraph or the
    /// file, but it only shows the first words.
    pub(super) fn shown(
        &self,
        file: &str,
        shown: &str,
        last: u32,
        is_paragraph: bool,
    ) -> Vec<(u32, usize)> {
        let Some(text) = text(self.names.project_root, file) else {
            return Vec::new();
        };
        let lines = text.lines().collect::<Vec<_>>();
        let short = shown.strip_suffix("\\ETC.");
        let mut words = tokens(short.unwrap_or(shown)).replace('\n', "");
        // Those of two lines can stand next to each other here.
        let mut before = ' ';
        words.retain(|c| (c, std::mem::replace(&mut before, c)) != (OTHER, OTHER));
        let Some(first) = words.chars().next() else {
            return Vec::new();
        };
        let is_whole = short.is_none();
        let fits = |number: usize, from: usize| {
            let mut words = words.chars().peekable();
            let mut last = '{';
            for (index, line) in lines[number..].iter().enumerate() {
                let line = if index == 0 { &line[from..] } else { line };
                let is_blank = line.trim().is_empty();
                let line = tokens(if is_blank { "\\par" } else { code(line) });
                for c in line.chars() {
                    if c == OTHER && last == OTHER {
                        continue;
                    }
                    if words.peek().is_none() {
                        // Here TeX has stopped.
                        return !is_whole || is_paragraph && c == '\n';
                    }
                    if c != '\n' {
                        last = c;
                        if words.next() != Some(c) {
                            return false;
                        }
                    }
                }
            }
            words.peek().is_none()
        };
        let mut found = Vec::new();
        for (number, text) in lines.iter().enumerate().take(last as usize) {
            // A `%` in code begins no comment.
            let covered = self.line(file, number as u32 + 1);
            let end = covered.map_or(0, |covered| code(&covered).len());
            let text = text.get(..end).unwrap_or_default();
            let places = text.match_indices(first).map(|(from, _)| from);
            let places = places.filter(|from| fits(number, *from));
            found.extend(places.map(|from| (number as u32 + 1, from)));
        }
        found
    }

    /// The `%` of a comment that hides the end of so many open braces, of which this
    /// is the last one. And whether it can be meant as a character, as in `50%` and
    /// `50 %`.
    pub(super) fn hiding(
        &self,
        file: &str,
        (number, brace): (u32, usize),
        open: usize,
        is_read: bool,
    ) -> Option<(Span, bool)> {
        // What TeX has read as text is no address or code, whatever it looks like.
        let line = if is_read {
            self.written(file, number)?
        } else {
            self.line(file, number)?
        };
        let from = brace + code(line.get(brace..)?).len();
        let text = &line[..from];
        let (mut open, mut depth) = (open, 0);
        for c in line[from..].chars() {
            match c {
                '{' => depth += 1,
                '}' if depth > 0 => depth -= 1,
                '}' => open = open.saturating_sub(1),
                _ => {}
            }
        }
        // In `{b$ 5 % }`, the `}` belongs before the `$`.
        let is_formula = text.get(brace..)?.matches('$').count() % 2 == 1;
        let hides = open == 0 && !is_formula;
        let is_sign = !text.ends_with(char::is_whitespace)
            || text.trim_end().ends_with(|c: char| c.is_ascii_digit());
        let percent = span(file, number, &line, from, from + 1)?;
        hides.then_some((percent, is_sign))
    }

    /// The files of the project with one of these extensions.
    pub(super) fn files(&self, extensions: &[&str]) -> Vec<String> {
        const MOST: usize = 5000;
        let mut found = Vec::new();
        let mut pending = vec![self.names.project_root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            let entries = std::fs::read_dir(&directory).into_iter().flatten();
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let kind = entry.file_type();
                if kind.as_ref().is_ok_and(std::fs::FileType::is_dir) {
                    pending.push(path);
                } else if let Some(name) = relative(self.names.project_root, &path)
                    && kind.is_ok_and(|kind| kind.is_file())
                    && let Some((_, end)) = name.rsplit_once('.')
                    && extensions.iter().any(|one| end.eq_ignore_ascii_case(one))
                {
                    found.push(name);
                }
            }
            if found.len() > MOST {
                break;
            }
        }
        found.sort();
        found
    }
}

/// Stands for some characters outside of ASCII.
const OTHER: char = '\u{1}';

/// A text without the spaces, which TeX shows in other places, and with one `#` for
/// each pair. A line feed stands for the end of a paragraph, and one sign for some
/// characters outside of ASCII, which an engine can show as `^^c3`.
fn tokens(text: &str) -> String {
    let mut found = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        // The end of a line, where it is a character.
        if let Some(behind) = rest.strip_prefix("^^M") {
            rest = behind;
            continue;
        }
        let bytes = rest.strip_prefix("^^").and_then(|hex| hex.get(..2));
        let is_byte = bytes.is_some_and(|hex| u8::from_str_radix(hex, 16).is_ok_and(|b| b > 127));
        if is_byte || !c.is_ascii() {
            rest = &rest[if is_byte { 4 } else { c.len_utf8() }..];
            if !found.ends_with(OTHER) {
                found.push(OTHER);
            }
            continue;
        }
        let name = command(rest).filter(|name| *name == "\\par");
        rest = &rest[name.map_or(c.len_utf8(), str::len)..];
        if name.is_some() {
            found.push('\n');
        } else if !c.is_whitespace() && (c != '#' || !found.ends_with('#')) {
            found.push(c);
        }
    }
    found
}

/// The commands behind which the name of a new one stands.
const DEFINING: [&str; 9] = [
    "\\newcommand",
    "\\renewcommand",
    "\\providecommand",
    "\\DeclareRobustCommand",
    "\\DeclareMathOperator",
    "\\NewDocumentCommand",
    "\\RenewDocumentCommand",
    "\\def",
    "\\gdef",
];

/// Where the lines of a text begin.
fn starts(text: &str) -> Vec<usize> {
    let ends = text.match_indices('\n').map(|(end, _)| end + 1);
    let starts = std::iter::once(0).chain(ends);
    starts.filter(|start| *start < text.len()).collect()
}

/// Where `what` begins in a text. A name must not go on behind it.
fn places(text: &str, what: &str) -> Vec<usize> {
    if what.is_empty() {
        return Vec::new();
    }
    let name = |letter: Option<char>| letter.is_some_and(char::is_alphanumeric);
    let (first, last) = (what.chars().next(), what.chars().next_back());
    let found = text.match_indices(what).map(|(from, _)| from);
    found
        .filter(|from| {
            let before = text[..*from].chars().next_back();
            let after = text[from + what.len()..].chars().next();
            let command = what.starts_with('\\') && what.len() > 2;
            let goes_on = if command {
                after.is_some_and(|letter| letter.is_ascii_alphabetic())
            } else {
                name(after)
            };
            let sign = matches!(what, "_" | "^" | "&" | "#" | "$" | "{" | "}");
            !(name(last) && goes_on
                || name(first) && name(before)
                || sign && is_escaped(&text[..*from]))
        })
        .collect()
}

/// The path of a file from the project's root, without `.` and `..`.
pub(super) fn relative(project_root: &Path, path: &Path) -> Option<String> {
    let below = path.strip_prefix(project_root).ok()?;
    let mut parts = Vec::new();
    for part in below.components() {
        match part {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            Component::ParentDir => drop(parts.pop()?),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The part of `line` between two byte offsets.
pub(super) fn span(file: &str, number: u32, line: &str, from: usize, to: usize) -> Option<Span> {
    let count = |end: usize| u32::try_from(line.get(..end)?.chars().count()).ok();
    Some(Span {
        file: file.to_string(),
        line: number,
        column: count(from)? + 1,
        end_column: count(to)? + 1,
    })
}

/// The command at the beginning of a text.
pub(super) fn command(text: &str) -> Option<&str> {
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

/// How much of a line is not a comment.
pub(super) fn code(line: &str) -> &str {
    let mut escaped = false;
    for (index, letter) in line.char_indices() {
        match letter {
            '%' if !escaped => return &line[..index],
            '\\' => escaped = !escaped,
            _ => escaped = false,
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::Names;

    #[test]
    fn names_of_an_engine_become_paths_of_the_project() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let copy = ".texe/build/output/.texe-generated/main.tex";
        for file in [
            "paper/main.tex",
            "paper/part/a.tex",
            "shared/b.tex",
            "c.tex",
            copy,
        ] {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), "x").unwrap();
        }
        let names = Names {
            project_root: root,
            roots: ["paper", "", "shared"].map(|name| root.join(name)).to_vec(),
            entry: root.join("paper/main.tex"),
            generated: root.join(".texe/build/output/.texe-generated"),
        };
        for (given, path) in [
            ("main.tex", "paper/main.tex"),
            ("./part/a.tex", "paper/part/a.tex"),
            ("b.tex", "shared/b.tex"),
            ("../c.tex", "c.tex"),
            ("c.tex", "c.tex"),
            (
                "../.texe/build/output/.texe-generated/main.tex",
                "paper/main.tex",
            ),
            // A file of Shipout itself.
            ("geometry.sty", "geometry.sty"),
        ] {
            assert_eq!(names.in_project(given), path, "{given}");
        }
        let absolute = root.join("shared/b.tex");
        assert_eq!(names.in_project(absolute.to_str().unwrap()), "shared/b.tex");
    }

    #[test]
    fn a_percent_sign_in_the_text_begins_no_comment() {
        assert_eq!(super::code(r"5\% of \\% this"), r"5\% of \\");
        assert_eq!(super::code("text"), "text");
    }
}
