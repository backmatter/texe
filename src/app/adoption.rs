use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::app::{build_command, output::print_json};
use crate::cli::AdoptArgs;
use crate::config::{InitRequest, MANAGED_ENGINES, ProjectManifest, configure_init, init_project};
use crate::{TexeError, integrations, ux};

#[derive(Serialize)]
struct AdoptionReport {
    schema: &'static str,
    project: PathBuf,
    entry: PathBuf,
    engine: String,
    provider: String,
    existing_manifest: bool,
    blockers: Vec<String>,
    warnings: Vec<String>,
    local_classes: Vec<String>,
    external_tools: Vec<&'static str>,
    settings_conflicts: serde_json::Value,
    check: bool,
}

impl AdoptionReport {
    fn has_conflicts(&self) -> bool {
        self.settings_conflicts
            .as_array()
            .is_some_and(|items| !items.is_empty())
    }
}

pub(super) fn run(args: &AdoptArgs, presentation: ux::Presentation) -> Result<(), TexeError> {
    let root = fs::canonicalize(&args.path).map_err(|source| TexeError::Io {
        path: args.path.clone(),
        source,
    })?;
    let existing = root.join("texe.toml").exists();
    if existing && (args.entry.is_some() || args.engine.is_some()) {
        return Err(TexeError::Manifest(
            "this project already has texe.toml; edit its entry or engine there".into(),
        ));
    }
    let manifest = adoption_manifest(&root, existing, args, presentation)?;
    let report = preflight(&root, &manifest, existing, args)?;
    if args.check {
        if presentation.json {
            return print_json(&report);
        }
        if !presentation.quiet {
            print_preflight(&report);
        }
        return Ok(());
    }
    if !presentation.quiet {
        eprintln!(
            "Existing paper: {} · {} ({})",
            manifest.project.entry.display(),
            manifest.toolchain.engine,
            manifest.toolchain.provider
        );
        for warning in &report.warnings {
            eprintln!("{warning}");
        }
    }
    if !report.blockers.is_empty() {
        return Err(TexeError::Build(report.blockers.join("\n")));
    }
    let replace = review_conflicts(&root, &manifest, &report, args, presentation)?;
    if !args.yes && !presentation.json && ux::TerminalCapabilities::detect().can_prompt() && !ux::prompt(cliclack::confirm("Configure this paper for texe? Builds automatically install missing TeX tools and packages.").initial_value(true).interact())? { return Ok(()); }
    if !existing {
        init_project(&root, &manifest.project.entry, &manifest.toolchain.engine)?;
    }
    if !args.no_editor {
        integrations::configure_vscode(&root, replace)?;
    }
    let build_result = if args.no_build {
        Ok(())
    } else {
        build_command::run_build(
            Some(&root),
            crate::build::BuildOptions::default(),
            false,
            ux::Presentation {
                json: false,
                quiet: presentation.quiet || presentation.json,
                verbose: presentation.verbose,
            },
            true,
        )
    };
    if !args.no_editor {
        integrations::record_editor_error(&root, build_result.as_ref().err())?;
        for message in integrations::setup_vscode(&root, true, false)?.messages {
            if !presentation.quiet {
                eprintln!("{message}");
            }
        }
    }
    if build_result.is_err() && !presentation.quiet && !presentation.json {
        eprintln!(
            "Project setup is complete. Fix the build error in your source, then save or use texe: Build and View to retry. Existing sources and the previous PDF were preserved."
        );
    }
    build_result?;
    if presentation.json {
        print_json(&report)?;
    }
    Ok(())
}

fn review_conflicts(
    root: &Path,
    manifest: &ProjectManifest,
    report: &AdoptionReport,
    args: &AdoptArgs,
    presentation: ux::Presentation,
) -> Result<bool, TexeError> {
    let mut replace = args.replace_conflicts;
    if report.has_conflicts() && !replace {
        if !args.yes && !presentation.json && ux::TerminalCapabilities::detect().can_prompt() {
            let preview = integrations::preview_vscode_manifest(root, manifest)?;
            eprintln!(
                "Proposed editor settings:\n{}",
                preview["settings"].as_str().unwrap_or_default()
            );
            replace = ux::prompt(
                cliclack::confirm(format!(
                    "Apply these editor changes? Conflicting settings: {}",
                    report.settings_conflicts
                ))
                .initial_value(false)
                .interact(),
            )?;
        }
        if !replace {
            return Err(TexeError::Build("editor settings need review; run texe adopt interactively, or use --replace-conflicts to accept the preflight changes; --no-editor keeps your editor setup".into()));
        }
    }
    Ok(replace)
}

fn print_preflight(report: &AdoptionReport) {
    println!(
        "{}",
        if report.blockers.is_empty() && !report.has_conflicts() {
            "Ready for the first build"
        } else {
            "Needs attention before adoption"
        }
    );
    println!(
        "Source: {} · Engine: {} ({})",
        report.entry.display(),
        report.engine,
        report.provider
    );
    for blocker in &report.blockers {
        println!("Needs attention: {blocker}");
    }
    for warning in &report.warnings {
        println!("Note: {warning}");
    }
    if report.has_conflicts() {
        println!("Editor settings to review: {}", report.settings_conflicts);
        println!(
            "Next: run texe adopt interactively to review the changes, or use --replace-conflicts to accept them."
        );
    } else if report.blockers.is_empty() {
        println!("Next: run texe adopt in the paper folder to configure it and build.");
    }
}

fn adoption_manifest(
    root: &Path,
    existing: bool,
    args: &AdoptArgs,
    presentation: ux::Presentation,
) -> Result<ProjectManifest, TexeError> {
    let manifest = if existing {
        ProjectManifest::load(&root.join("texe.toml"))?
    } else {
        let settings = configure_init(
            root,
            &InitRequest {
                entry: args.entry.clone(),
                engine: args.engine.clone(),
                interactive: !args.yes
                    && !args.check
                    && !presentation.json
                    && ux::TerminalCapabilities::detect().can_prompt(),
                accept_defaults: false,
            },
        )?;
        let provider = if MANAGED_ENGINES.contains(&settings.engine.as_str()) {
            "managed"
        } else {
            "system"
        };
        let text = format!(
            "schema = \"texe.project/v1\"\n[project]\nentry = {}\n[toolchain]\nengine = {}\nprovider = \"{provider}\"\n",
            toml::Value::String(settings.entry.to_string_lossy().into()),
            toml::Value::String(settings.engine)
        );
        toml::from_str::<ProjectManifest>(&text)
            .map_err(|error| TexeError::Manifest(error.to_string()))?
    };
    Ok(manifest)
}

fn preflight(
    root: &Path,
    manifest: &ProjectManifest,
    existing: bool,
    args: &AdoptArgs,
) -> Result<AdoptionReport, TexeError> {
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    let source_path = root.join(&manifest.project.entry);
    if !fs::canonicalize(&source_path).is_ok_and(|path| path.starts_with(root) && path.is_file()) {
        blockers.push("entry must be an existing source file inside the paper folder".to_string());
    }
    let commands = crate::config::source::project_commands(root, &manifest.project.entry);
    let has = |name: &str| commands.iter().any(|(command, _)| command == name);
    let minted = crate::config::source::has_package(&commands, "minted")
        || commands
            .iter()
            .any(|(name, argument)| name == "begin" && argument == "minted");
    let unicode = ["fontspec", "unicode-math"]
        .iter()
        .any(|package| crate::config::source::has_package(&commands, package));
    if unicode && manifest.toolchain.engine == "pdflatex" {
        blockers.push("fontspec/unicode-math requires LuaLaTeX or XeLaTeX; use `--engine shipout`, or change the engine in an existing texe.toml".into());
    }
    if manifest.toolchain.provider == "system" {
        let toolchain = &manifest.toolchain;
        for tool in [&toolchain.engine, &toolchain.kpsewhich] {
            if crate::toolchain::resolve_executable(root, tool).is_err() {
                blockers.push(format!(
                    "system tool {tool} is missing from PATH; install your TeX distribution first"
                ));
            }
        }
    }
    let mut external_tools = Vec::new();
    for (marker, tool) in [
        ("minted", "latexminted / Python"),
        ("write18", "shell escape"),
        ("makeglossaries", "makeindex (glossary)"),
        ("makeindex", "makeindex"),
        ("addbibresource", "biber"),
    ] {
        if (marker == "minted" && minted) || (marker != "minted" && has(marker)) {
            external_tools.push(tool);
        }
    }
    let shipout = manifest.toolchain.engine == "shipout";
    if (minted || has("write18")) && shipout {
        blockers.push("the entry runs other programs, which Shipout cannot do; use another engine, such as `--engine pdflatex`, and set up shell escape in texe.toml before adoption".into());
    } else if (minted || has("write18")) && !manifest.toolchain.shell_escape {
        blockers.push("the entry requests external processing; configure and verify that workflow in texe.toml before adoption (shell escape is disabled by default)".into());
    }
    if has("setmainfont") || has("setsansfont") {
        warnings.push(if shipout {
            "fonts are referenced by name; Shipout uses the fonts of TeX Live and font files next to the entry, not those of this computer".into()
        } else {
            "system fonts are referenced; verify those fonts are installed on every machine".into()
        });
    }
    for file in [".latexmkrc", "latexmkrc", "Makefile"] {
        if root.join(file).is_file() {
            warnings.push(format!("{file} exists; texe does not execute it. Review its engine flags and custom build steps."));
        }
    }
    let mut local_classes = fs::read_dir(root)
        .map_err(|source| TexeError::Io {
            path: root.to_owned(),
            source,
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext == "cls" || ext == "sty")
        })
        .filter_map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .collect::<Vec<_>>();
    local_classes.sort();
    warnings.push("static preflight follows literal local includes and class/package declarations within a bounded scan; dynamic TeX, fonts and package availability still need the first build".into());
    let settings_conflicts = if args.no_editor {
        serde_json::json!([])
    } else {
        integrations::preview_vscode_manifest(root, manifest)?["conflicts"].take()
    };
    Ok(AdoptionReport {
        schema: "texe.adoption-report/v1",
        project: root.to_path_buf(),
        entry: manifest.project.entry.clone(),
        engine: manifest.toolchain.engine.clone(),
        provider: manifest.toolchain.provider.clone(),
        existing_manifest: existing,
        blockers,
        warnings,
        local_classes,
        external_tools,
        settings_conflicts,
        check: args.check,
    })
}

pub(super) fn guided(presentation: ux::Presentation) -> Result<(), TexeError> {
    let path: String = ux::prompt(
        cliclack::input("Existing paper folder")
            .default_input(".")
            .interact(),
    )?;
    run(
        &AdoptArgs {
            path: PathBuf::from(path),
            ..AdoptArgs::default()
        },
        presentation,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn adopts_xelatex_with_a_managed_runtime_without_requiring_a_system_installation() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let source = "% !TeX program = xelatex\n\\documentclass{article}\n\\usepackage{fontspec}\n\\begin{document}Research\\end{document}\n";
        std::fs::write(directory.path().join("main.tex"), source).unwrap();
        let args = crate::cli::AdoptArgs {
            check: true,
            yes: true,
            no_editor: true,
            ..Default::default()
        };
        let manifest =
            super::adoption_manifest(&root, false, &args, crate::ux::Presentation::default())
                .unwrap();
        assert_eq!(manifest.toolchain.engine, "xelatex");
        assert_eq!(manifest.toolchain.provider, "managed");
        let issues = super::preflight(&root, &manifest, false, &args)
            .unwrap()
            .blockers;
        assert!(issues.is_empty(), "{issues:?}");
        assert!(!directory.path().join("texe.toml").exists());
        assert_eq!(
            std::fs::read_to_string(directory.path().join("main.tex")).unwrap(),
            source
        );
    }
}
