mod contracts;
mod hosted;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::command::{
    ScratchDir, append, cargo, clean_environment, copy_file, copy_tree, executable_name, nonempty,
    on_path, read_text, repo_root, require, require_absent, require_contains, run,
};
use crate::{Result, message, pqty};

const CASES: &[&str] = &["managed", "luatex", "common", "bibliography", "index"];
const TIMING_HISTORY_SCHEMA: &str = "texe.timing-history/v1";

pub(crate) fn all() -> Result<()> {
    let repo = repo_root()?;
    println!("== Rust workspace");
    run(cargo()
        .current_dir(&repo)
        .args(["fmt", "--all", "--", "--check"]))?;
    run(cargo().current_dir(&repo).args([
        "clippy",
        "--workspace",
        "--all-targets",
        "--locked",
        "--",
        "-D",
        "warnings",
    ]))?;
    run(cargo()
        .current_dir(&repo)
        .args(["test", "--workspace", "--locked"]))?;
    let mut docs = cargo();
    docs.current_dir(&repo)
        .env("RUSTDOCFLAGS", "-D warnings -D missing-docs")
        .args(["doc", "--workspace", "--no-deps", "--locked"]);
    run(&mut docs)?;
    let suite = SuiteBinaries::build("dev")?;
    contracts::run(&suite)?;
    for selected in CASES {
        println!("== {selected}");
        case_with_suite(selected, &suite)?;
    }
    if cfg!(target_os = "linux") {
        println!("== hosted");
        hosted::run(&suite)?;
    }
    Ok(())
}

pub(crate) fn cases(selected: &[&str], suite_bin: Option<&Path>) -> Result<()> {
    let suite = match suite_bin {
        Some(directory) => SuiteBinaries::from_directory(directory)?,
        None => SuiteBinaries::build("dev")?,
    };
    together(selected, |case| case_with_suite(case, &suite))
}

/// Runs independent parts at the same time and reports every one that failed.
fn together(parts: &[&str], run: impl Fn(&str) -> Result<()> + Sync) -> Result<()> {
    let failures = std::thread::scope(|scope| {
        let running = parts
            .iter()
            .map(|part| {
                let run = &run;
                scope.spawn(move || {
                    let started = Instant::now();
                    let result = run(part).map_err(|error| format!("{part}: {error}"));
                    println!("== {part}: {:.1} s", started.elapsed().as_secs_f32());
                    result
                })
            })
            .collect::<Vec<_>>();
        running
            .into_iter()
            .filter_map(|part| part.join().expect("verification thread").err())
            .collect::<Vec<_>>()
    });
    require(failures.is_empty(), failures.join("\n\n"))
}

fn case_with_suite(selected: &str, suite: &SuiteBinaries) -> Result<()> {
    match selected {
        "contracts" => contracts::run(suite),
        "platform" => platform(suite),
        "managed" => managed(suite),
        "luatex" => luatex(suite),
        "common" => common(suite),
        "bibliography" => bibliography(suite),
        "index" => index(suite),
        "local" => local(suite),
        "hosted" => hosted::run(suite),
        _ => Err(message(format!(
            "`{selected}` is not an acceptance verification case"
        ))),
    }
}

/// Every part starts from an empty home and cache of its own.
fn platform(suite: &SuiteBinaries) -> Result<()> {
    together(
        &[
            "adoption",
            "empty template",
            "basic template",
            "Biber",
            "languages",
            "missing font",
            "LuaLaTeX math",
            "registry package",
        ],
        |part| {
            let journey = Journey::new("platform", suite)?;
            match part {
                "adoption" => adoption(&journey),
                "empty template" => empty_template(&journey),
                "basic template" => basic_template(&journey),
                "Biber" => biber(&journey),
                "languages" => languages(&journey),
                "missing font" => missing_font(&journey),
                "LuaLaTeX math" => lualatex_math(&journey),
                "registry package" => registry_package(&journey),
                _ => Err(message("unknown part of the platform journey")),
            }
        },
    )?;
    println!(
        "platform journey passed: both templates and engines, Biber, Unicode paths, offline \
         behavior, suite compatibility, byte-identical empty-cache frozen reproduction, \
         locked hyphenation patterns and font definitions, LuaLaTeX math fonts, and a \
         package from the pqty registry"
    );
    Ok(())
}

fn adoption(journey: &Journey) -> Result<()> {
    let pilot = journey.root.join("Existing multi-file paper");
    copy_tree(&journey.repo.join("examples/pilot"), &pilot)?;
    let original_session = fs::read(pilot.join("main.txss"))?;
    let preflight = journey.json(&["adopt", path(&pilot)?, "--check", "--json"])?;
    require(
        preflight["blockers"].as_array().is_some_and(Vec::is_empty),
        "pilot adoption was blocked",
    )?;
    journey.success(&["adopt", path(&pilot)?, "--yes", "--no-editor", "--no-build"])?;
    let build = journey.json(&["build", "--project", path(&pilot)?, "--yes", "--json"])?;
    require(
        build["bibliography_runs"]
            .as_u64()
            .is_some_and(|runs| runs > 0),
        "pilot bibliography was not built",
    )?;
    require(
        fs::read(pilot.join("main.txss"))? == original_session,
        "adoption changed TeXstudio session",
    )?;
    nonempty(&pilot.join("main.pdf"))?;
    journey.success(&[
        "build",
        "--project",
        path(&pilot)?,
        "--frozen",
        "--offline",
        "--force",
        "--json",
    ])
}

fn empty_template(journey: &Journey) -> Result<()> {
    let empty = journey.root.join("Research Δ Results");
    journey.success(&[
        "init",
        path(&empty)?,
        "--yes",
        "--template",
        "empty",
        "--engine",
        "pdflatex",
        "--title",
        "Particle Results",
        "--author",
        "Ada Ångström",
    ])?;
    let first = journey.output(&["build", "--project", path(&empty)?, "--yes", "--json"])?;
    successful(&first)?;
    require_schema(&first, "texe.build-report/v1")?;
    nonempty(&empty.join("main.pdf"))?;
    let first_pdf = journey.root.join("empty-first.pdf");
    copy_file(&empty.join("main.pdf"), &first_pdf)?;
    journey.success(&[
        "build",
        "--project",
        path(&empty)?,
        "--offline",
        "--force",
        "--yes",
        "--json",
    ])?;
    nonempty(&empty.join("main.pdf"))?;

    journey.reset_caches(&[&empty])?;
    journey.success(&[
        "build",
        "--project",
        path(&empty)?,
        "--frozen",
        "--yes",
        "--json",
    ])?;
    require_equal_files(
        &first_pdf,
        &empty.join("main.pdf"),
        "empty-cache frozen pdfLaTeX build",
    )?;

    let offline_root = journey.root.join("offline-empty");
    for directory in ["home", "cache", "data/texe", "tmp"] {
        fs::create_dir_all(offline_root.join(directory))?;
    }
    let mut offline = Command::new(journey.bin.join(executable_name("texe")));
    clean_environment(&mut offline, &offline_root, &journey.bin);
    let miss = offline
        .args([
            "build",
            "--project",
            path(&empty)?,
            "--offline",
            "--force",
            "--yes",
        ])
        .output()?;
    require(
        !miss.status.success(),
        "empty-cache offline build unexpectedly succeeded",
    )?;
    require(
        !contains_extension(&offline_root, "part")?,
        "offline build created a partial download",
    )
}

fn basic_template(journey: &Journey) -> Result<()> {
    let basic = journey.root.join("Basic Paper");
    journey.success(&[
        "init",
        path(&basic)?,
        "--yes",
        "--template",
        "basic",
        "--engine",
        "lualatex",
        "--title",
        "A Reproducible Study",
        "--author",
        "Grace Researcher",
    ])?;
    let first = journey.output(&["build", "--project", path(&basic)?, "--yes", "--json"])?;
    successful(&first)?;
    require_schema(&first, "texe.build-report/v1")?;
    nonempty(&basic.join("main.pdf"))?;
    nonempty(&basic.join("references.bib"))?;
    let first_pdf = journey.root.join("basic-first.pdf");
    copy_file(&basic.join("main.pdf"), &first_pdf)?;

    journey.reset_caches(&[&basic])?;
    journey.success(&[
        "build",
        "--project",
        path(&basic)?,
        "--frozen",
        "--yes",
        "--json",
    ])?;
    require_equal_files(
        &first_pdf,
        &basic.join("main.pdf"),
        "empty-cache frozen LuaLaTeX build",
    )?;
    let doctor = journey.output(&[
        "doctor",
        "--project",
        path(&basic)?,
        "--verify-toolchain",
        "--json",
    ])?;
    successful(&doctor)?;
    require_schema(&doctor, "texe.doctor-report/v1")
}

fn biber(journey: &Journey) -> Result<()> {
    let biber = journey.root.join("Biber References");
    copy_tree(&journey.repo.join("examples/biber"), &biber)?;
    let report = journey.json(&["build", "--project", path(&biber)?, "--yes", "--json"])?;
    require(
        report["bibliography_runs"] == 1,
        "Biber journey did not run bibliography exactly once",
    )?;
    nonempty(&biber.join("main.pdf"))
}

/// A language and a font family no `\usepackage` names are locked by a
/// normal build, and reported by a build that may not change its lock.
fn languages(journey: &Journey) -> Result<()> {
    let german = journey.root.join("German paper");
    copy_tree(&journey.repo.join("examples/languages"), &german)?;
    journey.success(&["build", "--project", path(&german)?, "--yes", "--json"])?;
    let log = german.join(".texe/build/output/main.log");
    require_absent(&log, "No hyphenation patterns were")?;
    require_contains(&log, "Rechts-schutz-ver-si-che-rungs-ge-sell-schaf-ten")?;
    require_absent(&log, "No file OT1ptm.fd")?;
    let lock = german.join("texe.lock");
    for needle in [
        "\"provider\": \"hyphen-german\"",
        "\"provider\": \"psnfss\"",
    ] {
        require_contains(&lock, needle)?;
    }
    // The locked paper needs neither the network nor a changed lock.
    let locked = fs::read(&lock)?;
    journey.success(&[
        "build",
        "--project",
        path(&german)?,
        "--frozen",
        "--offline",
        "--force",
        "--strict",
        "--json",
    ])?;
    require(fs::read(&lock)? == locked, "frozen build changed texe.lock")
}

/// A lock from before the font family was selected cannot gain its package
/// under `--frozen`: the build says so instead of passing quietly.
fn missing_font(journey: &Journey) -> Result<()> {
    let plain = journey.root.join("Plain paper");
    fs::create_dir_all(&plain)?;
    copy_file(
        &journey.repo.join("examples/languages/texe.toml"),
        &plain.join("texe.toml"),
    )?;
    let source = |preamble: &str| {
        format!(
            "\\documentclass{{article}}\n{preamble}\\begin{{document}}\nText.\n\\end{{document}}\n"
        )
    };
    fs::write(plain.join("main.tex"), source(""))?;
    journey.success(&["build", "--project", path(&plain)?, "--yes", "--json"])?;
    fs::write(
        plain.join("main.tex"),
        source("\\renewcommand{\\rmdefault}{ptm}\n"),
    )?;
    let frozen = ["build", "--project", path(&plain)?, "--frozen", "--json"];
    for cached in [false, true] {
        let output = journey.output(&frozen)?;
        require(
            output.status.success(),
            "frozen build of a substituted font failed",
        )?;
        let report = json(&output)?;
        require(
            report["cached"] == cached
                && report["diagnostics"][0]["code"] == "missing-font-definition",
            format!("a substituted font was not reported first (cached: {cached}): {report}"),
        )?;
    }
    let mut strict = frozen.to_vec();
    strict.push("--strict");
    let output = journey.output(&strict)?;
    let error = json(&output)?;
    require(
        output.status.code() == Some(6)
            && error["schema"] == "texe.error/v1"
            && error["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("missing-font-definition")),
        format!("--strict accepted a substituted font: {error}"),
    )?;
    // Without --frozen the same paper gains the package and the real font.
    journey.success(&[
        "build",
        "--project",
        path(&plain)?,
        "--yes",
        "--strict",
        "--json",
    ])?;
    require_contains(&plain.join("texe.lock"), "\"provider\": \"psnfss\"")?;
    Ok(())
}

/// A paper with a style that TeX Live does not have builds without any setup,
/// and stays with the locked release.
fn registry_package(journey: &Journey) -> Result<()> {
    let paper = journey.root.join("Registry paper");
    copy_tree(&journey.repo.join("examples/registry"), &paper)?;
    journey.success(&["build", "--project", path(&paper)?, "--yes", "--json"])?;
    let lock = paper.join("texe.lock");
    require_contains(&lock, "\"pqty.lock/v2\"")?;
    require_contains(&lock, "\"provider\": \"tmlr\"")?;
    let locked = fs::read(&lock)?;
    fs::remove_dir_all(paper.join(".texe"))?;
    journey.success(&[
        "build",
        "--project",
        path(&paper)?,
        "--frozen",
        "--offline",
        "--json",
    ])?;
    require(fs::read(&lock)? == locked, "frozen build changed texe.lock")?;

    // An ordinary build after an edit asks for the same release again.
    let source = paper.join("main.tex");
    fs::write(
        &source,
        read_text(&source)?.replace("The end.", "The very end."),
    )?;
    journey.success(&["build", "--project", path(&paper)?, "--offline", "--json"])?;
    require_contains(&lock, "\"provider\": \"tmlr\"")
}

/// LuaLaTeX math needs the Computer Modern math metrics and outlines its
/// bootstrap does not carry. A normal build locks them, and the locked paper
/// rebuilds without the network.
fn lualatex_math(journey: &Journey) -> Result<()> {
    let project = journey.root.join("LuaLaTeX math");
    fs::create_dir_all(&project)?;
    fs::write(
        project.join("texe.toml"),
        "schema = \"texe.project/v1\"\n\n[project]\nentry = \"main.tex\"\n\n[toolchain]\nengine = \"lualatex\"\n",
    )?;
    fs::write(
        project.join("main.tex"),
        "\\documentclass{article}\n\\usepackage{amsmath}\n\\begin{document}\n\
         Inline $x^2 + \\alpha = \\sum_{i=1}^{n} \\frac{a_i}{b_i}$ and display\n\
         \\[ \\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}, \\quad \
         \\left( \\sum_{k} \\binom{n}{k} \\right) \\]\n\
         {\\footnotesize small $\\left(\\int x\\right)$}\n\\end{document}\n",
    )?;
    journey.success(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    nonempty(&project.join("main.pdf"))?;
    let log = project.join(".texe/build/output/main.log");
    require_absent(&log, "not loadable")?;
    require_absent(&log, "(type 3)")?;
    require_contains(&project.join("texe.lock"), "\"provider\": \"amsfonts\"")?;
    journey.success(&[
        "build",
        "--project",
        path(&project)?,
        "--frozen",
        "--offline",
        "--force",
        "--strict",
        "--json",
    ])?;
    require_absent(&log, "(type 3)")?;
    Ok(())
}

fn managed(suite: &SuiteBinaries) -> Result<()> {
    let journey = Journey::new("managed", suite)?;
    let project = journey.root.join("project");
    fs::create_dir_all(&project)?;
    journey.success(&["init", path(&project)?, "--yes", "--engine", "pdflatex"])?;
    let source = project.join("main.tex");
    fs::write(
        &source,
        read_text(&source)?.replace(
            "\\begin{document}",
            "\\usepackage[english]{babel}\n\\begin{document}",
        ),
    )?;
    fs::write(
        project.join("pqty.toml"),
        "[registry]\nurl = \"https://example.invalid/should-not-be-read/tlpkg/texlive.tlpdb.xz\"\n",
    )?;
    let first = journey.output(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    successful(&first)?;
    fs::write(journey.root.join("build-progress.log"), &first.stderr)?;
    let report = json(&first)?;
    require(
        report["schema"] == "texe.build-report/v1",
        "wrong build schema",
    )?;
    nonempty(&project.join("texe.lock"))?;
    nonempty(&project.join("main.pdf"))?;
    let progress = String::from_utf8_lossy(&first.stderr);
    require(
        progress.contains("texe: packages:") && progress.contains("texe: packages downloaded:"),
        "managed build did not render package download progress",
    )?;
    require(
        !progress.contains("\"schema\":\"pqty.progress/v1\""),
        "raw pqty progress leaked into customer output",
    )?;
    let timings_path = timing_history_path(&journey.root, &project);
    let timings: Value = serde_json::from_str(&read_text(&timings_path)?)?;
    require(
        timings["schema"] == TIMING_HISTORY_SCHEMA
            && timings["samples"]
                .as_array()
                .is_some_and(|samples| samples.len() == 1),
        "timing history did not record the first v1 sample",
    )?;
    let lock = project.join(".texe/state/pqty.lock");
    require_contains(&lock, "\"provider\": \"babel-english\"")?;
    let lock_text = read_text(&lock)?;
    require(
        fs::metadata(&lock)?.len() < 500_000,
        "compact Babel lock exceeded 499999 bytes",
    )?;
    require(
        lock_text.matches("\"digest\"").count() == 1,
        "package lock contains per-file digest records",
    )?;
    require(
        tree_has_file(&journey.root.join("data/texe/pqty/store/manifests"), |_| {
            true
        })?,
        "shared pqty store has no manifest",
    )?;
    copy_file(
        &project.join("main.pdf"),
        &journey.root.join("main.pdf.first-build"),
    )?;
    require_contains(&project.join("texe.lock"), "\"source_date_epoch\"")?;

    let cached = journey.json(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    require(
        cached["cached"] == true && cached["engine_passes"] == 0,
        "unchanged managed build did not use the no-op cache",
    )?;
    let timings: Value = serde_json::from_str(&read_text(&timings_path)?)?;
    require(
        timings["samples"]
            .as_array()
            .is_some_and(|samples| samples.len() == 1),
        "no-op build recorded an extra timing sample",
    )?;
    let doctor = journey.json(&[
        "doctor",
        "--project",
        path(&project)?,
        "--verify-toolchain",
        "--json",
    ])?;
    require(
        doctor["toolchain_verification"] == "deep",
        "deep toolchain verification was not reported",
    )?;
    require(
        !tree_has_symlink(&project.join(".texe/texmf"))?,
        "copy-mode TEXMF contains a symlink",
    )?;
    require(
        !tree_has_writable_file(&project.join(".texe/texmf"))?,
        "copy-mode TEXMF contains a writable package file",
    )?;

    append(&source, "\n% body edit\n")?;
    let edited = journey.json(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    require(
        edited["cached"] == false
            && edited["engine_passes"] == 1
            && edited["convergence_rounds"] == 0,
        "body-only edit did not take the single-pass fast path",
    )?;
    let pinned = source_date_epoch(&project.join("texe.lock"))?;
    let mut forced = journey.command(&["build", "--project", path(&project)?, "--force"]);
    forced.env("SOURCE_DATE_EPOCH", "1000000000");
    successful(&forced.output()?)?;
    require(
        source_date_epoch(&project.join("texe.lock"))? == pinned,
        "inherited SOURCE_DATE_EPOCH rewrote the project lock",
    )?;

    journey.success(&["clean", "--project", path(&project)?])?;
    for derived in ["build", "texmf", "state"] {
        require(
            !project.join(".texe").join(derived).exists(),
            format!("clean left .texe/{derived} behind"),
        )?;
    }
    nonempty(&project.join("texe.lock"))?;
    nonempty(&project.join("main.pdf"))?;
    let rebuilt = journey.json(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    require(rebuilt["cached"] == false, "clean rebuild was cached")?;
    copy_file(
        &project.join("main.pdf"),
        &journey.root.join("main.pdf.first-build"),
    )?;

    let nested = journey.root.join("nested-project");
    journey.success(&[
        "init",
        path(&nested)?,
        "--yes",
        "--engine",
        "pdflatex",
        "--entry",
        "paper/main.tex",
    ])?;
    journey.success(&["build", "--project", path(&nested)?, "--yes", "--json"])?;
    require_contains(&nested.join("texe.lock"), "\"root\": \"paper/main.tex\"")?;
    let nested_cached = journey.json(&["build", "--project", path(&nested)?, "--yes", "--json"])?;
    require(
        nested_cached["cached"] == true,
        "nested build was not cached",
    )?;
    append(&nested.join("paper/main.tex"), "\n% nested entry changed\n")?;
    let nested_edited = journey.json(&["build", "--project", path(&nested)?, "--yes", "--json"])?;
    require(
        nested_edited["cached"] == false && nested_edited["engine_passes"] != 0,
        "nested entry edit returned a stale cached artifact",
    )?;

    let basic = journey.root.join("basic-paper");
    journey.success(&[
        "init",
        path(&basic)?,
        "--yes",
        "--engine",
        "pdflatex",
        "--template",
        "basic",
        "--title",
        "Reliable Results",
        "--author",
        "Ada Researcher",
    ])?;
    let basic_report = journey.json(&["build", "--project", path(&basic)?, "--yes", "--json"])?;
    require(
        basic_report["bibliography_runs"] == 1,
        "basic starter did not run BibTeX",
    )?;
    nonempty(&basic.join("main.pdf"))?;
    nonempty(&basic.join("references.bib"))?;
    nonempty(&basic.join(".texe/build/output/main.bbl"))?;

    journey.reset_caches(&[&project])?;
    let frozen = journey.json(&[
        "build",
        "--project",
        path(&project)?,
        "--frozen",
        "--yes",
        "--json",
    ])?;
    require(
        frozen["convergence_rounds"] == 0,
        "frozen rebuild converged packages",
    )?;
    require(
        fs::read(journey.root.join("main.pdf.first-build"))? == fs::read(project.join("main.pdf"))?,
        "empty-cache frozen managed build was not byte-identical",
    )?;
    println!(
        "managed journey passed: install, lock, cache, edit, clean, nested entry, starter, deep \
         verification, and empty-cache frozen reproduction"
    );
    Ok(())
}

fn timing_history_path(root: &Path, project: &Path) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(TIMING_HISTORY_SCHEMA.as_bytes());
    hasher.update(project.as_os_str().as_encoded_bytes());
    root.join("data/texe/timings")
        .join(format!("{}.json", hex::encode(hasher.finalize())))
}

fn luatex(suite: &SuiteBinaries) -> Result<()> {
    let journey = Journey::new("luatex", suite)?;
    let project = journey.root.join("project");
    fs::create_dir_all(&project)?;
    copy_tree(&journey.repo.join("examples/managed-luatex"), &project)?;
    let first = journey.json(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    require(
        first["engine"] == "lualatex",
        "LuaLaTeX engine not reported",
    )?;
    for file in ["texe.lock", "main.pdf", "main.synctex.gz"] {
        nonempty(&project.join(file))?;
    }
    let lock = project.join("texe.lock");
    require_contains(&lock, "\"engine\": \"lualatex\"")?;
    require_contains(&lock, "\"provider\": \"luahbtex.")?;
    require_absent(&lock, "\"provider\": \"pdftex.")?;
    require_contains(&project.join(".texe/build/output/main.log"), "LuaHBTeX")?;
    require_no_host_fonts(&project)?;
    copy_file(
        &project.join("main.pdf"),
        &journey.root.join("main.pdf.first"),
    )?;
    copy_file(
        &project.join("main.synctex.gz"),
        &journey.root.join("main.synctex.gz.first"),
    )?;
    let cached = journey.json(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    require(
        cached["cached"] == true && cached["engine_passes"] == 0,
        "LuaLaTeX no-op build missed the cache",
    )?;
    let doctor = journey.json(&[
        "doctor",
        "--project",
        path(&project)?,
        "--verify-toolchain",
        "--json",
    ])?;
    require(
        doctor["toolchain_verification"] == "deep"
            && doctor["engine_version"]
                .as_str()
                .is_some_and(|version| version.contains("LuaHBTeX")),
        "LuaLaTeX deep verification report is incomplete",
    )?;
    journey.reset_caches(&[&project])?;
    let frozen = journey.json(&[
        "build",
        "--project",
        path(&project)?,
        "--frozen",
        "--yes",
        "--json",
    ])?;
    require(
        frozen["convergence_rounds"] == 0 && frozen["cached"] == false,
        "LuaLaTeX frozen rebuild used an invalid path",
    )?;
    require_no_host_fonts(&project)?;
    require_equal_files(
        &journey.root.join("main.pdf.first"),
        &project.join("main.pdf"),
        "LuaLaTeX PDF",
    )?;
    require_equal_files(
        &journey.root.join("main.synctex.gz.first"),
        &project.join("main.synctex.gz"),
        "LuaLaTeX SyncTeX",
    )?;
    println!("LuaLaTeX managed journey passed");
    Ok(())
}

fn common(suite: &SuiteBinaries) -> Result<()> {
    require(on_path("pdffonts"), "common journey requires pdffonts")?;
    let journey = Journey::new("common", suite)?;
    let project = journey.root.join("project");
    fs::create_dir_all(&project)?;
    copy_tree(&journey.repo.join("examples/managed-common"), &project)?;
    journey.success(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    for file in ["main.pdf", "main.synctex.gz"] {
        nonempty(&project.join(file))?;
        require(
            !project.join(".texe/build/output").join(file).exists(),
            format!("published {file} remained in the private output root"),
        )?;
    }
    let lock = project.join("texe.lock");
    for needle in [
        "\"provider\": \"amsfonts\"",
        "\"provider\": \"amsmath\"",
        "\"provider\": \"hyperref\"",
        "\"provider\": \"xcolor\"",
        "\"path\": \"commonreport.cls\"",
        "\"path\": \"projectnote.sty\"",
        "\"path\": \"sections/mathematics.tex\"",
        "\"resolved_path\": \"figures/box.mps\"",
    ] {
        require_contains(&lock, needle)?;
    }
    let log = project.join(".texe/build/output/main.log");
    require_absent(&log, "There were undefined references")?;
    require_absent(&log, "cannot open font map file")?;
    let fonts = crate::command::capture(Command::new("pdffonts").arg(project.join("main.pdf")))?;
    require(
        fonts.contains("Type 1") && !fonts.contains("Type 3"),
        "common PDF did not use vector Type 1 fonts",
    )?;
    copy_file(
        &project.join("main.pdf"),
        &journey.root.join("main.pdf.first"),
    )?;
    copy_file(
        &project.join("main.synctex.gz"),
        &journey.root.join("main.synctex.gz.first"),
    )?;
    journey.reset_caches(&[&project])?;
    let frozen = journey.json(&[
        "build",
        "--project",
        path(&project)?,
        "--frozen",
        "--yes",
        "--json",
    ])?;
    require(
        frozen["convergence_rounds"] == 0,
        "common frozen build converged",
    )?;
    require_equal_files(
        &journey.root.join("main.pdf.first"),
        &project.join("main.pdf"),
        "common PDF",
    )?;
    require_equal_files(
        &journey.root.join("main.synctex.gz.first"),
        &project.join("main.synctex.gz"),
        "common SyncTeX",
    )?;
    println!("common managed document journey passed");
    Ok(())
}

fn bibliography(suite: &SuiteBinaries) -> Result<()> {
    let journey = Journey::new("bibliography", suite)?;
    let bibtex = journey.root.join("bibtex");
    let biber = journey.root.join("biber");
    copy_tree(&journey.repo.join("examples/bibliography"), &bibtex)?;
    copy_tree(&journey.repo.join("examples/biber"), &biber)?;
    let bibtex_report = journey.json(&["build", "--project", path(&bibtex)?, "--yes", "--json"])?;
    require(
        bibtex_report["bibliography_runs"]
            .as_u64()
            .is_some_and(|runs| runs > 0),
        "BibTeX did not run",
    )?;
    require_contains(
        &bibtex.join(".texe/build/output/main.bbl"),
        "\\bibitem{knuth1984texbook}",
    )?;
    nonempty(&bibtex.join("main.pdf"))?;
    require(
        !journey.root.join("data/texe/components").exists(),
        "BibTeX eagerly installed the optional Biber component",
    )?;
    let biber_report = journey.json(&["build", "--project", path(&biber)?, "--yes", "--json"])?;
    require(
        biber_report["bibliography_runs"]
            .as_u64()
            .is_some_and(|runs| runs > 0),
        "Biber did not run",
    )?;
    require_contains(
        &biber.join(".texe/build/output/main.bbl"),
        "knuth1984texbook",
    )?;
    nonempty(&biber.join("main.pdf"))?;
    require(
        tree_has_file(&journey.root.join("data/texe/components"), |path| {
            path.file_name() == Some(executable_name("biber").as_os_str())
        })?,
        "Biber component executable was not installed",
    )?;
    if cfg!(target_os = "linux") {
        require(
            tree_has_file(&journey.root.join("data/texe/components"), |path| {
                path.file_name().is_some_and(|name| name == "libcrypt.so.1")
            })?,
            "Biber compatibility library was not installed",
        )?;
    }
    copy_file(
        &bibtex.join("main.pdf"),
        &journey.root.join("bibtex.pdf.first"),
    )?;
    copy_file(
        &biber.join("main.pdf"),
        &journey.root.join("biber.pdf.first"),
    )?;
    journey.reset_caches(&[&bibtex, &biber])?;
    let bibtex_frozen = journey.json(&[
        "build",
        "--project",
        path(&bibtex)?,
        "--frozen",
        "--yes",
        "--json",
    ])?;
    require(
        bibtex_frozen["bibliography_runs"]
            .as_u64()
            .is_some_and(|runs| runs > 0)
            && bibtex_frozen["convergence_rounds"] == 0,
        "frozen BibTeX rebuild did not run correctly",
    )?;
    let biber_frozen = journey.json(&[
        "build",
        "--project",
        path(&biber)?,
        "--frozen",
        "--yes",
        "--json",
    ])?;
    require(
        biber_frozen["bibliography_runs"]
            .as_u64()
            .is_some_and(|runs| runs > 0)
            && biber_frozen["convergence_rounds"] == 0,
        "frozen Biber rebuild did not run correctly",
    )?;
    require_equal_files(
        &journey.root.join("bibtex.pdf.first"),
        &bibtex.join("main.pdf"),
        "BibTeX PDF",
    )?;
    require_equal_files(
        &journey.root.join("biber.pdf.first"),
        &biber.join("main.pdf"),
        "Biber PDF",
    )?;
    println!("managed BibTeX and Biber journeys passed");
    Ok(())
}

fn index(suite: &SuiteBinaries) -> Result<()> {
    let journey = Journey::new("index", suite)?;
    let project = journey.root.join("project");
    copy_tree(&journey.repo.join("examples/index-glossary"), &project)?;
    let report = journey.json(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    require(
        report["index_runs"].as_u64().is_some_and(|runs| runs >= 3),
        "index/glossary build ran fewer than three index tools",
    )?;
    require_contains(&project.join(".texe/build/output/main.ind"), "automation")?;
    require_contains(&project.join(".texe/build/output/main.gls"), "typesetting")?;
    require_contains(
        &project.join(".texe/build/output/main.acr"),
        "glossentry{api}",
    )?;
    nonempty(&project.join("main.pdf"))?;
    require(
        tree_has_file(&journey.root.join("data/texe/toolchains"), |path| {
            path.file_name() == Some(executable_name("makeindex").as_os_str())
        })?,
        "managed runtime has no makeindex executable",
    )?;
    copy_file(
        &project.join("main.pdf"),
        &journey.root.join("main.pdf.first"),
    )?;
    journey.reset_caches(&[&project])?;
    let frozen = journey.json(&[
        "build",
        "--project",
        path(&project)?,
        "--frozen",
        "--yes",
        "--json",
    ])?;
    require(
        frozen["index_runs"].as_u64().is_some_and(|runs| runs >= 3)
            && frozen["convergence_rounds"] == 0,
        "frozen index/glossary rebuild did not run correctly",
    )?;
    require_equal_files(
        &journey.root.join("main.pdf.first"),
        &project.join("main.pdf"),
        "index/glossary PDF",
    )?;
    println!("managed index and glossary journey passed");
    Ok(())
}

fn local(suite: &SuiteBinaries) -> Result<()> {
    require(
        on_path("pdflatex") && on_path("kpsewhich"),
        "local journey requires pdflatex and kpsewhich",
    )?;
    let journey = Journey::new("local", suite)?;
    let project = journey.root.join("project");
    copy_tree(&journey.repo.join("examples/convergence"), &project)?;
    journey.success(&["doctor", "--project", path(&project)?])?;
    let output = journey.output(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    successful(&output)?;
    let first = json(&output)?;
    let events = String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["schema"] == "texe.build-progress/v1")
        .collect::<Vec<_>>();
    require(
        events
            .first()
            .is_some_and(|event| event["phase"] == "toolchain"),
        "JSON builds did not emit toolchain progress",
    )?;
    require(
        events.iter().any(|event| event["phase"] == "engine-final"),
        "JSON builds did not emit typesetting progress",
    )?;
    let history: Value =
        serde_json::from_slice(&fs::read(timing_history_path(&journey.root, &project))?)?;
    let phases = history["samples"]
        .as_array()
        .and_then(|samples| samples.last())
        .and_then(|sample| sample["phase_millis"].as_object())
        .ok_or_else(|| message("build timing phases absent"))?;
    let total: u64 = phases.values().filter_map(Value::as_u64).sum();
    require(
        first["duration_millis"]
            .as_u64()
            .is_some_and(|duration| duration >= total),
        "build duration omitted preparation phases",
    )?;
    require(first["cached"] == false, "system build was cached")?;
    require_contains(
        &project.join(".texe/state/pqty.lock"),
        "\"provider\": \"xcolor\"",
    )?;
    nonempty(&project.join("main.pdf"))?;
    copy_file(
        &project.join("main.pdf"),
        &journey.root.join("main.pdf.first"),
    )?;
    let second = journey.json(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    require(
        second["cached"] == false,
        "system provider used no-op cache",
    )?;
    require_equal_files(
        &journey.root.join("main.pdf.first"),
        &project.join("main.pdf"),
        "repeated system PDF",
    )?;
    append(&project.join("main.tex"), "\n% edit\n")?;
    let edited = journey.json(&["build", "--project", path(&project)?, "--yes", "--json"])?;
    require(edited["cached"] == false, "edited system build was cached")?;
    require(
        second["convergence_rounds"] == 0 && edited["convergence_rounds"] == 0,
        "warm system build repeated runtime convergence",
    )?;
    // Promoting previously indirect runtime files to explicit requirements can
    // change environment provenance once. Subsequent edits must stay warm.
    require(
        edited["engine_passes"] == 1,
        "warm edited system build repeated discovery",
    )?;
    let frozen = journey.json(&[
        "build",
        "--project",
        path(&project)?,
        "--frozen",
        "--force",
        "--yes",
        "--json",
    ])?;
    require(
        frozen["cached"] == false && frozen["convergence_rounds"] == 0,
        "forced frozen system rebuild did not run correctly",
    )?;
    // A warm environment must still discover dependencies introduced by an
    // edit, even when the source scanner cannot see the package command.
    let source = project.join("main.tex");
    fs::write(
        &source,
        read_text(&source)?.replace(
            "\\begin{document}",
            "\\csname usepackage\\endcsname{amsmath}\n\\begin{document}",
        ),
    )?;
    journey.json(&["build", "--project", path(&project)?, "--offline", "--json"])?;
    require_contains(
        &project.join(".texe/state/pqty.lock"),
        "\"provider\": \"amsmath\"",
    )?;
    local_failure_recovery(&journey, &project)?;
    println!(
        "system-provider journey passed: real PDF, runtime convergence, frozen reproduction, failed-publication preservation, and cache-write recovery"
    );
    Ok(())
}

fn local_failure_recovery(journey: &Journey, project: &Path) -> Result<()> {
    let source = project.join("main.tex");
    let original_source = read_text(&source)?;
    let previous_pdf = fs::read(project.join("main.pdf"))?;
    let previous_lock = fs::read(project.join("texe.lock"))?;
    let synctex = project.join("main.synctex.gz");
    let backup_synctex = project.join("previous.synctex.gz");
    if synctex.exists() {
        fs::rename(&synctex, &backup_synctex)?;
    }
    fs::create_dir(&synctex)?;
    fs::write(
        &source,
        original_source.replace("\\end{document}", "Changed output.\n\\end{document}"),
    )?;
    let failed = journey.output(&[
        "build",
        "--project",
        path(project)?,
        "--offline",
        "--force",
        "--yes",
        "--json",
    ])?;
    require(
        !failed.status.success(),
        "blocked SyncTeX destination did not fail publication",
    )?;
    require_schema(&failed, "texe.error/v1")?;
    require(
        fs::read(project.join("main.pdf"))? == previous_pdf
            && fs::read(project.join("texe.lock"))? == previous_lock,
        "publication failure replaced the previous PDF or lock",
    )?;
    fs::remove_dir(&synctex)?;
    if backup_synctex.exists() {
        fs::rename(&backup_synctex, &synctex)?;
    }
    fs::write(&source, original_source)?;
    let cache = project.join(".texe/build/build-state.json");
    if cache.exists() {
        fs::remove_file(&cache)?;
    }
    fs::create_dir(&cache)?;
    let recovered = journey.output(&[
        "build",
        "--project",
        path(project)?,
        "--offline",
        "--force",
        "--yes",
        "--json",
    ])?;
    successful(&recovered)?;
    require_schema(&recovered, "texe.build-report/v1")?;
    require(
        String::from_utf8_lossy(&recovered.stderr).contains("could not save build cache"),
        "cache write failure did not produce a warning",
    )?;
    require(
        fs::read(project.join("main.pdf"))? == previous_pdf,
        "recovered PDF differed from the previous successful build",
    )?;
    Ok(())
}

struct Journey {
    _scratch: ScratchDir,
    repo: PathBuf,
    root: PathBuf,
    bin: PathBuf,
    inherit_host_path: bool,
}

impl Journey {
    fn new(label: &str, suite: &SuiteBinaries) -> Result<Self> {
        let repo = repo_root()?;
        let scratch = ScratchDir::new(label)?;
        let root = scratch.path().to_path_buf();
        for directory in ["bin", "home", "cache", "data/texe", "tmp"] {
            fs::create_dir_all(root.join(directory))?;
        }
        let bin = root.join("bin");
        suite.install(&bin)?;
        Ok(Self {
            _scratch: scratch,
            repo,
            root,
            bin,
            inherit_host_path: label == "local",
        })
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(self.bin.join(executable_name("texe")));
        clean_environment(&mut command, &self.root, &self.bin);
        if self.inherit_host_path
            && let Some(host) = std::env::var_os("PATH")
            && let Ok(path) = std::env::join_paths(
                std::iter::once(self.bin.as_os_str().to_owned())
                    .chain(std::env::split_paths(&host).map(PathBuf::into_os_string)),
            )
        {
            command.env("PATH", path);
        }
        command.args(arguments);
        command
    }

    fn output(&self, arguments: &[&str]) -> Result<Output> {
        let started = Instant::now();
        let output = self.command(arguments).output()?;
        println!(
            "{:7.1} s  texe {}",
            started.elapsed().as_secs_f32(),
            arguments.join(" ")
        );
        Ok(output)
    }

    fn success(&self, arguments: &[&str]) -> Result<()> {
        successful(&self.output(arguments)?)
    }

    fn json(&self, arguments: &[&str]) -> Result<Value> {
        let output = self.output(arguments)?;
        successful(&output)?;
        json(&output)
    }

    fn reset_caches(&self, projects: &[&Path]) -> Result<()> {
        fs::rename(
            self.root.join("data/texe"),
            self.root.join("data/texe.first-build"),
        )?;
        fs::rename(self.root.join("cache"), self.root.join("cache.first-build"))?;
        for project in projects {
            fs::rename(project.join(".texe"), project.join(".texe.first-build"))?;
        }
        fs::create_dir_all(self.root.join("data/texe"))?;
        fs::create_dir_all(self.root.join("cache"))?;
        Ok(())
    }
}

fn source_date_epoch(lock: &Path) -> Result<u64> {
    let value: Value = serde_json::from_str(&read_text(lock)?)?;
    value["source_date_epoch"]
        .as_u64()
        .ok_or_else(|| message("texe.lock has no source_date_epoch"))
}

fn require_no_host_fonts(project: &Path) -> Result<()> {
    require(
        !tree_text_contains(
            &project.join(".texe/build"),
            &[
                "INPUT /etc/fonts",
                "INPUT /usr/share/fonts",
                "INPUT /usr/local/share/fonts",
            ],
        )?,
        "managed LuaLaTeX read host font configuration or files",
    )
}

fn require_equal_files(first: &Path, second: &Path, label: &str) -> Result<()> {
    require(
        fs::read(first)? == fs::read(second)?,
        format!("{label} was not byte-identical"),
    )
}

fn tree_has_file(root: &Path, predicate: impl Fn(&Path) -> bool) -> Result<bool> {
    if !root.exists() {
        return Ok(false);
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                pending.push(entry.path());
            } else if entry.file_type()?.is_file() && predicate(&entry.path()) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn tree_has_symlink(root: &Path) -> Result<bool> {
    if !root.exists() {
        return Ok(false);
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                return Ok(true);
            }
            if file_type.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(false)
}

fn tree_has_writable_file(root: &Path) -> Result<bool> {
    if !root.exists() {
        return Ok(false);
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                pending.push(entry.path());
            } else if entry.file_type()?.is_file()
                // texe writes the filename database itself.
                && entry.file_name() != "ls-R"
                && !entry.metadata()?.permissions().readonly()
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn tree_text_contains(root: &Path, needles: &[&str]) -> Result<bool> {
    if !root.exists() {
        return Ok(false);
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                pending.push(entry.path());
            } else if entry.file_type()?.is_file() {
                let bytes = fs::read(entry.path())?;
                let text = String::from_utf8_lossy(&bytes);
                if needles.iter().any(|needle| text.contains(needle)) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn successful(output: &Output) -> Result<()> {
    require(
        output.status.success(),
        format!(
            "texe failed with {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )?;
    match serde_json::from_slice::<Value>(&output.stdout) {
        Ok(report) => require_faithful_build(&report),
        Err(_) => Ok(()),
    }
}

fn json(output: &Output) -> Result<Value> {
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// The warning codes of a build whose PDF is not what the document asks for:
/// a language hyphenated with the wrong patterns or a substituted font.
const WRONG_OUTPUT_CODES: [&str; 2] = ["missing-hyphenation-patterns", "missing-font-definition"];

/// A verification run counts a successful build with a substituted language
/// or font as a failure: its exit code says nothing about the PDF.
fn require_faithful_build(report: &Value) -> Result<()> {
    if report["schema"] != "texe.build-report/v1" {
        return Ok(());
    }
    let wrong = report["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|warning| {
            warning["code"]
                .as_str()
                .is_some_and(|code| WRONG_OUTPUT_CODES.contains(&code))
        })
        .filter_map(|warning| warning["message"].as_str())
        .collect::<Vec<_>>();
    require(
        wrong.is_empty(),
        format!(
            "the build succeeded with a PDF that is not what the document asks for:\n{}",
            wrong.join("\n")
        ),
    )
}

fn require_schema(output: &Output, schema: &str) -> Result<()> {
    let report = json(output)?;
    require(
        report["schema"] == schema,
        format!("expected {schema}, got {}", report["schema"]),
    )
}

fn path(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| message(format!("non-UTF-8 path: {}", path.display())))
}

fn contains_extension(root: &Path, extension: &str) -> Result<bool> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                pending.push(entry.path());
            } else if entry.path().extension().and_then(|value| value.to_str()) == Some(extension) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) struct SuiteBinaries {
    texe: PathBuf,
    pqty: PathBuf,
    pqty_fls: PathBuf,
}

impl SuiteBinaries {
    pub(crate) fn from_directory(directory: &Path) -> Result<Self> {
        let binary = |name: &str| directory.join(executable_name(name));
        let suite = Self {
            texe: binary("texe"),
            pqty: binary("pqty"),
            pqty_fls: binary("pqty-fls"),
        };
        suite.validate()?;
        Ok(suite)
    }

    pub(crate) fn build(profile: &str) -> Result<Self> {
        let repo = repo_root()?;
        let pqty_repo = pqty::checkout()?;
        pqty::verify(Some(&pqty_repo))?;
        for (checkout, package) in [(&repo, "--package=texe"), (&pqty_repo, "--workspace")] {
            run(cargo().current_dir(checkout).args([
                "build",
                "--quiet",
                "--locked",
                "--profile",
                profile,
                package,
            ]))?;
        }
        let directory = if profile == "dev" { "debug" } else { profile };
        let texe_target = target_directory(&repo)?.join(directory);
        let pqty_target = target_directory(&pqty_repo)?.join(directory);
        let suite = Self {
            texe: texe_target.join(executable_name("texe")),
            pqty: pqty_target.join(executable_name("pqty")),
            pqty_fls: pqty_target.join(executable_name("pqty-fls")),
        };
        suite.validate()?;
        Ok(suite)
    }

    fn validate(&self) -> Result<()> {
        for path in [&self.texe, &self.pqty, &self.pqty_fls] {
            require(
                path.is_file(),
                format!("suite is missing {}", path.display()),
            )?;
        }
        Ok(())
    }

    pub(crate) fn install(&self, destination: &Path) -> Result<()> {
        copy_file(&self.texe, &destination.join(executable_name("texe")))?;
        copy_file(&self.pqty, &destination.join(executable_name("pqty")))?;
        copy_file(
            &self.pqty_fls,
            &destination.join(executable_name("pqty-fls")),
        )?;
        Ok(())
    }
}

fn target_directory(repo: &Path) -> Result<PathBuf> {
    let output = crate::command::output(cargo().current_dir(repo).args([
        "metadata",
        "--no-deps",
        "--format-version",
        "1",
    ]))?;
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    metadata["target_directory"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| message("cargo metadata did not report target_directory"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::require_faithful_build;

    #[test]
    fn a_build_with_a_substituted_language_or_font_fails_verification() {
        let report = |code: &str| {
            json!({
                "schema": "texe.build-report/v1",
                "diagnostics": [
                    {"code": "line-too-wide", "message": "a line sticks out"},
                    {"code": code, "message": "substituted"}
                ]
            })
        };
        assert!(require_faithful_build(&report("latex-warning")).is_ok());
        assert!(require_faithful_build(&report("missing-hyphenation-patterns")).is_err());
        assert!(require_faithful_build(&report("missing-font-definition")).is_err());
        // Other reports have no warnings to judge.
        assert!(require_faithful_build(&json!({"schema": "texe.doctor-report/v1"})).is_ok());
    }
}
