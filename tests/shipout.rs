//! Builds with the real Shipout, and with a pqty that has no packages.
//!
//! The first run downloads Shipout and the parts of it that these papers need.
//! They stay in the target directory.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead as _, BufReader, Lines, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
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
const SERVED: &str = include_str!("../schemas/texe.serve-event.schema.json");

const BIBLATEX: &str = "\\documentclass{article}\n\\usepackage[style=authoryear]{biblatex}\n\
    \\addbibresource{refs.bib}\n\\begin{document}\nSee \\cite{knuth}.\n\\printbibliography\n\
    \\end{document}\n";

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
            &[("pqty", tools::PQTY), ("pqty-fls", adapter)],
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

    /// Save a file in one step. Otherwise a watch can see it empty and then whole, and
    /// builds twice.
    fn file(&self, name: &str, text: &str) {
        let saved = self.directory.path().join("saved");
        fs::write(&saved, text).unwrap();
        fs::rename(saved, self.project().join(name)).unwrap();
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
fn a_paper_with_packages_and_a_bibliography_style_asks_no_package_host() {
    let paper = Paper::new("");
    fs::write(paper.directory.path().join("no-network"), "").unwrap();
    paper.file(
        "main.tex",
        "\\documentclass{article}\n\\usepackage{natbib,tikz,siunitx}\n\\begin{document}\n\
         \\citet{knuth}, \\qty{1}{m}\n\\bibliographystyle{plainnat}\n\\bibliography{refs}\n\
         \\end{document}\n",
    );
    paper.file(
        "refs.bib",
        "@book{knuth, author={Knuth, Donald E.}, title={The {\\TeX}book}, \
         publisher={Addison-Wesley}, year=1984}\n",
    );
    let report = paper.build(&[], REPORT);
    assert_eq!(codes(&report), [""; 0], "{report:#}");
}

#[test]
fn a_biblatex_paper_has_its_bibliography_in_every_build() {
    let paper = Paper::new("");
    paper.file("main.tex", BIBLATEX);
    paper.file(
        "part/refs.bib",
        "@book{knuth, author={Knuth, Donald E.}, title={The {\\TeX}book}, year=1984}\n",
    );
    paper.settings("[bibliography]\nroots = [\"part\"]");
    for options in [&["--force"][..], &["--force", "--protected"]] {
        let report = paper.build(options, REPORT);
        assert_eq!(codes(&report), [""; 0], "{report:#}");
    }
    let broken = "@book{knuth,\n  title = {The Book},\n  isbn = {12-3},\n}\n@book{knuth,}\n";
    paper.file("part/refs.bib", broken);
    let report = paper.build(&[], REPORT);
    let list = report["diagnostics"].as_array().unwrap().iter();
    let places: Vec<_> = list.map(|one| (&one["file"], &one["line"])).collect();
    let file = &Value::from("part/refs.bib");
    let [second, isbn] = [5, 1].map(Value::from);
    assert_eq!(places, [(file, &second), (file, &isbn)], "{report:#}");

    paper.settings("[bibliography]\nbiber = \"tools/biber\"");
    let error = &paper.build(&[], ERROR)["error"];
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("remove `bibliography.biber`"), "{error:#}");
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

/// An editor with a `texe serve`, which is stopped with the test.
struct Serve {
    child: Child,
    requests: Option<ChildStdin>,
    events: Lines<BufReader<ChildStdout>>,
    id: u64,
}

impl Serve {
    fn start(paper: &Paper) -> Self {
        paper.build(&["--protected"], REPORT);
        let mut command = paper.texe(&["serve"]);
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.stderr(Stdio::null()).spawn().unwrap();
        Self {
            requests: child.stdin.take(),
            events: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            id: 0,
        }
    }

    fn ask(&mut self, paper: &Paper, offline: bool) {
        self.id += 1;
        let request = serde_json::json!({
            "id": self.id, "project": paper.project(), "offline": offline
        });
        writeln!(self.requests.as_ref().unwrap(), "{request}").unwrap();
    }

    fn answer(&mut self) -> Value {
        let line = self.events.next().expect("texe goes on").unwrap();
        let event: Value = serde_json::from_str(&line).unwrap();
        schemas::check(SERVED, &event).unwrap_or_else(|error| panic!("{error}: {event:#}"));
        assert_eq!(event["id"], self.id);
        event
    }

    fn build(&mut self, paper: &Paper) -> Value {
        self.ask(paper, true);
        self.answer()
    }

    /// The editor goes away, and texe has to go too.
    fn end(mut self) {
        self.requests = None;
        let end = Instant::now() + Duration::from_secs(20);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "texe outlives its editor");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn an_editor_can_ask_where_each_word_is_from() {
    let paper = Paper::new("Text");
    let mut serve = Serve::start(&paper);
    paper.write("Other words");
    serve.id += 1;
    let request = serde_json::json!({
        "id": serve.id, "project": paper.project(), "offline": true, "source_map": true
    });
    writeln!(serve.requests.as_ref().unwrap(), "{request}").unwrap();
    let map = serve.answer()["report"]["source_map"].clone();
    let map = PathBuf::from(map.as_str().expect("there is a map"));
    assert_eq!(
        map,
        paper
            .project()
            .join(".texe/published/main.source-map.json.gz")
    );
    let synctex = paper.project().join("main.synctex.gz");
    assert!(!synctex.exists(), "the map takes its place");
    let mut json = String::new();
    let file = fs::File::open(&map).unwrap();
    flate2::read::GzDecoder::new(file)
        .read_to_string(&mut json)
        .unwrap();
    assert!(json.contains("main.tex"), "{json}");
    // Nothing has changed, so there is nothing to do.
    writeln!(serve.requests.as_ref().unwrap(), "{request}").unwrap();
    let report = serve.answer()["report"].clone();
    assert_eq!(
        (&report["cached"], report["source_map"].as_str()),
        (&true.into(), map.to_str())
    );
    // Without the record, nobody would find the map any more.
    let record = paper.project().join(".texe/published.json");
    let before = fs::read(&record).unwrap();
    fs::remove_file(&record).unwrap();
    writeln!(serve.requests.as_ref().unwrap(), "{request}").unwrap();
    assert_eq!(serve.answer()["report"]["cached"], false);
    assert_eq!(fs::read(&record).unwrap(), before);
    // It stays with its PDF when another version has a mistake.
    paper.write("A \\mistake here");
    writeln!(serve.requests.as_ref().unwrap(), "{request}").unwrap();
    assert_eq!(serve.answer()["event"], "build-failed");
    assert!(map.exists());
    // Whoever does not ask for it gets SyncTeX, also for the same version.
    paper.write("Other words");
    let report = serve.build(&paper)["report"].clone();
    assert_eq!(report["cached"], false);
    assert!(report.get("source_map").is_none());
    assert!(!map.exists());
    assert!(synctex.exists());
}

#[test]
fn a_map_names_a_file_below_an_input_root_as_the_project_does() {
    let paper = Paper::new("\\input{one}");
    fs::create_dir(paper.project().join("chapters")).unwrap();
    paper.file("chapters/one.tex", "Some words");
    let settings = fs::read_to_string(paper.project().join("texe.toml")).unwrap();
    paper.file(
        "texe.toml",
        &format!("{settings}\n[inputs]\nroots = [\"chapters\"]\n"),
    );
    let mut serve = Serve::start(&paper);
    let request = serde_json::json!({
        "id": serve.id, "project": paper.project(), "offline": true, "source_map": true
    });
    writeln!(serve.requests.as_ref().unwrap(), "{request}").unwrap();
    let event = serve.answer();
    let map = event["report"]["source_map"].as_str();
    let map = fs::File::open(map.unwrap_or_else(|| panic!("{event:#}"))).unwrap();
    let mut json = String::new();
    let mut map = flate2::read::GzDecoder::new(map);
    map.read_to_string(&mut json).unwrap();
    let head: Value = serde_json::from_str(json.lines().next().unwrap()).unwrap();
    let files = head["files"].as_array().unwrap();
    assert!(files.contains(&"chapters/one.tex".into()), "{head}");
    assert!(!files.contains(&"one.tex".into()), "{head}");
}

#[test]
fn one_texe_builds_what_an_editor_asks_for() {
    let paper = Paper::new("Text");
    let mut serve = Serve::start(&paper);
    paper.write("First");
    let event = serve.build(&paper);
    assert_eq!(event["event"], "build-succeeded", "{event:#}");
    assert_eq!(codes(&event["report"])[0], "undefined-reference");
    let again = serve.build(&paper)["report"].clone();
    assert_eq!(again["cached"], true);
    assert_eq!(again["diagnostics"], event["report"]["diagnostics"]);
    assert_eq!(again["warning_count"], event["report"]["warning_count"]);
    let asked = paper.lines("environments");

    let before = fs::read(paper.project().join("main.pdf")).unwrap();
    paper.write("Second");
    assert_eq!(serve.build(&paper)["event"], "build-succeeded");
    assert_ne!(fs::read(paper.project().join("main.pdf")).unwrap(), before);
    assert_eq!(
        paper.lines("environments"),
        asked,
        "a warm edit looks at no packages"
    );

    paper.write("A \\mistake here");
    let event = serve.build(&paper);
    assert_eq!(event["event"], "build-failed");
    assert_eq!(event["error"]["error"]["diagnostics"][0]["column"], 3);
    paper.write("Better");
    assert_eq!(serve.build(&paper)["event"], "build-succeeded");

    // Another paper takes the place of the first, which can come back.
    let other = Paper::new("Another");
    let event = serve.build(&other);
    assert_eq!(event["event"], "build-succeeded", "{event:#}");
    assert!(other.project().join("main.pdf").is_file());
    paper.write("Back again");
    serve.ask(&paper, false);
    assert_eq!(serve.answer()["event"], "build-succeeded");
    serve.end();
}

#[test]
fn a_save_during_a_warm_build_is_shown_and_not_taken_for_built() {
    let paper = Paper::new("Text");
    let mut serve = Serve::start(&paper);
    paper.write("First");
    assert_eq!(serve.build(&paper)["event"], "build-succeeded");
    let before = fs::read(paper.project().join("main.pdf")).unwrap();
    // The other file is empty for a moment whenever it is written.
    paper.write(
        "Text \\count255=0 \\loop\\advance\\count255 by 1 \\ifnum\\count255<3000000 \\repeat",
    );
    serve.ask(&paper, true);
    let event = std::thread::scope(|scope| {
        let (sender, over) = std::sync::mpsc::channel::<()>();
        let paper = &paper;
        scope.spawn(move || {
            let mut number = 0;
            while over.recv_timeout(Duration::from_millis(5)).is_err() {
                number += 1;
                paper.file("part/one.tex", &format!("Version {number}\n"));
            }
        });
        let event = serve.answer();
        sender.send(()).unwrap();
        event
    });
    assert_eq!(event["event"], "build-succeeded", "{event:#}");
    assert_eq!(event["report"]["sources_changed"], true);
    assert_ne!(fs::read(paper.project().join("main.pdf")).unwrap(), before);
    let report = &serve.build(&paper)["report"];
    assert_eq!(report["cached"], false);
    assert!(report.get("sources_changed").is_none());
    assert_eq!(serve.build(&paper)["report"]["cached"], true);
}

#[test]
fn an_edit_leaves_the_same_behind_as_any_other_build() {
    let paper = Paper::new("Text");
    let mut serve = Serve::start(&paper);
    paper.write("First");
    assert_eq!(serve.build(&paper)["report"]["cached"], false);
    paper.file("part/two.tex", "More\n");
    paper.write("Second \\input{part/two}");
    assert_eq!(serve.build(&paper)["report"]["cached"], false);
    // Nobody makes it again: not this texe, and not another one.
    assert_eq!(serve.build(&paper)["report"]["cached"], true);
    assert_eq!(paper.build(&["--protected"], REPORT)["cached"], true);
    paper.file("part/two.tex", "Other\n");
    assert_eq!(serve.build(&paper)["report"]["cached"], false);
}

#[test]
fn a_lock_that_changes_during_a_warm_build_stays() {
    let paper = Paper::new("Text");
    let mut serve = Serve::start(&paper);
    paper.write("First");
    assert_eq!(serve.build(&paper)["event"], "build-succeeded");
    let mut lock = paper.lock();
    lock["source_date_epoch"] = 42.into();
    paper.write("\\count255=0 \\loop\\advance\\count255 by 1 \\ifnum\\count255<10000000 \\repeat");
    serve.ask(&paper, true);
    std::thread::sleep(Duration::from_secs(1));
    paper.file("texe.lock", &lock.to_string());
    let event = serve.answer();
    assert_eq!(event["event"], "build-failed", "{event:#}");
    assert_eq!(event["error"]["error"]["retry"], "source-changed");
    assert_eq!(paper.lock(), lock);
}

#[test]
fn what_one_paper_has_checked_does_not_count_for_another() {
    let (paper, other) = (Paper::new("Text"), Paper::new("Text"));
    let mut serve = Serve::start(&paper);
    paper.write("First");
    assert_eq!(serve.build(&paper)["event"], "build-succeeded");
    let lock = fs::read_to_string(paper.project().join("texe.lock")).unwrap();
    other.file("texe.lock", &lock);
    let asked = paper.lines("environments") + other.lines("environments");
    assert_eq!(serve.build(&other)["event"], "build-succeeded");
    let environments = || paper.lines("environments") + other.lines("environments");
    let now = environments();
    assert!(now > asked, "the packages of another folder are its own");
    for (paper, text) in [(&paper, "Back"), (&other, "And forth")] {
        paper.write(text);
        assert_eq!(serve.build(paper)["event"], "build-succeeded");
    }
    assert_eq!(environments(), now, "nothing about the two is new");
}

#[test]
fn packages_that_somebody_has_taken_away_come_back() {
    let paper = Paper::new("Text");
    let texmf = paper.project().join(".texe/texmf");
    let mut serve = Serve::start(&paper);
    fs::create_dir_all(texmf.join("tex")).unwrap();
    paper.write("First");
    assert_eq!(serve.build(&paper)["event"], "build-succeeded");
    let asked = paper.lines("environments");
    paper.write("Second");
    assert_eq!(serve.build(&paper)["event"], "build-succeeded");
    assert_eq!(paper.lines("environments"), asked);
    fs::remove_dir_all(&texmf).unwrap();
    paper.write("Third");
    assert_eq!(serve.build(&paper)["event"], "build-succeeded");
    assert!(paper.lines("environments") > asked);
}

#[test]
fn a_paper_gets_a_network_or_none_with_every_build() {
    let paper = Paper::new("Text");
    let mut serve = Serve::start(&paper);
    for (number, offline) in [true, false, true, false].into_iter().enumerate() {
        paper.write(&format!("Version {number}"));
        serve.ask(&paper, offline);
        assert_eq!(serve.answer()["event"], "build-succeeded");
    }
}

#[test]
fn the_output_of_serve_only_has_events() {
    let paper = Paper::new("Text");
    let mut command = paper.texe(&["--json", "serve"]);
    let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.stderr(Stdio::piped()).spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"\n{\"what\":1}\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("no request for a build"), "{said}");
}

#[test]
fn a_session_that_is_too_large_to_keep_still_tells_what_it_has_read() {
    let paper = Paper::new("\\input{../beside}\\IfFileExists{../data.bin}{}{}");
    let beside = paper.directory.path().join("beside.tex");
    fs::write(&beside, "One").unwrap();
    let data = fs::File::create(paper.directory.path().join("data.bin")).unwrap();
    data.set_len(270 * 1024 * 1024).unwrap();
    paper.build(&[], REPORT);
    fs::write(&beside, "\\mistake").unwrap();
    let error = &paper.build(&[], ERROR)["error"];
    assert_eq!(
        error["diagnostics"][0]["code"], "undefined-command",
        "{error:#}"
    );
}

#[test]
fn texe_ends_with_its_editor_also_while_it_builds() {
    let paper = Paper::new("Text");
    Serve::start(&paper).end();
    let mut serve = Serve::start(&paper);
    assert_eq!(serve.build(&paper)["event"], "build-succeeded");
    let output = paper.project().join(".texe/build/output");
    let said = || fs::read(output.join("main.diagnostics.json")).unwrap();
    let before = said();
    paper.write("\\loop\\iftrue\\repeat");
    serve.ask(&paper, true);
    std::thread::sleep(Duration::from_secs(1));
    serve.end();
    assert_eq!(said(), before, "to be stopped is no mistake of the paper");

    // It also waits for nobody, and leaves out what it was asked for before.
    paper.write("Text");
    let mut serve = Serve::start(&paper);
    let lock = paper.project().join(".texe/project/.texe-build.lock");
    let held = fs::File::open(lock).unwrap();
    held.lock().unwrap();
    for _ in 0..3 {
        serve.ask(&paper, true);
    }
    std::thread::sleep(Duration::from_millis(300));
    let begun = Instant::now();
    serve.end();
    assert!(begun.elapsed() < Duration::from_secs(5));
}
