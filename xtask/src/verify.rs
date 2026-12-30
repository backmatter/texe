mod contracts;
#[cfg(target_os = "linux")]
mod hosted;

use std::ffi::OsStr;
use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::command::{
    ScratchDir, append, capture, cargo, clean_environment, copy_file, copy_tree, executable_name,
    nonempty, read_text, repo_root, require, require_absent, require_contains, run, walk,
};
use crate::{Result, VerifyCase, message, pqty};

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
    for selected in [
        VerifyCase::Contracts,
        VerifyCase::Managed,
        VerifyCase::Luatex,
        VerifyCase::Common,
        VerifyCase::Bibliography,
        VerifyCase::Index,
        #[cfg(target_os = "linux")]
        VerifyCase::Hosted,
    ] {
        println!("== {selected}");
        case(selected, &suite)?;
    }
    Ok(())
}

pub(crate) fn cases(selected: &[VerifyCase], suite_bin: Option<&Path>) -> Result<()> {
    let suite = match suite_bin {
        Some(directory) => SuiteBinaries::from_directory(directory)?,
        None => SuiteBinaries::build("dev")?,
    };
    together(selected, |selected| case(selected, &suite))
}

/// Runs independent parts at the same time and reports every one that failed.
fn together<T: Copy + Display + Send>(
    parts: &[T],
    run: impl Fn(T) -> Result<()> + Sync,
) -> Result<()> {
    let failures = std::thread::scope(|scope| {
        let running = parts
            .iter()
            .map(|&part| {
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

fn case(selected: VerifyCase, suite: &SuiteBinaries) -> Result<()> {
    match selected {
        VerifyCase::Contracts => contracts::run(suite),
        VerifyCase::Platform => platform(suite),
        VerifyCase::Managed => managed(suite),
        VerifyCase::Luatex => luatex(suite),
        VerifyCase::Common => common(suite),
        VerifyCase::Bibliography => bibliography(suite),
        VerifyCase::Index => index(suite),
        VerifyCase::Local => local(suite),
        #[cfg(target_os = "linux")]
        VerifyCase::Hosted => hosted::run(suite),
        #[cfg(not(target_os = "linux"))]
        VerifyCase::Hosted => Err(message("the hosted sandbox case needs Linux Landlock")),
    }
}

/// Every part starts from an empty home and cache of its own.
fn platform(suite: &SuiteBinaries) -> Result<()> {
    together(
        &[
            "Shipout",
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
                "Shipout" => shipout(&journey),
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
        "platform journey passed: Shipout, both templates and engines, Biber, Unicode paths, offline \
         behavior, suite compatibility, byte-identical empty-cache frozen reproduction, \
         locked hyphenation patterns and font definitions, LuaLaTeX math fonts, and a \
         package from the pqty registry"
    );
    Ok(())
}

/// Papers with everything that Shipout leaves to others: a program for the
/// bibliography, a package from outside TeX Live, and Unicode fonts.
fn shipout(journey: &Journey) -> Result<()> {
    let unicode = journey.root.join("shipout unicode");
    fs::create_dir_all(&unicode)?;
    fs::write(
        unicode.join("texe.toml"),
        "schema = \"texe.project/v1\"\n\n[project]\nentry = \"main.tex\"\n\n[toolchain]\nengine = \"shipout\"\n",
    )?;
    fs::write(
        unicode.join("main.tex"),
        "\\documentclass{article}\n\\usepackage{unicode-math}\n\\setmainfont{TeX Gyre Termes}\n\
         \\begin{document}\nΑθήνα and $∫ α² dα$.\n\\end{document}\n",
    )?;
    let papers = [
        shipout_example(journey, "biber")?,
        shipout_example(journey, "registry")?,
        unicode,
    ];
    for paper in &papers {
        let report = journey.build(paper, &["--yes"])?;
        require(
            report["engine"] == "shipout",
            format!("this is not Shipout: {report}"),
        )?;
        let again = journey.build(paper, &["--frozen", "--offline"])?;
        require(
            again["cached"] == true,
            format!("nothing has changed: {again}"),
        )?;
        keep_first(paper, &["main.pdf"])?;
    }
    require_contains(&papers[1].join("texe.lock"), "\"provider\": \"tmlr\"")?;
    let papers = papers.each_ref().map(PathBuf::as_path);
    let reports = journey.reproduce(&papers, &["main.pdf"])?;
    require(
        reports[0]["bibliography_runs"] == 1,
        "Biber did not run exactly once",
    )
}

/// An example of another engine as a paper for Shipout.
fn shipout_example(journey: &Journey, name: &str) -> Result<PathBuf> {
    let paper = journey.root.join(format!("shipout {name}"));
    copy_tree(&journey.repo.join("examples").join(name), &paper)?;
    let manifest = paper.join("texe.toml");
    let text = read_text(&manifest)?;
    let engine = |line: &&str| line.starts_with("engine = ");
    let old = (text.lines().find(engine)).ok_or_else(|| message("no engine in the example"))?;
    fs::write(&manifest, text.replace(old, "engine = \"shipout\""))?;
    Ok(paper)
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
    // The paper names pdfLaTeX in a comment.
    journey.success(&[
        "adopt",
        path(&pilot)?,
        "--engine=shipout",
        "--yes",
        "--no-editor",
        "--no-build",
    ])?;
    let build = journey.build(&pilot, &["--yes", "--strict"])?;
    // Shipout makes the bibliography itself.
    require(
        build["engine"] == "shipout" && build["warning_count"] == 0,
        format!("the pilot was not built without a warning: {build}"),
    )?;
    require(
        fs::read(pilot.join("main.txss"))? == original_session,
        "adoption changed TeXstudio session",
    )?;
    nonempty(&pilot.join("main.pdf"))?;
    journey.build(&pilot, &["--frozen", "--offline", "--force"])?;
    Ok(())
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
    let first = journey.build(&empty, &["--yes"])?;
    require_schema(&first, "texe.build-report/v1")?;
    nonempty(&empty.join("main.pdf"))?;
    keep_first(&empty, &["main.pdf"])?;
    journey.build(&empty, &["--offline", "--force", "--yes"])?;
    nonempty(&empty.join("main.pdf"))?;
    journey.reproduce(&[&empty], &["main.pdf"])?;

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
        !has_partial_download(&offline_root)?,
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
    let first = journey.build(&basic, &["--yes"])?;
    require_schema(&first, "texe.build-report/v1")?;
    nonempty(&basic.join("main.pdf"))?;
    nonempty(&basic.join("references.bib"))?;
    keep_first(&basic, &["main.pdf"])?;
    journey.reproduce(&[&basic], &["main.pdf"])?;
    let doctor = journey.json(&[
        "doctor",
        "--project",
        path(&basic)?,
        "--verify-toolchain",
        "--json",
    ])?;
    require_schema(&doctor, "texe.doctor-report/v1")
}

fn biber(journey: &Journey) -> Result<()> {
    let biber = journey.root.join("Biber References");
    copy_tree(&journey.repo.join("examples/biber"), &biber)?;
    let report = journey.build(&biber, &["--yes"])?;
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
    journey.build(&german, &["--yes"])?;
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
    journey.build(&german, &["--frozen", "--offline", "--force", "--strict"])?;
    require(fs::read(&lock)? == locked, "frozen build changed texe.lock")
}

/// A lock from before the font family was selected cannot gain its package
/// under `--frozen`: the build says so instead of passing quietly.
fn missing_font(journey: &Journey) -> Result<()> {
    let plain = journey.root.join("Plain paper");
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
    journey.build(&plain, &["--yes"])?;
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
    journey.build(&plain, &["--yes", "--strict"])?;
    require_contains(&plain.join("texe.lock"), "\"provider\": \"psnfss\"")
}

/// A paper with a style that TeX Live does not have builds without any setup,
/// and stays with the locked release.
fn registry_package(journey: &Journey) -> Result<()> {
    let paper = journey.root.join("Registry paper");
    copy_tree(&journey.repo.join("examples/registry"), &paper)?;
    journey.build(&paper, &["--yes"])?;
    let lock = paper.join("texe.lock");
    require_contains(&lock, "\"pqty.lock/v2\"")?;
    require_contains(&lock, "\"provider\": \"tmlr\"")?;
    let locked = fs::read(&lock)?;
    fs::remove_dir_all(paper.join(".texe"))?;
    journey.build(&paper, &["--frozen", "--offline"])?;
    require(fs::read(&lock)? == locked, "frozen build changed texe.lock")?;

    // An ordinary build after an edit asks for the same release again.
    let source = paper.join("main.tex");
    fs::write(
        &source,
        read_text(&source)?.replace("The end.", "The very end."),
    )?;
    journey.build(&paper, &["--offline"])?;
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
    journey.build(&project, &["--yes"])?;
    nonempty(&project.join("main.pdf"))?;
    let log = project.join(".texe/build/output/main.log");
    require_absent(&log, "not loadable")?;
    require_absent(&log, "(type 3)")?;
    require_contains(&project.join("texe.lock"), "\"provider\": \"amsfonts\"")?;
    journey.build(&project, &["--frozen", "--offline", "--force", "--strict"])?;
    require_absent(&log, "(type 3)")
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
        walk(&journey.root.join("data/texe/pqty/store/manifests"))?
            .iter()
            .any(|entry| entry.path().is_file()),
        "shared pqty store has no manifest",
    )?;
    require_contains(&project.join("texe.lock"), "\"source_date_epoch\"")?;

    let cached = journey.build(&project, &["--yes"])?;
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
    for entry in walk(&project.join(".texe/texmf"))? {
        let metadata = entry.metadata()?;
        // texe writes the filename database itself.
        let read_only = metadata.permissions().readonly() || entry.file_name() == "ls-R";
        require(
            !metadata.is_symlink() && (metadata.is_dir() || read_only),
            format!(
                "copy-mode TEXMF contains a symlink or a writable package file: {}",
                entry.path().display()
            ),
        )?;
    }

    append(&source, "\n% body edit\n")?;
    let edited = journey.build(&project, &["--yes"])?;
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
    let rebuilt = journey.build(&project, &["--yes"])?;
    require(rebuilt["cached"] == false, "clean rebuild was cached")?;
    keep_first(&project, &["main.pdf"])?;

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
    journey.build(&nested, &["--yes"])?;
    require_contains(&nested.join("texe.lock"), "\"root\": \"paper/main.tex\"")?;
    let nested_cached = journey.build(&nested, &["--yes"])?;
    require(
        nested_cached["cached"] == true,
        "nested build was not cached",
    )?;
    append(&nested.join("paper/main.tex"), "\n% nested entry changed\n")?;
    let nested_edited = journey.build(&nested, &["--yes"])?;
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
    let basic_report = journey.build(&basic, &["--yes"])?;
    require(
        basic_report["bibliography_runs"] == 1,
        "basic starter did not run BibTeX",
    )?;
    nonempty(&basic.join("main.pdf"))?;
    nonempty(&basic.join("references.bib"))?;
    nonempty(&basic.join(".texe/build/output/main.bbl"))?;

    journey.reproduce(&[&project], &["main.pdf"])?;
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
    copy_tree(&journey.repo.join("examples/managed-luatex"), &project)?;
    let first = journey.build(&project, &["--yes"])?;
    require(
        first["engine"] == "lualatex",
        "LuaLaTeX engine not reported",
    )?;
    let artifacts = ["main.pdf", "main.synctex.gz"];
    for file in ["texe.lock", "main.pdf", "main.synctex.gz"] {
        nonempty(&project.join(file))?;
    }
    let lock = project.join("texe.lock");
    require_contains(&lock, "\"engine\": \"lualatex\"")?;
    require_contains(&lock, "\"provider\": \"luahbtex.")?;
    require_absent(&lock, "\"provider\": \"pdftex.")?;
    require_contains(&project.join(".texe/build/output/main.log"), "LuaHBTeX")?;
    require_no_host_fonts(&project)?;
    keep_first(&project, &artifacts)?;
    let cached = journey.build(&project, &["--yes"])?;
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
    journey.reproduce(&[&project], &artifacts)?;
    require_no_host_fonts(&project)?;
    println!("LuaLaTeX managed journey passed");
    Ok(())
}

fn common(suite: &SuiteBinaries) -> Result<()> {
    capture(Command::new("pdffonts").arg("-v"))?;
    let journey = Journey::new("common", suite)?;
    let project = journey.root.join("project");
    copy_tree(&journey.repo.join("examples/managed-common"), &project)?;
    journey.build(&project, &["--yes"])?;
    let artifacts = ["main.pdf", "main.synctex.gz"];
    for file in artifacts {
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
    let fonts = capture(Command::new("pdffonts").arg(project.join("main.pdf")))?;
    require(
        fonts.contains("Type 1") && !fonts.contains("Type 3"),
        "common PDF did not use vector Type 1 fonts",
    )?;
    keep_first(&project, &artifacts)?;
    journey.reproduce(&[&project], &artifacts)?;
    println!("common managed document journey passed");
    Ok(())
}

fn bibliography(suite: &SuiteBinaries) -> Result<()> {
    let journey = Journey::new("bibliography", suite)?;
    let bibtex = journey.root.join("bibtex");
    let biber = journey.root.join("biber");
    copy_tree(&journey.repo.join("examples/bibliography"), &bibtex)?;
    copy_tree(&journey.repo.join("examples/biber"), &biber)?;
    let bibtex_report = journey.build(&bibtex, &["--yes"])?;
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
    let components = journey.root.join("data/texe/components");
    require(
        !components.exists(),
        "BibTeX eagerly installed the optional Biber component",
    )?;
    let biber_report = journey.build(&biber, &["--yes"])?;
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
        !files_named(&components, executable_name("biber"))?.is_empty(),
        "Biber component executable was not installed",
    )?;
    if cfg!(target_os = "linux") {
        require(
            !files_named(&components, "libcrypt.so.1")?.is_empty(),
            "Biber compatibility library was not installed",
        )?;
    }
    for project in [&bibtex, &biber] {
        keep_first(project, &["main.pdf"])?;
    }
    for frozen in journey.reproduce(&[&bibtex, &biber], &["main.pdf"])? {
        require(
            frozen["bibliography_runs"]
                .as_u64()
                .is_some_and(|runs| runs > 0),
            format!("frozen rebuild did not run its bibliography processor: {frozen}"),
        )?;
    }
    println!("managed BibTeX and Biber journeys passed");
    Ok(())
}

fn index(suite: &SuiteBinaries) -> Result<()> {
    let journey = Journey::new("index", suite)?;
    let project = journey.root.join("project");
    copy_tree(&journey.repo.join("examples/index-glossary"), &project)?;
    let report = journey.build(&project, &["--yes"])?;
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
        !files_named(
            &journey.root.join("data/texe/toolchains"),
            executable_name("makeindex"),
        )?
        .is_empty(),
        "managed runtime has no makeindex executable",
    )?;
    keep_first(&project, &["main.pdf"])?;
    for frozen in journey.reproduce(&[&project], &["main.pdf"])? {
        require(
            frozen["index_runs"].as_u64().is_some_and(|runs| runs >= 3),
            "frozen index/glossary rebuild ran fewer than three index tools",
        )?;
    }
    println!("managed index and glossary journey passed");
    Ok(())
}

fn local(suite: &SuiteBinaries) -> Result<()> {
    for tool in ["pdflatex", "kpsewhich"] {
        capture(Command::new(tool).arg("--version"))?;
    }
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
    keep_first(&project, &["main.pdf"])?;
    let second = journey.build(&project, &["--yes"])?;
    require(
        second["cached"] == false,
        "system provider used no-op cache",
    )?;
    require_same_as_first(&project, &["main.pdf"])?;
    append(&project.join("main.tex"), "\n% edit\n")?;
    let edited = journey.build(&project, &["--yes"])?;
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
    let frozen = journey.build(&project, &["--frozen", "--force", "--yes"])?;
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
    journey.build(&project, &["--offline"])?;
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
    require_schema(&json(&failed)?, "texe.error/v1")?;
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
    require_schema(&json(&recovered)?, "texe.build-report/v1")?;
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

    /// The JSON report of a successful `texe build`.
    fn build(&self, project: &Path, flags: &[&str]) -> Result<Value> {
        let mut arguments = vec!["build", "--project", path(project)?, "--json"];
        arguments.extend(flags);
        self.json(&arguments)
    }

    /// Builds each project again from its lock alone, with every cache empty,
    /// and requires the artifacts that `keep_first` kept.
    fn reproduce(&self, projects: &[&Path], artifacts: &[&str]) -> Result<Vec<Value>> {
        self.reset_caches(projects)?;
        projects
            .iter()
            .map(|project| {
                let report = self.build(project, &["--frozen", "--yes"])?;
                require(
                    report["cached"] == false && report["convergence_rounds"] == 0,
                    format!("frozen rebuild was cached or converged packages: {report}"),
                )?;
                require_same_as_first(project, artifacts)?;
                Ok(report)
            })
            .collect()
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
    for entry in walk(&project.join(".texe/build"))? {
        if !entry.file_type()?.is_file() {
            continue;
        }
        let bytes = fs::read(entry.path())?;
        let text = String::from_utf8_lossy(&bytes);
        for fonts in ["/etc/fonts", "/usr/share/fonts", "/usr/local/share/fonts"] {
            require(
                !text.contains(&format!("INPUT {fonts}")),
                format!(
                    "managed LuaLaTeX read {fonts}, as {} says",
                    entry.path().display()
                ),
            )?;
        }
    }
    Ok(())
}

fn first_build(project: &Path, artifact: &str) -> PathBuf {
    project.join(format!("{artifact}.first-build"))
}

/// Copies the artifacts of a first build, for `require_same_as_first`.
fn keep_first(project: &Path, artifacts: &[&str]) -> Result<()> {
    for artifact in artifacts {
        copy_file(&project.join(artifact), &first_build(project, artifact))?;
    }
    Ok(())
}

fn require_same_as_first(project: &Path, artifacts: &[&str]) -> Result<()> {
    for artifact in artifacts {
        let rebuilt = project.join(artifact);
        require(
            fs::read(&rebuilt)? == fs::read(first_build(project, artifact))?,
            format!("{} was not byte-identical", rebuilt.display()),
        )?;
    }
    Ok(())
}

/// The files with this name below `root`; none when it is absent.
fn files_named(root: &Path, name: impl AsRef<OsStr>) -> Result<Vec<PathBuf>> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut files = walk(root)?
        .iter()
        .map(fs::DirEntry::path)
        .filter(|path| path.file_name() == Some(name.as_ref()) && path.is_file())
        .collect::<Vec<_>>();
    files.sort();
    Ok(files)
}

fn has_partial_download(root: &Path) -> Result<bool> {
    Ok(walk(root)?.iter().any(|entry| {
        entry
            .path()
            .extension()
            .is_some_and(|value| value == "part")
    }))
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

fn require_schema(report: &Value, schema: &str) -> Result<()> {
    require(
        report["schema"] == schema,
        format!("expected {schema}, got {}", report["schema"]),
    )
}

fn path(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| message(format!("non-UTF-8 path: {}", path.display())))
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
        let pqty_repo = pqty::verify(None)?;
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
        for (name, source) in [
            ("texe", &self.texe),
            ("pqty", &self.pqty),
            ("pqty-fls", &self.pqty_fls),
        ] {
            let program = destination.join(executable_name(name));
            copy_file(source, &program)?;
            // A program that another thread starts during the copy has it open for
            // writing, until it becomes that program.
            while Command::new(&program)
                .arg("--version")
                .output()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::ExecutableFileBusy)
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        Ok(())
    }
}

fn target_directory(repo: &Path) -> Result<PathBuf> {
    let output = capture(cargo().current_dir(repo).args([
        "metadata",
        "--no-deps",
        "--format-version",
        "1",
    ]))?;
    let metadata: Value = serde_json::from_str(&output)?;
    metadata["target_directory"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| message("cargo metadata did not report target_directory"))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::{require_faithful_build, require_no_host_fonts};
    use crate::command::ScratchDir;

    #[test]
    fn the_host_font_check_needs_a_build_and_reads_all_of_it() {
        let project = ScratchDir::new("host-fonts").unwrap();
        assert!(require_no_host_fonts(project.path()).is_err());
        let output = project.path().join(".texe/build/output");
        fs::create_dir_all(&output).unwrap();
        let recorder = output.join("main.fls");
        fs::write(&recorder, "INPUT main.tex\n").unwrap();
        assert!(require_no_host_fonts(project.path()).is_ok());
        fs::write(&recorder, "INPUT /usr/share/fonts/a.otf\n").unwrap();
        assert!(require_no_host_fonts(project.path()).is_err());
    }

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
