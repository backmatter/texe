//! Bibliographies for biblatex in papers that TeX Live builds.
//!
//! Shipout makes them, like those of its own papers. This gives it the control file
//! of the last pass and the databases of the paper.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::TexeError;
use crate::build::auxiliary::{ProcessorState, files_below};
use crate::build::bibliography::{
    BibliographyContext, project_bibliography_files, search_roots, write_absolute,
};
use crate::build::process::{is_protected_build, source_read_roots};
use crate::build::{errors, generated};
use crate::diagnostics::{self, Diagnostic, Paper};
use crate::progress::PhaseKind;

/// Where the databases of a paper are.
struct Databases {
    /// Shipout looks for a name in these, one after the other.
    folders: Vec<PathBuf>,
    /// Then in all folders below them, as TeX does.
    files: Vec<PathBuf>,
    /// The folders that a protected build may read.
    allowed: Option<Vec<PathBuf>>,
    /// What Shipout has asked for, and where that is.
    asked: Mutex<Vec<(String, Option<PathBuf>)>>,
}

impl Databases {
    fn new(
        context: &BibliographyContext<'_>,
        control: &Path,
        protected: bool,
    ) -> Result<Self, TexeError> {
        let beside = control.parent().unwrap_or(context.output_dir);
        let packages = ["bibtex/bib", "biblatex/bib"].map(|path| context.texmf.join(path));
        let mut folders = search_roots(context.project_root, context.manifest, beside);
        let entry = context.project_root.join(&context.manifest.project.entry);
        folders.extend(entry.parent().map(Path::to_path_buf));
        let own = project_bibliography_files(context.project_root, context.manifest)?;
        let mut files: Vec<_> = own.into_iter().collect();
        for packages in packages.iter().filter(|path| path.is_dir()) {
            let is_database = |path: &Path| path.extension() == Some(OsStr::new("bib"));
            let mut found = files_below(packages, |path, _| is_database(path))?;
            found.sort();
            files.extend(found);
        }
        let allowed = protected.then(|| {
            let mut allowed = source_read_roots(context.project_root, context.manifest)?;
            let own = [context.project_root, context.texmf];
            allowed.extend(own.iter().filter_map(|path| path.canonicalize().ok()));
            Ok::<_, TexeError>(allowed)
        });
        Ok(Self {
            folders,
            files,
            allowed: allowed.transpose()?,
            asked: Mutex::default(),
        })
    }

    fn allows(&self, path: &Path) -> bool {
        self.allowed.as_ref().is_none_or(|roots| {
            let path = path.canonicalize();
            path.is_ok_and(|path| roots.iter().any(|root| path.starts_with(root)))
        })
    }

    fn place(&self, name: &str) -> Option<PathBuf> {
        let name = name.trim_start_matches("./");
        let folders = self.folders.iter().map(|folder| folder.join(name));
        let below = self.files.iter().filter(|path| path.ends_with(name));
        let mut places = folders.chain(below.cloned());
        places.find(|path| path.is_file() && self.allows(path))
    }

    fn find(&self, name: &str) -> Option<Vec<u8>> {
        let place = self.place(name);
        let bytes = place.as_ref().and_then(|place| fs::read(place).ok());
        let mut asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        asked.push((name.to_owned(), place.filter(|_| bytes.is_some())));
        bytes
    }

    fn asked(&self) -> Vec<(String, Option<PathBuf>)> {
        let asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        asked.clone()
    }
}

/// What of a control file (`.bcf`) the bibliography depends on.
///
/// The file declares by what the entries are sorted, so the order and repetition of
/// citations matter only to a template that sorts by them (`citeorder`, as
/// biblatex's `none` does). Otherwise each section's set of cited keys is what
/// counts: a later pass that cites the same keys in another order (floats and
/// captions move once the bibliography exists) must not make it again. Anything
/// unexpected keeps the whole file.
pub(super) fn control_identity(bytes: &[u8]) -> Vec<u8> {
    if bytes
        .windows(b"citeorder".len())
        .any(|window| window == b"citeorder")
    {
        return bytes.to_vec();
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return bytes.to_vec();
    };
    let mut identity = String::with_capacity(text.len());
    let mut section: Option<BTreeSet<String>> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some(citation) = trimmed
            .strip_prefix("<bcf:citekey")
            .and_then(|rest| rest.strip_suffix("</bcf:citekey>"))
        {
            let (Some(keys), Some((attributes, key))) =
                (section.as_mut(), citation.split_once('>'))
            else {
                return bytes.to_vec();
            };
            let attributes = attributes
                .split_whitespace()
                .filter(|attribute| {
                    !attribute.starts_with("order=") && !attribute.starts_with("intorder=")
                })
                .collect::<Vec<_>>()
                .join(" ");
            keys.insert(format!("{attributes}>{key}"));
            continue;
        }
        if trimmed.starts_with("<bcf:section ") {
            if section.is_some() {
                return bytes.to_vec();
            }
            section = Some(BTreeSet::new());
        } else if trimmed == "</bcf:section>" {
            let Some(keys) = section.take() else {
                return bytes.to_vec();
            };
            for key in keys {
                identity.push_str("<bcf:citekey ");
                identity.push_str(&key);
                identity.push('\n');
            }
        }
        identity.push_str(line);
    }
    if section.is_some() {
        return bytes.to_vec();
    }
    identity.into_bytes()
}

/// Make the bibliography that a control file asks for, unless this build has done so.
/// Returns whether the next pass reads another one.
pub(super) fn make(
    context: &BibliographyContext<'_>,
    control: &Path,
    state: &mut ProcessorState,
) -> Result<bool, TexeError> {
    let bytes = generated::read_local(control, generated::MAX_METADATA)?;
    let digest = hex::encode(Sha256::digest(control_identity(&bytes)));
    if state.processed.get(control) == Some(&digest) {
        return Ok(false);
    }
    let stem = control.file_stem().and_then(OsStr::to_str);
    let stem = stem.unwrap_or("document");
    let build_root = context
        .project_root
        .join(&context.manifest.project.build_dir);
    let protected = is_protected_build(context.project_root, &build_root);
    // Only a protected build has a paper that nobody here has written.
    let limit = protected.then(crate::compiler_sandbox::compiler_timeout);
    let limit = limit.transpose()?.map(Duration::from_secs);
    let databases = Arc::new(Databases::new(context, control, protected)?);
    let label = format!("making the bibliography of {stem}");
    let made = context.progress.phase(PhaseKind::Bibliography, label, || {
        let shipout = crate::shipout::load(context.toolchain.offline)?;
        let databases = databases.clone();
        let find = Arc::new(move |name: &str| databases.find(name));
        crate::shipout::bibliography(shipout, bytes, find, limit)
    })?;
    let asked = databases.asked();
    let mut bibliography = made.bibliography;
    let mut said = place(context, made.diagnostics, &asked);
    // The author can supply the bibliography in the place of the databases.
    let entry = context.project_root.join(&context.manifest.project.entry);
    let own = entry.with_file_name(format!("{stem}.bbl"));
    let lacks_databases = asked
        .iter()
        .any(|(name, place)| place.is_none() && name != SETTINGS);
    if (lacks_databases || bibliography.is_none()) && own.is_file() {
        bibliography = None;
        said.clear();
    }
    let output = control.with_extension("bbl");
    let before = generated::optional(
        context.project_root,
        context.output_dir,
        &output,
        generated::MAX_ARTIFACT,
    )?;
    let is_new = before != bibliography;
    if is_new {
        match &bibliography {
            Some(bibliography) => write_absolute(&output, bibliography)?,
            None => generated::remove(context.project_root, &output)?,
        }
    }
    state.made(control.to_path_buf(), digest, said, is_new);
    Ok(is_new)
}

/// The settings of Biber, which Shipout only asks for to say that they do nothing.
const SETTINGS: &str = "biber.conf";

/// Say where in the project the databases are, and where the paper names the ones
/// that are not there.
fn place(
    context: &BibliographyContext<'_>,
    mut said: Vec<Diagnostic>,
    asked: &[(String, Option<PathBuf>)],
) -> Vec<Diagnostic> {
    let names = errors::names(context.project_root, context.manifest);
    let paper = Paper::new(&names, &context.manifest.project.entry);
    let missing: BTreeSet<_> = asked.iter().filter(|(_, place)| place.is_none()).collect();
    for (name, _) in missing {
        let placed = diagnostics::log::missing_bibliography(&paper, name);
        for one in said.iter_mut().filter(|one| one.message == placed.message) {
            let severity = one.severity;
            *one = placed.clone();
            one.severity = severity;
        }
    }
    diagnostics::rename_files(&mut said, |name| {
        let mut found = asked.iter().filter(|(asked, _)| asked == name);
        let place = found.find_map(|(_, place)| place.as_deref());
        let place = place.and_then(|place| place.strip_prefix(context.project_root).ok());
        place.map_or_else(
            || name.to_owned(),
            |place| place.to_string_lossy().replace('\\', "/"),
        )
    });
    said
}

#[cfg(test)]
mod tests {
    #[test]
    fn another_run_follows_the_cited_keys_not_their_order() {
        use super::control_identity;
        let control = |citations: &str, template: &str| {
            format!(
                "<?xml version=\"1.0\"?>\n<bcf:controlfile>\n  <bcf:sortingtemplate name=\"{template}\">\n  <bcf:section number=\"0\">\n{citations}  </bcf:section>\n</bcf:controlfile>\n"
            )
        };
        let first = "    <bcf:citekey order=\"1\" intorder=\"1\">gu2020hippo</bcf:citekey>\n    <bcf:citekey order=\"2\" intorder=\"1\">dao2023hungry</bcf:citekey>\n";
        // A later pass cites the same keys in another order, one of them twice.
        let reordered = "    <bcf:citekey order=\"1\" intorder=\"1\">dao2023hungry</bcf:citekey>\n    <bcf:citekey order=\"2\" intorder=\"1\">gu2020hippo</bcf:citekey>\n    <bcf:citekey order=\"3\" intorder=\"1\">dao2023hungry</bcf:citekey>\n";
        let added = "    <bcf:citekey order=\"1\" intorder=\"1\">gu2020hippo</bcf:citekey>\n    <bcf:citekey order=\"2\" intorder=\"1\">pile</bcf:citekey>\n";
        let id = |citations: &str, template: &str| {
            control_identity(control(citations, template).as_bytes())
        };
        assert_eq!(id(first, "nyt"), id(reordered, "nyt"));
        assert_ne!(id(first, "nyt"), id(added, "nyt"));
        // Sorting by citation order (biblatex's `none`) depends on the order.
        let by_citation = "nyt\"><bcf:sortitem order=\"1\">citeorder</bcf:sortitem><x name=\"";
        assert_ne!(id(first, by_citation), id(reordered, by_citation));
        // A citation outside any section keeps the whole file.
        let stray = "<bcf:citekey order=\"1\" intorder=\"1\">x</bcf:citekey>\n";
        assert_eq!(control_identity(stray.as_bytes()), stray.as_bytes());
    }
}
