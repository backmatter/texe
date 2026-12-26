//! What is wrong with a paper, in one shape for every engine.
//!
//! The native engine looks at the source and says what is wrong, where, and what to do
//! about it. texe keeps what it says. The other engines only leave a log, from
//! which [`log`] makes the same kind of diagnostics, with the same codes and
//! words. So a program needs one reader, and people read one language.

pub(crate) mod log;
mod packages;
mod render;
mod source;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub(crate) use render::{Style, render_all};
pub(crate) use source::{Names, Paper, Sources};

/// How bad something is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// There is no correct PDF.
    Error,
    /// The PDF can be wrong.
    Warning,
    /// A remark, such as a line that does not fit well.
    Note,
}

/// A line of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// Its path from the project's root, with `/` between the parts.
    pub file: String,
    /// The line, from 1.
    pub line: u32,
}

/// A part of a line, in characters from 1. The end is behind the last one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    /// The path of the file from the project's root.
    pub file: String,
    /// The line, from 1.
    pub line: u32,
    /// The first character.
    pub column: u32,
    /// Behind the last character.
    pub end_column: u32,
}

/// Another place that belongs to a mistake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Related {
    /// Where it is.
    #[serde(flatten)]
    pub span: Span,
    /// What it has to do with the mistake.
    pub label: String,
}

/// A change that repairs a mistake, or one way to do so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fix {
    /// What the change does.
    pub title: String,
    /// The text to replace. If it is empty, the change is an insertion.
    #[serde(flatten)]
    pub span: Span,
    /// The new text.
    pub replacement: String,
}

/// One mistake, warning or remark. `docs/json-output.md` describes the fields.
/// The native engine writes the same ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// How bad it is.
    pub severity: Severity,
    /// What kind of mistake this is, such as `undefined-command`.
    pub code: String,
    /// One sentence that can stand alone, with names in backquotes.
    pub message: String,
    /// The file, by its path from the project's root.
    #[serde(default)]
    pub file: Option<String>,
    /// The line, from 1.
    #[serde(default)]
    pub line: Option<u32>,
    /// The wrong part of the line, in characters from 1.
    #[serde(default)]
    pub column: Option<u32>,
    /// Behind the last character of that part.
    #[serde(default)]
    pub end_column: Option<u32>,
    /// A word about that part.
    #[serde(default)]
    pub label: Option<String>,
    /// Other places that belong to the mistake.
    #[serde(default)]
    pub related: Vec<Related>,
    /// More facts.
    #[serde(default)]
    pub notes: Vec<String>,
    /// What to do.
    #[serde(default)]
    pub help: Option<String>,
    /// Changes that repair the mistake, or different ways to do so.
    #[serde(default)]
    pub fixes: Vec<Fix>,
    /// Where else the same mistake is.
    #[serde(default)]
    pub also_at: Vec<Place>,
    /// How many more warnings differ only in names and numbers.
    #[serde(default)]
    pub similar: u32,
    /// How many errors only followed from this one.
    #[serde(default)]
    pub consequences: u32,
    /// The words of TeX, for a search.
    #[serde(default)]
    pub tex: Option<String>,
}

impl Diagnostic {
    pub(crate) fn new(severity: Severity, code: &str, message: impl Into<String>) -> Self {
        Self {
            severity,
            code: code.to_string(),
            message: message.into(),
            file: None,
            line: None,
            column: None,
            end_column: None,
            label: None,
            related: Vec::new(),
            notes: Vec::new(),
            help: None,
            fixes: Vec::new(),
            also_at: Vec::new(),
            similar: 0,
            consequences: 0,
            tex: None,
        }
    }

    pub(crate) fn error(code: &str, message: impl Into<String>) -> Self {
        Self::new(Severity::Error, code, message)
    }

    pub(crate) fn warning(code: &str, message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, code, message)
    }

    pub(crate) fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub(crate) fn note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Put the mistake at a part of a line, if somebody knows where it is.
    pub(crate) fn at(mut self, span: Option<Span>, label: impl Into<String>) -> Self {
        if let Some(span) = span {
            self.file = Some(span.file);
            self.line = Some(span.line);
            self.column = Some(span.column);
            self.end_column = Some(span.end_column);
            self.label = Some(label.into()).filter(|label| !label.is_empty());
        }
        self
    }

    pub(crate) fn related(mut self, span: Option<Span>, label: impl Into<String>) -> Self {
        let label = label.into();
        self.related
            .extend(span.map(|span| Related { span, label }));
        self
    }

    pub(crate) fn fix(
        mut self,
        title: impl Into<String>,
        span: Option<Span>,
        replacement: impl Into<String>,
    ) -> Self {
        self.fixes.extend(span.map(|span| Fix {
            title: title.into(),
            span,
            replacement: replacement.into(),
        }));
        self
    }

    /// The wrong part of the line.
    pub(crate) fn span(&self) -> Option<Span> {
        Some(Span {
            file: self.file.clone()?,
            line: self.line?,
            column: self.column?,
            end_column: self.end_column?,
        })
    }

    /// `main.tex:4:12`, as far as the place is known.
    pub(crate) fn place(&self) -> Option<String> {
        let mut place = self.file.clone()?;
        if let Some(line) = self.line {
            place = format!("{place}:{line}");
            if let Some(column) = self.column {
                place = format!("{place}:{column}");
            }
        }
        Some(place)
    }

    /// Whether the mistake is a file that nobody has found, which another
    /// selection of packages could have.
    pub(crate) fn is_missing_file(&self) -> bool {
        matches!(
            self.code.as_str(),
            "file-not-found" | "package-not-found" | "class-not-found" | "font-not-found"
        )
    }

    /// Give the names of files another form.
    fn rename(&mut self, name: impl Fn(&str) -> String) {
        let spans = self.related.iter_mut().map(|related| &mut related.span);
        let spans = spans.chain(self.fixes.iter_mut().map(|fix| &mut fix.span));
        let files = spans.map(|span| &mut span.file);
        let files = files.chain(self.also_at.iter_mut().map(|place| &mut place.file));
        for file in files.chain(self.file.as_mut()) {
            *file = name(file);
        }
    }
}

/// Give the files that an engine names their paths from the project's root.
pub(crate) fn rename_files(diagnostics: &mut [Diagnostic], names: &Names<'_>) {
    for diagnostic in diagnostics {
        diagnostic.rename(|name| names.in_project(name));
    }
}

pub(crate) fn count(diagnostics: &[Diagnostic], severity: Severity) -> usize {
    let list = diagnostics.iter();
    list.filter(|one| one.severity == severity).count()
}

/// `1 error` or `2 errors`.
pub(crate) fn counted(count: usize, what: &str) -> String {
    format!("{count} {what}{}", if count == 1 { "" } else { "s" })
}

/// The PDF of an earlier build.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ArtifactStatus {
    pub(crate) path: PathBuf,
    pub(crate) retained: bool,
}

/// A build that has stopped because of the paper, with all that is known about
/// it. There is at least one error.
#[derive(Debug, Clone)]
pub struct Failure {
    pub(crate) diagnostics: Vec<Diagnostic>,
    /// The transcript of the program that has failed.
    pub(crate) log: Option<PathBuf>,
    pub(crate) previous_artifact: ArtifactStatus,
    entry: PathBuf,
    /// The lines that the diagnostics are about.
    sources: Sources,
    /// What the program itself has said.
    details: String,
}

impl Failure {
    pub(crate) fn new(
        project_root: &Path,
        entry: &Path,
        diagnostics: Vec<Diagnostic>,
        log: Option<&Path>,
        details: String,
    ) -> Self {
        let artifact = Path::new(entry.file_name().unwrap_or("main.tex".as_ref()));
        let artifact = artifact.with_extension("pdf");
        Self {
            sources: Sources::read(project_root, &diagnostics),
            diagnostics,
            log: log.map(|log| log.strip_prefix(project_root).unwrap_or(log).to_path_buf()),
            previous_artifact: ArtifactStatus {
                retained: project_root.join(&artifact).is_file(),
                path: artifact,
            },
            entry: entry.to_path_buf(),
            details,
        }
    }

    fn first(&self) -> Option<&Diagnostic> {
        let mut list = self.diagnostics.iter();
        list.find(|one| one.severity == Severity::Error)
            .or(self.diagnostics.first())
    }

    /// The missing files can be in packages that only the lock does not have.
    pub(crate) fn lack_of_the_lock(&mut self) {
        let missing = self.diagnostics.iter_mut();
        for one in missing.filter(|one| one.is_missing_file() && one.fixes.is_empty()) {
            one.help = Some(
                "no package in texe.lock has it: check the spelling, or add the file to the \
                 project if it is your own"
                    .to_string(),
            );
        }
    }

    /// What to do about the first error.
    pub(crate) fn action(&self) -> Option<&str> {
        self.first()?.help.as_deref()
    }

    /// Everything for people, with the errors last, because a terminal shows
    /// the end.
    pub(crate) fn human(&self, style: Style, verbose: bool, watching: bool) -> String {
        let mut text = render_all(&self.diagnostics, &self.sources, style, verbose);
        let warnings = match count(&self.diagnostics, Severity::Warning) {
            0 => String::new(),
            n => format!(", {}", counted(n, "warning")),
        };
        // `texe watch` says itself what has become of the PDF.
        let pdf = match (watching, self.previous_artifact.retained) {
            (true, _) => String::new(),
            (false, true) => format!(
                "; the previous {} was kept",
                self.previous_artifact.path.display()
            ),
            (false, false) => "; no PDF was produced".to_string(),
        };
        let errors = counted(count(&self.diagnostics, Severity::Error).max(1), "error");
        let _ = write!(
            text,
            "{}: could not build {}: {errors}{warnings}{pdf}",
            style.of(Severity::Error, "error"),
            self.entry.display(),
        );
        if let Some(log) = &self.log {
            let _ = write!(text, "\nfull log: {}", log.display());
        }
        if verbose && !self.details.trim().is_empty() {
            text.push_str("\n\nFull engine details:\n");
            text.push_str(self.details.trim_end());
        }
        text
    }
}

/// The first error in one line.
impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some(first) = self.first() else {
            return formatter.write_str("the build stopped without saying why");
        };
        if let Some(place) = first.place() {
            write!(formatter, "{place}: ")?;
        }
        formatter.write_str(&first.message)?;
        match count(&self.diagnostics, Severity::Error) {
            0 | 1 => Ok(()),
            n => write!(formatter, " (and {})", counted(n - 1, "more error")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Diagnostic, Failure, Severity, Style};

    /// What the native engine says about a command in a macro.
    const ENGINE_SAYS: &str = r#"{"also_at": [], "code": "undefined-command", "column": 12,
        "consequences": 0, "end_column": 14, "file": "main.tex", "fixes": [{"column": 17,
        "end_column": 25, "file": "main.tex", "line": 2, "replacement": "\\mathbb",
        "title": "use `\\mathbb`"}], "help": "did you mean `\\mathbb`?", "label": "`\\R` uses it",
        "line": 4, "message": "`\\mathbbb` is not defined", "notes": [], "related": [{"column": 17,
        "end_column": 25, "file": "main.tex", "label": "in the definition of `\\R`", "line": 2}],
        "severity": "error", "similar": 0, "tex": "Undefined control sequence"}"#;

    #[test]
    fn what_native_engine_says_goes_through_unchanged() {
        let given: serde_json::Value = serde_json::from_str(ENGINE_SAYS).unwrap();
        let read: Diagnostic = serde_json::from_value(given.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), given);
    }

    #[test]
    fn a_failure_shows_the_source_and_one_line_for_programs() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join("main.tex"),
            "\\documentclass{article}\n\\newcommand{\\R}{\\mathbbb{R}}\n\\begin{document}\n\
             Let $x \\in \\R$ be real.\n",
        )
        .unwrap();
        let error: Diagnostic = serde_json::from_str(ENGINE_SAYS).unwrap();
        let warning = Diagnostic::new(Severity::Warning, "undefined-reference", "no label `a`");
        let failure = Failure::new(
            project.path(),
            Path::new("main.tex"),
            vec![error, warning],
            Some(&project.path().join(".texe/build/output/main.log")),
            String::new(),
        );
        assert_eq!(
            failure.to_string(),
            "main.tex:4:12: `\\mathbbb` is not defined"
        );
        assert_eq!(
            failure.human(Style::PLAIN, false, false),
            "\
warning[undefined-reference]: no label `a`

error[undefined-command]: `\\mathbbb` is not defined
 --> main.tex:4:12
  |
2 | \\newcommand{\\R}{\\mathbbb{R}}
  |                 -------- in the definition of `\\R`
  |
4 | Let $x \\in \\R$ be real.
  |            ^^ `\\R` uses it
  |
  = help: did you mean `\\mathbb`?

error: could not build main.tex: 1 error, 1 warning; no PDF was produced
full log: .texe/build/output/main.log"
        );
    }
}
