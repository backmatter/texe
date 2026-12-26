use std::path::Path;

use crate::TexeError;
use crate::build::{BuildContext, EngineRun};
use crate::config::ProjectManifest;
use crate::diagnostics::{self, Diagnostic, Failure, Names, Paper, Severity};
use crate::package::UnresolvedInput;

/// How the names in the log of a program lead to files of the paper. All engines
/// but the native engine run in the project's root.
pub(super) fn names<'a>(project_root: &'a Path, manifest: &ProjectManifest) -> Names<'a> {
    let entry = project_root.join(&manifest.project.entry);
    let root = project_root.to_path_buf();
    let beside = entry
        .parent()
        .map_or_else(|| root.clone(), Path::to_path_buf);
    let mut roots = if manifest.toolchain.engine == "shipout" {
        vec![beside, root]
    } else {
        vec![root, beside]
    };
    let declared = manifest.inputs.roots.iter();
    let declared = declared.chain(&manifest.bibliography.roots);
    roots.extend(declared.map(|declared| project_root.join(declared)));
    let output = project_root
        .join(&manifest.project.build_dir)
        .join("output");
    Names {
        project_root,
        roots,
        entry,
        generated: output.join(".texe-generated"),
    }
}

impl BuildContext<'_> {
    pub(super) fn names(&self) -> Names<'_> {
        names(self.project_root, self.manifest)
    }

    /// Why an engine has failed.
    pub(super) fn engine_failure(&self, run: &EngineRun) -> TexeError {
        let limit = super::generated::MAX_METADATA;
        let log = super::generated::text_local(&run.log_path, limit).unwrap_or_default();
        let stdout = String::from_utf8_lossy(&run.stdout);
        let stderr = String::from_utf8_lossy(&run.stderr);
        // The native engine says itself what is wrong.
        let diagnostics = if run.diagnostics.is_empty() {
            let names = self.names();
            let paper = Paper::new(&names, &self.manifest.project.entry);
            diagnostics::log::errors(&paper, &log, &stdout, &stderr)
        } else {
            run.diagnostics.clone()
        };
        let stdout = if run.diagnostics.is_empty() {
            &*stdout
        } else {
            ""
        };
        let details = [&*log, stdout, &*stderr];
        let details = details.into_iter().filter(|text| !text.trim().is_empty());
        let details = details.collect::<Vec<_>>().join("\n\n");
        self.failure(diagnostics, Some(&run.log_path), details)
    }

    pub(super) fn failure(
        &self,
        diagnostics: Vec<Diagnostic>,
        log: Option<&Path>,
        details: String,
    ) -> TexeError {
        let entry = &self.manifest.project.entry;
        let failure = Failure::new(self.project_root, entry, diagnostics, log, details);
        TexeError::Diagnostic(Box::new(failure))
    }

    /// A document without anything on its pages has no PDF.
    pub(super) fn no_pages(&self, log: &Path, remarks: &[Diagnostic]) -> TexeError {
        let names = self.names();
        let paper = Paper::new(&names, &self.manifest.project.entry);
        let mut list = vec![diagnostics::log::no_pages(&paper)];
        list.extend(remarks.iter().filter(|one| one.code != "no-pages").cloned());
        self.failure(list, Some(log), String::new())
    }

    /// The files that a document asks for and nobody has.
    pub(super) fn unresolved_inputs(&self, inputs: &[UnresolvedInput]) -> TexeError {
        let names = self.names();
        let paper = Paper::new(&names, &self.manifest.project.entry);
        let list = inputs.iter().map(|input| {
            let mut found = diagnostics::log::unresolved(&paper, &input.requested);
            found
                .notes
                .push(format!("pqty found no package for it: {}", input.reason));
            found
        });
        self.failure(list.collect(), None, String::new())
    }

    pub(super) fn package_error_with_engine_context(
        &self,
        error: TexeError,
        run: &EngineRun,
    ) -> TexeError {
        if let TexeError::LockIncomplete { message, .. } = error {
            let failure = (!run.status.success()).then(|| self.engine_failure(run));
            let paper = match failure {
                Some(TexeError::Diagnostic(mut failure)) => {
                    failure.lack_of_the_lock();
                    Some(failure)
                }
                _ => None,
            };
            return TexeError::LockIncomplete { message, paper };
        }
        // A download that failed or was forbidden is the cause; the engine error
        // that follows from the missing package is only its consequence.
        if run.status.success()
            || error.category() == crate::ux::ErrorCategory::Network
            || matches!(
                error,
                TexeError::Packages {
                    forbidden: true,
                    ..
                }
            )
        {
            error
        } else {
            self.engine_failure(run)
        }
    }

    /// What a run that has made a PDF still says.
    pub(super) fn run_warnings(&self, run: &EngineRun) -> Vec<Diagnostic> {
        if self.toolchain.engine == "shipout" {
            return run.diagnostics.clone();
        }
        let limit = super::generated::MAX_METADATA;
        let Ok(log) = super::generated::text_local(&run.log_path, limit) else {
            return Vec::new();
        };
        let names = self.names();
        let paper = Paper::new(&names, &self.manifest.project.entry);
        diagnostics::log::warnings(&paper, &log)
    }
}

/// Whether a document has no page, as the native engine says it.
pub(super) fn has_no_pages(diagnostics: &[Diagnostic]) -> bool {
    let mut list = diagnostics.iter();
    list.any(|one| one.severity != Severity::Error && one.code == "no-pages")
}
