//! Optional, project-local integrations.
//!
//! A missing external application is guidance, not a failed paper. Each editor
//! adapter owns only its project-local configuration and removal behavior.

mod git;
mod vscode;

pub(crate) use git::setup_git;
pub(crate) use vscode::{
    configure_vscode, configure_vscode_owned, open_vscode, preview_vscode, preview_vscode_manifest,
    record_editor_error, remove_vscode, setup_vscode, vscode_available,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct IntegrationReport {
    /// Every line, in order.
    pub(crate) messages: Vec<String>,
    /// The messages that tell of something that was not done.
    pub(crate) warnings: Vec<String>,
    /// Whether VS Code was started.
    pub(crate) opened: bool,
}

impl IntegrationReport {
    pub(crate) fn warn(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.warnings.push(message.clone());
        self.messages.push(message);
    }

    pub(crate) fn append(&mut self, other: Self) {
        self.messages.extend(other.messages);
        self.warnings.extend(other.warnings);
        self.opened |= other.opened;
    }
}
