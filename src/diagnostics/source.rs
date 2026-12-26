//! The files of the paper, as far as diagnostics need them.
#![allow(clippy::cast_possible_truncation)] // No paper has 2^32 lines.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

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
    texts: RefCell<BTreeMap<String, Option<Rc<str>>>>,
}

impl<'a> Paper<'a> {
    pub(crate) fn new(names: &'a Names<'a>, entry: &Path) -> Self {
        Self {
            names,
            entry: entry.to_string_lossy().replace('\\', "/"),
            texts: RefCell::default(),
        }
    }

    /// The path from the project's root, if this is one of the paper's files.
    pub(super) fn own(&self, name: &str) -> Option<String> {
        let file = self.names.in_project(name.trim_matches('"'));
        let inside = Path::new(&file).is_relative() && !file.starts_with(".texe/");
        (inside && self.names.project_root.join(&file).is_file()).then_some(file)
    }

    fn text(&self, file: &str) -> Option<Rc<str>> {
        let mut texts = self.texts.borrow_mut();
        let read = || text(self.names.project_root, file).map(Into::into);
        texts.entry(file.to_string()).or_insert_with(read).clone()
    }

    pub(super) fn line(&self, file: &str, line: u32) -> Option<String> {
        let text = self.text(file)?;
        let line = text.lines().nth(line.checked_sub(1)? as usize)?;
        Some(line.to_string())
    }

    /// `what` on a line: the last one that ends at most at the byte `end`, or
    /// the first one.
    pub(super) fn on_line(
        &self,
        file: &str,
        line: u32,
        what: &str,
        end: Option<usize>,
    ) -> Option<Span> {
        let text = self.line(file, line)?;
        let found = places(code(&text), what);
        let near = found.iter().rfind(|from| Some(*from + what.len()) <= end);
        let from = *near.or(found.first())?;
        span(file, line, &text, from, from + what.len())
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
            .map_or(0, |text| text.lines().count() as u32)
    }

    /// The braces without a partner up to a line, each with the command whose
    /// argument it begins.
    pub(super) fn open_braces(&self, file: &str, line: u32) -> Vec<(Span, Option<String>)> {
        let Some(text) = self.text(file) else {
            return Vec::new();
        };
        let mut open = Vec::new();
        for (index, line) in text.lines().take(line as usize).enumerate() {
            let line = code(line);
            for (from, letter) in unescaped(line) {
                match letter {
                    '{' => {
                        let before = &line[..from];
                        let name = before.rfind('\\').map(|at| &before[at..]);
                        let is_name = |name: &&str| {
                            let name = &name[1..];
                            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphabetic())
                        };
                        let name = name.filter(is_name).map(str::to_string);
                        let at = span(file, index as u32 + 1, line, from, from + 1);
                        open.push(at.map(|at| (at, name)));
                    }
                    '}' => drop(open.pop()),
                    _ => {}
                }
            }
        }
        open.into_iter().flatten().collect()
    }

    /// The `$` that begins a formula in the paragraph up to a line, and does
    /// not end there.
    pub(super) fn open_math(&self, file: &str, line: u32) -> Option<Span> {
        let text = self.text(file)?;
        let lines = text.lines().take(line as usize).collect::<Vec<_>>();
        let lines = lines.into_iter().enumerate().rev();
        let lines = lines.skip_while(|(_, line)| line.trim().is_empty());
        let paragraph = lines.take_while(|(_, line)| !line.trim().is_empty());
        let mut open = None;
        for (index, line) in paragraph.collect::<Vec<_>>().into_iter().rev() {
            for (from, _) in unescaped(code(line)).filter(|(_, letter)| *letter == '$') {
                open = match open {
                    None => span(file, index as u32 + 1, line, from, from + 1),
                    Some(_) => None,
                };
            }
        }
        open
    }

    /// The `}` that a comment hides on the line of a brace, by its `%`.
    pub(super) fn hidden_brace(&self, brace: &Span) -> Option<Span> {
        let line = self.line(&brace.file, brace.line)?;
        let from = code(&line).len();
        let hidden = line[from..].contains('}');
        hidden.then(|| span(&brace.file, brace.line, &line, from, from + 1))?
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

/// The letters without a backslash before them, with their places in bytes.
fn unescaped(text: &str) -> impl Iterator<Item = (usize, char)> {
    let mut escaped = false;
    text.char_indices().filter(move |(_, letter)| {
        let plain = !escaped;
        escaped = *letter == '\\' && !escaped;
        plain
    })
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
            !(name(last) && goes_on || name(first) && name(before))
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
            // A file of the native engine itself.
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
