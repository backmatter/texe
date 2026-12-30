use std::path::{Path, PathBuf};

use crate::app::doctor::confirm_first_download;
use crate::app::output::{human_count, print_json};
use crate::app::project::{load_project, resolve_components, verification_policy};
use crate::build::{self, BuildOptions, build_project};
use crate::diagnostics::{Sources, Style, render_all};
use crate::progress::{self, PhaseKind, Progress, ProgressLayout};
use crate::{TexeError, state, ux};

pub(super) fn run_build(
    project: Option<&Path>,
    options: BuildOptions,
    verify_toolchain: bool,
    presentation: ux::Presentation,
    accept_downloads: bool,
) -> Result<(), TexeError> {
    run_build_in_flow(
        project,
        options,
        verify_toolchain,
        presentation,
        accept_downloads,
        false,
    )
}

pub(super) struct BuildOutcome {
    pub(super) root: PathBuf,
    pub(super) entry: PathBuf,
    pub(super) report: build::BuildReport,
    pub(super) progress: Progress,
}

pub(super) fn run_build_in_flow(
    project: Option<&Path>,
    options: BuildOptions,
    verify_toolchain: bool,
    presentation: ux::Presentation,
    accept_downloads: bool,
    embedded: bool,
) -> Result<(), TexeError> {
    let outcome = execute_build(
        project,
        options,
        verify_toolchain,
        presentation,
        accept_downloads,
        embedded,
    )?;
    if options.strict
        && let Some(error) = wrong_output_error(&outcome.report)
    {
        // The error carries the findings; a JSON caller gets one document.
        if !presentation.json {
            present_build_report(&outcome, presentation)?;
        }
        return Err(error);
    }
    present_build_report(&outcome, presentation)
}

/// The `--strict` failure for a build whose PDF is not what the document
/// asks for. The PDF is still published: the caller decides what it is worth.
fn wrong_output_error(report: &build::BuildReport) -> Option<TexeError> {
    let found = report
        .diagnostics
        .iter()
        .filter(|warning| build::fidelity::is_wrong_output(warning))
        .map(|warning| format!("{}: {}", warning.code, warning.message))
        .collect::<Vec<_>>();
    (!found.is_empty()).then(|| TexeError::Stage {
        message: format!(
            "{} was built, but it is not what the document asks for\n  {}",
            report.artifact.display(),
            found.join("\n  ")
        ),
        action: "build without `--frozen` and `--offline` so texe can add what is missing to \
                 texe.lock, or drop `--strict` to accept the PDF"
            .to_string(),
    })
}

pub(super) fn execute_build(
    project: Option<&Path>,
    mut options: BuildOptions,
    verify_toolchain: bool,
    presentation: ux::Presentation,
    accept_downloads: bool,
    embedded: bool,
) -> Result<BuildOutcome, TexeError> {
    let started = std::time::Instant::now();
    let _protection = build::process::ProtectionScope::enter(options.protected);
    let initial = load_project(project)?;
    if options.protected {
        // Validate source/derived separation before even the project lock mkdir.
        build::protected_manifest(&initial.root, &initial.manifest)?;
    }
    crate::build::generated::private_directory(&initial.root, Path::new(".texe/project"))?;
    let _project_guard = crate::guard::BuildGuard::acquire(&initial.root.join(".texe/project"))?;
    let mut context = load_project(Some(&initial.root))?;
    if options.protected {
        context.manifest = build::protected_manifest(&context.root, &context.manifest)?;
    }
    if options.presentation && context.manifest.toolchain.engine != "shipout" {
        // An editor asks for slides without knowing the engine, and shows the PDF
        // of a paper without them.
        options.presentation = false;
        if !options.while_writing {
            return Err(TexeError::Usage(format!(
                "`--presentation` does not work with the engine `{}`",
                context.manifest.toolchain.engine
            )));
        }
    }
    let build_root = context.root.join(&context.manifest.project.build_dir);
    confirm_first_download(
        &context,
        &build_root,
        options.offline,
        accept_downloads,
        true,
        presentation,
    )?;
    let progress = Progress::new(
        progress::history_path(&context.root)?,
        &context.manifest.toolchain.engine,
        options.frozen,
        context.manifest.toolchain.max_passes,
        !presentation.quiet,
        presentation.verbose,
        if embedded {
            ProgressLayout::Embedded
        } else {
            ProgressLayout::Standalone
        },
    )
    .with_machine_output(presentation.json);
    progress.begin(state::read(&build_root.join(state::STATE_NAME)).is_some());
    build::announce_configuration_warnings(&context.manifest, &progress);
    let build_result = (|| {
        let provider = &context.manifest.toolchain.provider;
        let (toolchain, tools) = progress.phase(
            PhaseKind::Toolchain,
            format!("preparing {provider} toolchain and build tools"),
            || {
                resolve_components(
                    &context,
                    verification_policy(verify_toolchain),
                    options.offline,
                )
            },
        )?;
        build_project(
            &context.root,
            &context.manifest,
            &toolchain,
            &tools,
            options,
            progress.clone(),
        )
    })();
    let report = match build_result {
        Ok(mut report) => {
            report.duration_millis =
                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            if report.cached {
                progress.complete(&format!(
                    "PDF is up to date · {}",
                    report.artifact.display()
                ));
            } else {
                progress.complete(&format!(
                    "Built {} in {} · {}",
                    report.artifact.display(),
                    progress::format_duration(std::time::Duration::from_millis(
                        report.duration_millis
                    )),
                    warning_summary(report.warning_count)
                ));
            }
            report
        }
        Err(error) => {
            progress.fail("Build stopped");
            return Err(error);
        }
    };
    Ok(BuildOutcome {
        root: context.root,
        entry: context.manifest.project.entry,
        report,
        progress,
    })
}

pub(super) fn present_build_report(
    outcome: &BuildOutcome,
    presentation: ux::Presentation,
) -> Result<(), TexeError> {
    let report = &outcome.report;
    if presentation.json {
        return print_json(report);
    }
    if presentation.quiet {
        return Ok(());
    }
    // What makes the PDF wrong is never among "3 more warnings".
    let list = report.diagnostics.iter().cloned();
    let (wrong_output, diagnostics): (Vec<_>, Vec<_>) =
        list.partition(build::fidelity::is_wrong_output);
    let wrong_output = wrong_output.iter().map(|warning| {
        let help = warning.help.as_deref().unwrap_or_default();
        format!("WRONG OUTPUT: {}\n  help: {help}", warning.message)
    });
    let sources = Sources::read(&outcome.root, &diagnostics);
    let render = |style| render_all(&diagnostics, &sources, style, presentation.verbose);
    if outcome.progress.is_live() {
        // The line about the PDF is there already.
        eprintln!();
        for warning in wrong_output {
            eprintln!("{warning}\n");
        }
        eprint!("{}", render(Style::stderr()));
        return Ok(());
    }
    print!("{}", render(Style::stdout()));
    if report.cached {
        println!("checked {}", outcome.entry.display());
        println!(
            "{} is up to date; no project files changed",
            report.artifact.display()
        );
    } else {
        println!(
            "built {} in {}",
            report.artifact.display(),
            progress::format_duration(std::time::Duration::from_millis(report.duration_millis))
        );
        println!(
            "{}, {}, {}, {}",
            human_count(report.engine_passes, "engine pass", "engine passes"),
            human_count(
                report.bibliography_runs,
                "bibliography run",
                "bibliography runs"
            ),
            human_count(report.index_runs, "index run", "index runs"),
            human_count(
                report.convergence_rounds,
                "package convergence round",
                "package convergence rounds"
            ),
        );
        println!("{}", warning_summary(report.warning_count));
    }
    for warning in wrong_output {
        println!("{warning}");
    }
    if presentation.verbose && !report.cached {
        println!("package environment: {}", report.environment_fingerprint);
    }
    Ok(())
}

fn warning_summary(count: usize) -> String {
    match count {
        0 => "no warnings".to_string(),
        1 => "1 warning".to_string(),
        count => format!("{count} warnings"),
    }
}

pub(super) fn run_fetch(
    project: Option<&Path>,
    frozen: bool,
    offline: bool,
    presentation: ux::Presentation,
) -> Result<(), TexeError> {
    // Nobody has asked to run the programs of this paper.
    let _protection = build::process::ProtectionScope::enter(true);
    let mut context = load_project(project)?;
    if std::env::var_os("TEXE_HOSTED").is_some() {
        context.manifest = build::protected_manifest(&context.root, &context.manifest)?;
    }
    let root = &context.root;
    if !root.join(crate::lockfile::LOCK_NAME).is_file() {
        return Err(TexeError::Build(
            "texe fetch requires texe.lock; run `texe build` to resolve the Paper first".into(),
        ));
    }
    crate::build::generated::private_directory(root, Path::new(".texe/project"))?;
    let _guard = crate::guard::BuildGuard::acquire(&root.join(".texe/project"))?;
    let original_lock = crate::build::generated::read(
        root,
        root,
        &root.join(crate::lockfile::LOCK_NAME),
        crate::build::generated::MAX_METADATA,
    )?;
    let (toolchain, tools) = resolve_components(&context, verification_policy(true), offline)?;
    let progress = Progress::new(
        progress::history_path(root)?,
        &context.manifest.toolchain.engine,
        true,
        context.manifest.toolchain.max_passes,
        !presentation.quiet,
        presentation.verbose,
        ProgressLayout::Standalone,
    )
    .with_machine_output(presentation.json);
    let lock = root.join(&context.manifest.packages.lock);
    let shipout = toolchain.engine == "shipout";
    if !shipout {
        crate::lockfile::restore_package_lock(root, &lock, &toolchain.identity, frozen)?;
    }
    if shipout {
        build::fetch_for_shipout(
            root,
            &context.manifest,
            &toolchain,
            &tools,
            frozen,
            progress,
        )?;
    } else if build::shared_tree::enabled(root, &context.manifest) {
        // Hosted Papers build against the environment's shared tree.
        let build_root = root.join(&context.manifest.project.build_dir);
        crate::build::generated::private_directory(root, &context.manifest.project.build_dir)?;
        let environment = tools.environment(root, &lock, &build_root.join("pqty.env.json"))?;
        build::shared_tree::ensure(&tools, root, &toolchain, &lock, &environment, &progress)?;
    } else {
        tools.install(
            root,
            &context.manifest,
            &toolchain,
            &lock,
            &root.join(&context.manifest.packages.texmf),
            &progress,
        )?;
    }
    let package_bytes =
        crate::build::generated::read_local(&lock, crate::build::generated::MAX_METADATA)?;
    let packages: serde_json::Value =
        serde_json::from_slice(&package_bytes).map_err(|source| TexeError::Json {
            path: lock.clone(),
            source,
        })?;
    if let Some(runtime) = &toolchain.managed
        && packages["closure"].as_array().is_some_and(|closure| {
            closure
                .iter()
                .any(|package| package["provider"] == "biblatex")
        })
    {
        crate::toolchain::ensure_managed_biber(runtime)?;
    }
    let bytes = crate::lockfile::project_lock_bytes(
        root,
        &lock,
        &toolchain.identity,
        crate::lockfile::read_source_date_epoch(root)
            .ok_or_else(|| TexeError::Build("texe.lock has no build timestamp".into()))?,
    )?;
    if crate::build::generated::read(
        root,
        root,
        &root.join(crate::lockfile::LOCK_NAME),
        crate::build::generated::MAX_METADATA,
    )? != original_lock
    {
        return Err(TexeError::SourcesChanged);
    }
    crate::build::generated::write(root, &root.join(crate::lockfile::LOCK_NAME), &bytes)?;
    if presentation.json {
        print_json(
            &serde_json::json!({"schema": "texe.fetch-report/v1", "lock": root.join(crate::lockfile::LOCK_NAME), "engine": context.manifest.toolchain.engine, "entry": context.manifest.project.entry}),
        )?;
    }
    Ok(())
}
