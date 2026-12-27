//! Failures of the programs that run between engine passes.
//!
//! BibTeX, Biber and `MakeIndex` write a transcript in which the line that
//! says what went wrong sits between a banner and a page of statistics. This
//! finds it, and the place in the paper that it is about.

use std::path::Path;
use std::process::Output;

use crate::TexeError;
use crate::config::ProjectManifest;
use crate::diagnostics::{Diagnostic, Failure, Paper};

/// How many transcript lines are shown when no error line is recognised.
const FALLBACK_LINES: usize = 12;

/// One error a program reported, with the file and line that it names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Finding {
    message: String,
    place: Option<(String, u32)>,
}

/// The build error for a program that exited unsuccessfully.
///
/// What it says is in its log, or in its terminal output when it wrote none.
/// `log_path` is where the paper keeps the log.
pub(super) fn failure(
    project_root: &Path,
    manifest: &ProjectManifest,
    tool: &str,
    log: &str,
    output: &Output,
    log_path: &Path,
) -> TexeError {
    let printed;
    let transcript = if log.trim().is_empty() {
        printed = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        &printed
    } else {
        log
    };
    let names = super::errors::names(project_root, manifest);
    let paper = Paper::new(&names, &manifest.project.entry);
    let findings = match tool {
        "MakeIndex" => makeindex_findings(transcript),
        "Biber" => biber_findings(transcript),
        _ => bibtex_findings(transcript),
    };
    let mut list: Vec<Diagnostic> = Vec::new();
    for finding in &findings {
        let found = explain(&paper, tool, finding);
        if !list
            .iter()
            .any(|old| old.message == found.message && old.line == found.line)
        {
            list.push(found);
        }
    }
    if list.is_empty() {
        let message = format!("{tool} stopped without saying why");
        let mut found = Diagnostic::error("generated-files", message);
        let lines = fallback_lines(transcript);
        found
            .notes
            .extend((!lines.is_empty()).then(|| lines.join("\n")));
        list.push(found.help("see its log for more"));
    }
    let entry = &manifest.project.entry;
    let failure = Failure::new(
        project_root,
        entry,
        list,
        Some(log_path),
        transcript.to_string(),
    );
    TexeError::Diagnostic(Box::new(failure))
}

fn explain(paper: &Paper<'_>, tool: &str, finding: &Finding) -> Diagnostic {
    let message = &*finding.message;
    let after = |start: &str| message.split_once(start).map(|(_, rest)| rest.trim());
    let database = after("couldn't open database file ");
    let database = database.or_else(|| after("Cannot find '")?.split('\'').next());
    let mut found = if let Some(name) = database {
        crate::diagnostics::log::missing_bibliography(paper, name)
    } else if let Some(name) = after("couldn't open style file ") {
        crate::diagnostics::log::missing_style(paper, name)
    } else {
        let help = match tool {
            "MakeIndex" => "correct the `\\index` command that has made this entry",
            _ => "correct the entry in the `.bib` file; the mistake can also be just before it",
        };
        let message = message.trim_end_matches(['.', '!']);
        let message = format!("{tool}: {}", crate::diagnostics::log::sentence(message));
        Diagnostic::error("generated-files", message).help(help)
    };
    if let Some((file, line)) = &finding.place
        && found.file.is_none()
    {
        found = match crate::diagnostics::log::line_of(paper, file, *line) {
            Some(span) => found.at(Some(span), ""),
            None if file.is_empty() => {
                found.note(format!("in line {line} of one of the `.bib` files"))
            }
            None => found.note(format!("in line {line} of {file}")),
        };
    }
    found.tex = Some(message.to_string());
    found
}

/// BibTeX states an error and then where it read it:
/// `message---line N of file F`, with the marker on the same or the next line. The
/// lines of the file itself follow after ` :`, and can hold a dash of their own.
fn bibtex_findings(transcript: &str) -> Vec<Finding> {
    let lines = transcript.lines().collect::<Vec<_>>();
    let mut findings: Vec<Finding> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if line.starts_with(" :") {
            continue;
        }
        let Some(marker) = line.find("---") else {
            continue;
        };
        let place = &line[marker + 3..];
        let message = if marker == 0 {
            // The message is the line above the marker.
            let Some(previous) = index.checked_sub(1).map(|above| lines[above].trim()) else {
                continue;
            };
            previous
        } else {
            line[..marker].trim()
        };
        if message.is_empty() || message.starts_with("Warning--") {
            continue;
        }
        let place_in_file = place
            .strip_prefix("line ")
            .and_then(|rest| rest.split_once(" of file "))
            .filter(|(_, file)| !private_control_file(file))
            .and_then(|(number, file)| Some((file.trim().to_string(), number.parse().ok()?)));
        // "I found no database files" only restates the file it could not open.
        if place.starts_with("while reading file") && !findings.is_empty() {
            continue;
        }
        findings.push(Finding {
            message: message.to_string(),
            place: place_in_file,
        });
    }
    findings
}

/// The `.aux` copy texe hands BibTeX is not a file the author can open.
fn private_control_file(file: &str) -> bool {
    let file = file.trim();
    file.starts_with("texe-bibtex-")
        || Path::new(file)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("aux"))
}

/// Biber prefixes every line with its severity: `[12] Biber.pm:136> ERROR - …`.
fn biber_findings(transcript: &str) -> Vec<Finding> {
    let errors = transcript
        .lines()
        .filter_map(|line| line.split_once("ERROR - "));
    let errors = errors.map(|(_, message)| message.trim());
    errors
        .filter(|message| !message.is_empty())
        .map(|message| {
            // `BibTeX subsystem: /tmp/…/8fe4c98541_71.utf8, line 5, syntax error: …`
            // is about a copy of a database, without its name.
            let syntax = message.strip_prefix("BibTeX subsystem: ").and_then(|rest| {
                let (_, rest) = rest.split_once(", line ")?;
                let (line, reason) = rest.split_once(", ")?;
                Some(Finding {
                    message: reason.to_string(),
                    place: Some((String::new(), line.parse().ok()?)),
                })
            });
            syntax.unwrap_or_else(|| Finding {
                message: message.to_string(),
                place: None,
            })
        })
        .collect()
}

/// `MakeIndex` reports `!! Input index error (file = F, line = N):` and the
/// reason on the next line, after ` -- `.
fn makeindex_findings(transcript: &str) -> Vec<Finding> {
    let lines = transcript.lines().collect::<Vec<_>>();
    lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            let header = line.trim().strip_prefix("!! ")?;
            let reason = lines
                .get(index + 1)
                .and_then(|next| next.trim().strip_prefix("-- "))
                .unwrap_or(header);
            let place = header
                .split_once("(file = ")
                .and_then(|(_, rest)| rest.split_once(", line = "))
                .and_then(|(file, rest)| {
                    let line = rest.trim_end_matches(':').trim_end_matches(')');
                    Some((file.to_string(), line.parse().ok()?))
                });
            Some(Finding {
                message: reason.trim().to_string(),
                place,
            })
        })
        .collect()
}

/// The transcript without banner and statistics, for a failure whose error
/// line has no known shape.
fn fallback_lines(transcript: &str) -> Vec<&str> {
    let lines = transcript
        .lines()
        .map(str::trim_end)
        .take_while(|line| !line.starts_with("You've used "))
        .filter(|line| {
            !(line.trim().is_empty()
                || line.starts_with("This is ")
                || line.starts_with("Capacity: ")
                || line.starts_with("The top-level auxiliary file: "))
        })
        .collect::<Vec<_>>();
    let skipped = lines.len().saturating_sub(FALLBACK_LINES);
    lines.into_iter().skip(skipped).collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::{ExitStatus, Output};

    use super::failure;
    use crate::TexeError;
    use crate::diagnostics::Diagnostic;

    const MISSING_DATABASE: &str = "\
This is BibTeX, Version 0.99e (TeX Live 2026)
Capacity: max_strings=200000, hash_size=200000, hash_prime=170003
The top-level auxiliary file: texe-bibtex-d3574382e938131a.aux
The style file: plain.bst
I couldn't open database file references.bib
---line 4 of file texe-bibtex-d3574382e938131a.aux
 : \\bibdata{references
 :                    }
I'm skipping whatever remains of this command
I found no database files---while reading file texe-bibtex-d3574382e938131a.aux
Warning--I didn't find a database entry for \"knuth\"
You've used 0 entries,
            2118 wiz_defined-function locations,
and the built_in function-call counts, 18 in all, are:
= -- 0
> -- 0
(There were 2 error messages)
";

    /// The mistakes in a paper with the bibliography `refs.bib`.
    fn diagnose(tool: &str, transcript: &str) -> Vec<Diagnostic> {
        let project = tempfile::tempdir().unwrap();
        let main = "\\documentclass{article}\n\\bibliography{references}\n";
        fs::write(project.path().join("main.tex"), main).unwrap();
        fs::write(
            project.path().join("refs.bib"),
            "@book{a,\n  title = {A}\n}\n",
        )
        .unwrap();
        let manifest = toml::from_str(
            "schema = \"texe.project/v1\"\n[project]\nentry = \"main.tex\"\n\
             [toolchain]\nengine = \"pdflatex\"\n",
        );
        let log = project.path().join("main.blg");
        let manifest = manifest.unwrap();
        let output = Output {
            status: ExitStatus::default(),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        let error = failure(project.path(), &manifest, tool, transcript, &output, &log);
        let TexeError::Diagnostic(failure) = error else {
            panic!("{error}");
        };
        assert_eq!(failure.log.as_deref(), Some(Path::new("main.blg")));
        failure.diagnostics
    }

    #[test]
    fn a_missing_database_is_shown_where_the_paper_names_it() {
        let biber = "[57] Biber.pm:136> ERROR - Cannot find 'references.bib'!\n\
                     [57] Biber.pm:136> INFO - ERRORS: 1\n";
        for (tool, transcript) in [("BibTeX", MISSING_DATABASE), ("Biber", biber)] {
            let [found] = &diagnose(tool, transcript)[..] else {
                panic!("{tool}");
            };
            assert_eq!(found.code, "file-not-found");
            assert_eq!(found.message, "there is no bibliography `references.bib`");
            assert_eq!(found.place().unwrap(), "main.tex:2:15");
            assert!(
                found
                    .help
                    .as_ref()
                    .unwrap()
                    .contains("[bibliography].roots")
            );
        }
    }

    #[test]
    fn a_syntax_error_is_shown_in_the_database() {
        let bibtex = "Database file #1: refs.bib\n\
                      I was expecting a `,' or a `}'---line 2 of file refs.bib\n \
                      : \n :   title = {Broken---or not}\n\
                      (Error may have been on previous line)\n\
                      Repeated entry---line 3 of file refs.bib\n";
        let found = diagnose("BibTeX", bibtex);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].code, "generated-files");
        assert_eq!(found[0].message, "BibTeX: I was expecting a `,` or a `}`");
        assert_eq!(found[0].place().unwrap(), "refs.bib:2:3");
        assert_eq!(found[1].message, "BibTeX: repeated entry");
        let biber = "[5] Utils.pm:411> ERROR - BibTeX subsystem: \
                     /tmp/biber_tmp_x/8fe4c98541_71.utf8, line 2, syntax error: found \"title\"\n";
        let found = diagnose("Biber", biber);
        assert_eq!(found[0].message, "Biber: syntax error: found \"title\"");
        assert_eq!(found[0].place().unwrap(), "refs.bib:2:3");
    }

    #[test]
    fn a_makeindex_error_names_the_entry() {
        let found = diagnose(
            "MakeIndex",
            "Scanning input file main.idx...\n\
             !! Input index error (file = main.idx, line = 3):\n   \
             -- Extra `!' at position 4 of first argument.\n",
        );
        assert_eq!(
            found[0].message,
            "MakeIndex: extra `!` at position 4 of first argument"
        );
        assert_eq!(found[0].notes, ["in line 3 of main.idx"]);
    }

    #[test]
    fn an_unrecognised_failure_shows_the_transcript_without_its_statistics() {
        let found = diagnose(
            "BibTeX",
            "This is BibTeX, Version 0.99e\n\
             Sorry, something unusual happened\n\
             You've used 0 entries,\n            2118 wiz_defined-function locations,\n",
        );
        assert_eq!(found[0].message, "BibTeX stopped without saying why");
        assert_eq!(found[0].notes, ["Sorry, something unusual happened"]);
    }
}
