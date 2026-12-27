use std::path::Path;

use crate::app::output::print_json;
use crate::cli::InitArgs;
use crate::config::{
    InitRequest, ProjectManifest, StarterDocument, StarterTemplate, configure_init,
    init_project_with_starter,
};
use crate::integrations::{self, IntegrationReport};
use crate::{TexeError, ux};

pub(crate) fn run_init(
    args: &InitArgs,
    open_vscode: bool,
    presentation: ux::Presentation,
) -> Result<IntegrationReport, TexeError> {
    let path = args.path.as_path();
    let terminals = ux::TerminalCapabilities::detect();
    let request = InitRequest {
        entry: args.entry.clone(),
        engine: args.engine.clone(),
        interactive: !args.yes && !presentation.json && terminals.can_prompt(),
        accept_defaults: args.yes,
    };
    let settings = configure_init(path, &request)?;
    let starter = StarterDocument {
        title: args
            .title
            .clone()
            .unwrap_or_else(|| default_paper_title(path)),
        author: args.author.clone().unwrap_or_default(),
        template: args
            .template
            .map_or_else(StarterTemplate::default, Into::into),
    };
    let outcome = init_project_with_starter(path, &settings.entry, &settings.engine, &starter)?;
    let manifest = ProjectManifest::load(&outcome.manifest)?;
    let report = configure_integrations(
        args,
        &manifest,
        open_vscode,
        !args.yes && !presentation.json && !presentation.quiet,
    );
    if presentation.json {
        print_json(&serde_json::json!({
            "schema": "texe.init-report/v1",
            "manifest": outcome.manifest,
            "created_files": outcome.created_files,
            "engine": settings.engine,
            "git": args.git,
            "vscode": args.vscode,
            "integration_messages": report.messages,
        }))?;
        return Ok(report);
    }
    if presentation.quiet {
        return Ok(report);
    }
    println!("initialized {}", outcome.manifest.display());
    for created in &outcome.created_files {
        println!("created {}", path.join(created).display());
    }
    println!("engine: {}", settings.engine);
    for message in &report.messages {
        println!("{message}");
    }
    println!();
    if path == Path::new(".") {
        println!("next: run `texe build`");
    } else {
        println!("next: run `texe build --project {}`", quoted_path(path));
    }
    Ok(report)
}

fn configure_integrations(
    args: &InitArgs,
    manifest: &ProjectManifest,
    open_vscode: bool,
    allow_prompts: bool,
) -> IntegrationReport {
    let mut combined = IntegrationReport::default();
    if args.git {
        match integrations::setup_git(&args.path, manifest) {
            Ok(report) => combined.append(report),
            Err(error) => combined.warn(format!(
                "Git setup could not be completed ({error}); the paper is still ready"
            )),
        }
    }
    if args.vscode {
        match integrations::setup_vscode(&args.path, open_vscode, allow_prompts) {
            Ok(report) => combined.append(report),
            Err(error) => combined.warn(format!(
                "VS Code setup could not be completed ({error}); the paper is still ready and can be opened manually"
            )),
        }
    }
    combined
}

fn default_paper_title(path: &Path) -> String {
    let name = if path == Path::new(".") {
        std::env::current_dir()
            .ok()
            .and_then(|directory| directory.file_name().map(ToOwned::to_owned))
    } else {
        path.file_name().map(ToOwned::to_owned)
    };
    name.and_then(|name| name.to_str().map(str::to_string))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "Untitled Paper".to_string())
}

pub(crate) fn quoted_path(path: &Path) -> String {
    format!("\"{}\"", path.display().to_string().replace('"', "\\\""))
}
