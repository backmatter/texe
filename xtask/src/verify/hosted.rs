//! Hosted builds under the Citet latex-worker's outer sandbox.
//!
//! Hosted-only paths (`TEXE_HOSTED=1 --protected`: shared package trees, the
//! shared format store, the shared Biber runtime) run in Citet's latex-worker
//! under an outer Landlock policy that grants nothing on `/`. A path that
//! works everywhere else can fail only there (texe #52 did), so this case runs
//! the worker's stages exactly as it invokes them, under the same policy
//! (`crate::worker_sandbox`) and environment:
//!
//! 1. `texe fetch --frozen` of a Paper whose environment has no shared tree yet;
//! 2. `texe build --protected --frozen --offline --force` of a biblatex/Biber
//!    Paper (format generation, the shared Biber runtime) and of a BibTeX Paper;
//! 3. both stages again in a fresh directory, reusing the tree and format;
//! 4. both stages of a Paper for Shipout.
//!
//! The locks come from an ordinary build outside the sandbox, as the Citet
//! server keeps them. Landlock V3 must be enforceable: in CI a runner that
//! cannot enforce it fails this case; elsewhere the case is skipped.
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime};

use serde_json::Value;

use super::{
    Journey, SuiteBinaries, files_named, json, path, shipout_example, successful, together,
};
use crate::command::{copy_file, copy_tree, nonempty, require, walk};
use crate::worker_sandbox::{self, Stage};
use crate::{Result, message};

pub(super) fn run(suite: &SuiteBinaries) -> Result<()> {
    if !worker_sandbox::enforceable() {
        let reason = "this kernel cannot fully enforce the worker's Landlock V3 policy";
        if std::env::var_os("CI").is_some() {
            return Err(message(format!(
                "{reason}; the hosted sandbox case must run in CI"
            )));
        }
        println!("skipping the hosted sandbox case: {reason}");
        return Ok(());
    }
    let journey = Journey::new("hosted", suite)?;
    let Journey {
        repo, root, bin, ..
    } = &journey;
    let home = root.join("data/texe");

    // The Citet server's locks: ordinary builds outside the sandbox.
    let warm = |paper: &str| root.join(format!("warm-{paper}"));
    together(&["biber", "bibliography", "registry"], |paper| {
        copy_tree(&repo.join("examples").join(paper), &warm(paper))?;
        journey.build(&warm(paper), &["--yes"])?;
        Ok(())
    })?;
    // Everything hosted builds share must be created under the sandbox.
    for shared in ["package-trees", "formats/by-inputs"] {
        require(
            !home.join(shared).exists(),
            format!("{shared} existed before the hosted builds"),
        )?;
    }
    require(
        files_named(&home.join("components"), ".texe-par-ready")?.is_empty(),
        "the Biber runtime was marked ready before the hosted builds",
    )?;

    let stage = |stage: Stage, job: &Path, arguments: &[&str]| -> Result<Value> {
        let command = std::iter::once(bin.join("texe").into_os_string())
            .chain(arguments.iter().map(OsString::from))
            .collect::<Vec<_>>();
        let mut launcher = worker_sandbox::command(stage, &home, job, bin, &command)?;
        worker_environment(&mut launcher, &home, job, bin);
        let output = launcher.output()?;
        successful(&output)
            .map_err(|error| message(format!("hosted {stage:?} in {}: {error}", job.display())))?;
        json(&output)
    };
    let job = |name: &str, paper: &str| -> Result<PathBuf> {
        let job = root.join("jobs").join(name);
        copy_tree(&repo.join("examples").join(paper), &job)?;
        fs::copy(warm(paper).join("texe.lock"), job.join("texe.lock"))?;
        Ok(job)
    };
    let hosted = |job: &Path| -> Result<Value> {
        let started = Instant::now();
        let project = path(job)?;
        stage(
            Stage::Fetch,
            job,
            &["fetch", "--project", project, "--frozen", "--json"],
        )?;
        let report = stage(
            Stage::Compile,
            job,
            &[
                "build",
                "--project",
                project,
                "--protected",
                "--frozen",
                "--offline",
                "--force",
                "--json",
            ],
        )?;
        nonempty(&job.join("main.pdf"))?;
        println!(
            "{:7.1} s  hosted fetch and build in {}",
            started.elapsed().as_secs_f32(),
            job.display()
        );
        Ok(report)
    };

    // 1–2. A new shared tree, format and Biber runtime, under the sandbox.
    let first = job("biber-first", "biber")?;
    let report = hosted(&first)?;
    require(
        report["bibliography_runs"].as_u64() > Some(0),
        "the hosted Biber build ran no bibliography processor",
    )?;
    let trees = files_named(&home.join("package-trees"), ".texe-tree-ready")?;
    require(trees.len() == 1, "the hosted fetch made no shared tree")?;
    require(
        !first.join(".texe/texmf/tex").exists(),
        "the hosted fetch copied packages into the Paper",
    )?;
    require(
        !files_named(&home.join("formats/by-inputs"), "inputs.json")?.is_empty(),
        "the hosted build shared no format",
    )?;
    let runtime = files_named(&home.join("components"), ".texe-par-ready")?;
    require(
        runtime.len() == 1,
        "the shared Biber runtime was not marked ready",
    )?;
    let runtime_marked = fs::metadata(&runtime[0])?.modified()?;

    let bibtex = job("bibtex", "bibliography")?;
    let report = hosted(&bibtex)?;
    require(
        report["bibliography_runs"].as_u64() > Some(0),
        "the hosted BibTeX build ran no bibliography processor",
    )?;

    // A lock with a package from outside TeX Live.
    hosted(&job("registry", "registry")?)?;

    // 3. A fresh directory reuses the tree, the format and the Biber runtime.
    let tree_count = files_named(&home.join("package-trees"), ".texe-tree-ready")?.len();
    let reuse = job("biber-reuse", "biber")?;
    hosted(&reuse)?;
    require(
        files_named(&home.join("package-trees"), ".texe-tree-ready")?.len() == tree_count,
        "a fresh directory with the same lock made another shared tree",
    )?;
    require(
        files_named(&reuse.join(".texe/build/formats"), "pdflatex.log")?.is_empty(),
        "a fresh directory regenerated a format it could reuse",
    )?;
    require(
        fs::metadata(&runtime[0])?.modified()? == runtime_marked,
        "the shared Biber runtime was unpacked again",
    )?;

    // Shipout, which runs inside texe itself.
    let locked = shipout_example(&journey, "biber")?;
    journey.build(&locked, &["--yes"])?;
    let paper = root.join("jobs/shipout");
    for file in ["main.tex", "references.bib", "texe.toml", "texe.lock"] {
        copy_file(&locked.join(file), &paper.join(file))?;
    }
    let report = hosted(&paper)?;
    require(
        report["engine"] == "shipout" && report["bibliography_runs"].as_u64() > Some(0),
        format!("the hosted build with Shipout ran no Biber: {report}"),
    )?;

    // No hosted build wrote into a shared tree after it was marked complete.
    for marker in files_named(&home.join("package-trees"), ".texe-tree-ready")? {
        let marked = fs::metadata(&marker)?.modified()?;
        let tree = marker.parent().expect("marker parent").join("texmf");
        require(
            newest(&tree)? <= marked,
            format!("{} changed after it was marked complete", tree.display()),
        )?;
    }
    println!("hosted builds passed under the latex-worker sandbox");
    Ok(())
}

/// The environment `runCommandWithOutput` gives a trusted texe stage.
fn worker_environment(command: &mut Command, home: &Path, job: &Path, bin: &Path) {
    let path = OsString::from(format!("{}:/usr/bin:/bin", bin.display()));
    command
        .env_clear()
        .env("PATH", path)
        .env("LANG", "C.UTF-8")
        .env("HOME", job)
        .env("TMPDIR", job)
        .env("TMP", job)
        .env("TEMP", job)
        .env("XDG_CACHE_HOME", job.join(".cache"))
        .env("TEXMFVAR", job.join(".texmf-var"))
        .env("TEXMFCACHE", job.join(".texmf-var"))
        .env("TEXMFCONFIG", job.join(".texmf-config"))
        .env("TEXMFHOME", job)
        .env("openin_any", "p")
        .env("openout_any", "p")
        .env("max_print_line", "1000")
        .env("TEXE_HOME", home)
        .env("TEXE_HOSTED", "1")
        .env("TEXE_COMPILER_TIMEOUT_SECONDS", "600");
}

/// The latest modification time of anything below `root`.
fn newest(root: &Path) -> Result<SystemTime> {
    let mut newest = fs::metadata(root)?.modified()?;
    for entry in walk(root)? {
        newest = newest.max(entry.metadata()?.modified()?);
    }
    Ok(newest)
}
