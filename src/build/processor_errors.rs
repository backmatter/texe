//! Failures of the programs that run between engine passes.
//!
//! BibTeX, Biber and `MakeIndex` write a transcript in which the line that
//! says what went wrong sits between a banner and a page of statistics. The
//! build error leads with that line and where it points; the transcript
//! stays on disk for whoever wants the rest.

use std::fmt::Write as _;
use std::path::Path;

use crate::TexeError;

/// How many separate errors one failure names before pointing at the log.
const MAX_ERRORS: usize = 3;
/// How many transcript lines are shown when no error line is recognised.
const FALLBACK_LINES: usize = 12;

/// One error a processor reported, with the place it names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Finding {
    message: String,
    /// `file, line N`, when the processor says where and the file is one the
    /// author wrote rather than a private control file.
    location: Option<String>,
}

/// The build error for a processor that exited unsuccessfully.
///
/// `transcript` is its log, or its terminal output when it wrote none, and
/// `log` the path shown for the full text.
pub(super) fn failure(tool: &str, transcript: &str, log: &Path) -> TexeError {
    let findings = match tool {
        "MakeIndex" => makeindex_findings(transcript),
        "Biber" => biber_findings(transcript),
        _ => bibtex_findings(transcript),
    };
    let mut message = match findings.first() {
        Some(first) => format!("{tool} stopped: {}", first.describe()),
        None => format!("{tool} stopped without saying why"),
    };
    for finding in findings.iter().skip(1).take(MAX_ERRORS - 1) {
        message.push_str("\n  also: ");
        message.push_str(&finding.describe());
    }
    if findings.len() > MAX_ERRORS {
        let _ = write!(message, "\n  and {} more", findings.len() - MAX_ERRORS);
    }
    if findings.is_empty() {
        for line in fallback_lines(transcript) {
            message.push_str("\n  ");
            message.push_str(line);
        }
    }
    let _ = write!(message, "\n  full log: {}", log.display());
    TexeError::Stage {
        message,
        action: action(tool, findings.first()),
    }
}

impl Finding {
    fn describe(&self) -> String {
        match &self.location {
            Some(location) => format!("{} ({location})", self.message),
            None => self.message.clone(),
        }
    }
}

fn action(tool: &str, first: Option<&Finding>) -> String {
    let message = first.map_or("", |finding| finding.message.as_str());
    if message.contains("couldn't open database file") || message.starts_with("Cannot find '") {
        "check the file name in `\\bibliography{…}` or `\\addbibresource{…}`; a bibliography \
         outside the paper's folder needs its directory under `[bibliography].roots`"
            .to_string()
    } else if message.contains("couldn't open style file") {
        "check the name in `\\bibliographystyle{…}`; a style of your own belongs in the project \
         or in a directory under `[bibliography].roots`"
            .to_string()
    } else if tool == "MakeIndex" {
        "fix the index entry named above, then build again".to_string()
    } else {
        "fix the bibliography error named above, then build again".to_string()
    }
}

/// BibTeX states an error and then where it read it:
/// `message---line N of file F`, with the marker on the same or the next line.
fn bibtex_findings(transcript: &str) -> Vec<Finding> {
    let lines = transcript.lines().collect::<Vec<_>>();
    let mut findings = Vec::new();
    for (index, line) in lines.iter().enumerate() {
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
        let location = place
            .strip_prefix("line ")
            .and_then(|rest| rest.split_once(" of file "))
            .filter(|(_, file)| !private_control_file(file))
            .map(|(number, file)| format!("{}, line {number}", file.trim()));
        // "I found no database files" only restates the file it could not open.
        if place.starts_with("while reading file") && !findings.is_empty() {
            continue;
        }
        findings.push(Finding {
            message: message.to_string(),
            location,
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
    transcript
        .lines()
        .filter_map(|line| {
            line.split_once("ERROR - ")
                .map(|(_, message)| message.trim())
        })
        .filter(|message| !message.is_empty())
        .map(|message| Finding {
            message: message.to_string(),
            location: None,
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
            let location = header
                .split_once("(file = ")
                .and_then(|(_, rest)| rest.split_once(", line = "))
                .map(|(file, rest)| {
                    format!(
                        "{file}, line {}",
                        rest.trim_end_matches(':').trim_end_matches(')')
                    )
                });
            Some(Finding {
                message: reason.trim().to_string(),
                location,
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
    use std::path::Path;

    use super::failure;
    use crate::TexeError;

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
            498 strings with 4044 characters,
and the built_in function-call counts, 18 in all, are:
= -- 0
> -- 0
(There were 2 error messages)
";

    fn parts(error: &TexeError) -> (String, String) {
        (error.to_string(), error.action().unwrap().to_string())
    }

    #[test]
    fn a_missing_bibtex_database_leads_the_message() {
        let (message, action) = parts(&failure(
            "BibTeX",
            MISSING_DATABASE,
            Path::new(".texe/build/output/main.blg"),
        ));
        assert_eq!(
            message,
            "BibTeX stopped: I couldn't open database file references.bib\n  \
             full log: .texe/build/output/main.blg"
        );
        assert!(action.contains("\\bibliography{…}"), "{action}");
        assert!(action.contains("[bibliography].roots"), "{action}");
    }

    #[test]
    fn a_bibtex_syntax_error_names_the_database_and_line() {
        let (message, action) = parts(&failure(
            "BibTeX",
            "The style file: plain.bst\n\
             Database file #1: references.bib\n\
             I was expecting a `,' or a `}'---line 5 of file references.bib\n \
             : \n :   title = {Broken}\n\
             (Error may have been on previous line)\n\
             I'm skipping whatever remains of this entry\n\
             Repeated entry---line 9 of file references.bib\n\
             You've used 1 entry,\n",
            Path::new("main.blg"),
        ));
        assert_eq!(
            message,
            "BibTeX stopped: I was expecting a `,' or a `}' (references.bib, line 5)\n  \
             also: Repeated entry (references.bib, line 9)\n  full log: main.blg"
        );
        assert_eq!(
            action,
            "fix the bibliography error named above, then build again"
        );
    }

    #[test]
    fn a_biber_error_is_taken_from_its_severity_line() {
        let (message, action) = parts(&failure(
            "Biber",
            "[0] Config.pm:307> INFO - This is Biber 2.20\n\
             [57] Biber.pm:136> ERROR - Cannot find 'references.bib'!\n\
             [57] Biber.pm:136> INFO - ERRORS: 1\n",
            Path::new("main.blg"),
        ));
        assert!(
            message.starts_with("Biber stopped: Cannot find 'references.bib'!\n"),
            "{message}"
        );
        assert!(action.contains("\\addbibresource{…}"), "{action}");
    }

    #[test]
    fn a_makeindex_error_names_the_entry() {
        let (message, action) = parts(&failure(
            "MakeIndex",
            "This is makeindex, version 2.17 [TeX Live 2026] (kpathsea + Thai support).\n\
             Scanning input file main.idx...\n\
             !! Input index error (file = main.idx, line = 3):\n   \
             -- Extra `!' at position 4 of first argument.\n",
            Path::new("main.ilg"),
        ));
        assert!(
            message.starts_with(
                "MakeIndex stopped: Extra `!' at position 4 of first argument. (main.idx, line 3)"
            ),
            "{message}"
        );
        assert!(action.contains("index entry"), "{action}");
    }

    #[test]
    fn an_unrecognised_failure_shows_the_transcript_without_its_statistics() {
        let (message, _) = parts(&failure(
            "BibTeX",
            "This is BibTeX, Version 0.99e\n\
             Sorry, something unusual happened\n\
             You've used 0 entries,\n            2118 wiz_defined-function locations,\n",
            Path::new("main.blg"),
        ));
        assert_eq!(
            message,
            "BibTeX stopped without saying why\n  Sorry, something unusual happened\n  \
             full log: main.blg"
        );
    }
}
