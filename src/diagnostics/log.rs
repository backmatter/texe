//! Diagnostics from the log of `pdfTeX`, `XeTeX` and `LuaTeX`.
//!
//! A log says what TeX did, for somebody at a terminal. This reads the errors
//! and warnings out of it, finds their places in the source and says them in
//! the words of Shipout. What neither TeX nor the source proves keeps the words
//! of TeX. It never reads outside of the project.

mod errors;
mod remarks;
mod warnings;

use super::{Diagnostic, Paper, Place, Span};

pub(crate) use errors::{errors, missing_bibliography, missing_style, no_pages, unresolved};
pub(crate) use warnings::warnings;

/// Whether TeX says that it has made no page: `No pages of output.`, or
/// `warning  (pdf backend): no pages of output.` in `LuaTeX`.
pub(crate) fn says_no_pages(log: &str) -> bool {
    log.contains("No pages of output.") || log.contains("(pdf backend): no pages of output")
}

/// The width at which TeX wrapped `log`, if it did: 79 bytes for pdfTeX and
/// `XeTeX`, 80 for `LuaTeX`. texe sets `max_print_line` so its own engine runs
/// write whole lines; a log with a longer line was not wrapped.
fn log_wrap_width(log: &str) -> Option<usize> {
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

/// The lines as they were before TeX wrapped them. A full line before a
/// `(package)` line, with which LaTeX goes on, has ended there. So has one before
/// an error, and the text behind `Runaway argument?`, which TeX cuts itself.
pub(crate) fn unwrap_log(log: &str) -> String {
    let Some(width) = log_wrap_width(log) else {
        return log.to_string();
    };
    let mut result = String::new();
    let mut wrapped = false;
    let mut is_cut = false;
    for line in log.lines() {
        // `l.6 ...`, up to which TeX has read, follows the text of a macro.
        let is_source = line.strip_prefix("l.").is_some_and(|rest| {
            let text = rest.trim_start_matches(|c: char| c.is_ascii_digit());
            text.len() < rest.len() && text.starts_with(' ')
        });
        let is_new = is_source || line.starts_with("! ") || continuation(line).is_some();
        let goes_on = wrapped && !is_new;
        if !result.is_empty() && !goes_on {
            result.push('\n');
        }
        result.push_str(line);
        wrapped = line.len() == width && !is_cut;
        is_cut = line.starts_with("Runaway ");
    }
    result
}

/// The text of a `(package)      continued text` line.
fn continuation(line: &str) -> Option<&str> {
    let (name, text) = line.trim().strip_prefix('(')?.split_once(')')?;
    let is_name = !name.is_empty() && !name.contains([' ', '/', '.', '\\']);
    (is_name && (text.is_empty() || text.starts_with("  "))).then(|| text.trim())
}

/// `main.tex:4: What is wrong`.
pub(crate) fn file_and_line(line: &str) -> Option<(&str, u32, &str)> {
    line.match_indices(':').find_map(|(index, _)| {
        let after = &line[index + 1..];
        let digits = after.find(|letter: char| !letter.is_ascii_digit())?;
        let rest = after[digits..].strip_prefix(':')?;
        let file = line[..index].trim();
        let number = after[..digits].parse().ok()?;
        // `12:30:00` in a text is no place.
        let (_, end) = file.rsplit(['/', '\\']).next()?.rsplit_once('.')?;
        let is_file = !end.is_empty() && end.chars().all(|letter| letter.is_ascii_alphanumeric());
        let is_end = rest.is_empty() || rest.starts_with(' ');
        (is_file && is_end).then_some((file, number, rest.trim()))
    })
}

/// A line that a program has named, if it is in the paper. Without a name, it
/// is in the only bibliography.
pub(crate) fn line_of(paper: &Paper<'_>, file: &str, line: u32) -> Option<Span> {
    if file.is_empty() {
        let files = paper.files(&["bib"]);
        let [file] = &files[..] else { return None };
        return paper.whole(file, line);
    }
    paper.whole(&paper.own(file)?, line)
}

/// What stands between two parts of a text.
fn between<'t>(text: &'t str, before: &str, after: &str) -> Option<&'t str> {
    let rest = text.split_once(before)?.1;
    rest.split_once(after).map(|(found, _)| found)
}

/// Use one kind of quotes.
fn quoted(text: &str) -> String {
    let mut quoted = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('`') {
        let end = after.find(['`', '\'']).unwrap_or(after.len());
        quoted.push_str(before);
        quoted.push('`');
        quoted.push_str(&after[..end]);
        quoted.push('`');
        rest = after[end..].strip_prefix(['`', '\'']).unwrap_or_default();
    }
    quoted + rest
}

/// The words of TeX or a package as a message: with a small letter at the
/// beginning, unless this is a name.
pub(crate) fn sentence(text: &str) -> String {
    let text = quoted(text.trim().trim_end_matches('.'));
    let mut letters = text.chars();
    let (first, second) = (letters.next(), letters.next());
    let word = text.split(' ').next().unwrap_or_default();
    match first {
        Some(first)
            if second
                .is_some_and(|letter| letter.is_lowercase() || letter == ' ' && first != 'I')
                && !word[first.len_utf8()..].contains(char::is_uppercase) =>
        {
            first.to_lowercase().collect::<String>() + &text[first.len_utf8()..]
        }
        _ => text,
    }
}

/// The files that TeX has open. The log puts each in parentheses.
struct Files<'a> {
    paper: &'a Paper<'a>,
    /// The files of the paper by their paths, and nothing for all others.
    open: Vec<Option<String>>,
    /// The files of the paper that have been open.
    seen: Vec<String>,
}

impl<'a> Files<'a> {
    fn new(paper: &'a Paper<'a>) -> Self {
        Self {
            paper,
            open: Vec::new(),
            seen: vec![paper.entry.clone()],
        }
    }

    /// The innermost file of the paper.
    fn current(&self) -> &str {
        let own = self.open.iter().rev().flatten().next();
        own.unwrap_or(&self.paper.entry)
    }

    fn read(&mut self, line: &str) {
        let mut rest = line;
        while let Some(at) = rest.find(['(', ')']) {
            let after = &rest[at + 1..];
            if rest[at..].starts_with(')') {
                self.open.pop();
                rest = after;
                continue;
            }
            let quoted = after
                .strip_prefix('"')
                .and_then(|text| text.split_once('"'));
            let (name, tail) = quoted.unwrap_or_else(|| {
                let end = after.find(['(', ')', ' ', '<', '[', '{']);
                after.split_at(end.unwrap_or(after.len()))
            });
            let own = self.paper.own(name).filter(|_| name.contains('.'));
            if let Some(own) = &own
                && !self.seen.contains(own)
            {
                self.seen.push(own.clone());
            }
            self.open.push(own);
            rest = tail;
        }
    }
}

/// Add a diagnostic, or the place of one that is there already.
fn add(list: &mut Vec<Diagnostic>, new: Diagnostic) {
    let pattern = |message: &str| -> String {
        let parts = message.split('`').step_by(2);
        let letters = parts.flat_map(str::chars);
        letters.filter(|letter| !letter.is_ascii_digit()).collect()
    };
    let old = list.iter_mut().find(|old| {
        let kind = (old.severity, &old.code) == (new.severity, &new.code);
        let alike = || match &*new.code {
            "package-warning" => pattern(&old.message) == pattern(&new.message),
            // One formula in a heading gives many of these.
            "bookmark-text" => (&old.file, old.line) == (&new.file, new.line),
            _ => false,
        };
        kind && (old.message == new.message || alike())
    });
    let Some(old) = old else {
        list.push(new);
        return;
    };
    if old.message != new.message {
        old.similar += 1;
    } else if let (Some(file), Some(line)) = (new.file, new.line) {
        let first = old.file.as_ref() == Some(&file) && old.line == Some(line);
        let place = Place { file, line };
        if !first && !old.also_at.contains(&place) {
            old.also_at.push(place);
        }
    }
}

#[cfg(test)]
mod tests;
