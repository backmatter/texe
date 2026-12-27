#![allow(clippy::struct_excessive_bools)] // The flags of a command are independent.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::config::StarterTemplate;

#[derive(Debug, Parser)]
#[command(
    version = env!("TEXE_VERSION"),
    long_version = concat!(
        env!("TEXE_VERSION"),
        "\ntarget: ",
        env!("TEXE_BUILD_TARGET"),
        "\ncommand suite: pqty ",
        env!("TEXE_PQTY_VERSION"),
        " at ",
        env!("TEXE_PQTY_REVISION"),
        " (",
        env!("TEXE_PQTY_CAPABILITIES"),
        ")"
    ),
    about = "Create, build, and work on a LaTeX paper"
)]
pub(crate) struct Cli {
    /// Emit the command result or error as versioned JSON.
    #[arg(long, global = true)]
    pub(crate) json: bool,
    /// Suppress progress and successful human output.
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    pub(crate) quiet: bool,
    /// Include additional paths and reproducibility details.
    #[arg(short, long, global = true, conflicts_with = "quiet")]
    pub(crate) verbose: bool,
    #[command(subcommand)]
    pub(crate) command: Option<Command>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum TemplateChoice {
    /// A structured scientific article with examples and a bibliography.
    Basic,
    /// The minimum compilable paper with a title and author.
    Empty,
}

impl From<TemplateChoice> for StarterTemplate {
    fn from(value: TemplateChoice) -> Self {
        match value {
            TemplateChoice::Basic => Self::Basic,
            TemplateChoice::Empty => Self::Empty,
        }
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    #[command(name = "__sandbox-watch", hide = true)]
    SandboxWatch {
        #[arg(long)]
        parent: u32,
        #[arg(long)]
        group: u32,
        #[arg(long)]
        policy: String,
    },
    #[command(name = "__sandbox-run", hide = true)]
    SandboxRun {
        #[arg(long, conflicts_with_all = ["policy", "executable", "arguments"])]
        capabilities: bool,
        #[arg(long, required_unless_present = "capabilities")]
        policy: Option<String>,
        #[arg(long, required_unless_present = "capabilities")]
        executable: Option<PathBuf>,
        #[arg(last = true, allow_hyphen_values = true)]
        arguments: Vec<OsString>,
    },
    /// Prepare and activate a verified portable environment without modifying sources or texe.toml.
    Environment {
        /// Project directory that contains texe.toml.
        #[arg(long)]
        project: PathBuf,
        /// Environment descriptor (`texe.environment/v1` JSON) naming the
        /// engine, the package lock and the checksums of the files below.
        #[arg(long)]
        descriptor: PathBuf,
        /// Package bundle the descriptor describes; its size and SHA-256 are
        /// verified before anything is imported.
        #[arg(long)]
        bundle: PathBuf,
        /// Native engine runtime archive, required by a descriptor
        /// whose runtime is not installed yet.
        #[arg(long)]
        runtime: Option<PathBuf>,
        /// Do not access the network; use only the bundle and local caches.
        #[arg(long)]
        offline: bool,
    },
    /// Initialize a texe project.
    Init(InitArgs),
    /// Check and adopt an existing paper for texe and VS Code.
    Adopt(AdoptArgs),
    /// Validate the project, tools, engine, and runtime roots.
    Doctor(DoctorArgs),
    /// Remove derived build state, and optionally the shared managed caches.
    Clean(CleanArgs),
    /// Resolve packages and build the project.
    Build(BuildArgs),
    /// Fetch and verify only the packages in the Paper lock, without executing TeX.
    Fetch {
        /// Project directory or texe.toml.
        #[arg(long)]
        project: Option<PathBuf>,
        /// Require this target's existing runtime identity.
        #[arg(long)]
        frozen: bool,
        /// Require populated caches without accessing the network.
        #[arg(long)]
        offline: bool,
    },
    /// Rebuild whenever project inputs change.
    Watch(WatchArgs),
    /// Set up or remove texe's project-local VS Code and LaTeX integration.
    Editor(EditorArgs),
    /// Show project and shared managed storage without removing anything.
    Storage {
        /// Project directory or texe.toml. Searches ancestors when omitted.
        #[arg(long)]
        project: Option<PathBuf>,
    },
}

#[derive(Debug, Args)]
pub(crate) struct InitArgs {
    /// Directory to initialize.
    #[arg(default_value = ".")]
    pub(crate) path: PathBuf,
    /// Root LaTeX source. Detected or prompted for when omitted.
    #[arg(long)]
    pub(crate) entry: Option<PathBuf>,
    /// Engine command. Prompted for on a terminal when omitted.
    #[arg(long)]
    pub(crate) engine: Option<String>,
    /// Paper title used only when a new entry file is created.
    #[arg(long, allow_hyphen_values = true)]
    pub(crate) title: Option<String>,
    /// Author used only when a new entry file is created.
    #[arg(long, allow_hyphen_values = true)]
    pub(crate) author: Option<String>,
    /// Starter used only when a new entry file is created.
    #[arg(long, value_enum)]
    pub(crate) template: Option<TemplateChoice>,
    /// Accept detected/default choices without prompting.
    #[arg(short = 'y', long)]
    pub(crate) yes: bool,
    /// Initialize Git and add only texe-derived outputs to .gitignore.
    #[arg(long)]
    pub(crate) git: bool,
    /// Configure VS Code, install missing LaTeX extensions, and open the project.
    #[arg(long)]
    pub(crate) vscode: bool,
}

#[derive(Debug, Default, Args)]
pub(crate) struct AdoptArgs {
    /// Directory of the existing paper.
    #[arg(default_value = ".")]
    pub(crate) path: PathBuf,
    /// Root LaTeX source. Detected when omitted.
    #[arg(long)]
    pub(crate) entry: Option<PathBuf>,
    /// Engine command: pdflatex, xelatex or lualatex. Detected from the
    /// sources and editor settings when omitted.
    #[arg(long)]
    pub(crate) engine: Option<String>,
    /// Inspect compatibility without writing files or downloading anything.
    #[arg(long)]
    pub(crate) check: bool,
    /// Accept the detected choices and the first-build download without
    /// prompting.
    #[arg(short = 'y', long)]
    pub(crate) yes: bool,
    /// Write the project files but skip the first build.
    #[arg(long)]
    pub(crate) no_build: bool,
    /// Leave VS Code settings and extensions untouched.
    #[arg(long)]
    pub(crate) no_editor: bool,
    /// Accept the editor setting conflicts shown by the compatibility check.
    #[arg(long, conflicts_with = "no_editor")]
    pub(crate) replace_conflicts: bool,
}

#[derive(Debug, Default, Args)]
pub(crate) struct DoctorArgs {
    /// Project directory or texe.toml. Searches ancestors when omitted.
    #[arg(long)]
    pub(crate) project: Option<PathBuf>,
    /// Rehash every installed managed runtime and component file now,
    /// rather than on the recorded verification interval.
    #[arg(long)]
    pub(crate) verify_toolchain: bool,
    /// Do not access the network; require populated local caches.
    #[arg(long)]
    pub(crate) offline: bool,
    /// Accept a disclosed first-use download without prompting.
    #[arg(short = 'y', long)]
    pub(crate) yes: bool,
}

#[derive(Debug, Args)]
pub(crate) struct CleanArgs {
    /// Project directory or texe.toml. Searches ancestors when omitted.
    #[arg(long)]
    pub(crate) project: Option<PathBuf>,
    /// Also remove managed runtime, format, component, and download entries
    /// that no current recipe needs.
    #[arg(long)]
    pub(crate) caches: bool,
    /// Remove all shared managed data, including package and editor caches, but
    /// not the native runtimes. Required data is recreated on the next build or
    /// editor setup.
    #[arg(long)]
    pub(crate) all: bool,
    /// Show exactly what would be removed without changing anything.
    #[arg(long)]
    pub(crate) dry_run: bool,
}

#[derive(Debug, Args)]
pub(crate) struct BuildArgs {
    /// Project directory or texe.toml. Searches ancestors when omitted.
    #[arg(long)]
    pub(crate) project: Option<PathBuf>,
    /// Keep sources read-only and confine compiler output to private build state.
    #[arg(long)]
    pub(crate) protected: bool,
    /// Require the existing package lock and forbid convergence.
    #[arg(long)]
    pub(crate) frozen: bool,
    /// Build even when nothing has changed since the last build.
    #[arg(long)]
    pub(crate) force: bool,
    /// Fail when the PDF cannot be what the document asks for: a selected
    /// language without hyphenation patterns or a font family without
    /// its definition. Without this flag these are reported as warnings.
    #[arg(long)]
    pub(crate) strict: bool,
    /// Also write the pages as slides for a presenter, with the notes,
    /// motion and media of the document. Not every engine can do this.
    #[arg(long)]
    pub(crate) presentation: bool,
    /// Rehash every installed managed runtime and component file now,
    /// rather than on the recorded verification interval.
    #[arg(long)]
    pub(crate) verify_toolchain: bool,
    /// Do not access the network; require populated local caches.
    #[arg(long)]
    pub(crate) offline: bool,
    /// Accept a disclosed first-build download without prompting.
    #[arg(short = 'y', long)]
    pub(crate) yes: bool,
}

#[derive(Debug, Args)]
pub(crate) struct WatchArgs {
    /// Project directory or texe.toml. Searches ancestors when omitted.
    #[arg(long)]
    pub(crate) project: Option<PathBuf>,
    /// Require the existing package lock and forbid convergence.
    #[arg(long)]
    pub(crate) frozen: bool,
    /// Rehash every installed managed runtime and component file now,
    /// rather than on the recorded verification interval.
    #[arg(long)]
    pub(crate) verify_toolchain: bool,
    /// Do not access the network; require populated local caches.
    #[arg(long)]
    pub(crate) offline: bool,
    /// Accept a disclosed first-build download without prompting.
    #[arg(short = 'y', long)]
    pub(crate) yes: bool,
    /// Open a loopback-only browser viewer and refresh it after successful builds.
    #[arg(long)]
    pub(crate) view: bool,
}

#[derive(Debug, Args)]
pub(crate) struct EditorArgs {
    /// Project directory or texe.toml. Searches ancestors when omitted.
    #[arg(long)]
    pub(crate) project: Option<PathBuf>,
    /// Undo texe-owned settings while preserving later user edits.
    #[arg(long)]
    pub(crate) remove: bool,
    /// Print authoritative project paths without changing anything.
    #[arg(long, conflicts_with_all = ["remove", "preview", "configure_only", "replace_conflicts"])]
    pub(crate) inspect: bool,
    /// Preview the merged settings and conflicting keys without writing.
    #[arg(long, conflicts_with_all = ["remove", "configure_only", "replace_conflicts"])]
    pub(crate) preview: bool,
    /// Update settings without installing extensions or launching VS Code.
    #[arg(long, conflicts_with = "remove")]
    pub(crate) configure_only: bool,
    /// Refresh owned or missing settings while preserving user overrides.
    #[arg(
        long,
        requires = "configure_only",
        conflicts_with = "replace_conflicts"
    )]
    pub(crate) owned_only: bool,
    /// Accept replacement of the conflicting texe integration values.
    #[arg(long, conflicts_with = "remove")]
    pub(crate) replace_conflicts: bool,
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;

    use super::Cli;

    fn undescribed(command: &clap::Command, path: &str, found: &mut Vec<String>) {
        for argument in command
            .get_arguments()
            .filter(|argument| !argument.is_hide_set() && argument.get_help().is_none())
        {
            found.push(format!("{path} {}", argument.get_id()));
        }
        for subcommand in command
            .get_subcommands()
            .filter(|subcommand| !subcommand.is_hide_set())
        {
            let path = format!("{path} {}", subcommand.get_name());
            if subcommand.get_about().is_none() {
                found.push(path.clone());
            }
            undescribed(subcommand, &path, found);
        }
    }

    #[test]
    fn every_visible_command_and_argument_is_described_in_help() {
        let mut found = Vec::new();
        undescribed(&Cli::command(), "texe", &mut found);
        assert!(found.is_empty(), "no help text for: {found:#?}");
    }
}
