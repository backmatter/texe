//! Warnings that are the same in many documents: what they mean to an author,
//! and whether there is anything to do. Shipout has the same words.

use super::{Files, between, sentence};
use crate::diagnostics::source::code;
use crate::diagnostics::{Diagnostic, Paper, Severity, Span};

fn warn(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::warning(code, message)
}

fn note(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(Severity::Note, code, message)
}

/// `30.29533pt` as `30.3 pt`.
pub(super) fn points(size: &str) -> String {
    let size = size.trim_end_matches("pt");
    let round = size.parse::<f64>().map(|size| format!("{size:.1} pt"));
    round.unwrap_or_else(|_| size.to_owned())
}

/// A known warning of LaTeX or a package. The text has no line and no period at
/// its end.
pub(super) fn of(paper: &Paper<'_>, package: Option<&str>, text: &str) -> Option<Diagnostic> {
    float(text)
        .or_else(|| option(paper, package, text))
        .or_else(|| default(package, text))
        .or_else(|| size(package, text))
}

fn float(text: &str) -> Option<Diagnostic> {
    const CODE: &str = "float-placement";
    if text.contains("float specifier changed to") {
        let message = "a figure or table does not fit where it stands, so it can move";
        return Some(note(CODE, message).help(
            "nothing to do if its place is right; `[htbp]` allows all places, and `[H]` of the \
             package `float` keeps it here",
        ));
    }
    if let Some(size) = text.strip_prefix("Float too large for page by ") {
        let size = points(size);
        let message = format!("a figure or table is {size} higher than the page");
        return Some(
            warn("float-too-large", message)
                .help("make it smaller, shorten its caption, or split it into two"),
        );
    }
    if let Some(page) = between(text, "Text page ", " contains only floats") {
        let message = format!("page {page} has only figures and tables");
        return Some(note(CODE, message).help("nothing to do if the page looks right"));
    }
    let stuck = [
        "A float is stuck",
        "Deferred float stuck",
        "Float cannot be placed",
    ];
    if stuck.iter().any(|start| text.starts_with(start)) {
        let option = if text.contains("[floatfix]") {
            ", or give the class the option `floatfix`"
        } else {
            ""
        };
        let message = "a figure or table finds no page where it is allowed to stand";
        return Some(warn(CODE, message).help(format!(
            "check where it is in the PDF; allow more places with `[htbp]`{option}"
        )));
    }
    None
}

fn option(paper: &Paper<'_>, package: Option<&str>, text: &str) -> Option<Diagnostic> {
    const CODE: &str = "unused-option";
    if text.starts_with("Unused global option(s)") {
        let list = between(text, "[", "]")?;
        let names: Vec<_> = list.split(',').map(str::trim).collect();
        let quoted: Vec<_> = names.iter().map(|name| format!("`{name}`")).collect();
        let plural = if names.len() > 1 { "s" } else { "" };
        let class = paper
            .all(&paper.entry, "\\documentclass")
            .into_iter()
            .next();
        let place = class.and_then(|class| paper.on_line(&class.file, class.line, names[0], None));
        let message = format!(
            "neither the class nor a package has the option{plural} {}",
            quoted.join(", ")
        );
        return Some(
            warn(CODE, message)
                .at(place, "this has no effect")
                .help("remove it from `\\documentclass`, or check its spelling"),
        );
    }
    let gone = ["is obsolete and ignored", "is not available anymore"];
    if gone.iter().any(|end| text.ends_with(end)) && text.contains("ption `") {
        let (package, name) = (package?, between(text, "`", "'")?);
        let message = format!("`{package}` does not have the option `{name}` anymore");
        return Some(warn(CODE, message).help("remove the option"));
    }
    None
}

/// What a package does by itself, which is right in most documents.
fn default(package: Option<&str>, text: &str) -> Option<Diagnostic> {
    let changed = text.starts_with("Command ") && text.contains("has changed. Check if")
        || text.starts_with("The definition of \\label has changed");
    let help = if changed {
        "nothing to do if the PDF looks right; two packages change the same command"
    } else if text.contains("empty anchor") || text.contains("empty target") {
        "nothing to do if the links in the PDF lead to the right places"
    } else if text.starts_with("The package is obsolete") {
        "nothing to do now; another package can do the same"
    } else if text.starts_with("Unknown document class") {
        "nothing to do if the captions look right; the class has a style of its own"
    } else if text.starts_with("No ") && text.contains(" specified, using default") {
        "nothing to do if the default is right; the options of `\\documentclass` can change it"
    } else {
        return None;
    };
    let (code, message) = named(package, text);
    Some(note(code, message).help(help))
}

fn size(package: Option<&str>, text: &str) -> Option<Diagnostic> {
    let (code, message) = named(package, text);
    if text.starts_with("\\headheight is too small") {
        let size = between(text, "\\setlength{\\headheight}{", "}")?;
        let message = "the header of the page is higher than its space";
        return Some(warn(code, format!("fancyhdr: {message}")).help(format!(
            "write `\\setlength{{\\headheight}}{{{size}}}` before `\\begin{{document}}`"
        )));
    }
    if text.starts_with("The length marginparwidth is less than 2cm") {
        let message = "the margin is too narrow for notes";
        return Some(warn(code, format!("todonotes: {message}")).help(
            "write `\\setlength{\\marginparwidth}{2cm}` before the line that loads `todonotes`",
        ));
    }
    if text == "Empty bibliography" {
        return Some(
            warn(code, message).help("cite an entry, or write `\\nocite{*}` to have all of them"),
        );
    }
    None
}

/// The code and the message of a warning without an explanation.
pub(super) fn named(package: Option<&str>, text: &str) -> (&'static str, String) {
    match package {
        None => ("latex-warning", sentence(text)),
        Some(package) => ("package-warning", format!("{package}: {}", sentence(text))),
    }
}

/// The keys of all bibliographies, with their places.
pub(super) fn entries(paper: &Paper<'_>) -> Vec<(String, Option<Span>)> {
    let mut found = Vec::new();
    for file in paper.files(&["bib"]) {
        let text = paper.text(&file);
        let lines = text.iter().flat_map(|text| text.lines());
        for (number, line) in (1..).zip(lines) {
            let Some((kind, rest)) = line.split_once(['{', '(']) else {
                continue;
            };
            let kind = kind.trim().to_ascii_lowercase();
            let is_entry =
                kind.starts_with('@') && !matches!(&*kind, "@string" | "@comment" | "@preamble");
            let key = rest.split(',').next().unwrap_or_default().trim();
            if !is_entry || key.is_empty() {
                continue;
            }
            let from = line.len() - rest.trim_start().len();
            let place = paper.part(&file, number, from, from + key.len());
            found.push((key.to_string(), place));
        }
    }
    found
}

/// The names that a command such as `\label{name}` or `\bibitem[1]{name}` gives in
/// the files that TeX has read, with their places.
pub(super) fn names(files: &Files<'_>, command: &str) -> Vec<(String, Option<Span>)> {
    let mut found = Vec::new();
    for file in &files.seen {
        for place in files.paper.all(file, command) {
            let line = files.paper.line(file, place.line).unwrap_or_default();
            let line = code(&line);
            let behind = line.char_indices().nth(place.end_column as usize - 1);
            let Some((from, _)) = behind else { continue };
            // An option can stand before the name.
            let from = match line[from..].strip_prefix('[') {
                Some(option) => from + option.find(']').map_or(0, |end| end + 2),
                None => from,
            };
            let name = line[from..].strip_prefix('{');
            let Some((name, _)) = name.and_then(|rest| rest.split_once('}')) else {
                continue;
            };
            let place = files
                .paper
                .part(file, place.line, from + 1, from + 1 + name.len());
            found.push((name.to_string(), place));
        }
    }
    found
}
