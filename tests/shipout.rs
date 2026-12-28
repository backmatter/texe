//! Builds with the real Shipout, and with a pqty that has no packages.
//!
//! The first run downloads Shipout and the parts of it that these papers need.
//! They stay in the target directory.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead as _, BufReader, Lines, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Once;
use std::time::{Duration, Instant};

use serde_json::Value;

#[path = "support/schemas.rs"]
mod schemas;
#[path = "support/tools.rs"]
mod tools;

const REPORT: &str = include_str!("../schemas/texe.build-report.schema.json");
const ERROR: &str = include_str!("../schemas/texe.error.schema.json");
const SAVED: &str = include_str!("../schemas/texe.diagnostics.schema.json");
const EVENT: &str = include_str!("../schemas/texe.watch-event.schema.json");

/// What Biber makes of the bibliography of `BIBLATEX`.
const BIBLIOGRAPHY: &str = include_str!("fixtures/biblatex.bbl");
const BIBLATEX: &str = "\\documentclass{article}\n\\usepackage[backend=biber,style=authoryear]\
    {biblatex}\n\\addbibresource{refs.bib}\n\\begin{document}\nSee \\cite{knuth}.\n\
    \\printbibliography\n\\end{document}\n";
const BIBER: &str = r#"#!/bin/sh
echo run >> "$PAPER/biber-runs"
for last in "$@"; do :; done
# There may be no kpsewhich that knows where the bibliography is.
grep -q "<bcf:datasource .*>/.*/part/refs.bib<" "${last%.bcf}.bcf" || exit 2
cp "$PAPER/biblatex.bbl" "${last%.bcf}.bbl"
"#;

struct Paper {
    directory: tempfile::TempDir,
}

impl Paper {
    /// A paper with this text, for a `texe` that has its pqty next to it.
    fn new(text: &str) -> Self {
        let place = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let directory = tempfile::tempdir_in(place).unwrap();
        let paper = Self { directory };
        fs::create_dir_all(paper.project().join("part")).unwrap();
        let adapter = "#!/bin/sh\nexit 0\n";
        tools::install(
            &paper.tools(),
            &[
                ("pqty", tools::PQTY),
                ("pqty-fls", adapter),
                ("biber", BIBER),
            ],
        );
        fs::hard_link(env!("CARGO_BIN_EXE_texe"), paper.tools().join("texe")).unwrap();
        paper.file("part/one.tex", "\\ref{a}\n");
        paper.write(text);
        paper.settings("");
        paper
    }

    fn project(&self) -> PathBuf {
        self.directory.path().join("project")
    }

    fn tools(&self) -> PathBuf {
        self.directory.path().join("tools")
    }

    fn file(&self, name: &str, text: &str) {
        fs::write(self.project().join(name), text).unwrap();
    }

    fn write(&self, body: &str) {
        self.file(
            "main.tex",
            &format!(
                "\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\input{{part/one}}\n\
                 \\end{{document}}\n"
            ),
        );
    }

    fn settings(&self, toolchain: &str) {
        self.file(
            "texe.toml",
            &format!(
                "schema = \"texe.project/v1\"\n[project]\nentry = \"main.tex\"\n[toolchain]\n\
                 engine = \"shipout\"\n{toolchain}\n"
            ),
        );
    }

    /// The lines of a file beside the project.
    fn lines(&self, name: &str) -> usize {
        let text = fs::read_to_string(self.directory.path().join(name));
        text.unwrap_or_default().lines().count()
    }

    fn lock(&self) -> Value {
        let text = fs::read_to_string(self.project().join("texe.lock")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn texe(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(self.tools().join("texe"));
        command
            .args(arguments)
            .current_dir(self.project())
            .env("PAPER", self.directory.path())
            .env(
                "TEXE_HOME",
                Path::new(env!("CARGO_TARGET_TMPDIR")).join("shipout"),
            );
        command
    }

    /// Build, check the answer against its schema, and return it.
    fn build(&self, options: &[&str], schema: &str) -> Value {
        // The code for this computer is only made once.
        static FIRST: Once = Once::new();
        FIRST.call_once(|| {
            let paper = Self::new("Text");
            let output = paper.texe(&["build", "--yes"]).output().unwrap();
            let said = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{said}");
        });
        answer(
            self.texe(&["build", "--yes", "--json"]).args(options),
            schema,
        )
    }
}

fn answer(command: &mut Command, schema: &str) -> Value {
    let output = command.output().unwrap();
    let answer = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!("no JSON: {}", String::from_utf8_lossy(&output.stderr));
    });
    schemas::check(schema, &answer).unwrap_or_else(|error| panic!("{error}: {answer:#}"));
    answer
}

fn codes(answer: &Value) -> Vec<&str> {
    let list = answer["diagnostics"].as_array().unwrap();
    list.iter()
        .map(|one| one["code"].as_str().unwrap())
        .collect()
}

#[test]
fn a_build_leaves_the_pdf_its_places_and_a_lock_for_every_platform() {
    let paper = Paper::new("Text");
    let report = paper.build(&[], REPORT);
    assert_eq!(report["warning_count"], 1, "{report:#}");
    assert_eq!(codes(&report)[0], "undefined-reference");
    assert_eq!(report["diagnostics"][0]["file"], "part/one.tex");
    let project = paper.project();
    let pdf = fs::read(project.join("main.pdf")).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));

    let synctex = fs::File::open(project.join("main.synctex.gz")).unwrap();
    let mut places = String::new();
    flate2::read::GzDecoder::new(synctex)
        .read_to_string(&mut places)
        .unwrap();
    let inputs: Vec<_> = places
        .lines()
        .filter(|line| line.starts_with("Input:"))
        .collect();
    assert!(
        inputs.iter().any(|line| line.ends_with("part/one.tex")),
        "{inputs:?}"
    );

    assert_eq!(paper.lock()["runtimes"]["any"]["engine"], "shipout");
    let again = paper.build(&["--frozen", "--offline"], REPORT);
    assert_eq!(again["cached"], true);
    paper.build(&["--frozen", "--offline", "--force"], REPORT);
    assert_eq!(fs::read(project.join("main.pdf")).unwrap(), pdf);
}

#[test]
fn a_lock_of_another_version_is_replaced_unless_it_is_frozen() {
    let paper = Paper::new("Text");
    paper.build(&[], REPORT);
    let current = paper.lock();
    let mut old = current.clone();
    old["runtimes"]["any"]["fingerprint"] = "0".repeat(64).into();
    paper.file("texe.lock", &old.to_string());
    let error = paper.build(&["--frozen"], ERROR);
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("without `--frozen`"), "{message}");
    assert_eq!(paper.lock(), old);
    paper.build(&[], REPORT);
    assert_eq!(paper.lock(), current);
}

#[test]
fn every_build_leaves_its_diagnostics_beside_the_log() {
    let paper = Paper::new("A \\mistake here");
    let saved = || {
        let path = ".texe/build/output/main.diagnostics.json";
        let text = fs::read_to_string(paper.project().join(path)).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        schemas::check(SAVED, &saved).unwrap_or_else(|error| panic!("{error}: {saved:#}"));
        assert_eq!(saved["root"], "../../..");
        saved
    };
    let answer = paper.build(&[], ERROR);
    assert_eq!(saved()["status"], "failure");
    assert_eq!(saved()["diagnostics"], answer["error"]["diagnostics"]);
    paper.write("Text");
    let report = paper.build(&[], REPORT);
    assert_eq!(saved()["status"], "success");
    assert_eq!(saved()["diagnostics"], report["diagnostics"]);
}

#[test]
fn an_error_reaches_people_and_programs_whole() {
    let paper = Paper::new("A \\mistake here");
    let error = &paper.build(&[], ERROR)["error"];
    assert_eq!(error["code"], 6);
    let first = &error["diagnostics"][0];
    assert_eq!(first["code"], "undefined-command", "{error:#}");
    assert_eq!(
        (&first["file"], &first["line"], &first["column"]),
        (&"main.tex".into(), &3.into(), &3.into())
    );
    assert_eq!(first["end_column"], 11);
    let said = first["message"].as_str().unwrap();
    assert_eq!(error["message"], format!("main.tex:3:3: {said}"));
    // What the released extension of Citet reads.
    let location = serde_json::json!({"file": "main.tex", "line": 3});
    assert_eq!(error["diagnostic"]["location"], location);
    assert_eq!(error["diagnostic"]["message"], said);
    assert_eq!(error["previous_artifact"]["retained"], false);
    assert!(!paper.project().join("main.pdf").exists());

    let output = paper.texe(&["build", "--yes"]).output().unwrap();
    let shown = String::from_utf8(output.stderr).unwrap();
    let expected = format!(
        "error[undefined-command]: {said}\n --> main.tex:3:3\n  |\n3 | A \\mistake here\n  |   ^^^^^^^^"
    );
    assert!(shown.contains(&expected), "{shown}");
}

#[test]
fn a_frozen_build_says_that_the_lock_lacks_files() {
    let paper = Paper::new("Text");
    paper.build(&[], REPORT);
    let source = "\\documentclass{article}\n\\usepackage{absent-package}\n\\begin{document}\nText\n\
                  \\end{document}\n";
    paper.file("main.tex", source);
    let error = &paper.build(&["--frozen"], ERROR)["error"];
    assert_eq!(error["reason"], "lock-incomplete", "{error:#}");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("absent-package.sty"), "{message}");
    let help = error["diagnostics"][0]["help"].as_str().unwrap();
    assert!(help.starts_with("no package in texe.lock has it"), "{help}");
    // Another build looks for it, and nobody has it.
    let error = &paper.build(&[], ERROR)["error"];
    assert_eq!(error["reason"], Value::Null, "{error:#}");
    assert_eq!(error["diagnostics"][0]["code"], "package-not-found");
}

#[test]
fn a_paper_is_built_with_what_is_there_when_nobody_can_be_asked_for_packages() {
    let paper = Paper::new("Text");
    paper.build(&[], REPORT);
    fs::write(paper.directory.path().join("no-network"), "").unwrap();
    paper.write("\\IfFileExists{perhaps.cfg}{Yes}{No}");
    let report = paper.build(&[], REPORT);
    assert_eq!(codes(&report), ["undefined-reference"], "{report:#}");

    let source = "\\documentclass{article}\n\\usepackage{absent-package}\n\\begin{document}\nText\n\
                  \\end{document}\n";
    paper.file("main.tex", source);
    let error = &paper.build(&[], ERROR)["error"];
    assert_eq!(error["category"], "network", "{error:#}");
}

#[test]
fn texe_runs_biber_for_a_paper_that_asks_for_it() {
    let paper = Paper::new("");
    paper.file("main.tex", BIBLATEX);
    paper.file(
        "part/refs.bib",
        "@book{knuth, author={Knuth, Donald E.}, title={The {\\TeX}book}, year=1984}\n",
    );
    fs::write(paper.directory.path().join("biblatex.bbl"), BIBLIOGRAPHY).unwrap();
    let biber = paper.tools().join("biber");
    paper.settings(&format!(
        "allow_unmanaged_commands = true\n[bibliography]\nroots = [\"part\"]\nbiber = {}",
        toml::Value::from(biber.to_string_lossy().into_owned())
    ));
    let report = paper.build(&[], REPORT);
    assert_eq!(report["bibliography_runs"], 1);
    assert_eq!(report["warning_count"], 0, "{report:#}");
    assert_eq!(paper.lines("biber-runs"), 1);
}

#[test]
fn a_protected_paper_stays_in_its_folder_and_ends_in_time() {
    let paper = Paper::new("\\input{../beside.tex}");
    fs::write(paper.directory.path().join("beside.tex"), "a secret").unwrap();
    paper.build(&[], REPORT);
    let error = &paper.build(&["--protected"], ERROR)["error"];
    assert_eq!(
        error["diagnostics"][0]["code"], "file-not-found",
        "{error:#}"
    );

    paper.write("\\loop\\iftrue\\repeat");
    let build = |seconds: &str| {
        let mut command = paper.texe(&["build", "--yes", "--json", "--protected"]);
        let answer = answer(command.env("TEXE_COMPILER_TIMEOUT_SECONDS", seconds), ERROR);
        answer["error"]["message"].as_str().unwrap().to_owned()
    };
    assert!(build("2").contains("compilation exceeded 2 seconds"));
    assert!(build("10m").contains("TEXE_COMPILER_TIMEOUT_SECONDS must be a number of seconds"));
}

#[test]
fn a_protected_paper_brings_no_package_tools() {
    let paper = Paper::new("Text");
    let tool = paper.directory.path().join("tool");
    let script = "#!/bin/sh\necho run >> \"$PAPER/tool-runs\"\n";
    tools::install(paper.directory.path(), &[("tool", script)]);
    let tool = toml::Value::from(tool.to_string_lossy().into_owned());
    paper.settings(&format!(
        "allow_unmanaged_commands = true\n[packages]\nmanager = {tool}"
    ));
    let error = &paper.build(&["--protected"], ERROR)["error"];
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("packages.manager"), "{error:#}");
    assert_eq!(paper.lines("tool-runs"), 0);
}

#[test]
fn a_file_beside_the_project_is_noticed_when_it_appears() {
    let paper = Paper::new("\\InputIfFileExists{../beside.tex}{}{none}");
    paper.build(&[], REPORT);
    assert_eq!(paper.build(&[], REPORT)["cached"], false);
    let beside = paper.directory.path().join("beside.tex");
    fs::write(beside, "\\mistake").unwrap();
    let error = &paper.build(&[], ERROR)["error"];
    assert_eq!(
        error["diagnostics"][0]["code"], "undefined-command",
        "{error:#}"
    );
}

#[test]
fn fetch_prepares_a_paper_for_a_computer_without_a_network() {
    let paper = Paper::new("Text \\mistake");
    paper.write("Text");
    paper.build(&[], REPORT);
    fs::remove_dir_all(paper.project().join(".texe")).unwrap();
    fs::remove_file(paper.project().join("main.pdf")).unwrap();
    let output = paper.texe(&["fetch", "--json"]).output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert!(!paper.project().join("main.pdf").exists());
    paper.build(&["--frozen", "--offline"], REPORT);
}

/// It is stopped with the test.
struct Watch {
    child: Child,
    events: Lines<BufReader<ChildStdout>>,
}

impl Watch {
    fn start(paper: &Paper) -> Self {
        paper.build(&[], REPORT);
        Self::spawn(paper)
    }

    fn spawn(paper: &Paper) -> Self {
        let mut command = paper.texe(&["watch", "--yes", "--json", "--offline"]);
        let command = command.stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let events = BufReader::new(child.stdout.take().unwrap()).lines();
        Self { child, events }
    }

    /// The event at the end of the next build.
    fn finished(&mut self) -> Value {
        loop {
            let line = self.events.next().expect("watch goes on").unwrap();
            let event: Value = serde_json::from_str(&line).unwrap();
            schemas::check(EVENT, &event).unwrap_or_else(|error| panic!("{error}: {event:#}"));
            if ["build-succeeded", "build-failed"].contains(&event["event"].as_str().unwrap()) {
                return event;
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_watched_paper_goes_on_after_a_mistake() {
    let paper = Paper::new("Text");
    let mut watch = Watch::start(&paper);
    let event = watch.finished();
    assert_eq!(event["event"], "build-succeeded", "{event:#}");

    paper.write("A \\mistake here");
    let event = watch.finished();
    assert_eq!(event["event"], "build-failed");
    let error = &event["error"]["error"];
    assert_eq!(error["diagnostics"][0]["column"], 3);
    assert_eq!(error["previous_artifact"]["retained"], true);

    paper.write("Better");
    let event = watch.finished();
    assert_eq!(event["event"], "build-succeeded", "{event:#}");
    assert_eq!(codes(&event["report"])[0], "undefined-reference");
}

#[test]
fn a_watch_ends_while_it_builds() {
    let paper = Paper::new("Text");
    paper.build(&[], REPORT);
    paper.write("\\loop\\iftrue\\repeat");
    // The first moment is before Shipout has loaded, the last one after it.
    for moment in [200, 600, 3000] {
        let mut watch = Watch::spawn(&paper);
        std::thread::sleep(Duration::from_millis(moment));
        let id = watch.child.id().to_string();
        assert!(
            Command::new("kill")
                .args(["-INT", &id])
                .status()
                .unwrap()
                .success()
        );
        let end = Instant::now() + Duration::from_secs(20);
        while watch.child.try_wait().unwrap().is_none() {
            assert!(
                Instant::now() < end,
                "Ctrl-C after {moment} ms had no effect"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn a_changed_lock_or_manifest_is_not_undone_by_the_next_edit() {
    let paper = Paper::new("Text");
    let mut watch = Watch::start(&paper);
    watch.finished();
    let mut edit = |text: &str| {
        paper.write(text);
        let event = watch.finished();
        assert_eq!(event["event"], "build-succeeded", "{event:#}");
    };
    let environments = || paper.lines("environments");
    edit("First");
    let asked = environments();
    edit("Second");
    assert_eq!(environments(), asked, "a warm edit looks at no packages");

    let mut pulled = paper.lock();
    pulled["source_date_epoch"] = 1.into();
    paper.file("texe.lock", &pulled.to_string());
    edit("Third");
    assert_eq!(paper.lock()["source_date_epoch"], 1);

    let asked = environments();
    paper.settings("engine_mode = \"pdftex\"");
    edit("Fourth");
    assert!(environments() > asked, "texe.toml was ignored");
}
