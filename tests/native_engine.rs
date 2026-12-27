//! Builds with a stand-in for the native engine: what texe asks of it, and what becomes
//! of its answer.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead as _, BufReader, Lines};
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};

use serde_json::Value;

#[path = "support/schemas.rs"]
mod schemas;

/// It accepts a trace only if the lock has to provide nothing for it. Each environment
/// adds a line to the file `environments` beside the project.
const PQTY: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys
arguments = sys.argv[1:]
after = lambda name: pathlib.Path(arguments[arguments.index(name) + 1])
if "capabilities" in arguments:
    print(json.dumps({
        "schema": "pqty.capabilities/v1", "version": "0.0.0", "lock_schema": "pqty.lock/v1",
        "environment_schema": "pqty.env/v1", "trace_schema": "pqty.trace/v1",
        "trace_report_schema": "pqty.trace-report/v1",
        "convergence_report_schema": "pqty.convergence-report/v1",
        "progress_schema": "pqty.progress/v1", "bundle_schema": "pqty.bundle/v1",
    }))
elif "lock" in arguments:
    after("--output").write_text('{"schema":"pqty.lock/v1","stage":"exact"}')
elif "env" in arguments:
    with open(pathlib.Path(__file__).parent.parent / "environments", "a") as log:
        log.write("env\n")
    print(json.dumps({"schema": "pqty.env/v1", "fingerprint": "sha256:" + "a" * 64}))
elif "check-trace" in arguments:
    if "absent.sty" in after("--trace").read_text():
        sys.exit("pqty: lock is missing absent.sty")
elif "converge" in arguments:
    inputs = json.loads(after("--trace").read_text())["inputs"]
    wanted = [
        {"requested": one["requested"], "kind": "tex", "reason": "no-provider"}
        for one in inputs if one["scope"] == "package"
    ]
    print(json.dumps({
        "schema": "pqty.convergence-report/v1",
        "status": "unresolved" if wanted else "stable", "unresolved": wanted,
    }))
    sys.exit(1 if wanted else 0)
"#;

/// It finds a mistake where the paper says `\mistake`, asks for Biber with `\biber`, and
/// does not finish its report with `\cut`. Each compile adds a line to the file `compiles` beside the project, where
/// `texe watch` does not see it.
const FAKE_ENGINE: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys

def diagnostic(**fields):
    empty = dict.fromkeys(["file", "line", "column", "end_column", "label", "help", "tex"])
    lists = {name: [] for name in ["related", "notes", "fixes", "also_at"]}
    return {**empty, **lists, "similar": 0, "consequences": 0, "new_field": 1, **fields}

def write_pdf(path):
    objects = ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
               "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] >>"]
    text, table = "%PDF-1.7\n", "0000000000 65535 f \n"
    for number, one in enumerate(objects, 1):
        table += f"{len(text):010} 00000 n \n"
        text += f"{number} 0 obj\n{one}\nendobj\n"
    trailer = f"trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{len(text)}\n%%EOF\n"
    path.write_text(f"{text}xref\n0 4\n{table}{trailer}")

def compile(arguments, how):
    after = lambda name: pathlib.Path(arguments[arguments.index(name) + 1])
    output, work = after("--output"), after("--out-dir")
    with open("../compiles", "a") as log:
        log.write(how + " " + " ".join(arguments) + "\n")
    found = []
    lines = pathlib.Path(arguments[0]).read_text().splitlines()
    for number, line in enumerate(lines, 1):
        if "\\mistake" in line:
            place = {"file": "main.tex", "line": number,
                     "column": line.index("\\mistake") + 1, "end_column": line.index("\\mistake") + 9}
            found.append(diagnostic(
                severity="error", code="undefined-command", message="`\\mistake` is not defined",
                label="not defined", help="did you mean `\\emph`?",
                fixes=[{"title": "use `\\emph`", **place, "replacement": "\\emph"}], **place))
            if "absent" in line:
                found.append(diagnostic(
                    severity="error", code="package-not-found", message="there is no package `absent`",
                    help="nobody has it"))
    failed = bool(found)
    found.append(diagnostic(
        severity="warning", code="undefined-reference", message="there is no label `a`",
        file="part/one.tex", line=1, column=1, end_column=3))
    found.append(diagnostic(severity="note", code="line-too-wide", message="a wide line"))
    log = "This is the engine\n"
    if any("\\biber" in line for line in lines):
        (work / "main.bcf").write_text("<bcf:controlfile>\n</bcf:controlfile>\n")
        log += "(main.bcf)\n"
    (work / "main.log").write_text(log)
    if "--trace" in arguments:
        inputs = [{"requested": "bundled.sty", "resolved": "tex/latex/bundled/bundled.sty",
                   "scope": "package"}]
        if "absent" in "".join(lines):
            inputs.append({"requested": "absent.sty", "scope": "package"})
        after("--trace").write_text(json.dumps({"schema": "pqty.trace/v1", "inputs": inputs}))
    if not failed:
        write_pdf(output)
    return {"schema": "shipout.result/v1", "status": "failure" if failed else "success",
            "passes": 2, "diagnostics": found}

if sys.argv[1] == "--version":
    print("shipout 0.0.0")
elif sys.argv[1] == "serve":
    for line in sys.stdin:
        request = json.loads(line)
        result = compile(request["params"]["args"], "serve")
        print(json.dumps({"id": request["id"], "result": result}), flush=True)
else:
    result = compile(sys.argv[2:], "compile")
    cut = "\\cut" in pathlib.Path(sys.argv[2]).read_text()
    print(json.dumps(result)[:40 if cut else None])
    sys.exit(result["status"] == "failure")
"#;

const BIBER: &str = r#"#!/bin/sh
echo run >> "$BIBER_RUNS"
for last in "$@"; do :; done
printf '%s\n' '\entry{knuth}' > "${last%.bcf}.bbl"
"#;

struct Paper {
    directory: tempfile::TempDir,
}

impl Paper {
    fn new(source: &str, toolchain: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let paper = Self { directory };
        let (project, tools) = (paper.project(), paper.tools());
        fs::create_dir_all(project.join("part")).unwrap();
        fs::create_dir_all(&tools).unwrap();
        for (name, body) in [
            ("pqty", PQTY),
            ("pqty-fls", "#!/bin/sh\nexit 0\n"),
            ("kpsewhich", "#!/bin/sh\nexit 0\n"),
            ("shipout", FAKE_ENGINE),
            ("own-biber", BIBER),
        ] {
            fs::write(tools.join(name), body).unwrap();
            fs::set_permissions(tools.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(project.join("part/one.tex"), "\\ref{a}\n").unwrap();
        paper.write(source);
        let tool = |name: &str| toml::Value::from(tools.join(name).to_string_lossy().into_owned());
        let manifest = format!(
            "schema = \"texe.project/v1\"\n[project]\nentry = \"main.tex\"\n[toolchain]\n\
             provider = \"system\"\nengine = \"shipout\"\n{toolchain}\n[packages]\n\
             remote = false\nmanager = {}\ntrace_adapter = {}\n[bibliography]\nbiber = {}\n",
            tool("pqty"),
            tool("pqty-fls"),
            tool("own-biber"),
        );
        fs::write(project.join("texe.toml"), manifest).unwrap();
        paper
    }

    fn project(&self) -> PathBuf {
        self.directory.path().join("project")
    }

    fn tools(&self) -> PathBuf {
        self.directory.path().join("tools")
    }

    fn write(&self, body: &str) {
        let source =
            format!("\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}\n");
        fs::write(self.project().join("main.tex"), source).unwrap();
    }

    fn read(&self, name: &str) -> Vec<String> {
        let text = fs::read_to_string(self.directory.path().join(name)).unwrap_or_default();
        text.lines().map(str::to_string).collect()
    }

    fn texe(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_texe"));
        let tools = self.tools();
        command
            .args(arguments)
            .current_dir(self.project())
            .env("PATH", format!("{}:/usr/bin:/bin", tools.display()))
            .env("BIBER_RUNS", self.directory.path().join("biber-runs"))
            .env("TEXE_HOME", self.directory.path().join("home"));
        command
    }

    /// Build, check the answer against its schema, and return it.
    fn build(&self, schema: &str) -> Value {
        self.build_with(&[], schema)
    }

    fn build_with(&self, options: &[&str], schema: &str) -> Value {
        let mut command = self.texe(&["build", "--offline", "--json"]);
        let output = command.args(options).output().unwrap();
        let answer = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!("no JSON: {}", String::from_utf8_lossy(&output.stderr));
        });
        schemas::check(schema, &answer).unwrap_or_else(|error| panic!("{error}: {answer:#}"));
        answer
    }
}

const REPORT: &str = include_str!("../schemas/texe.build-report.schema.json");
const ERROR: &str = include_str!("../schemas/texe.error.schema.json");
const SAVED: &str = include_str!("../schemas/texe.diagnostics.schema.json");
const EVENT: &str = include_str!("../schemas/texe.watch-event.schema.json");

#[test]
fn a_build_passes_the_options_on_and_needs_no_provider_for_bundled_files() {
    let options = "engine_mode = \"unicode\"\nshell_escape = true";
    let paper = Paper::new("Text", options);
    let report = paper.build(REPORT);
    assert_eq!(report["engine_passes"], 2);
    assert_eq!(report["warning_count"], 1);
    let found = &report["diagnostics"];
    assert_eq!(found[0]["code"], "undefined-reference");
    assert_eq!(found[0]["file"], "part/one.tex");
    assert_eq!(found[1]["severity"], "note");
    let compiles = paper.read("compiles");
    assert_eq!(compiles.len(), 1, "{compiles:?}");
    assert!(compiles[0].contains(" --shell-escape --engine unicode "));

    let paper = Paper::new("Text", "");
    paper.build(REPORT);
    let compiles = paper.read("compiles").concat();
    assert!(!compiles.contains("--shell-escape") && !compiles.contains("--engine"));
}

#[test]
fn every_build_leaves_its_diagnostics_beside_the_log() {
    let paper = Paper::new("A \\mistake here", "");
    let saved = || {
        let path = ".texe/build/output/main.diagnostics.json";
        let text = fs::read_to_string(paper.project().join(path)).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        schemas::check(SAVED, &saved).unwrap_or_else(|error| panic!("{error}: {saved:#}"));
        assert_eq!(saved["root"], "../../..");
        saved
    };
    let answer = paper.build(ERROR);
    assert_eq!(saved()["status"], "failure");
    assert_eq!(saved()["diagnostics"], answer["error"]["diagnostics"]);
    paper.write("Text");
    let report = paper.build(REPORT);
    assert_eq!(saved()["status"], "success");
    assert_eq!(saved()["diagnostics"], report["diagnostics"]);
}

#[test]
fn an_error_of_native_engine_reaches_people_and_programs_whole() {
    let paper = Paper::new("A \\mistake here", "");
    let error = &paper.build(ERROR)["error"];
    assert_eq!(error["code"], 6);
    let message = "main.tex:3:3: `\\mistake` is not defined";
    assert_eq!(error["message"], message);
    assert_eq!(error["action"], "did you mean `\\emph`?");
    let first = &error["diagnostics"][0];
    assert_eq!(
        (&first["column"], &first["end_column"]),
        (&3.into(), &11.into())
    );
    assert_eq!(first["fixes"][0]["replacement"], "\\emph");
    assert_eq!(error["diagnostics"][1]["severity"], "warning");
    // What the released extension of Citet reads.
    assert_eq!(
        error["diagnostic"]["location"],
        serde_json::json!({"file": "main.tex", "line": 3})
    );
    assert_eq!(error["diagnostic"]["message"], first["message"]);
    assert_eq!(error["previous_artifact"]["retained"], false);
    assert_eq!(paper.read("compiles").len(), 1);

    let output = paper.texe(&["build", "--offline"]).output().unwrap();
    let shown = String::from_utf8(output.stderr).unwrap();
    let expected = "\
error[undefined-command]: `\\mistake` is not defined
 --> main.tex:3:3
  |
3 | A \\mistake here
  |   ^^^^^^^^ not defined
  |
  = help: did you mean `\\emph`?
";
    assert!(shown.contains(expected), "{shown}");
}

#[test]
fn a_report_that_texe_cannot_read_is_not_a_clean_build() {
    let paper = Paper::new("\\cut", "");
    let error = &paper.build(ERROR)["error"];
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("engine report"), "{message}");
    assert!(!paper.project().join("main.pdf").exists());
}

#[test]
fn a_frozen_build_says_that_the_lock_lacks_files_and_what_the_engine_found() {
    let paper = Paper::new("Text", "");
    paper.build(REPORT);
    paper.write("A \\mistake of an absent package");
    let error = &paper.build_with(&["--frozen"], ERROR)["error"];
    assert_eq!(error["reason"], "lock-incomplete");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("texe.lock does not contain"), "{message}");
    assert_eq!(error["diagnostics"][0]["code"], "undefined-command");
    let help = error["diagnostics"][1]["help"].as_str().unwrap();
    assert!(help.starts_with("no package in texe.lock has it"), "{help}");
}

#[test]
fn texe_runs_biber_for_a_paper_that_asks_for_it() {
    let paper = Paper::new("\\biber", "");
    let report = paper.build(REPORT);
    assert_eq!(report["bibliography_runs"], 1);
    assert_eq!(paper.read("biber-runs").len(), 1);
    // The second compile reads the bibliography.
    assert_eq!(paper.read("compiles").len(), 2);
    let bibliography = paper.project().join(".texe/build/output/main.bbl");
    assert_eq!(
        fs::read_to_string(bibliography).unwrap(),
        "\\entry{knuth}\n"
    );
}

/// pdfTeX writes the text of a wide line in the encoding of its font.
const PDFLATEX: &str = r#"#!/usr/bin/env python3
import pathlib, sys
if sys.argv[1] == "--version":
    sys.exit(print("pdfTeX 0.0.0"))
output = [one for one in sys.argv if one.startswith("-output-directory=")][0]
output = pathlib.Path(output.removeprefix("-output-directory="))
broken = "\\mistake" in pathlib.Path("main.tex").read_text()
(output / "main.aux").write_text("\\relax\n")
(output / "main.log").write_bytes(
    b"This is pdfTeX\n"
    b"Overfull \\hbox (9.0pt too wide) in paragraph at lines 3--3\n[]\\T1/cmr/m/n/10 f\xfcr\n\n"
    + (b"! Undefined control sequence.\nl.3 \\mistake\n" if broken else
       b"LaTeX Warning: Reference `a' on page 1 undefined on input line 3.\n\n"))
if broken:
    sys.exit(1)
(output / "main.pdf").write_bytes(pathlib.Path("figure.pdf").read_bytes())
"#;

#[test]
fn a_byte_that_is_not_utf8_does_not_hide_what_a_log_says() {
    let paper = Paper::new("Text", "");
    paper.build(REPORT);
    let project = paper.project();
    fs::rename(project.join("main.pdf"), project.join("figure.pdf")).unwrap();
    fs::remove_file(project.join("texe.lock")).unwrap();
    let kpsewhich = "#!/bin/sh\nfor one in 1 2 3 4 5; do echo /usr; done\n";
    for (name, body) in [("pdflatex", PDFLATEX), ("kpsewhich", kpsewhich)] {
        fs::write(paper.tools().join(name), body).unwrap();
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(paper.tools().join(name), mode).unwrap();
    }
    let manifest = fs::read_to_string(project.join("texe.toml")).unwrap();
    let manifest = manifest.replace("shipout", "pdflatex");
    fs::write(project.join("texe.toml"), manifest).unwrap();

    let report = paper.build(REPORT);
    assert_eq!(report["warning_count"], 1, "{report:#}");
    assert_eq!(report["diagnostics"][0]["code"], "undefined-reference");

    paper.write("\\mistake");
    let error = &paper.build(ERROR)["error"];
    assert_eq!(
        error["diagnostics"][0]["code"], "undefined-command",
        "{error:#}"
    );
}

/// It is stopped with the test.
struct Watch {
    child: Child,
    events: Lines<BufReader<ChildStdout>>,
}

impl Watch {
    fn start(paper: &Paper) -> Self {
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
fn a_watched_paper_fails_with_the_answer_of_the_warm_engine() {
    let paper = Paper::new("Text", "");
    let mut watch = Watch::start(&paper);
    let event = watch.finished();
    assert_eq!(event["event"], "build-succeeded", "{event:#}");
    let before = paper.read("compiles").len();

    paper.write("A \\mistake here");
    let event = watch.finished();
    assert_eq!(event["event"], "build-failed");
    let error = &event["error"]["error"];
    assert_eq!(error["diagnostics"][0]["fixes"][0]["column"], 3);
    assert_eq!(error["previous_artifact"]["retained"], true);
    let compiles = paper.read("compiles");
    assert_eq!(compiles.len(), before + 1, "{compiles:?}");
    assert!(compiles[before].starts_with("serve "));

    paper.write("Better");
    let event = watch.finished();
    assert_eq!(event["event"], "build-succeeded", "{event:#}");
    assert_eq!(
        event["report"]["diagnostics"][0]["code"],
        "undefined-reference"
    );
}

#[test]
fn a_changed_lock_or_manifest_is_not_undone_by_the_next_edit() {
    let paper = Paper::new("Text", "");
    let mut watch = Watch::start(&paper);
    watch.finished();
    let mut edit = |text: &str| {
        paper.write(text);
        let event = watch.finished();
        assert_eq!(event["event"], "build-succeeded", "{event:#}");
    };
    let environments = || paper.read("environments").len();
    edit("First");
    let asked = environments();
    edit("Second");
    assert_eq!(environments(), asked, "a warm edit looks at no packages");

    let lock = paper.project().join("texe.lock");
    let read = || serde_json::from_str::<Value>(&fs::read_to_string(&lock).unwrap()).unwrap();
    let mut pulled = read();
    pulled["source_date_epoch"] = 1.into();
    fs::write(&lock, pulled.to_string()).unwrap();
    edit("Third");
    assert_eq!(read()["source_date_epoch"], 1);

    let asked = environments();
    let manifest = paper.project().join("texe.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    let text = text.replace(
        "[packages]\n",
        "[packages]\nlink = \"experimental-hardlink\"\n",
    );
    fs::write(&manifest, text).unwrap();
    edit("Fourth");
    assert!(environments() > asked, "texe.toml was ignored");
}
