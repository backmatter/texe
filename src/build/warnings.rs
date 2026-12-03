use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::TexeError;
use crate::build::BuildWarning;

pub(super) fn collect_warnings(log_path: &Path) -> Vec<BuildWarning> {
    let Ok(log) = super::generated::text_local(log_path, super::generated::MAX_METADATA) else {
        return Vec::new();
    };
    warnings_in(&log)
}

fn warnings_in(log: &str) -> Vec<BuildWarning> {
    // TeX breaks log lines at 79 columns, and LaTeX continues a warning on
    // lines that repeat the package name in parentheses. A warning is the
    // whole sentence, not the first physical line of it.
    let log = unwrap_log(log);
    let lines = log.lines().map(str::trim).collect::<Vec<_>>();
    let mut warnings = BTreeSet::new();
    for (index, line) in lines.iter().enumerate() {
        let lower = line.to_ascii_lowercase();
        let kind = if lower.contains("citation") && lower.contains("undefined") {
            Some("unresolved-citation")
        } else if lower.contains("reference") && lower.contains("undefined") {
            Some("unresolved-reference")
        } else if lower.starts_with("missing character:") {
            Some("missing-character")
        } else if lower.starts_with("overfull") || lower.starts_with("underfull") {
            Some("layout")
        } else if lower.contains("warning:") {
            Some("latex")
        } else {
            None
        };
        let Some(kind) = kind else {
            continue;
        };
        let mut message = (*line).to_string();
        if lower.contains("warning:") {
            for continuation in lines[index + 1..]
                .iter()
                .map_while(|line| warning_continuation(line))
            {
                if !continuation.is_empty() {
                    message.push(' ');
                    message.push_str(continuation);
                }
            }
        }
        if expected_without_shell_escape(&message) {
            continue;
        }
        warnings.insert((warning_rank(kind), kind.to_string(), message));
    }
    warnings
        .into_iter()
        .map(|(_, kind, message)| BuildWarning { kind, message })
        .collect()
}

/// Rejoin lines TeX broke at its 79-column log width. A full-width line
/// followed by a `(package)` continuation ended where LaTeX ended it.
fn unwrap_log(log: &str) -> String {
    let mut result = String::new();
    let mut wrapped = false;
    for line in log.lines() {
        let continues_broken_line = wrapped && warning_continuation(line.trim()).is_none();
        if !result.is_empty() && !continues_broken_line {
            result.push('\n');
        }
        result.push_str(line);
        wrapped = line.chars().count() == 79;
    }
    result
}

/// The text of a `(package)      continued text` line.
fn warning_continuation(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('(')?;
    let (name, text) = rest.split_once(')')?;
    (!name.is_empty()
        && !name.contains(char::is_whitespace)
        && (text.is_empty() || text.starts_with("  ")))
    .then(|| text.trim())
}

/// graphicx loads epstopdf under pdfLaTeX, which then notes on every build
/// that it cannot convert EPS figures without shell escape. That is the
/// default, not a problem with the paper: a figure that does need converting
/// stops the build with its own error.
fn expected_without_shell_escape(message: &str) -> bool {
    message.starts_with("Package epstopdf Warning: Shell escape feature is not enabled")
}

pub(super) const fn warning_rank(kind: &str) -> u8 {
    match kind.as_bytes() {
        b"unresolved-citation" => 0,
        b"unresolved-reference" => 1,
        b"missing-character" => 2,
        b"latex" => 3,
        _ => 4,
    }
}

pub(super) fn remove_if_file(path: &Path) -> Result<(), TexeError> {
    if fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_file() || metadata.file_type().is_symlink())
    {
        let absolute = std::path::absolute(path).map_err(|source| TexeError::Io {
            path: path.into(),
            source,
        })?;
        let anchor = absolute
            .ancestors()
            .last()
            .ok_or_else(|| TexeError::Build("Invalid compiler output path".into()))?;
        super::generated::remove(anchor, &absolute)?;
    }
    Ok(())
}

pub(super) trait ErrorContext {
    fn context(self, message: &str) -> Self;
}

impl ErrorContext for TexeError {
    fn context(self, message: &str) -> Self {
        TexeError::Build(format!("{message}: {self}"))
    }
}

#[cfg(test)]
mod message_tests {
    use super::warnings_in;

    #[test]
    fn a_warning_is_reported_as_the_whole_sentence() {
        let warnings = warnings_in(
            "Package babel Warning: No hyphenation patterns were preloaded for\n\
             (babel)                the language 'German (new orthography)' into the format.\n\
             (babel)                Please, configure your TeX system to add them and\n\
             (babel)                rebuild the format. Now I will use the patterns\n\
             (babel)                preloaded for \\language=0 instead on input line 60.\n\
             \n\
             (unrelated) text that follows a blank line\n",
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].kind, "latex");
        assert_eq!(
            warnings[0].message,
            "Package babel Warning: No hyphenation patterns were preloaded for the language \
             'German (new orthography)' into the format. Please, configure your TeX system to \
             add them and rebuild the format. Now I will use the patterns preloaded for \
             \\language=0 instead on input line 60."
        );
    }

    #[test]
    fn a_warning_broken_at_the_log_width_is_rejoined() {
        let first =
            "LaTeX Warning: Citation `a-rather-long-citation-key-that-fills-the-line' on pag";
        assert_eq!(first.len(), 79);
        let warnings = warnings_in(&format!("{first}\ne 1 undefined on input line 12.\n"));
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].kind, "unresolved-citation");
        assert!(
            warnings[0]
                .message
                .ends_with("on page 1 undefined on input line 12."),
            "{}",
            warnings[0].message
        );
    }

    #[test]
    fn the_shell_escape_note_of_every_graphicx_document_is_not_a_warning() {
        let warnings = warnings_in(
            "Package epstopdf Warning: Shell escape feature is not enabled.\n\n\
             Package hyperref Warning: Token not allowed in a PDF string (Unicode):\n\
             (hyperref)                removing `math shift' on input line 9.\n",
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].message.starts_with("Package hyperref Warning:"));
        assert!(warnings[0].message.ends_with("on input line 9."));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_linked_log_never_exposes_outside_warning_text() {
        let fixture = tempfile::tempdir().unwrap();
        let output = fixture.path().join("output");
        fs::create_dir(&output).unwrap();
        let outside = fixture.path().join("outside.txt");
        fs::write(&outside, b"LaTeX Warning: outside private sentinel\n").unwrap();
        let log = output.join("main.log");
        std::os::unix::fs::symlink(&outside, &log).unwrap();
        assert!(
            collect_warnings(&log).is_empty(),
            "{:?}",
            collect_warnings(&log)
        );
        assert_eq!(
            fs::read(&outside).unwrap(),
            b"LaTeX Warning: outside private sentinel\n"
        );
    }
}
