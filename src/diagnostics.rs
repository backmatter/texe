//! Deterministic, local translation of TeX diagnostics.
//!
//! This catalog intentionally prefers a focused original diagnostic over an
//! uncertain rewrite. It never reads outside the project and never performs a
//! network request.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub(crate) schema: &'static str,
    pub(crate) family: &'static str,
    pub(crate) message: String,
    pub(crate) explanation: String,
    pub(crate) action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) location: Option<SourceLocation>,
    pub(crate) original: String,
    pub(crate) log: PathBuf,
    pub(crate) previous_artifact: ArtifactStatus,
    #[serde(skip)]
    technical_details: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SourceLocation {
    pub(crate) file: PathBuf,
    pub(crate) line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) source: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ArtifactStatus {
    pub(crate) path: PathBuf,
    pub(crate) retained: bool,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_human(formatter, true)
    }
}

pub(crate) struct WatchDiagnostic<'a>(&'a Diagnostic);

impl fmt::Display for WatchDiagnostic<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt_human(formatter, false)
    }
}

impl Diagnostic {
    pub(crate) fn for_watch(&self) -> WatchDiagnostic<'_> {
        WatchDiagnostic(self)
    }

    fn fmt_human(
        &self,
        formatter: &mut fmt::Formatter<'_>,
        include_artifact_status: bool,
    ) -> fmt::Result {
        if let Some(location) = &self.location {
            writeln!(
                formatter,
                "Build stopped in {} at line {}",
                location.file.display(),
                location.line
            )?;
        } else {
            writeln!(formatter, "Build stopped")?;
        }
        writeln!(formatter)?;
        writeln!(formatter, "{}", self.message)?;
        writeln!(formatter, "{}", self.explanation)?;
        if let Some(location) = &self.location
            && let Some(source) = &location.source
        {
            writeln!(formatter)?;
            writeln!(formatter, "{:>4} │ {}", location.line, source)?;
            let indentation = source.len() - source.trim_start().len();
            writeln!(
                formatter,
                "     │ {}{}",
                " ".repeat(indentation),
                "^".repeat(source.trim().chars().count().clamp(1, 72))
            )?;
        }
        writeln!(formatter)?;
        if include_artifact_status {
            if self.previous_artifact.retained {
                writeln!(
                    formatter,
                    "Build failed. The previous {} was kept.",
                    self.previous_artifact.path.display()
                )?;
            } else {
                writeln!(formatter, "Build failed. No previous PDF was available.")?;
            }
        }
        write!(
            formatter,
            "Technical details: {} (or run `texe build --verbose`)",
            self.log.display()
        )
    }
}

pub(crate) fn from_engine_log(
    project_root: &Path,
    entry: &Path,
    log_path: &Path,
    log: &str,
    process_stdout: &str,
    process_stderr: &str,
) -> Diagnostic {
    let logical_log = unwrap_log(log);
    let original = primary_original(&logical_log, process_stdout, process_stderr);
    let evidence = format!("{original}\n{logical_log}");
    let (family, mut message, mut explanation, mut action) = classify(&evidence, &original);
    let missing = (family == "missing-input")
        .then(|| missing_file(&original))
        .flatten();
    if let Some(name) = &missing {
        message = format!("LaTeX could not find `{name}`.");
        if let Some(figure) = name.strip_suffix("-eps-converted-to.pdf") {
            // The one case where the shell-escape note of every graphicx
            // document matters, explained where it stops the build.
            message = format!("The EPS figure `{figure}.eps` could not be converted to PDF.");
            explanation = "pdfLaTeX converts an EPS figure by running `epstopdf`, which needs \
                           shell escape. texe builds with shell escape off by default."
                .to_string();
            action = "convert the figure to PDF once and include that, or set \
                      `shell_escape = true` under `[toolchain]` in texe.toml"
                .to_string();
        } else if let Some(package) = name
            .strip_suffix(".sty")
            .or_else(|| name.strip_suffix(".cls"))
        {
            explanation = format!(
                "`{package}` is neither in the project nor in the TeX Live snapshot this paper \
                 builds with."
            );
            action = "check the spelling of the name; a package or class of your own belongs \
                      in the project or in a directory listed under `[inputs].roots`"
                .to_string();
        }
    }
    let location = locate(&logical_log, entry).map(|(file, line)| {
        let safe_file = confined_file(project_root, &file).unwrap_or_else(|| entry.to_path_buf());
        let contents = crate::build::generated::read(
            project_root,
            project_root,
            &project_root.join(&safe_file),
            crate::build::generated::MAX_METADATA,
        )
        .ok()
        .and_then(|contents| String::from_utf8(contents).ok());
        // TeX reports a missing file where it stopped reading, which is the
        // line after the command that asked for it.
        let line = missing
            .as_deref()
            .zip(contents.as_deref())
            .and_then(|(name, contents)| requesting_line(contents, line, name))
            .unwrap_or(line);
        let source = contents.and_then(|contents| {
            contents
                .lines()
                .nth(line.saturating_sub(1))
                .map(str::to_string)
        });
        SourceLocation {
            file: safe_file,
            line,
            source,
        }
    });
    let artifact = project_root.join(
        entry
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("main.tex")),
    );
    let artifact = artifact.with_extension("pdf");
    Diagnostic {
        schema: "texe.diagnostic/v1",
        family,
        message,
        explanation,
        action,
        location,
        original,
        log: relative_or_original(project_root, log_path),
        previous_artifact: ArtifactStatus {
            path: relative_or_original(project_root, &artifact),
            retained: artifact.is_file(),
        },
        technical_details: [log, process_stdout, process_stderr]
            .into_iter()
            .filter(|detail| !detail.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}

impl Diagnostic {
    pub(crate) fn technical_details(&self) -> &str {
        &self.technical_details
    }
}

type Classification = (&'static str, String, String, String);

fn classify(evidence: &str, original: &str) -> Classification {
    // Classification follows the focused fatal diagnostic. The complete log
    // remains available for source-command context, but package probes and
    // warnings elsewhere in a long log must not override the actual failure.
    let lower = original.to_ascii_lowercase();
    classify_syntax(evidence, &lower)
        .or_else(|| classify_dependencies(&lower))
        .or_else(|| classify_environment(&lower))
        .unwrap_or_else(|| {
            (
                "latex-error",
                "LaTeX reported an error.".to_string(),
                original.to_string(),
                "check the focused engine message and source line, then build again".to_string(),
            )
        })
}

fn classify_syntax(evidence: &str, lower: &str) -> Option<Classification> {
    if lower.contains("undefined control sequence") {
        return Some((
            "undefined-command",
            "LaTeX does not recognize a command near this line.".to_string(),
            command_hint(evidence).map_or_else(
                || {
                    "The command may be misspelled or provided by a package that is not loaded."
                        .to_string()
                },
                |command| {
                    format!("Check the spelling of `{command}` and the package that defines it.")
                },
            ),
            "correct the command or load its package, then build again".to_string(),
        ));
    }
    if lower.contains("missing }")
        || lower.contains("extra }")
        || lower.contains("runaway argument")
        || lower.contains("ended by \\end")
    {
        return Some((
            "braces-or-environment",
            "LaTeX found unbalanced braces or environments.".to_string(),
            "A `{` needs a matching `}`, and every `\\begin{...}` needs the same `\\end{...}`."
                .to_string(),
            "check the braces and begin/end pair around the highlighted line".to_string(),
        ));
    }
    if lower.contains("missing $ inserted")
        || lower.contains("misplaced alignment tab")
        || lower.contains("extra alignment tab")
        || lower.contains("math mode")
    {
        return Some((
            "math-or-alignment",
            "LaTeX found a math-mode or table-alignment mistake.".to_string(),
            "Math commands need math delimiters, and `&` may only separate columns in an alignment."
                .to_string(),
            "check `$...$`, equation delimiters, and `&` near this line".to_string(),
        ));
    }
    None
}

fn classify_dependencies(lower: &str) -> Option<Classification> {
    if (lower.contains("file `") || lower.contains("file '")) && lower.contains("not found")
        || lower.contains("i can't find file")
    {
        return Some((
            "missing-input",
            "LaTeX could not find a required file.".to_string(),
            "This may be a package, source file, image, font, or bibliography database."
                .to_string(),
            "check the filename and case; add project-owned directories to `[inputs].roots`"
                .to_string(),
        ));
    }
    if lower.contains("citation") && lower.contains("undefined")
        || lower.contains("there were undefined references")
    {
        return Some((
            "unresolved-reference",
            "A citation or cross-reference could not be resolved.".to_string(),
            "Check that the key exists and that the bibliography or label name matches exactly."
                .to_string(),
            "correct the citation/reference key, then build again".to_string(),
        ));
    }
    if lower.contains("unicode character")
        || lower.contains("inputenc error")
        || lower.contains("missing character")
    {
        return Some((
            "unicode-or-character",
            "The selected engine or font cannot typeset a character.".to_string(),
            "pdfLaTeX may need an encoding/package; LuaLaTeX may be a better fit for broad Unicode."
                .to_string(),
            "check the character and font, or select LuaLaTeX for Unicode-heavy documents"
                .to_string(),
        ));
    }
    if lower.contains("option clash for package") {
        return Some((
            "package-option-conflict",
            "The same package was loaded with conflicting options.".to_string(),
            "Pass its options once, before the package is first loaded.".to_string(),
            "combine or move the package options, then build again".to_string(),
        ));
    }
    None
}

/// The file a "not found" diagnostic names: ``File `name' not found``.
fn missing_file(original: &str) -> Option<String> {
    let lower = original.to_ascii_lowercase();
    let start = lower.find("file `").or_else(|| lower.find("file '"))? + "file `".len();
    let name = &original[start..];
    let name = name[..name.find('\'')?].trim();
    (!name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control))
        .then(|| name.to_string())
}

/// The nearest line at or above `reported` that names the missing file,
/// with or without the extension TeX appended.
fn requesting_line(source: &str, reported: usize, name: &str) -> Option<usize> {
    let stem = name
        .rsplit_once('.')
        .map_or(name, |(stem, _)| stem)
        .rsplit('/')
        .next()
        .filter(|stem| !stem.is_empty())?;
    source
        .lines()
        .take(reported)
        .enumerate()
        .filter(|(_, line)| line.contains(stem))
        .last()
        .map(|(index, _)| index + 1)
}

fn classify_environment(lower: &str) -> Option<Classification> {
    if lower.contains("minted executable is unavailable or disabled") {
        return Some((
            "external-command-unavailable",
            "minted could not run its syntax-highlighting executable.".to_string(),
            "Shell escape may be disabled, or the executable required by minted may be unavailable."
                .to_string(),
            "check `toolchain.shell_escape` and the minted executable reported by the verbose log"
                .to_string(),
        ));
    }
    if lower.contains("shell escape") || lower.contains("shell-escape") || lower.contains("write18")
    {
        return Some((
            "shell-escape-blocked",
            "This document asks LaTeX to run an external command.".to_string(),
            "texe keeps shell escape off because external commands are not pinned or isolated."
                .to_string(),
            "review the document; enable `toolchain.shell_escape` only if you trust the command"
                .to_string(),
        ));
    }
    if lower.contains("permission denied") {
        return Some((
            "permission",
            "The build could not read or write a required path.".to_string(),
            "The named file or directory is not writable by the current user.".to_string(),
            "check ownership and permissions on the named path".to_string(),
        ));
    }
    if lower.contains("no space left") || lower.contains("disk full") {
        return Some((
            "disk-space",
            "The computer ran out of storage during the build.".to_string(),
            "The previous PDF and verified cache entries were not replaced.".to_string(),
            "free storage, inspect it with `texe storage`, then build again".to_string(),
        ));
    }
    None
}

fn command_hint(evidence: &str) -> Option<String> {
    let line = evidence
        .lines()
        .find(|line| line.trim_start().starts_with("l."))?;
    let command_start = line.find('\\')?;
    let command = line[command_start..]
        .split(|character: char| {
            !(character.is_ascii_alphabetic() || matches!(character, '\\' | '@'))
        })
        .next()?;
    (command.len() > 1).then(|| command.to_string())
}

fn locate(log: &str, entry: &Path) -> Option<(PathBuf, usize)> {
    for line in log.lines().rev().filter(|line| fatal_diagnostic_line(line)) {
        if let Some(location) = file_line_location(line) {
            return Some(location);
        }
    }
    for line in log.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("l.") else {
            continue;
        };
        let digits = rest
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>();
        if let Ok(number) = digits.parse() {
            return Some((entry.to_path_buf(), number));
        }
    }
    None
}

fn file_line_location(line: &str) -> Option<(PathBuf, usize)> {
    for (index, _) in line.match_indices(':') {
        let after = &line[index + 1..];
        let digits = after
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>();
        if digits.is_empty() || !after[digits.len()..].starts_with(':') {
            continue;
        }
        let file = line[..index].trim().trim_start_matches("./");
        if file.is_empty() {
            continue;
        }
        return digits
            .parse()
            .ok()
            .map(|number| (PathBuf::from(file), number));
    }
    None
}

/// The width at which TeX wrapped `log`, if it did: 79 bytes for pdfTeX and
/// `XeTeX`, 80 for `LuaTeX`. texe sets `max_print_line` so its own engine runs
/// write whole lines; a log with a longer line was not wrapped.
pub(crate) fn log_wrap_width(log: &str) -> Option<usize> {
    let mut width = 79;
    for line in log.lines() {
        match line.len() {
            80 => width = 80,
            81.. => return None,
            _ => {}
        }
    }
    Some(width)
}

// TeX wraps its terminal/log output at a fixed width unless told otherwise,
// including paths and fatal-summary words. Rejoin physical continuations
// before classifying.
fn unwrap_log(log: &str) -> String {
    let Some(width) = log_wrap_width(log) else {
        return log.to_string();
    };
    let mut result = String::new();
    let mut wrapped = false;
    for line in log.lines() {
        if !result.is_empty() && !wrapped {
            result.push('\n');
        }
        result.push_str(line);
        wrapped = line.len() == width;
    }
    result
}

fn primary_original(log: &str, stdout: &str, stderr: &str) -> String {
    let lines = log.lines().collect::<Vec<_>>();
    if let Some(mut index) = lines.iter().rposition(|line| fatal_diagnostic_line(line)) {
        // TeX's noninteractive missing-file prompt ends in an emergency stop.
        // Preserve the fatal cause before that generic terminal message so
        // editors can identify the missing dependency from the diagnostic.
        let terminal = lines[index].trim().to_ascii_lowercase();
        if (terminal.ends_with("emergency stop.") || terminal.ends_with("emergency stop"))
            && let Some(cause) = lines[..index]
                .iter()
                .rposition(|line| fatal_diagnostic_line(line))
        {
            index = cause;
        }
        let mut focused = lines[index].trim_start_matches('!').trim().to_string();
        let mut previous_width = lines[index].chars().count();
        for continuation in lines.iter().skip(index + 1) {
            let width = continuation.chars().count();
            let continuation = continuation.trim();
            if continuation.is_empty()
                || continuation.starts_with("See the ")
                || continuation.starts_with("Type ")
                || continuation.starts_with("l.")
                || continuation.starts_with("Here is how much")
                || continuation.contains("==>")
            {
                break;
            }
            if previous_width < 79 {
                focused.push(' ');
            }
            focused.push_str(continuation);
            previous_width = width;
        }
        return focused;
    }
    for text in [stderr, stdout, log] {
        if let Some(line) = text.lines().find(|line| !line.trim().is_empty()) {
            return line.trim().to_string();
        }
    }
    "The engine stopped without a detailed message.".to_string()
}

fn fatal_diagnostic_line(line: &str) -> bool {
    !line.contains("==>")
        && ((line.starts_with('!') && !line.starts_with("!  ==>"))
            || (line.contains(": Package ") && line.contains(" Error:"))
            || line.contains(": LaTeX Error:")
            || (file_line_location(line).is_some()
                && !line.to_ascii_lowercase().contains(" warning:")
                && !line.to_ascii_lowercase().contains(" info:")))
}

fn confined_file(project_root: &Path, file: &Path) -> Option<PathBuf> {
    let relative = if file.is_absolute() {
        file.strip_prefix(project_root).ok()?
    } else {
        file
    };
    if relative
        .components()
        .all(|component| matches!(component, std::path::Component::Normal(_)))
    {
        Some(relative.to_path_buf())
    } else {
        None
    }
}

fn relative_or_original(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root).unwrap_or(path).to_path_buf()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crate::diagnostics::{Diagnostic, from_engine_log};

    fn diagnose(log: &str, source: &str) -> Diagnostic {
        let directory = tempfile::tempdir().expect("project");
        fs::write(directory.path().join("main.tex"), source).expect("source");
        let log_path = directory.path().join(".texe/build/output/main.log");
        from_engine_log(
            directory.path(),
            Path::new("main.tex"),
            &log_path,
            log,
            "",
            "",
        )
    }

    #[test]
    fn undefined_command_has_a_source_location_and_local_explanation() {
        let diagnostic = diagnose(
            "! Undefined control sequence.\nl.2 \\\\includegrphics{result.pdf}",
            "first\n\\includegrphics{result.pdf}\n",
        );
        assert_eq!(diagnostic.family, "undefined-command");
        assert_eq!(diagnostic.location.expect("location").line, 2);
        assert!(diagnostic.explanation.contains("\\includegrphics"));
    }

    #[test]
    fn a_missing_package_is_named_and_located_where_it_is_loaded() {
        // TeX stops reading on the line after the one that asked for the file.
        let diagnostic = diagnose(
            "! LaTeX Error: File `nonexistentpkgxyz.sty' not found.\n\n\
             Type X to quit or <RETURN> to proceed,\n\
             or enter new name. (Default extension: sty)\n\n\
             Enter file name: \n\
             ./main.tex:4: Emergency stop.\n<read *> \n         \n\
             l.4 \\usepackage\n               {graphicx}^^M\n",
            "\\documentclass{article}\n\\usepackage{amsmath}\n\
             \\usepackage{nonexistentpkgxyz}\n\\usepackage{graphicx}\n",
        );
        assert_eq!(diagnostic.family, "missing-input");
        assert_eq!(
            diagnostic.message,
            "LaTeX could not find `nonexistentpkgxyz.sty`."
        );
        assert!(
            diagnostic
                .explanation
                .starts_with("`nonexistentpkgxyz` is neither in the project"),
            "{}",
            diagnostic.explanation
        );
        assert!(
            diagnostic.action.contains("spelling"),
            "{}",
            diagnostic.action
        );
        let location = diagnostic.location.expect("location");
        assert_eq!(location.line, 3);
        assert_eq!(
            location.source.as_deref(),
            Some("\\usepackage{nonexistentpkgxyz}")
        );
    }

    /// Hard-wrap `text` the way TeX does at `width` bytes.
    fn wrap(text: &str, width: usize) -> String {
        text.lines()
            .flat_map(|line| {
                line.as_bytes()
                    .chunks(width)
                    .map(|chunk| String::from_utf8(chunk.to_vec()).expect("ASCII"))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_lualatex_log_wrapped_at_80_bytes_names_the_package_and_the_whole_path() {
        let directory = tempfile::tempdir().expect("project");
        let root = directory
            .path()
            .join("a-project-directory-whose-path-is-long-enough-to-wrap");
        fs::create_dir_all(&root).expect("project root");
        fs::write(
            root.join("main.tex"),
            "\\documentclass{article}\n\\usepackage{nonexistentpkgxyz}\n",
        )
        .expect("source");
        let main = root.join("main.tex").display().to_string();
        let log = wrap(
            &format!(
                "{main}:2: LaTeX Error: File `nonexistentpkgxyz.sty' not found.\n\
                 \n\
                 Type X to quit or <RETURN> to proceed,\n\
                 or enter new name. (Default extension: sty)\n\
                 \n\
                 Enter file name: \n\
                 {main}:2: Emergency stop.\n\
                 <read *> \n\
                 l.2 \\usepackage{{nonexistentpkgxyz}}\n"
            ),
            80,
        );
        let diagnostic = from_engine_log(
            &root,
            Path::new("main.tex"),
            &root.join(".texe/build/output/main.log"),
            &log,
            "",
            "",
        );
        assert_eq!(
            diagnostic.message,
            "LaTeX could not find `nonexistentpkgxyz.sty`."
        );
        let location = diagnostic.location.expect("location");
        assert_eq!(location.file, Path::new("main.tex"));
        assert_eq!(location.line, 2);
    }

    #[test]
    fn an_unconverted_eps_figure_explains_shell_escape() {
        let diagnostic = diagnose(
            "! Package pdftex.def Error: File `plot-eps-converted-to.pdf' not found: using draft setting.\n\
             l.3 \\includegraphics{plot.eps}",
            "a\nb\n\\includegraphics{plot.eps}\n",
        );
        assert_eq!(diagnostic.family, "missing-input");
        assert_eq!(
            diagnostic.message,
            "The EPS figure `plot.eps` could not be converted to PDF."
        );
        assert!(diagnostic.explanation.contains("shell escape"));
        assert!(diagnostic.action.contains("shell_escape = true"));
        assert_eq!(diagnostic.location.expect("location").line, 3);
    }

    #[test]
    fn a_missing_file_no_source_line_names_keeps_the_reported_line() {
        let diagnostic = diagnose(
            "! LaTeX Error: File `figures/plot.pdf' not found.\nl.2 \\includegraphics{\\figure}",
            "first\n\\includegraphics{\\figure}\n",
        );
        assert_eq!(
            diagnostic.message,
            "LaTeX could not find `figures/plot.pdf`."
        );
        assert!(
            diagnostic
                .explanation
                .contains("package, source file, image")
        );
        assert_eq!(diagnostic.location.expect("location").line, 2);
    }

    #[test]
    fn a_nearby_unrelated_error_is_not_called_an_undefined_command() {
        let diagnostic = diagnose("! Missing $ inserted.\nl.4 value_1", "a\nb\nc\nvalue_1\n");
        assert_eq!(diagnostic.family, "math-or-alignment");
    }

    #[test]
    fn minted_failure_is_not_overridden_by_an_earlier_missing_file_probe() {
        let diagnostic = diagnose(
            r#"
Package biblatex Info: ... file 'authoryear.dbx' not found.

./chapters/code.tex:18: Package minted Error: Missing definition for highlighti
ng style "default" (minted executable is unavailable or disabled); attempting t
o substitute fallback style.

See the minted package documentation for explanation.
l.18 \end{minted}

./chapters/code.tex:18:  ==> Fatal error occurred, no output PDF file produced!
"#,
            "",
        );

        assert_eq!(diagnostic.family, "external-command-unavailable");
        assert!(diagnostic.original.contains("minted executable"));
        assert!(diagnostic.explanation.contains("may be disabled"));
    }

    #[test]
    fn wrapped_fatal_summary_does_not_hide_the_source_error() {
        let diagnostic = diagnose(
            "/tmp/texe-vscode-hlxmI3/paper with spaces/paper.v2.tex:3: Undefined control seq\nuence.\nl.3 \\undefinedTexeCommand\n\n/tmp/texe-vscode-hlxmI3/paper with spaces/paper.v2.tex:3:  ==> Fatal error occu\nrred, no output PDF file produced!\n",
            "",
        );
        assert_eq!(diagnostic.family, "undefined-command");
        assert!(diagnostic.original.contains("Undefined control sequence"));
    }

    #[test]
    fn wrapping_inside_the_word_error_does_not_select_the_fatal_summary() {
        let diagnostic = diagnose(
            "/tmp/texe-vscode-final-hropnsl2/paper with spaces/paper.v2.tex:3: Undefined con\ntrol sequence.\nl.3 \\undefinedTexeCommand\n\n/tmp/texe-vscode-final-hropnsl2/paper with spaces/paper.v2.tex:3:  ==> Fatal er\nror occurred, no output PDF file produced!\n",
            "",
        );
        assert_eq!(diagnostic.family, "undefined-command");
        assert!(diagnostic.original.contains("Undefined control sequence"));
    }

    #[test]
    fn file_line_engine_errors_ignore_the_banner_and_earlier_warning() {
        let diagnostic = diagnose(
            r"
This is pdfTeX, Version 3.141592653.
./chapters/preface.tex:3: Package example Warning: Probe failed.
./chapters/results.tex:42: Undefined control sequence.
l.42 \includegrphics{result.pdf}
",
            "",
        );

        assert_eq!(diagnostic.family, "undefined-command");
        assert!(diagnostic.original.contains("Undefined control sequence"));
        let location = diagnostic.location.expect("location");
        assert_eq!(location.file, Path::new("chapters/results.tex"));
        assert_eq!(location.line, 42);
    }

    #[test]
    fn file_line_errors_support_nested_sources() {
        let diagnostic = diagnose(
            "./chapters/results.tex:42: LaTeX Error: Missing } inserted.",
            "",
        );
        let location = diagnostic.location.expect("location");
        assert_eq!(location.file, Path::new("chapters/results.tex"));
        assert_eq!(location.line, 42);
    }

    #[test]
    fn unknown_errors_preserve_the_original_message() {
        let diagnostic = diagnose("! An unusual engine failure.\nl.1 text", "text\n");
        assert_eq!(diagnostic.family, "latex-error");
        assert!(diagnostic.explanation.contains("unusual engine failure"));
    }

    #[test]
    fn missing_package_before_emergency_stop_keeps_the_structured_dependency_family() {
        for terminal in [
            "./main.tex:3: Emergency stop.",
            "/home/citet/vscode-audit/environment-final/remote paper/main.tex:3: Emergency s\ntop.",
        ] {
            let diagnostic = diagnose(
                &format!(
                    "! LaTeX Error: File `geometry.sty' not found.\n\nType X to quit or <RETURN> to proceed,\nor enter new name. (Default extension: sty)\n\n{terminal}\n<read *>\nl.3 \\begin{{document}}\n"
                ),
                "\\documentclass{article}\n\\usepackage{geometry}\n\\begin{document}\n",
            );
            assert_eq!(diagnostic.family, "missing-input");
            assert!(diagnostic.original.contains("geometry.sty"));
            assert!(!diagnostic.original.contains("Emergency stop"));
            let json = serde_json::to_value(diagnostic).unwrap();
            assert_eq!(json["family"], "missing-input");
        }
    }

    #[test]
    fn informational_missing_package_before_emergency_stop_is_not_a_dependency_failure() {
        let diagnostic = diagnose(
            "Package biblatex Info: ... file 'authoryear.dbx' not found.\n./main.tex:3: Emergency stop.\nl.3 \\begin{document}\n",
            "source\n",
        );
        assert_eq!(diagnostic.family, "latex-error");
        assert!(diagnostic.original.contains("Emergency stop"));
    }

    #[cfg(unix)]
    #[test]
    fn diagnostic_source_preview_does_not_follow_log_nominated_source_aliases() {
        let directory = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("private.tex"), "private sentinel\n").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("private.tex"),
            directory.path().join("main.tex"),
        )
        .unwrap();
        let diagnostic = from_engine_log(
            directory.path(),
            Path::new("main.tex"),
            &directory.path().join(".texe/build/output/main.log"),
            "! Undefined control sequence.\nl.1 \\badmacro",
            "",
            "",
        );
        assert!(diagnostic.location.as_ref().unwrap().source.is_none());
        assert!(
            !serde_json::to_string(&diagnostic)
                .unwrap()
                .contains("private sentinel")
        );
    }

    #[test]
    fn oversized_source_preview_is_omitted_without_changing_the_source() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("main.tex");
        let bytes = crate::build::generated::MAX_METADATA + 1;
        fs::File::create(&source).unwrap().set_len(bytes).unwrap();
        let diagnostic = from_engine_log(
            directory.path(),
            Path::new("main.tex"),
            &directory.path().join(".texe/build/output/main.log"),
            "! Undefined control sequence.\nl.1 \\badmacro",
            "",
            "",
        );
        assert!(diagnostic.location.as_ref().unwrap().source.is_none());
        assert_eq!(fs::metadata(source).unwrap().len(), bytes);
    }

    #[test]
    fn every_catalog_family_has_positive_and_near_miss_coverage() {
        let cases = [
            (
                "undefined-command",
                "! Undefined control sequence.\nl.1 \\\\mispelled",
                "! Missing $ inserted.\nl.1 _",
            ),
            (
                "braces-or-environment",
                "! Missing } inserted.\nl.1 {text",
                "! Missing $ inserted.\nl.1 _",
            ),
            (
                "math-or-alignment",
                "! Misplaced alignment tab character &.\nl.1 A & B",
                "! Missing } inserted.\nl.1 {text",
            ),
            (
                "missing-input",
                "! LaTeX Error: File `chart.pdf' not found.",
                "! LaTeX Error: An unusual failure.",
            ),
            (
                "unresolved-reference",
                "LaTeX Warning: There were undefined references.",
                "LaTeX Warning: Reference output changed.",
            ),
            (
                "unicode-or-character",
                "! LaTeX Error: Unicode character α not set up.",
                "! LaTeX Error: Character count failed.",
            ),
            (
                "package-option-conflict",
                "! LaTeX Error: Option clash for package geometry.",
                "! LaTeX Error: Package geometry failed.",
            ),
            (
                "external-command-unavailable",
                "! Package minted Error: minted executable is unavailable or disabled.",
                "! Package minted Error: Python executable is ready.",
            ),
            (
                "shell-escape-blocked",
                "! Package minted Error: You must invoke LaTeX with -shell-escape.",
                "! Package minted Error: Python executable not found.",
            ),
            (
                "permission",
                "main.tex:1: Permission denied",
                "main.tex:1: File is read-only metadata",
            ),
            (
                "disk-space",
                "write failed: No space left on device",
                "write failed: invalid data",
            ),
        ];

        for (family, positive, near_miss) in cases {
            assert_eq!(
                diagnose(positive, "source\n").family,
                family,
                "positive case for {family}"
            );
            assert_ne!(
                diagnose(near_miss, "source\n").family,
                family,
                "near miss for {family}"
            );
        }
    }
}
