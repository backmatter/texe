//! What TeX, LaTeX and packages warn about.

use super::remarks::{self, entries, names};
use super::{Files, between, continuation, quoted, unwrap_log};
use crate::diagnostics::{Diagnostic, Paper, Severity, Span, packages};

/// Remarks at the end of a run that only repeat what earlier warnings say, or
/// that ask for another run, which texe makes itself.
const EMPTY: [&str; 10] = [
    "Rerun to get",
    "Please rerun LaTeX",
    "Empty `thebibliography' environment",
    "There were undefined references",
    "There were undefined citations",
    "There were multiply-defined labels",
    "Label(s) may have changed",
    "Some font shapes were not available",
    "Size substitutions with differences",
    // biblatex also has a warning for each citation.
    "The following entry could not be found",
];

/// The warnings and remarks of a run that has made a PDF.
pub(crate) fn warnings(paper: &Paper<'_>, log: &str) -> Vec<Diagnostic> {
    let log = unwrap_log(log);
    let lines = log.lines().collect::<Vec<_>>();
    let mut files = Files::new(paper);
    let mut list = Vec::new();
    let mut boxes = Vec::new();
    let mut index = 0;
    while let Some(line) = lines.get(index).map(|line| line.trim()) {
        index += 1;
        if let Some(note) = of_box(&files, line) {
            boxes.push(note);
            // Up to an empty line, the log shows the text in the box.
            let excerpt = lines[index..].iter().take(8);
            let end = excerpt.clone().position(|line| line.trim().is_empty());
            index += end.unwrap_or(0);
        } else if line.starts_with("Missing character: ") {
            if let Some(found) = missing_character(&files, line) {
                super::add(&mut list, found);
            }
        } else if let Some((who, text)) = line.split_once(" Warning: ") {
            let mut text = text.to_string();
            // LaTeX itself only indents some of its lines.
            let indented = |line: &&str| line.starts_with("    ").then(|| line.trim().to_string());
            let goes_on = |line: &&str| {
                let more = continuation(line).map(str::to_string);
                more.or_else(|| indented(line).filter(|line| !line.is_empty()))
            };
            while let Some(more) = lines.get(index).and_then(goes_on) {
                text.push(' ');
                text.push_str(&more);
                index += 1;
            }
            // The names of files can come before the warning on its line.
            let words = who.split_whitespace().collect::<Vec<_>>();
            let (package, known) = match words[..] {
                [.., "Package" | "Class" | "Module", name] => (Some(name), true),
                [.., name] => (None, name.starts_with("LaTeX") || name == "Font"),
                [] => (None, false),
            };
            files.read(who);
            if let Some(found) = known.then(|| warning(&files, package, &text)).flatten() {
                super::add(&mut list, found);
            }
        } else if let Some(name) = missing_include(line) {
            let mut found = super::errors::missing_include(paper, &name);
            found.severity = Severity::Warning;
            found.tex = Some(line.to_string());
            super::add(&mut list, found);
        } else {
            files.read(line);
        }
    }
    list.append(&mut boxes);
    list
}

fn warning(files: &Files<'_>, package: Option<&str>, text: &str) -> Option<Diagnostic> {
    let (text, line) = match text.split_once(" on input line ") {
        Some((text, line)) => (text, line.trim_end_matches('.').trim().parse().ok()),
        None => (text, None),
    };
    let text = text.trim().trim_end_matches('.');
    if text.is_empty() || EMPTY.iter().any(|start| text.starts_with(start)) {
        return None;
    }
    // This package only ever asks for another run.
    if package == Some("rerunfilecheck") {
        return None;
    }
    // graphicx loads epstopdf, which notes on every build that it may not run
    // a program. A figure that needs it stops the build with its own error.
    if package == Some("epstopdf") && text.starts_with("Shell escape feature is not enabled") {
        return None;
    }
    let mut found = explain(files, package, text, line);
    if found.file.is_none()
        && let Some(line) = line
    {
        found = found.at(files.paper.whole(files.current(), line), "");
    }
    found.tex = Some(text.to_string());
    Some(found)
}

fn explain(files: &Files<'_>, package: Option<&str>, text: &str, line: Option<u32>) -> Diagnostic {
    let name = between(text, "`", "'").or_else(|| between(text, "'", "'"));
    let name = name.unwrap_or_default();
    let undefined = text.contains("undefined");
    let known = |list: &[(String, Option<Span>)]| {
        let mut places = list.iter().filter(|(known, _)| known == name);
        places.find_map(|(_, place)| place.clone())
    };
    if undefined && (text.starts_with("Reference `") || text.starts_with("Hyper reference `")) {
        const CODE: &str = "undefined-reference";
        let labels = names(files, "\\label");
        // The label can be there, but not in what TeX has read.
        if let Some(label) = known(&labels) {
            let message = format!("LaTeX has not found the label `{name}`");
            return Diagnostic::warning(CODE, message)
                .at(here(files, line, name), "it is not known here")
                .related(Some(label), "the label is here")
                .help("check that nothing skips this part of the document");
        }
        let found = Diagnostic::warning(CODE, format!("there is no label `{name}`"))
            .at(here(files, line, name), "no `\\label` has this name");
        return did_you_mean(found, name, &labels, "define it with `\\label{...}`");
    }
    if undefined && text.starts_with("Citation ") {
        const CODE: &str = "undefined-citation";
        let mut keys = entries(files.paper);
        keys.extend(names(files, "\\bibitem"));
        if let Some(entry) = known(&keys) {
            let message = format!("LaTeX has not found the entry `{name}` of the bibliography");
            return Diagnostic::warning(CODE, message)
                .at(here(files, line, name), "it is not known here")
                .related(Some(entry), "the entry is here")
                .help("check that the document names this file for its bibliography");
        }
        let message = format!("the bibliography has no entry `{name}`");
        let found =
            Diagnostic::warning(CODE, message).at(here(files, line, name), "no entry has this key");
        let help = "add the entry to the `.bib` file, and check that the document names that file";
        return did_you_mean(found, name, &keys, help);
    }
    if text.starts_with("Citation `") && text.contains("multiply defined") {
        let mut keys = entries(files.paper);
        keys.extend(names(files, "\\bibitem"));
        let mut places = keys.into_iter().filter(|(key, _)| key == name);
        let mut places = places.by_ref().filter_map(|(_, place)| place);
        let (first, second) = (places.next(), places.next());
        let first = first.filter(|_| second.is_some());
        return Diagnostic::warning(
            "duplicate-entry",
            format!("the bibliography has two entries `{name}`"),
        )
        .at(second, "the second one")
        .related(first, "the first one")
        .help("remove one of them, or give it another key");
    }
    if text.starts_with("Label `") && text.contains("multiply defined") {
        let what = format!("\\label{{{name}}}");
        let places = files.seen.iter();
        let mut places = places.flat_map(|file| files.paper.all(file, &what));
        let (first, second) = (places.next(), places.next());
        return Diagnostic::warning(
            "duplicate-label",
            format!("two labels have the name `{name}`"),
        )
        .at(second, "the second one")
        .related(first, "the first one")
        .help("give one of them another name; references lead to the last one");
    }
    if text.starts_with("File `") && text.contains("not found") {
        return Diagnostic::warning("file-not-found", format!("there is no file `{name}`"))
            .at(here(files, line, name), "this file");
    }
    if text.starts_with("Font shape `") {
        let used = between(text, "using `", "'").map(|used| format!("; `{used}` is used"));
        return Diagnostic::warning(
            "font-substitution",
            format!(
                "there is no font shape `{name}`{}",
                used.unwrap_or_default()
            ),
        )
        .help("choose a font that has this shape, or ignore this if the text looks right");
    }
    if text.starts_with("Token not allowed in a PDF string") {
        let removed = text
            .split_once("removing ")
            .map(|(_, removed)| quoted(removed));
        return Diagnostic::warning(
            "bookmark-text",
            format!(
                "the bookmark of a heading leaves out {}",
                removed.as_deref().unwrap_or("something")
            ),
        )
        .help("give the bookmark its own text: `\\texorpdfstring{formula}{plain text}`");
    }
    remarks::of(files.paper, package, text).unwrap_or_else(|| {
        let (code, message) = remarks::named(package, text);
        Diagnostic::warning(code, message)
    })
}

/// Say which of the known names is most like a wrong one.
fn did_you_mean(
    found: Diagnostic,
    name: &str,
    known: &[(String, Option<Span>)],
    help: &str,
) -> Diagnostic {
    let span = found.span();
    match packages::nearest(name, known.iter().map(|(name, _)| &**name)) {
        Some(near) => {
            found
                .help(format!("did you mean `{near}`?"))
                .fix(format!("use `{near}`"), span, near)
        }
        None => found.help(help),
    }
}

/// Where a name is on a line. The log can be wrong about the file, and the line
/// can be the end of the paragraph.
fn here(files: &Files<'_>, line: Option<u32>, name: &str) -> Option<Span> {
    let line = line?;
    let current = files.current();
    let paper = files.paper;
    let others = files.seen.iter().map(|file| &**file);
    let mut on_line = std::iter::once(current).chain(others);
    on_line
        .find_map(|file| paper.on_line(file, line, name, None))
        .or_else(|| paper.before(current, line, name))
}

/// `No file part.tex.`, all that LaTeX says about a missing file of `\include`.
/// TeX can write the bytes of other letters than ASCII as `^^c3^^bc`.
fn missing_include(line: &str) -> Option<String> {
    let name = line.strip_prefix("No file ")?.strip_suffix(".tex.")?;
    let mut parts = name.split("^^");
    let mut bytes = parts.next()?.as_bytes().to_vec();
    for part in parts {
        bytes.push(u8::from_str_radix(part.get(..2)?, 16).ok()?);
        bytes.extend(&part.as_bytes()[2..]);
    }
    Some(String::from_utf8(bytes).ok()? + ".tex")
}

/// `Missing character: There is no X in font Y!`.
fn missing_character(files: &Files<'_>, line: &str) -> Option<Diagnostic> {
    let text = line.split_once("There is no ")?.1;
    let (letter, font) = text.split_once(" in font ")?;
    let letter = letter.split(" (").next().unwrap_or(letter);
    let font = font.split('!').next().unwrap_or(font);
    // `[lmroman10-regular]:mapping=tex-text;`.
    let font = font.trim_start_matches('[').split([']', ':']).next()?;
    let own = std::iter::once(files.current()).chain(files.seen.iter().map(|file| &**file));
    let place = own
        .filter(|_| !letter.is_ascii())
        .find_map(|file| files.paper.all(file, letter).into_iter().next());
    let message =
        format!("the font `{font}` has no character `{letter}`, so it is missing in the PDF");
    let mut found = Diagnostic::warning("missing-character", message)
        .at(place, "this character")
        .help("choose a font that has it for this text");
    found.tex = Some(line.to_string());
    Some(found)
}

/// `Overfull \hbox (12.0pt too wide) in paragraph at lines 4--6`.
fn of_box(files: &Files<'_>, line: &str) -> Option<Diagnostic> {
    let words = line.split(' ').take(2).collect::<Vec<_>>();
    let amount = between(line, "(", ")").unwrap_or_default();
    let size = amount.split("pt").next().unwrap_or_default();
    let round = remarks::points(size);
    let note = |code, message: String| Diagnostic::new(Severity::Note, code, message);
    let mut found = match words[..] {
        ["Overfull", "\\hbox"] => note(
            "line-too-wide",
            format!("a line sticks out {round} into the margin"),
        )
        .help("rephrase it, allow a hyphen with `\\-`, or load `microtype`"),
        ["Overfull", "\\vbox"] => note(
            "page-too-full",
            format!("a page or box is {round} higher than its space"),
        )
        .help("make a figure or table smaller, or let the page break elsewhere"),
        ["Underfull", "\\hbox"] => note("loose-line", "a line has wide gaps between words".into())
            .help("rephrase it, or remove a `\\\\` at the end of a paragraph"),
        ["Underfull", "\\vbox"] => note("loose-page", "a page or box has wide gaps".into())
            .help("let the page break elsewhere, or use `\\raggedbottom`"),
        _ => return None,
    };
    let place = line.split_once(" at line").map(|(_, rest)| rest);
    let digits = place.map(|rest| rest.trim_start_matches(['s', ' ']));
    let number = digits.and_then(|rest| {
        let end = rest.find(|letter: char| !letter.is_ascii_digit());
        rest[..end.unwrap_or(rest.len())].parse().ok()
    });
    if let Some(number) = number {
        let file = files.current();
        found = found.at(files.paper.whole(file, number), "");
    }
    found.tex = Some(line.to_string());
    Some(found)
}
