use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Command, Output, Stdio};

#[path = "support/schemas.rs"]
mod schemas;

fn texe(current_dir: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_texe"))
        .args(arguments)
        .current_dir(current_dir)
        .output()
        .expect("texe starts")
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "texe failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture(text: &str) -> String {
    text.lines().collect::<Vec<_>>().join("\n")
}

#[test]
fn init_creates_a_loadable_nested_project_from_the_real_cli() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let output = texe(
        directory.path(),
        &[
            "init",
            ".",
            "--yes",
            "--entry",
            "paper/main.tex",
            "--engine",
            "lualatex",
        ],
    );
    assert_success(&output);

    let manifest =
        texe::ProjectManifest::load(&directory.path().join("texe.toml")).expect("manifest loads");
    assert_eq!(manifest.project.entry, Path::new("paper/main.tex"));
    assert_eq!(manifest.toolchain.engine, "lualatex");
    assert_eq!(manifest.toolchain.provider, "managed");
    assert!(directory.path().join("paper/main.tex").is_file());
}

#[test]
fn init_creates_a_basic_paper_and_gives_the_next_command() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let output = texe(
        directory.path(),
        &[
            "init",
            "research-paper",
            "--yes",
            "--template",
            "basic",
            "--title",
            "Reliable Results",
            "--author",
            "Ada Researcher",
            "--engine",
            "pdflatex",
        ],
    );
    assert_success(&output);

    let root = directory.path().join("research-paper");
    let manifest = texe::ProjectManifest::load(&root.join("texe.toml")).expect("manifest loads");
    assert_eq!(manifest.project.entry, Path::new("main.tex"));
    let source = fs::read_to_string(root.join("main.tex")).expect("starter source");
    assert!(source.contains("\\title{Reliable Results}"));
    assert!(source.contains("\\author{Ada Researcher}"));
    assert!(source.contains("\\section{Methods}"));
    assert!(root.join("references.bib").is_file());

    let stdout = String::from_utf8_lossy(&output.stdout);
    let created_source = format!(
        "created {}",
        Path::new("research-paper").join("main.tex").display()
    );
    assert!(stdout.contains(&created_source), "{stdout}");
    assert!(
        stdout.contains("next: run `texe build --project \"research-paper\"`"),
        "{stdout}"
    );
}

#[test]
fn init_accepts_a_title_and_an_author_that_start_with_a_hyphen() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let output = texe(
        directory.path(),
        &[
            "init",
            "--yes",
            "--title",
            "-omics in practice",
            "--author",
            "-A. Researcher",
        ],
    );
    assert_success(&output);
    let source = fs::read_to_string(directory.path().join("main.tex")).expect("starter source");
    assert!(source.contains("\\title{-omics in practice}"), "{source}");
    assert!(source.contains("\\author{-A. Researcher}"), "{source}");
}

#[test]
fn clean_discovers_the_manifest_and_preserves_identity_and_outputs() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let root = directory.path();
    fs::create_dir_all(root.join("chapters")).expect("nested directory");
    fs::write(
        root.join("texe.toml"),
        r#"schema = "texe.project/v1"
[project]
entry = "main.tex"
[toolchain]
engine = "pdflatex"
"#,
    )
    .expect("manifest");
    fs::write(root.join("main.tex"), b"source").expect("source");
    fs::write(root.join("main.pdf"), b"%PDF").expect("artifact");
    fs::write(root.join("texe.lock"), b"composite").expect("composite lock");
    for path in [
        ".texe/build/build-state.json",
        ".texe/build/output/main.aux",
        ".texe/state/pqty.lock",
        ".texe/texmf/tex/latex/base/article.cls",
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("derived directory");
        fs::write(path, b"derived").expect("derived file");
    }

    let output = texe(&root.join("chapters"), &["clean", "--json"]);
    assert_success(&output);
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("clean report JSON");
    assert_eq!(report["schema"], "texe.clean-report/v1");
    assert!(
        report["freed_bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > 0)
    );
    assert!(!root.join(".texe").exists());
    assert!(root.join("main.tex").is_file());
    assert!(root.join("main.pdf").is_file());
    assert!(root.join("texe.lock").is_file());
}

#[test]
fn clean_dry_run_reports_exact_project_targets_without_removing_them() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let root = directory.path();
    fs::write(
        root.join("texe.toml"),
        r#"schema = "texe.project/v1"
[project]
entry = "main.tex"
[toolchain]
engine = "pdflatex"
"#,
    )
    .expect("manifest");
    fs::write(root.join("main.tex"), b"source").expect("source");
    let derived = root.join(".texe/build/output/main.aux");
    fs::create_dir_all(derived.parent().expect("parent")).expect("derived directory");
    fs::write(&derived, b"aux").expect("derived file");

    let output = texe(root, &["clean", "--dry-run", "--json"]);
    assert_success(&output);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("dry-run JSON");
    assert_eq!(report["schema"], "texe.clean-dry-run/v1");
    assert_eq!(report["project"][0], ".texe/build");
    assert!(derived.is_file(), "dry-run must not remove a byte");
}

#[test]
fn invalid_manifest_commands_fail_before_any_external_tool_is_needed() {
    let directory = tempfile::tempdir().expect("temporary directory");
    fs::write(
        directory.path().join("texe.toml"),
        r#"schema = "texe.project/v1"
[project]
entry = "../outside.tex"
[toolchain]
engine = "pdflatex"
"#,
    )
    .expect("manifest");
    let output = texe(directory.path(), &["doctor"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("project.entry must contain only portable project-relative"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn redirected_bare_texe_never_prompts_and_fails_with_the_help() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let output = texe(directory.path(), &[]);
    // Doing nothing is not success: a script that lost its command must see it.
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout, [] as [u8; 0]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with(&fixture(include_str!(
            "fixtures/transcripts/bare-redirected.txt"
        ))),
        "{stderr}"
    );
    assert!(stderr.contains("Usage: texe"), "{stderr}");
    assert!(stderr.contains("build "), "{stderr}");
    assert!(!directory.path().join("texe.toml").exists());
}

#[test]
fn bare_json_is_machine_readable_and_never_enters_the_wizard() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let output = texe(directory.path(), &["--json"]);
    assert_success(&output);
    assert_eq!(output.stderr, [] as [u8; 0]);
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("bare JSON report");
    assert_eq!(report["schema"], "texe.bare-report/v1");
    assert_eq!(report["status"], "command-required");
    assert!(!directory.path().join("texe.toml").exists());
}

#[test]
fn json_errors_keep_stdout_machine_readable_and_share_the_human_category() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let json = texe(directory.path(), &["doctor", "--json"]);
    assert_eq!(json.status.code(), Some(3));
    assert_eq!(json.stderr, [] as [u8; 0]);
    let envelope: serde_json::Value =
        serde_json::from_slice(&json.stdout).expect("versioned JSON error");
    assert_eq!(envelope["schema"], "texe.error/v1");
    assert_eq!(envelope["error"]["category"], "project");
    assert_eq!(envelope["error"]["code"], 3);
    assert!(envelope["error"].get("retry").is_none());
    let schema = include_str!("../schemas/texe.error.schema.json");
    schemas::check(schema, &envelope).expect("declared CLI error protocol");

    let human = texe(directory.path(), &["doctor"]);
    assert_eq!(human.status.code(), Some(3));
    assert_eq!(human.stdout, [] as [u8; 0]);
    let canonical = directory
        .path()
        .canonicalize()
        .expect("canonical temporary directory");
    let human_error = String::from_utf8_lossy(&human.stderr)
        .replace(&canonical.display().to_string(), "<PROJECT>")
        .replace(&directory.path().display().to_string(), "<PROJECT>");
    assert_eq!(
        human_error.trim_end(),
        fixture(include_str!("fixtures/transcripts/missing-project.txt"))
    );
}

#[test]
fn protected_build_safety_capabilities_are_machine_readable_without_running_a_compiler() {
    let directory = tempfile::tempdir().unwrap();
    let result = texe(directory.path(), &["__sandbox-run", "--capabilities"]);
    assert!(result.status.success());
    assert_eq!(result.stderr, [] as [u8; 0]);
    let capabilities: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        capabilities,
        serde_json::json!({
            "schema":"texe.build-safety/v1", "sourcePublicationGuard":true, "aggregateOutputBudget":true
        })
    );
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../schemas/texe.build-safety.schema.json")).unwrap();
    jsonschema::draft202012::validate(&schema, &capabilities).unwrap();
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    assert!(
        !texe(directory.path(), &["--help"])
            .stdout
            .windows(b"__sandbox-run".len())
            .any(|part| part == b"__sandbox-run")
    );
}

#[test]
fn quiet_init_has_no_success_output_but_still_creates_the_project() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let output = texe(
        directory.path(),
        &["--quiet", "init", "paper", "--yes", "--template", "empty"],
    );
    assert_success(&output);
    assert_eq!(output.stdout, [] as [u8; 0]);
    assert_eq!(output.stderr, [] as [u8; 0]);
    assert!(directory.path().join("paper/texe.toml").is_file());
}

#[test]
fn invalid_json_command_returns_the_versioned_usage_envelope() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let output = texe(directory.path(), &["--json", "not-a-command"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stderr, [] as [u8; 0]);
    let envelope: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON usage error");
    assert_eq!(envelope["schema"], "texe.error/v1");
    assert_eq!(envelope["error"]["category"], "usage");
    assert_eq!(envelope["error"]["code"], 2);
    assert!(envelope["error"]["action"].as_str().is_some());
}

#[test]
fn slides_are_refused_for_other_engines_before_anything_is_downloaded() {
    let directory = tempfile::tempdir().expect("temporary directory");
    assert_success(&texe(
        directory.path(),
        &["init", "talk", "--yes", "--engine", "pdflatex"],
    ));
    let output = Command::new(env!("CARGO_BIN_EXE_texe"))
        .args(["build", "--presentation", "--offline", "--json"])
        .current_dir(directory.path().join("talk"))
        .env("TEXE_HOME", directory.path().join("home"))
        .output()
        .expect("texe starts");
    assert_eq!(output.status.code(), Some(2));
    let envelope: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON usage error");
    assert_eq!(envelope["error"]["category"], "usage");
    assert!(
        envelope["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("does not work with the engine"))
    );

    // An editor does not know the engine, and gets the PDF without them.
    let mut serve = Command::new(env!("CARGO_BIN_EXE_texe"))
        .arg("serve")
        .env("TEXE_HOME", directory.path().join("home"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("texe starts");
    let project = directory.path().join("talk");
    let request = serde_json::json!({
        "id": 1, "project": project, "offline": true, "presentation": true
    });
    let mut requests = serve.stdin.take().expect("its input");
    writeln!(requests, "{request}").expect("a request");
    let mut answer = String::new();
    BufReader::new(serve.stdout.take().expect("its output"))
        .read_line(&mut answer)
        .expect("an answer");
    drop(requests);
    assert!(serve.wait().expect("it ends").success());
    let answer: serde_json::Value = serde_json::from_str(&answer).expect("JSON");
    // TeX Live is not here.
    assert_eq!(answer["event"], "build-failed");
    assert_ne!(answer["error"]["error"]["category"], "usage", "{answer:#}");
}

#[test]
fn version_identifies_the_native_target_and_suite_protocol() {
    let output = texe(Path::new("."), &["--version"]);
    assert_success(&output);
    let version = String::from_utf8_lossy(&output.stdout);
    assert!(version.contains(env!("CARGO_PKG_VERSION")));
    assert!(version.contains("target:"));
    assert!(version.contains("pqty.capabilities/v1"));
}

#[test]
fn version_tells_a_release_from_any_other_build_and_names_the_pqty_revision() {
    let output = texe(Path::new("."), &["-V"]);
    assert_success(&output);
    let short = String::from_utf8_lossy(&output.stdout);
    let version = short.trim().strip_prefix("texe ").expect("texe <version>");
    // A release prints the bare version; any other build adds its revision,
    // or `dev` for a dev or test build, which does not ask Git for it.
    if let Some(revision) = version.strip_prefix(concat!(env!("CARGO_PKG_VERSION"), "+")) {
        assert!(
            revision == "dev"
                || (revision.len() == 12 && revision.bytes().all(|byte| byte.is_ascii_hexdigit())),
            "{version}"
        );
    } else {
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
    }

    let output = texe(Path::new("."), &["--version"]);
    assert_success(&output);
    let long = String::from_utf8_lossy(&output.stdout);
    assert!(long.starts_with(short.trim()), "{long}");
    let pinned = include_str!("../suite.lock.toml")
        .lines()
        .find_map(|line| line.strip_prefix("pqty_revision = \""))
        .expect("pinned pqty revision");
    assert!(
        long.contains(&format!(" at {} (", &pinned[..12])),
        "the suite line does not name the pinned pqty revision: {long}"
    );
}

#[test]
fn help_describes_the_paper_workflow_in_user_language() {
    let output = texe(Path::new("."), &["--help"]);
    assert_success(&output);
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(
        help.starts_with("Create, build, and work on a LaTeX paper"),
        "{help}"
    );
    assert!(!help.contains("developer environment"), "{help}");
}

#[test]
fn adoption_preflight_is_read_only_and_ambiguous_roots_are_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let source = "% !TeX program = lualatex\n\\documentclass{article}\n\\begin{document}Original\\end{document}\n";
    fs::write(root.join("paper.v2.tex"), source).unwrap();
    fs::write(root.join("notes.tex"), "% \\documentclass{article}\n").unwrap();
    let output = texe(root, &["adopt", "--check", "--json"]);
    assert_success(&output);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["engine"], "lualatex");
    assert_eq!(report["entry"], "paper.v2.tex");
    assert!(!root.join("texe.toml").exists());
    assert!(!root.join(".vscode").exists());
    fs::write(root.join("other.tex"), source).unwrap();
    let output = texe(root, &["adopt", "--yes", "--no-build", "--no-editor"]);
    assert!(!output.status.success());
    assert!(!root.join("texe.toml").exists());
    let output = texe(
        root,
        &[
            "adopt",
            "--yes",
            "--entry",
            "paper.v2.tex",
            "--no-build",
            "--no-editor",
        ],
    );
    assert_success(&output);
    assert_eq!(
        fs::read_to_string(root.join("paper.v2.tex")).unwrap(),
        source
    );
    let output = texe(root, &["editor", "--inspect"]);
    assert_success(&output);
    let info: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(info["pdf"], "paper.v2.pdf");
    assert_eq!(
        Path::new(info["auxDir"].as_str().unwrap()),
        Path::new(".texe/build/output")
    );
    assert_eq!(info["texmfExplicitOnly"], true);
    assert!(
        info["texmfRoots"]
            .as_array()
            .unwrap()
            .iter()
            .all(|value| Path::new(value.as_str().unwrap()).is_absolute())
    );
    assert!(!root.join("tex-ls.toml").exists());
    assert!(!root.join(".vscode").exists());

    assert_eq!(
        std::path::Path::new(info["log"].as_str().unwrap()),
        std::path::Path::new(".texe/build/output/paper.v2.log")
    );
}

#[test]
fn adoption_blockers_precede_project_mutations() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(
        root.join("main.tex"),
        "\\documentclass{article}\n\\usepackage{minted}\n",
    )
    .unwrap();
    let output = texe(root, &["adopt", "--yes", "--no-build", "--no-editor"]);
    assert!(!output.status.success());
    assert!(!root.join("texe.toml").exists());
    assert!(!root.join(".vscode").exists());
}

#[test]
fn adoption_explains_compatibility_and_scans_real_declarations() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(
        root.join("main.tex"),
        "\\documentclass{article}\n\\begin{document}The newly minted coin.\\end{document}",
    )
    .unwrap();
    let output = texe(root, &["adopt", "--check"]);
    assert_success(&output);
    assert!(String::from_utf8_lossy(&output.stdout).contains("Ready for the first build"));
    assert!(!root.join("texe.toml").exists());
    fs::write(
        root.join("main.tex"),
        "\\documentclass{article}\n\\input{preamble}\n",
    )
    .unwrap();
    fs::write(root.join("preamble.tex"), "\\usepackage{fontspec}").unwrap();
    let output = texe(root, &["adopt", "--check", "--json"]);
    assert_success(&output);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["engine"], "shipout");
    assert_eq!(report["provider"], "managed");
    assert_eq!(report["blockers"], serde_json::json!([]));
    let output = texe(
        root,
        &["adopt", "--engine", "pdflatex", "--check", "--json"],
    );
    assert_success(&output);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report["blockers"][0].as_str().unwrap().contains("LuaLaTeX"));
    fs::write(root.join("preamble.tex"), "\\usepackage{minted}").unwrap();
    let output = texe(root, &["adopt", "--check", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["blockers"][0]
            .as_str()
            .unwrap()
            .contains("Shipout cannot")
    );
    assert!(!root.join("texe.toml").exists());
}

#[test]
fn adoption_can_accept_previewed_editor_conflicts_without_a_manifest_workaround() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("main.tex"), "\\documentclass{article}").unwrap();
    fs::create_dir(root.join(".vscode")).unwrap();
    let original = "{\"citet.openPdf\":false,\"editor.fontSize\":19}";
    fs::write(root.join(".vscode/settings.json"), original).unwrap();
    let output = texe(root, &["adopt", "--yes", "--no-build"]);
    assert!(!output.status.success());
    assert!(!root.join("texe.toml").exists());
    let output = Command::new(env!("CARGO_BIN_EXE_texe"))
        .args(["adopt", "--yes", "--no-build", "--replace-conflicts"])
        .current_dir(root)
        .env("PATH", "")
        .output()
        .unwrap();
    assert_success(&output);
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join(".vscode/settings.json")).unwrap()).unwrap();
    assert_eq!(settings["editor.fontSize"], 19);
    assert_eq!(settings["citet.openPdf"], true);
}

#[test]
fn adoption_looks_for_the_tools_that_a_system_build_uses() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let tools = root.join("tools");
    fs::create_dir(&tools).unwrap();
    fs::write(root.join("main.tex"), "\\documentclass{article}\n").unwrap();
    let blockers = |toolchain: &str, path: &Path| {
        fs::write(
            root.join("texe.toml"),
            format!("schema = \"texe.project/v1\"\n[project]\nentry = \"main.tex\"\n[toolchain]\nprovider = \"system\"\n{toolchain}\n"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_texe"))
            .args(["adopt", "--check", "--json", "--no-editor"])
            .current_dir(root)
            .env("PATH", path)
            .output()
            .unwrap();
        assert_success(&output);
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        report["blockers"].clone()
    };
    let nowhere = Path::new("");
    let missing = |tool: &str| {
        format!("system tool {tool} is missing from PATH; install your TeX distribution first")
    };
    let none = serde_json::json!([]);

    // A configured path is relative to the paper, not to a folder of PATH.
    let configured = "engine = \"./tools/pdftex\"\nkpsewhich = \"./tools/kpsewhich\"";
    assert_eq!(
        blockers(configured, nowhere),
        serde_json::json!([missing("./tools/pdftex"), missing("./tools/kpsewhich")])
    );
    for tool in ["pdftex", "kpsewhich"] {
        fs::write(tools.join(tool), "").unwrap();
    }
    assert_eq!(blockers(configured, nowhere), none);
    assert_eq!(blockers("engine = \"pdftex\"", &tools), none);
}
