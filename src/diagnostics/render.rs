//! Diagnostics for people, drawn as the native engine draws them.

use std::fmt::Write as _;
use std::io::IsTerminal as _;

use super::{Diagnostic, Severity, Sources, Span, counted};

/// Whether to use colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Style {
    colors: bool,
}

impl Style {
    #[cfg(test)]
    pub(crate) const PLAIN: Self = Self { colors: false };

    /// For what goes to standard error.
    pub(crate) fn stderr() -> Self {
        Self::when(std::io::stderr().is_terminal())
    }

    /// For what goes to standard output.
    pub(crate) fn stdout() -> Self {
        Self::when(std::io::stdout().is_terminal())
    }

    fn when(is_terminal: bool) -> Self {
        let refused = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
        let plain = std::env::var_os("TERM").is_some_and(|value| value == "dumb");
        Self {
            colors: is_terminal && !refused && !plain,
        }
    }

    fn paint(self, code: &str, text: &str) -> String {
        if self.colors && !text.is_empty() {
            format!("\u{1b}[{code}m{text}\u{1b}[0m")
        } else {
            text.to_string()
        }
    }

    pub(crate) fn of(self, severity: Severity, text: &str) -> String {
        let code = match severity {
            Severity::Error => "1;31",
            Severity::Warning => "1;33",
            Severity::Note => "1;36",
        };
        self.paint(code, text)
    }

    fn dim(self, text: &str) -> String {
        self.paint("2", text)
    }
}

impl Severity {
    const fn name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
        }
    }
}

/// How many diagnostics of a kind people get to see at once.
const MOST: usize = 10;

/// All diagnostics: the notes, the warnings, and then the errors. The notes are
/// only counted unless somebody wants to see all.
pub(crate) fn render_all(
    diagnostics: &[Diagnostic],
    sources: &Sources,
    style: Style,
    all: bool,
) -> String {
    let mut text = String::new();
    for severity in [Severity::Note, Severity::Warning, Severity::Error] {
        let most = match severity {
            _ if all => usize::MAX,
            Severity::Note => 0,
            _ => MOST,
        };
        let list = diagnostics.iter();
        let mut list = list.filter(|one| one.severity == severity);
        for one in list.by_ref().take(most) {
            text.push_str(&render(one, sources, style));
            text.push('\n');
        }
        let left = list.count();
        if left == 0 {
            continue;
        }
        let what = match severity {
            Severity::Error => counted(left, "more error"),
            Severity::Warning => counted(left, "more warning"),
            Severity::Note => format!(
                "{} about lines or pages that do not fit well",
                counted(left, "remark")
            ),
        };
        let label = style.of(Severity::Note, "note");
        let _ = writeln!(text, "{label}: {what} (use --verbose to see all)\n");
    }
    text
}

/// One diagnostic with the lines that it is about.
fn render(diagnostic: &Diagnostic, sources: &Sources, style: Style) -> String {
    let severity = diagnostic.severity;
    let paint = |text: &str| style.of(severity, text);
    let label = format!("{}[{}]", severity.name(), diagnostic.code);
    let mut out = format!("{}: {}\n", paint(&label), diagnostic.message);
    let main = diagnostic.span();
    let related = diagnostic.related.iter();
    let lines = related.map(|one| one.span.line).chain(diagnostic.line);
    let width = lines.max().unwrap_or(0).to_string().len();
    let gutter = " ".repeat(width);
    if let Some(place) = diagnostic.place() {
        let _ = writeln!(out, "{gutter}{} {place}", style.dim("-->"));
    }
    let mut last = None;
    let mut show = |span: &Span, label: &str, mark: &str, paint: &dyn Fn(&str) -> String| {
        let Some(text) = sources.line(&span.file, span.line) else {
            return;
        };
        let (text, from) = part(text, span);
        // Two places on one line need the line only once.
        let this = Some((span.file.clone(), span.line, text));
        if this != last {
            let _ = writeln!(out, "{gutter} {}", style.dim("|"));
            let number = format!("{:>width$} |", span.line);
            let text = this.as_ref().map_or("", |(_, _, text)| text);
            let _ = writeln!(out, "{} {text}", style.dim(&number));
        }
        last = this;
        let length = span.end_column.saturating_sub(span.column).max(1);
        let line = format!("{} {label}", mark.repeat(length as usize));
        let _ = writeln!(
            out,
            "{gutter} {} {}{}",
            style.dim("|"),
            " ".repeat(from),
            paint(line.trim_end())
        );
    };
    let dim = |text: &str| style.dim(text);
    // In one file, the places come in their order.
    let (earlier, later): (Vec<_>, Vec<_>) = diagnostic.related.iter().partition(|one| {
        main.as_ref()
            .is_some_and(|main| main.file == one.span.file && one.span.line < main.line)
    });
    for one in earlier {
        show(&one.span, &one.label, "-", &dim);
    }
    if let Some(span) = &main {
        let label = diagnostic.label.as_deref().unwrap_or_default();
        show(span, label, "^", &paint);
    }
    for one in later {
        if main.as_ref().is_some_and(|main| main.file == one.span.file) {
            show(&one.span, &one.label, "-", &dim);
        } else {
            let label = format!("{} ({}:{})", one.label, one.span.file, one.span.line);
            show(&one.span, &label, "-", &dim);
        }
    }
    let remarks = remarks(diagnostic);
    if !remarks.is_empty() && main.is_some() {
        let _ = writeln!(out, "{gutter} {}", style.dim("|"));
    }
    for (kind, text) in remarks {
        let _ = writeln!(out, "{gutter} {} {kind}: {text}", style.dim("="));
    }
    out
}

fn remarks(diagnostic: &Diagnostic) -> Vec<(&'static str, String)> {
    let mut list = Vec::new();
    list.extend(diagnostic.help.iter().map(|text| ("help", text.clone())));
    list.extend(diagnostic.notes.iter().map(|text| ("note", text.clone())));
    if !diagnostic.also_at.is_empty() {
        list.push(("note", format!("also at {}", places(diagnostic))));
    }
    if diagnostic.similar > 0 {
        let more = counted(diagnostic.similar as usize, "more warning");
        list.push(("note", format!("{more} like this")));
    }
    match diagnostic.consequences {
        0 => {}
        1 => list.push(("note", "1 more error only follows from this one".into())),
        n => list.push(("note", format!("{n} more errors only follow from this one"))),
    }
    list
}

/// The part of a line that people have to see, and how far the span is from
/// its beginning. A paragraph on one line can be very long.
fn part(text: &str, span: &Span) -> (String, usize) {
    const WIDTH: usize = 100;
    let letters: Vec<char> = text
        .chars()
        .map(|letter| if letter.is_control() { ' ' } else { letter })
        .collect();
    let from = (span.column.saturating_sub(1) as usize).min(letters.len());
    if letters.len() <= WIDTH {
        return (letters.into_iter().collect(), from);
    }
    let length = span.end_column.saturating_sub(span.column) as usize;
    let start = from.saturating_sub(WIDTH.saturating_sub(length) / 2);
    let end = (start + WIDTH).max(from + length).min(letters.len());
    let mut shown: String = letters[start..end].iter().collect();
    let mut offset = from - start;
    if start > 0 {
        shown.insert_str(0, "...");
        offset += 3;
    }
    if end < letters.len() {
        shown.push_str("...");
    }
    (shown, offset)
}

/// Where else a mistake is, with the lines of each file together.
fn places(diagnostic: &Diagnostic) -> String {
    const MOST: usize = 8;
    let mut out = String::new();
    let mut last = None;
    for place in diagnostic.also_at.iter().take(MOST) {
        let comma = if out.is_empty() { "" } else { ", " };
        let _ = if last == Some(&place.file) {
            write!(out, "{comma}{}", place.line)
        } else {
            write!(out, "{comma}{}:{}", place.file, place.line)
        };
        last = Some(&place.file);
    }
    if diagnostic.also_at.len() > MOST {
        let more = diagnostic.also_at.len() - MOST;
        let _ = write!(out, " and {}", counted(more, "more place"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Style, part, render_all};
    use crate::diagnostics::{Diagnostic, Place, Severity, Sources, Span};

    #[test]
    fn a_long_line_is_cut_around_the_mistake() {
        let text = format!("{}\\foo{}", "a".repeat(300), "b".repeat(300));
        let span = Span {
            file: "main.tex".into(),
            line: 1,
            column: 301,
            end_column: 305,
        };
        let (shown, offset) = part(&text, &span);
        assert!(shown.starts_with("...") && shown.ends_with("..."));
        assert_eq!(&shown[offset..offset + 4], "\\foo");
        assert!(shown.len() < 110);
    }

    #[test]
    fn remarks_are_counted_and_repeated_places_are_listed() {
        let mut warning = Diagnostic::warning("undefined-reference", "there is no label `a`");
        let place = |file: &str, line| Place {
            file: file.into(),
            line,
        };
        warning.also_at = vec![place("a.tex", 3), place("a.tex", 9), place("b.tex", 1)];
        let note = Diagnostic::new(Severity::Note, "loose-line", "a line has wide gaps");
        let list = [warning, note.clone(), note];
        let sources = Sources::default();
        assert_eq!(
            render_all(&list, &sources, Style::PLAIN, false),
            "note: 2 remarks about lines or pages that do not fit well (use --verbose to see all)\n\n\
             warning[undefined-reference]: there is no label `a`\n  = note: also at a.tex:3, 9, b.tex:1\n\n"
        );
        let all = render_all(&list, &sources, Style::PLAIN, true);
        assert_eq!(all.matches("note[loose-line]").count(), 2);
    }
}
