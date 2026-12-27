use std::path::PathBuf;

use crate::{diagnostics, ux};

/// Error returned by texe's public library entry points.
#[derive(Debug, thiserror::Error)]
pub enum TexeError {
    /// Invalid command-line input or unsupported requested behavior.
    #[error("{0}")]
    Usage(String),
    /// A filesystem operation failed at a known path.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// Path involved in the failed operation.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// A TOML file could not be parsed.
    #[error("invalid TOML at {path}: {source}")]
    Toml {
        /// Path to the invalid TOML file.
        path: PathBuf,
        /// TOML parser error.
        #[source]
        source: toml::de::Error,
    },
    /// A JSON file could not be parsed.
    #[error("invalid JSON at {path}: {source}")]
    Json {
        /// Path to the invalid JSON file.
        path: PathBuf,
        /// JSON parser error.
        #[source]
        source: serde_json::Error,
    },
    /// The project manifest is invalid or missing.
    #[error("invalid project manifest: {0}")]
    Manifest(String),
    /// Interactive project setup could not finish.
    #[error("interactive setup failed: {0}")]
    Prompt(String),
    /// A required external executable was not found.
    #[error("required tool is not available: {0}")]
    ToolNotFound(String),
    /// An external process could not be started.
    #[error("could not start {tool}: {source}")]
    Spawn {
        /// Executable that could not be started.
        tool: PathBuf,
        /// Underlying process-spawn error.
        #[source]
        source: std::io::Error,
    },
    /// A download or other network operation failed.
    #[error("{message}")]
    Network {
        /// User-facing summary, including the attempted source when available.
        message: String,
        /// Structured error returned by the network operation.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// An external process returned an unsuccessful status.
    #[error(
        "{tool} {outcome}{detail}",
        tool = tool.file_name().map_or_else(
            || tool.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
        outcome = status.map_or_else(
            || "was stopped before it finished".to_string(),
            |code| format!("exited with status {code}"),
        ),
        detail = if stderr.is_empty() {
            String::new()
        } else {
            format!(": {stderr}")
        }
    )]
    Process {
        /// Executable that failed.
        tool: PathBuf,
        /// Process exit code, or `None` if it exited without one.
        status: Option<i32>,
        /// Captured standard error.
        stderr: String,
    },
    /// Managed toolchain provisioning or validation failed.
    #[error("toolchain error: {0}")]
    Toolchain(String),
    /// The paper's packages could not be resolved, downloaded or installed.
    #[error("{message}")]
    Packages {
        /// What texe was doing and what stopped it.
        message: String,
        /// The next step for this particular failure.
        action: String,
        /// True when the failure was a download that could not be made.
        network: bool,
        /// True when `--offline` or `--frozen` forbade fetching or locking
        /// what the document needs. That, not the engine error that follows
        /// from the missing file, is what the user must act on.
        forbidden: bool,
    },
    /// The document needs files or fonts that the lock does not have, and
    /// `--frozen` forbids adding them.
    #[error("{message}")]
    LockIncomplete {
        /// The files, and why texe does not add them.
        message: String,
        /// The mistakes that the engine has found without these files, if it
        /// could not go on.
        paper: Option<Box<diagnostics::Failure>>,
    },
    /// The document build failed.
    #[error("build error: {0}")]
    Build(String),
    /// A build stage outside the paper's source failed, with its own next step.
    #[error("{message}")]
    Stage {
        /// What failed, leading with the actual cause.
        message: String,
        /// The next step for this particular failure.
        action: String,
    },
    /// The build's private scratch area ran out of disk space, files or
    /// handles. Nothing is wrong with the document.
    #[error("The compiler could not run safely: {0}. Sources and the last PDF have been kept.")]
    ScratchSpace(String),
    /// Saved inputs changed while the compiler was rendering them.
    #[error("The paper changed during its build. The previous PDF has been kept.")]
    SourcesChanged,
    /// The paper has mistakes, with the place and the repair of each.
    #[error("{0}")]
    Diagnostic(Box<diagnostics::Failure>),
}

impl TexeError {
    pub(crate) fn category(&self) -> ux::ErrorCategory {
        match self {
            Self::Manifest(_) | Self::Toml { .. } | Self::Json { .. } => ux::ErrorCategory::Project,
            Self::Prompt(message) if message == "cancelled" => ux::ErrorCategory::Cancelled,
            Self::Usage(_) | Self::Prompt(_) => ux::ErrorCategory::Usage,
            Self::Network { .. } | Self::Packages { network: true, .. } => {
                ux::ErrorCategory::Network
            }
            Self::ToolNotFound(_) | Self::Toolchain(_) => ux::ErrorCategory::Tool,
            Self::Build(_)
            | Self::Stage { .. }
            | Self::Packages { .. }
            | Self::LockIncomplete { .. }
            | Self::SourcesChanged
            | Self::Process { .. }
            | Self::Diagnostic(_) => ux::ErrorCategory::Build,
            Self::Io { .. } | Self::Spawn { .. } | Self::ScratchSpace(_) => {
                ux::ErrorCategory::System
            }
        }
    }

    /// What is wrong with the paper itself.
    pub(crate) fn failure(&self) -> Option<&diagnostics::Failure> {
        match self {
            Self::Diagnostic(failure) => Some(failure),
            Self::LockIncomplete { paper, .. } => paper.as_deref(),
            _ => None,
        }
    }

    pub(crate) fn action(&self) -> Option<&str> {
        match self {
            Self::Packages { action, .. } | Self::Stage { action, .. } => Some(action),
            Self::LockIncomplete { .. } => {
                Some("build once without `--frozen` to add them to texe.lock, then commit the lock")
            }
            Self::Usage(_) => Some("correct the command using `texe --help`, then try again"),
            Self::Manifest(message) if message.contains("could not find texe.toml") => {
                Some("run `texe` to create a paper, or `texe init` in an existing LaTeX folder")
            }
            Self::Manifest(_) | Self::Toml { .. } => {
                Some("fix the named project setting, then run the command again")
            }
            Self::Prompt(message) if message == "cancelled" => {
                Some("nothing was changed; run `texe` again when you are ready")
            }
            Self::Prompt(_) => Some("run the command again, or pass explicit flags"),
            Self::ToolNotFound(_) => Some(
                "reinstall the complete texe command suite so texe, pqty, and pqty-fls are together",
            ),
            Self::Network { .. } => Some(
                "check the connection and retry; everything already downloaded is kept, and \
                 `--offline` only builds from what has been downloaded",
            ),
            Self::Toolchain(_) => Some("run `texe doctor --verbose` for the failing tool and path"),
            Self::Build(message)
                if message.contains("native runtime") || message.contains("Native runtime") =>
            {
                Some(
                    "update texe to a compatible release or export the project environment again; use `--verbose` for details",
                )
            }
            Self::Build(_) => Some(
                "run `texe build --verbose` for more, or `texe doctor` to check the project and tools",
            ),
            Self::Process { .. } => {
                Some("run `texe doctor --verbose` to check the tools, then build again")
            }
            Self::SourcesChanged => Some("build the latest saved paper again"),
            Self::ScratchSpace(_) => Some(
                "free disk space, or run `texe clean` to remove derived files, then build again",
            ),
            Self::Diagnostic(failure) => failure.action(),
            Self::Json { .. } => {
                Some("correct the named file or restore it, then run the command again")
            }
            Self::Io { .. } | Self::Spawn { .. } => {
                Some("check the named path and permissions, then try again")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::TexeError;
    use crate::ux::ErrorCategory;

    #[test]
    fn only_structured_network_errors_use_the_network_category() {
        let network = TexeError::Network {
            message: "request failed".to_string(),
            source: Box::new(std::io::Error::other("connection failed")),
        };
        assert_eq!(network.category(), ErrorCategory::Network);

        let integrity =
            TexeError::Toolchain("downloaded mirror response failed SHA-512".to_string());
        assert_eq!(integrity.category(), ErrorCategory::Tool);

        let build = TexeError::Build("connection diagram is invalid".to_string());
        assert_eq!(build.category(), ErrorCategory::Build);
    }

    #[test]
    fn invalid_json_is_not_answered_with_advice_about_permissions() {
        let error = TexeError::Json {
            path: "texe.lock".into(),
            source: serde_json::from_str::<()>("{").unwrap_err(),
        };
        let action = error.action().unwrap();
        assert!(!action.contains("permissions"), "{action}");
        assert!(action.contains("restore"), "{action}");
    }

    #[test]
    fn runtime_preparation_errors_do_not_blame_the_paper_source() {
        let error = TexeError::Build("Native runtime exceeds its unpacked size limit".into());
        assert!(error.action().unwrap().contains("update texe"));
        assert!(!error.action().unwrap().contains("source error"));
    }
}
