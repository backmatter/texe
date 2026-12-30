use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use super::{errors, says_no_pages, unresolved, unwrap_log, warnings};
use crate::diagnostics::{Diagnostic, Names, Paper, Severity};

/// A paper with some files, of which the first is the main one.
struct Project(tempfile::TempDir);

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let project = tempfile::tempdir().expect("project");
        for (name, text) in files {
            let path = project.path().join(name);
            fs::create_dir_all(path.parent().expect("directory")).expect("directory");
            fs::write(path, text).expect("source");
        }
        Self(project)
    }

    fn read<T>(&self, read: impl Fn(&Paper<'_>) -> T) -> T {
        let root = self.0.path();
        let names = Names {
            project_root: root,
            roots: vec![root.to_path_buf()],
            entry: root.join("main.tex"),
            generated: root.join(".texe/build/output/.texe-generated"),
        };
        read(&Paper::new(&names, Path::new("main.tex")))
    }

    fn error(&self, log: &str) -> Diagnostic {
        let mut list = self.read(|paper| errors(paper, log, "", ""));
        assert_eq!(list.len(), 1, "{list:?}");
        list.remove(0)
    }
}

/// The only error of a log, for a paper with this source.
fn diagnose(log: &str, source: &str) -> Diagnostic {
    Project::new(&[("main.tex", source)]).error(log)
}

fn place(found: &Diagnostic) -> String {
    found.place().unwrap_or_default()
}

/// Hard-wrap `text` the way TeX does at `width` bytes.
fn wrap(text: &str, width: usize) -> String {
    let lines = text.lines().flat_map(|line| {
        let parts = line.as_bytes().chunks(width);
        parts.map(|part| String::from_utf8(part.to_vec()).expect("ASCII"))
    });
    lines.collect::<Vec<_>>().join("\n")
}

#[test]
fn an_undefined_command_is_shown_with_the_macro_that_uses_it() {
    let source = "\\documentclass{article}\n\\newcommand{\\R}{\\mathbbb{R}}\n\\begin{document}\n\
                  Let $x \\in \\R$ be real.\n\\end{document}\n";
    let found = diagnose(
        "(./main.tex\n./main.tex:4: Undefined control sequence.\n\\R ->\\mathbbb \n              \
         {R}\nl.4 Let $x \\in \\R\n                  $ be real.\nThe control sequence\n",
        source,
    );
    assert_eq!(found.code, "undefined-command");
    assert_eq!(found.message, "`\\mathbbb` is not defined");
    assert_eq!(place(&found), "main.tex:4:12");
    assert_eq!(found.label.as_deref(), Some("`\\R` uses it"));
    assert_eq!(
        (found.related[0].span.line, found.related[0].span.column),
        (2, 17)
    );
    let help = found.help.unwrap();
    assert!(help.starts_with("did you mean `\\mathbb`?"), "{help}");
    assert_eq!(found.fixes[0].replacement, "\\mathbb");
    assert_eq!(found.fixes[0].span, found.related[0].span);
}

#[test]
fn a_command_of_a_package_comes_with_a_fix_that_loads_it() {
    let found = diagnose(
        "./main.tex:3: Undefined control sequence.\nl.3 \\includegraphics\n                    \
         [width=3cm]{a.png}\n",
        "\\documentclass{article}\n\\begin{document}\n\\includegraphics[width=3cm]{a.png}\n",
    );
    let help = "the package `graphicx` defines it: add `\\usepackage{graphicx}`";
    assert_eq!(found.help.as_deref(), Some(help));
    assert_eq!(found.fixes[0].replacement, "\\usepackage{graphicx}\n");
    let span = &found.fixes[0].span;
    assert_eq!((span.line, span.column, span.end_column), (2, 1, 1));
}

#[test]
fn a_quantity_with_a_unit_needs_siunitx_and_not_physics() {
    let found = diagnose(
        "./main.tex:3: Undefined control sequence.\nl.3 \\qty\n        {3}{\\metre}\n",
        "\\documentclass{article}\n\\begin{document}\n\\qty{3}{\\metre}\n",
    );
    assert_eq!(found.fixes[0].replacement, "\\usepackage{siunitx}\n");
}

#[test]
fn a_missing_package_is_shown_where_it_is_loaded() {
    // TeX stops reading on the line after the one that asked for the file.
    let found = diagnose(
        "! LaTeX Error: File `amsmth.sty' not found.\n\n\
         Type X to quit or <RETURN> to proceed,\n\
         or enter new name. (Default extension: sty)\n\n\
         Enter file name: \n\
         ./main.tex:4: Emergency stop.\n<read *> \n         \n\
         l.4 \\usepackage\n               {graphicx}^^M\n\
         *** (cannot \\read from terminal in nonstop modes)\n",
        "\\documentclass{article}\n\\usepackage{amsthm}\n\
         \\usepackage{amsmth}\n\\usepackage{graphicx}\n",
    );
    assert_eq!(found.code, "package-not-found");
    assert_eq!(found.message, "there is no package `amsmth`");
    assert_eq!(place(&found), "main.tex:3:13");
    assert!(found.help.unwrap().starts_with("did you mean `ams"));
}

#[test]
fn a_wrapped_log_names_the_package_and_the_whole_path() {
    let name = "a-project-directory-whose-path-is-long-enough-to-wrap";
    let project = tempfile::tempdir().unwrap();
    let root = project.path().join(name);
    fs::create_dir_all(&root).unwrap();
    let source = "\\documentclass{article}\n\\usepackage{nonexistentpkgxyz}\n";
    fs::write(root.join("main.tex"), source).unwrap();
    let main = root.join("main.tex").display().to_string();
    let log = format!(
        "{main}:2: LaTeX Error: File `nonexistentpkgxyz.sty' not found.\n\n\
         Type X to quit or <RETURN> to proceed,\n\nEnter file name: \n\
         {main}:2: Emergency stop.\n<read *> \nl.2 \\usepackage{{nonexistentpkgxyz}}\n"
    );
    // pdfTeX and LuaTeX wrap at different widths.
    for width in [79, 80] {
        let names = Names {
            project_root: &root,
            roots: vec![root.clone()],
            entry: root.join("main.tex"),
            generated: root.join(".texe"),
        };
        let paper = Paper::new(&names, Path::new("main.tex"));
        let list = errors(&paper, &wrap(&log, width), "", "");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].message, "there is no package `nonexistentpkgxyz`");
        assert_eq!(place(&list[0]), "main.tex:2:13");
    }
}

#[test]
fn wrapping_inside_the_word_error_does_not_make_the_verdict_an_error() {
    let found = diagnose(
        "/tmp/texe-vscode-final-hropnsl2/paper with spaces/paper.v2.tex:3: Undefined con\n\
         trol sequence.\nl.3 \\undefinedTexeCommand\n\n\
         /tmp/texe-vscode-final-hropnsl2/paper with spaces/paper.v2.tex:3:  ==> Fatal er\n\
         ror occurred, no output PDF file produced!\n",
        "",
    );
    assert_eq!(found.message, "`\\undefinedTexeCommand` is not defined");
}

#[test]
fn an_unconverted_eps_figure_explains_shell_escape() {
    let found = diagnose(
        "! Package pdftex.def Error: File `plot-eps-converted-to.pdf' not found: using draft \
         setting.\nl.3 \\includegraphics{plot.eps}\n",
        "a\nb\n\\includegraphics{plot.eps}\n",
    );
    assert_eq!(found.code, "shell-escape-blocked");
    assert_eq!(
        found.message,
        "the EPS figure `plot.eps` could not be converted to PDF"
    );
    assert!(found.help.as_ref().unwrap().contains("shell_escape = true"));
    assert_eq!(found.line, Some(3));
}

#[test]
fn a_missing_file_can_be_in_another_directory() {
    let project = Project::new(&[
        ("main.tex", "a\n\\includegraphics{plots/Result}\n"),
        ("figures/result.pdf", "%PDF"),
    ]);
    let found = project.error(
        "./main.tex:2: LaTeX Error: File `plots/Result' not found.\n\nSee the LaTeX manual\n \
         ...\n\nl.2 \\includegraphics{plots/Result}\n",
    );
    assert_eq!(found.code, "file-not-found");
    assert_eq!(place(&found), "main.tex:2:18");
    assert_eq!(
        found.help.as_deref(),
        Some("did you mean `figures/result.pdf`?")
    );
    let found = project.read(|paper| unresolved(paper, "plots/other.tex"));
    assert_eq!(found.message, "there is no file `plots/other.tex`");
    assert_eq!(found.file, None);
}

#[test]
fn a_brace_that_is_never_closed_is_shown_at_its_beginning() {
    let project = Project::new(&[
        (
            "main.tex",
            "\\begin{document}\n\\input{chapters/one}\n\\end{document}\n",
        ),
        ("chapters/one.tex", "Text.\n\nThe \\emph{word command.\n"),
    ]);
    let found = project.error(
        "(./main.tex (./chapters/one.tex)\nRunaway argument?\n{word command. \n\
         ./main.tex:2: File ended while scanning use of \\emph .\n<inserted text> \n    \
         \\par \nl.2 \\input{chapters/one}\n                          \n",
    );
    assert_eq!(found.message, "the argument of `\\emph` is never closed");
    assert_eq!(place(&found), "chapters/one.tex:3:10");
    assert_eq!(found.related[0].label, "TeX has read up to here");
}

#[test]
fn errors_at_the_end_of_a_file_have_no_line_in_the_log() {
    let context = "<inserted text> \n                \\fi \n<*> main.tex\n            \n";
    let found = diagnose(
        &format!("! Incomplete \\iffalse; all text was ignored after line 2.\n{context}"),
        "a\n\\iffalse hidden\nb\n",
    );
    assert_eq!(found.code, "unclosed-conditional");
    assert_eq!(place(&found), "main.tex:2:1");
    let found = diagnose(
        "! Emergency stop.\n<*> main.tex\n            \n*** (job aborted, no legal \\end found)\n",
        "a\nb\n",
    );
    assert_eq!(found.code, "missing-end-document");
    assert_eq!(place(&found), "main.tex:2:1");
}

#[test]
fn a_place_in_a_package_leads_to_the_line_that_loads_it() {
    let found = diagnose(
        "/texmf/tex/latex/mypkg/mypkg.sty:12: Package mypkg Error: Something bad happened.\n\n\
         See the mypkg package documentation for explanation.\nl.12 \\oops\n",
        "\\documentclass{article}\n\\usepackage{mypkg}\n",
    );
    assert_eq!(found.code, "package-error");
    assert_eq!(found.message, "mypkg: something bad happened");
    assert_eq!(place(&found), "main.tex:2:1");
    assert_eq!(found.notes, ["found while reading mypkg.sty:12"]);
}

#[test]
fn minted_is_not_hidden_by_an_earlier_probe_for_a_file() {
    let found = diagnose(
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
    assert_eq!(found.code, "external-command-unavailable");
}

#[test]
fn a_warning_before_an_error_is_not_one() {
    let project = Project::new(&[
        ("main.tex", ""),
        ("chapters/results.tex", "a\n\\includegrphics{result.pdf}\n"),
    ]);
    let found = project.error(
        "This is pdfTeX, Version 3.141592653.\n\
         ./chapters/preface.tex:3: Package example Warning: Probe failed.\n\
         ./chapters/results.tex:2: Undefined control sequence.\n\
         l.2 \\includegrphics\n                  {result.pdf}\n",
    );
    assert_eq!(place(&found), "chapters/results.tex:2:1");
    assert!(
        found
            .help
            .unwrap()
            .starts_with("did you mean `\\includegraphics`?")
    );
}

/// What the log says, the source of the line, and the code.
const CASES: &[(&str, &str, &str)] = &[
    (
        "Missing $ inserted.\nl.1 a_",
        "a_1",
        "math-outside-math-mode",
    ),
    (
        "Misplaced alignment tab character &.\nl.1 A &",
        "A & B",
        "misplaced-ampersand",
    ),
    (
        "Extra alignment tab has been changed to \\cr.\nl.1 a & b &",
        "a & b & c",
        "too-many-columns",
    ),
    ("Double subscript.\nl.1 $x_1_", "$x_1_2$", "double-script"),
    (
        "Too many }'s.\nl.1 Some text}",
        "Some text} here",
        "unmatched-brace",
    ),
    (
        "Missing number, treated as zero.\nl.1 \\vspace{two}",
        "\\vspace{two}",
        "not-a-number",
    ),
    (
        "Illegal unit of measure (pt inserted).\nl.1 \\hspace{3}",
        "\\hspace{3}",
        "not-a-number",
    ),
    (
        "Misplaced \\noalign.\nl.1 \\hline",
        "\\hline",
        "misplaced-table-command",
    ),
    (
        "LaTeX Error: Environment algin undefined.",
        "\\begin{algin}",
        "undefined-environment",
    ),
    (
        "LaTeX Error: Option clash for package geometry.",
        "\\usepackage[a4paper]{geometry}",
        "option-clash",
    ),
    (
        "LaTeX Error: Unicode character \u{3b1} (U+03B1)",
        "\u{3b1}",
        "unsupported-character",
    ),
    (
        "LaTeX Error: Command \\R already defined.",
        "\\newcommand{\\R}",
        "command-exists",
    ),
    (
        "Package xcolor Error: Undefined color `redish'.",
        "\\color{redish}",
        "undefined-color",
    ),
    (
        "Package babel Error: Unknown option 'germn'. Suggested actions: ...",
        "\\usepackage[germn]{babel}",
        "unknown-option",
    ),
    (
        "Package keyval Error: foo undefined.",
        "\\usepackage[foo]{geometry}",
        "unknown-option",
    ),
    (
        "Package pgfkeys Error: I do not know the key '/tikz/colour', to which you passed \
             'red'.",
        "[colour=red]",
        "unknown-key",
    ),
    (
        "LaTeX Error: Can be used only in preamble.",
        "\\usepackage{a}",
        "only-in-preamble",
    ),
    (
        "Package minted Error: You must invoke LaTeX with the -shell-escape flag.",
        "\\usepackage{minted}",
        "shell-escape-blocked",
    ),
    (
        "I can't write on file `main.aux'. Permission denied",
        "a",
        "file-access",
    ),
    (
        "An unusual engine failure.\nl.1 text",
        "text",
        "latex-error",
    ),
];

#[test]
fn every_mistake_has_the_code_that_shipout_gives_it() {
    for (text, source, code) in CASES.iter().copied() {
        let found = diagnose(&format!("./main.tex:1: {text}\n"), source);
        assert_eq!(found.code, code, "{text}");
        assert_eq!(found.severity, Severity::Error);
        assert_eq!(
            (found.file.as_deref(), found.line),
            (Some("main.tex"), Some(1))
        );
        assert!(!found.message.starts_with(' '), "{}", found.message);
        assert!(found.tex.is_some());
        assert!(code == "latex-error" || code == "not-a-number" || found.help.is_some());
    }
}

#[test]
fn an_engine_without_a_log_still_gets_an_error() {
    let project = Project::new(&[("main.tex", "")]);
    let read = |stderr: &str| {
        project
            .read(|paper| errors(paper, "", "", stderr))
            .remove(0)
    };
    let found = read("xdvipdfmx:fatal: Unrecognized paper format: a4\n");
    assert_eq!(found.code, "engine");
    assert!(found.message.contains("Unrecognized paper format"));
    assert_eq!(
        read("write failed: No space left on device").code,
        "disk-full"
    );
    assert_eq!(read("").message, "the engine stopped without saying why");
}

#[cfg(unix)]
#[test]
fn a_log_cannot_make_texe_show_files_from_elsewhere() {
    use crate::diagnostics::{Failure, Style};

    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("private.tex"), "private sentinel\n").unwrap();
    let project = tempfile::tempdir().unwrap();
    let main = project.path().join("main.tex");
    std::os::unix::fs::symlink(outside.path().join("private.tex"), &main).unwrap();
    let project = Project(project);
    let found = project.error("! Undefined control sequence.\nl.1 \\badmacro");
    let entry = Path::new("main.tex");
    let failure = Failure::new(project.0.path(), entry, vec![found], None, String::new());
    let shown = failure.human(Style::PLAIN, true, false);
    assert!(!shown.contains("sentinel"), "{shown}");
}

const LOG: &str = "\
(./main.tex (/texmf/article.cls) (./main.aux (./part/a.aux))
LaTeX Warning: Label(s) may have changed. Rerun to get cross-references right.
Package epstopdf Warning: Shell escape feature is not enabled.
(./part/a.tex
Overfull \\hbox (12.04pt too wide) in paragraph at lines 2--2
[]\\OT1/cmr/m/n/10 some (text
 []

LaTeX Warning: Citation `paper' on page 1 undefined on input line 2.

LaTeX Warning: Reference `result' on page 1 undefined on input line 2.

) 
Package hyperref Warning: Token not allowed in a PDF string (Unicode):
(hyperref)                removing `math shift' on input line 1.

LaTeX Warning: Citation `paper' on page 1 undefined on input line 2.

LaTeX Warning: Label `x' multiply defined.

Missing character: There is no \u{3b1} in font cmr10!
Package mypkg Warning: Value 1 of
(mypkg)                `a' is too large on input line 2.
Package mypkg Warning: Value 2 of
(mypkg)                `b' is too large on input line 2.
LaTeX Warning: There were undefined references.
)
";

#[test]
fn warnings_have_the_words_and_places_of_the_author() {
    let project = Project::new(&[
        (
            "main.tex",
            "\\section{$x$}\n\\cite{paper} \\label{x} \\label{x}\n",
        ),
        ("part/a.tex", "\u{3b1}\n\\cite{paper} \\ref{result}\n"),
    ]);
    let list = project.read(|paper| warnings(paper, LOG));
    let short = list.iter().map(|one| {
        let place = one.place().unwrap_or_default();
        format!("{} {} {}", one.code, place, one.message)
    });
    assert_eq!(
        short.collect::<Vec<_>>(),
        [
            "undefined-citation part/a.tex:2:7 the bibliography has no entry `paper`",
            "undefined-reference part/a.tex:2:19 there is no label `result`",
            "bookmark-text main.tex:1:1 the bookmark of a heading leaves out `math shift`",
            "duplicate-label main.tex:2:24 two labels have the name `x`",
            "missing-character part/a.tex:1:1 the font `cmr10` has no character `\u{3b1}`, so \
             it is missing in the PDF",
            "package-warning main.tex:2:1 mypkg: value 1 of `a` is too large",
            "line-too-wide part/a.tex:2:1 a line sticks out 12.0 pt into the margin",
        ]
    );
    assert_eq!(
        (&*list[0].also_at[0].file, list[0].also_at[0].line),
        ("main.tex", 2)
    );
    assert_eq!(list[5].similar, 1);
    let severities = list.iter().map(|one| one.severity);
    assert!(severities.is_sorted());
}

#[test]
fn a_warning_broken_at_the_log_width_is_rejoined() {
    let first = "LaTeX Warning: Citation `a-rather-long-citation-key-that-fills-the-line' on pag";
    assert_eq!(first.len(), 79);
    let project = Project::new(&[("main.tex", "")]);
    let log = format!("{first}\ne 1 undefined on input line 12.\n");
    let list = project.read(|paper| warnings(paper, &log));
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].code, "undefined-citation");
    let key = "a-rather-long-citation-key-that-fills-the-line";
    assert!(list[0].message.contains(key));
}

#[test]
fn a_missing_file_of_include_is_not_silent() {
    let project = Project::new(&[
        ("main.tex", "\\include{one}\n\\include{teil/\u{fc}ber}\n"),
        ("chapters/one.tex", ""),
    ]);
    let log = "(./main.aux)\nNo file one.tex.\nNo file teil/^^c3^^bcber.tex.\nNo file main.toc.\n";
    let list = project.read(|paper| warnings(paper, log));
    let short = list
        .iter()
        .map(|one| (&*one.code, place(one), &*one.message));
    assert_eq!(
        short.collect::<Vec<_>>(),
        [
            (
                "file-not-found",
                "main.tex:1:10".to_string(),
                "there is no file `one.tex`"
            ),
            (
                "file-not-found",
                "main.tex:2:10".to_string(),
                "there is no file `teil/\u{fc}ber.tex`"
            ),
        ]
    );
    assert!(list.iter().all(|one| one.severity == Severity::Warning));
    assert_eq!(
        list[0].help.as_deref(),
        Some("did you mean `chapters/one.tex`?")
    );
    // Without its directory, LaTeX stops at the auxiliary file.
    let log = "./main.tex:2: I can't write on file `teil/\u{fc}ber.aux'.\nl.2 \\include{teil/\u{fc}ber}\n";
    let found = project.error(log);
    assert_eq!(found.code, "file-not-found");
    assert_eq!(place(&found), "main.tex:2:10");
}

#[test]
fn every_engine_says_in_its_own_words_that_there_is_no_page() {
    assert!(says_no_pages("(./main.aux) )\nNo pages of output.\n"));
    assert!(says_no_pages(
        "\nwarning  (pdf backend): no pages of output.\nTranscript"
    ));
    assert!(!says_no_pages("Output written on main.pdf (1 page).\n"));
}

/// What texe says about a mistake, as text.
fn told(found: &Diagnostic) -> String {
    let mut text = format!("{} {} {}\n", found.code, place(found), found.message);
    if let Some(label) = &found.label {
        let _ = writeln!(text, "  here: {label}");
    }
    for one in &found.related {
        let (line, column) = (one.span.line, one.span.column);
        let _ = writeln!(text, "  {}:{line}:{column}: {}", one.span.file, one.label);
    }
    if let Some(help) = &found.help {
        let _ = writeln!(text, "  help: {help}");
    }
    for fix in &found.fixes {
        let (line, column) = (fix.span.line, fix.span.column);
        let new = fix.replacement.trim_end();
        let _ = writeln!(text, "  fix: {} with `{new}` at {line}:{column}", fix.title);
    }
    text
}

/// Small papers with a mistake, the logs that the engines of TeX Live have left,
/// and what texe makes of them. With `TEXE_BLESS=1`, the test writes the last
/// part again.
#[test]
fn the_logs_of_the_engines_lead_to_the_mistakes() {
    let recorded = include_str!("mistakes.txt").replace("\r\n", "\n");
    let mut written = String::new();
    for case in recorded.split("=== ").skip(1) {
        let (name, rest) = case.split_once('\n').expect("a name");
        let _ = writeln!(written, "=== {name}");
        let parts = rest.trim_end().split("--- ").skip(1);
        let parts = parts.map(|part| part.split_once('\n').unwrap_or((part, "")));
        let parts = parts.collect::<Vec<_>>();
        let is_file = |name: &str| !name.starts_with("log of ") && name != "says";
        let files = parts.iter().filter(|(name, _)| is_file(name)).copied();
        let files = files.collect::<Vec<_>>();
        let project = Project::new(&files);
        for (name, text) in &parts {
            if *name == "says" {
                continue;
            }
            let _ = writeln!(written, "--- {name}\n{}", text.trim_end());
            if !is_file(name) {
                let list = project.read(|paper| errors(paper, text, "", ""));
                let told = list.iter().map(told).collect::<String>();
                let _ = write!(written, "--- says\n{told}");
            }
        }
        written += "\n";
    }
    let written = written.trim_end().to_string() + "\n";
    if std::env::var_os("TEXE_BLESS").is_some() {
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/diagnostics/log/mistakes.txt"
        );
        return fs::write(file, written).expect("the recorded mistakes");
    }
    let different = written
        .split("=== ")
        .zip(recorded.split("=== "))
        .find(|(new, old)| new != old);
    if let Some((new, old)) = different {
        panic!("this is not what is recorded:\n{new}\nbut:\n{old}");
    }
    assert_eq!(written.len(), recorded.len());
}

#[test]
fn common_warnings_say_whether_there_is_anything_to_do() {
    let source = "\\documentclass[a4papr]{article}\n\\begin{document}\n\\label{sec:one}\n\
                  \\ref{sec:on} \\ref{sec:one} \\cite{knuht}\n\\end{document}\n";
    let bib = "@book{knuth,\n  title = {A},\n}\n@book{knuth,\n}\n";
    let project = Project::new(&[("main.tex", source), ("refs.bib", bib)]);
    let log = "(./main.tex\n\
        LaTeX Warning: Reference `sec:on' on page 1 undefined on input line 4.\n\n\
        LaTeX Warning: Reference `sec:one' on page 1 undefined on input line 4.\n\n\
        LaTeX Warning: Citation `knuht' on page 1 undefined on input line 4.\n\n\
        LaTeX Warning: Citation `knuth' multiply defined.\n\n\
        LaTeX Warning: Unused global option(s):\n    [a4papr].\n\n\
        LaTeX Warning: Float too large for page by 30.29533pt on input line 3.\n\n\
        LaTeX Warning: `h' float specifier changed to `ht'.\n\n\
        Package rerunfilecheck Warning: File `main.out' has changed.\n\n\
        Package hyperref Warning: Ignoring empty anchor on input line 3.\n)\n";
    let list = project.read(|paper| warnings(paper, log));
    let short = list.iter().map(|one| {
        let severity = one.severity;
        format!("{severity:?} {} {} {}", one.code, place(one), one.message)
    });
    assert_eq!(
        short.collect::<Vec<_>>(),
        [
            "Warning undefined-reference main.tex:4:6 there is no label `sec:on`",
            "Warning undefined-reference main.tex:4:19 LaTeX has not found the label `sec:one`",
            "Warning undefined-citation main.tex:4:34 the bibliography has no entry `knuht`",
            "Warning duplicate-entry refs.bib:4:7 the bibliography has two entries `knuth`",
            "Warning unused-option main.tex:1:16 neither the class nor a package has the option \
             `a4papr`",
            "Warning float-too-large main.tex:3:1 a figure or table is 30.3 pt higher than the \
             page",
            "Note float-placement  a figure or table does not fit where it stands, so it can move",
            "Note package-warning main.tex:3:1 hyperref: ignoring empty anchor",
        ]
    );
    assert_eq!(list[0].fixes[0].replacement, "sec:one");
    assert_eq!(list[1].related[0].span.line, 3);
    assert_eq!(list[2].help.as_deref(), Some("did you mean `knuth`?"));
    assert_eq!(list[3].related[0].span.line, 1);
    assert!(list.iter().all(|one| one.help.is_some()));
}

#[test]
fn a_full_line_before_an_error_has_ended() {
    let text = r"{unclosed text \par more words \par \par AtBegShi page one. \par \newpage \ETC.";
    assert_eq!(text.len(), 79);
    for error in [
        "! File ended while scanning",
        "./main.tex:5: Paragraph ended",
    ] {
        let log = format!("Runaway argument?\n{text}\n{error}");
        assert_eq!(unwrap_log(&log), log);
    }
    let log = format!("{}\n! Undefined control sequence.", "a".repeat(79));
    assert_eq!(unwrap_log(&log), log);
}

#[test]
fn what_tex_has_yet_to_read_proves_the_place_in_an_argument() {
    let source = "\\documentclass{article}\n\\usepackage{hyperref}\n\\begin{document}\n\
        See\\footnote{the \\hyperref[sec:our_model]{our train_set} of 2025} and more.\n\
        \\end{document}\n";
    let log = r"! Missing $ inserted.
<inserted text> 
                $
<to be read again> 
                   _
<argument> our train_
                     set
\label@@hyperref ...warning {Hyper reference `#2' undefined}\begingroup \hyperrefundefinedlink {#3}
                                                                                                  \endgroup 
<argument> ...ignorespaces the \hyperref [sec:our_model]{our train_set}
                                                                        of 2025
l.4 See\footnote{the \hyperref[sec:our_model]{our train_set} of 2025}
                                                                      and more.
";
    assert_eq!(place(&diagnose(log, source)), "main.tex:4:52");
    // Without what is around the error, any `_` could be the one.
    let start = log.find("<argument>").unwrap();
    let end = log.find("l.4 ").unwrap();
    let short = format!("{}...\n{}", &log[..start], &log[end..]);
    assert_eq!(place(&diagnose(&short, source)), "main.tex:4:1");
}
