//! Repository-maintenance commands for texe.
#![allow(missing_docs)]

mod command;
mod package;
mod pqty;
mod render;
mod snapshot;
mod verify;
#[cfg(target_os = "linux")]
mod worker_sandbox;

use std::error::Error;
use std::io;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Debug, Parser)]
#[command(
    bin_name = "cargo xtask",
    version,
    about = "Repository-maintenance commands for texe"
)]
struct Cli {
    #[command(subcommand)]
    command: XtaskCommand,
}

#[derive(Debug, Subcommand)]
enum XtaskCommand {
    /// Run repository and integration verification.
    Verify(VerifyArgs),
    /// Maintain the pinned pqty command suite.
    Pqty {
        #[command(subcommand)]
        command: PqtyCommand,
    },
    /// Build release and Debian packages.
    Package {
        #[command(subcommand)]
        command: PackageCommand,
    },
    /// Render package-manager metadata.
    Render {
        #[command(subcommand)]
        command: RenderCommand,
    },
    /// Generate a pinned TeX Live snapshot recipe.
    Snapshot(SnapshotArgs),
    /// Apply the Citet latex-worker's Landlock policy, then run a command.
    #[cfg(target_os = "linux")]
    #[command(name = "__worker-sandbox", hide = true)]
    WorkerSandbox(WorkerSandboxArgs),
}

#[cfg(target_os = "linux")]
#[derive(Debug, Args)]
struct WorkerSandboxArgs {
    /// Worker stage: fetch or compile.
    #[arg(long)]
    stage: String,
    /// TEXE_HOME, the worker's TEXE_CACHE.
    #[arg(long)]
    texe_home: PathBuf,
    /// The job directory.
    #[arg(long)]
    job: PathBuf,
    /// Directory holding texe, pqty and pqty-fls.
    #[arg(long)]
    binaries: PathBuf,
    /// Command and arguments to run.
    #[arg(last = true, required = true)]
    command: Vec<std::ffi::OsString>,
}

#[derive(Debug, Args)]
struct VerifyArgs {
    /// Run only these verification cases, at the same time.
    #[arg(value_enum, value_name = "CASE")]
    cases: Vec<VerifyCase>,
    /// Use existing texe/pqty/pqty-fls binaries instead of building the pinned suite.
    #[arg(long, value_name = "DIR", requires = "cases")]
    suite_bin: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum VerifyCase {
    Contracts,
    Platform,
    Managed,
    Luatex,
    Common,
    Bibliography,
    Index,
    Local,
    Hosted,
}

impl VerifyCase {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Contracts => "contracts",
            Self::Platform => "platform",
            Self::Managed => "managed",
            Self::Luatex => "luatex",
            Self::Common => "common",
            Self::Bibliography => "bibliography",
            Self::Index => "index",
            Self::Local => "local",
            Self::Hosted => "hosted",
        }
    }
}

#[derive(Debug, Subcommand)]
enum PqtyCommand {
    /// Print the validated pqty revision from suite.lock.toml.
    Revision,
    /// Check that the pqty checkout is at the pinned revision.
    Check {
        /// pqty checkout; defaults to PQTY_REPO or ../pqty.
        checkout: Option<PathBuf>,
    },
    /// Pin a pqty release in suite.lock.toml.
    Update {
        /// Git tag or commit to pin; the checkout must be at it.
        reference: String,
        /// pqty checkout; defaults to PQTY_REPO or ../pqty.
        checkout: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum PackageCommand {
    /// Build the portable command-suite archive.
    Suite {
        /// Use existing texe/pqty/pqty-fls binaries instead of building the pinned suite.
        #[arg(long, value_name = "DIR")]
        suite_bin: Option<PathBuf>,
        /// Archive destination.
        output: Option<PathBuf>,
    },
    /// Build the Linux x86-64 Debian package.
    Deb {
        /// Directory containing texe, pqty, and pqty-fls.
        #[arg(long, value_name = "DIR")]
        suite_bin: PathBuf,
        /// Installer destination.
        #[arg(long, value_name = "FILE")]
        output: PathBuf,
        /// Release version in X.Y.Z form.
        #[arg(long, value_parser = parse_version)]
        version: String,
    },
}

#[derive(Debug, Subcommand)]
enum RenderCommand {
    /// Render the Homebrew formula.
    Homebrew(RenderArgs),
    /// Render the WinGet manifests.
    Winget(RenderArgs),
}

#[derive(Debug, Args)]
struct RenderArgs {
    /// Release version in X.Y.Z form.
    #[arg(long, value_parser = parse_version)]
    version: String,
    /// SHA-256 digest of the release archive.
    #[arg(long, value_parser = parse_sha256)]
    sha256: String,
    /// Rendered file or directory destination.
    #[arg(long)]
    output: PathBuf,
}

#[derive(Debug, Args)]
struct SnapshotArgs {
    /// Snapshot identifier.
    #[arg(long)]
    snapshot: String,
    /// Dated TeX Live archive base URL.
    #[arg(long)]
    base: String,
    /// Biber version recorded in the recipe.
    #[arg(long, default_value = "2.21")]
    biber_version: String,
    /// Managed-component recipe recorded for Biber.
    #[arg(long, default_value = "par-bootstrap-v1")]
    biber_component_recipe: String,
}

fn main() {
    let cli = Cli::parse();
    if let Err(error) = run(cli) {
        eprintln!("xtask: {error}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        XtaskCommand::Verify(options) if options.cases.is_empty() => verify::all(),
        XtaskCommand::Verify(options) => {
            let cases = options
                .cases
                .iter()
                .map(|case| case.as_str())
                .collect::<Vec<_>>();
            verify::cases(&cases, options.suite_bin.as_deref())
        }
        XtaskCommand::Pqty { command } => match command {
            PqtyCommand::Revision => {
                println!("{}", pqty::revision()?);
                Ok(())
            }
            PqtyCommand::Check { checkout } => pqty::verify(checkout.as_deref()),
            PqtyCommand::Update {
                reference,
                checkout,
            } => pqty::update(&reference, checkout.as_deref()),
        },
        XtaskCommand::Package { command } => match command {
            PackageCommand::Suite { suite_bin, output } => {
                package::suite(suite_bin.as_deref(), output.as_deref())
            }
            PackageCommand::Deb {
                suite_bin,
                output,
                version,
            } => package::deb(&suite_bin, &output, &version),
        },
        XtaskCommand::Render { command } => match command {
            RenderCommand::Homebrew(options) => {
                render::homebrew(&options.version, &options.sha256, &options.output)
            }
            RenderCommand::Winget(options) => {
                render::winget(&options.version, &options.sha256, &options.output)
            }
        },
        #[cfg(target_os = "linux")]
        XtaskCommand::WorkerSandbox(options) => worker_sandbox::launch(
            &options.stage,
            &options.texe_home,
            &options.job,
            &options.binaries,
            &options.command,
        ),
        XtaskCommand::Snapshot(options) => snapshot::generate(
            &options.snapshot,
            &options.base,
            &options.biber_version,
            &options.biber_component_recipe,
        ),
    }
}

fn parse_version(value: &str) -> std::result::Result<String, String> {
    let valid = value.split('.').count() == 3
        && value
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    if valid {
        Ok(value.to_string())
    } else {
        Err("version must be X.Y.Z".to_string())
    }
}

fn parse_sha256(value: &str) -> std::result::Result<String, String> {
    if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(value.to_string())
    } else {
        Err("SHA-256 must be a 64-character hexadecimal digest".to_string())
    }
}

fn message(text: impl Into<String>) -> Box<dyn Error> {
    Box::new(io::Error::other(text.into()))
}
