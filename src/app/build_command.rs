use std::path::{Path, PathBuf};

use crate::app::doctor::confirm_first_download;
use crate::app::output::{human_count, print_json};
use crate::app::project::{load_project, resolve_components, verification_policy};
use crate::build::{self, BuildOptions, build_project};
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
            present_build_report(
                &outcome.entry,
                &outcome.report,
                &outcome.progress,
                presentation,
            )?;
        }
        return Err(error);
    }
    present_build_report(
        &outcome.entry,
        &outcome.report,
        &outcome.progress,
        presentation,
    )
}

/// The `--strict` failure for a build whose PDF is not what the document
/// asks for. The PDF is still published: the caller decides what it is worth.
fn wrong_output_error(report: &build::BuildReport) -> Option<TexeError> {
    let found = report
        .warnings
        .iter()
        .filter(|warning| build::fidelity::is_fidelity_kind(&warning.kind))
        .map(|warning| format!("{}: {}", warning.kind, warning.message))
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
    options: BuildOptions,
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
    crate::portable::private_directory(&initial.root, Path::new(".texe/project"))?;
    let _project_guard = crate::guard::BuildGuard::acquire(&initial.root.join(".texe/project"))?;
    let mut context = load_project(Some(&initial.root))?;
    if options.protected {
        context.manifest = build::protected_manifest(&context.root, &context.manifest)?;
    }
    if options.presentation && context.manifest.toolchain.engine != "shipout" {
        return Err(TexeError::Usage(
            "`--presentation` needs the engine `shipout`".into(),
        ));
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
    crate::portable::retention::built(&context.root, &report.environment_fingerprint);
    Ok(BuildOutcome {
        entry: context.manifest.project.entry,
        report,
        progress,
    })
}

pub(super) fn present_build_report(
    entry: &Path,
    report: &build::BuildReport,
    progress: &Progress,
    presentation: ux::Presentation,
) -> Result<(), TexeError> {
    if presentation.json {
        return print_json(report);
    }
    if presentation.quiet {
        return Ok(());
    }
    // What makes the PDF wrong is never folded into "3 more warnings".
    let (wrong_output, warnings): (Vec<_>, Vec<_>) = report
        .warnings
        .iter()
        .partition(|warning| build::fidelity::is_fidelity_kind(&warning.kind));
    if progress.is_live() {
        for warning in &wrong_output {
            ux::prompt(cliclack::log::error(format!(
                "The PDF is not what the document asks for. {}",
                warning.message
            )))?;
        }
        for warning in warnings.iter().take(3) {
            ux::prompt(cliclack::log::warning(&warning.message))?;
        }
        if warnings.len() > 3 {
            ux::prompt(cliclack::log::warning(format!(
                "{} more; use texe build --verbose to see all",
                human_count(warnings.len() - 3, "warning", "warnings")
            )))?;
        }
        return Ok(());
    }
    if report.cached {
        println!("checked {}", entry.display());
        println!(
            "{} is up to date; no project files changed",
            report.artifact.display()
        );
        for warning in &wrong_output {
            println!("WRONG OUTPUT: {}", warning.message);
        }
    } else {
        println!(
            "built {} in {}",
            report.artifact.display(),
            progress::format_duration(std::time::Duration::from_millis(report.duration_millis))
        );
        println!(
            "{} engine pass{}, {} bibliography run{}, {} index run{}, {} package convergence round{}",
            report.engine_passes,
            if report.engine_passes == 1 { "" } else { "es" },
            report.bibliography_runs,
            if report.bibliography_runs == 1 {
                ""
            } else {
                "s"
            },
            report.index_runs,
            if report.index_runs == 1 { "" } else { "s" },
            report.convergence_rounds,
            if report.convergence_rounds == 1 {
                ""
            } else {
                "s"
            },
        );
        for warning in &wrong_output {
            println!("WRONG OUTPUT: {}", warning.message);
        }
        if report.warning_count == 0 {
            println!("no warnings");
        } else {
            for warning in warnings.iter().take(3) {
                println!("warning: {}", warning.message);
            }
            if warnings.len() > 3 {
                println!(
                    "{} more; run `texe build --verbose` to show all",
                    human_count(warnings.len() - 3, "warning", "warnings")
                );
            } else {
                println!(
                    "{}",
                    human_count(report.warning_count, "warning", "warnings")
                );
            }
        }
        if presentation.verbose {
            println!("package environment: {}", report.environment_fingerprint);
            for warning in warnings.iter().skip(3) {
                println!("warning: {}", warning.message);
            }
        }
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
    // Fetch never executes a source interpreter or project-supplied helper.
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
    crate::portable::private_directory(root, Path::new(".texe/project"))?;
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
    crate::lockfile::restore_package_lock(root, &lock, &toolchain.identity, frozen)?;
    if build::shared_tree::enabled(root, &context.manifest, &toolchain) {
        // Hosted Papers build against the environment's shared tree.
        let build_root = root.join(&context.manifest.project.build_dir);
        crate::portable::private_directory(root, &context.manifest.project.build_dir)?;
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
    if packages["closure"].as_array().is_some_and(|closure| {
        closure
            .iter()
            .any(|package| package["provider"] == "biblatex")
    }) && let Some(runtime) = &toolchain.managed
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
