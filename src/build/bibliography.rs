use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use crate::TexeError;
use crate::build::auxiliary::{self, ProcessorState, files_below};
use crate::build::process::{
    is_protected_build, managed_path, protected_output, raw_bundled_biber_output,
    raw_engine_output, raw_output, search_path_from,
};
use crate::config::ProjectManifest;
use crate::progress::{PhaseKind, Progress};
use crate::toolchain::{
    ResolvedToolchain, ensure_bundled_biber, ensure_managed_biber, resolve_executable,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BibliographyProcessor {
    Bibtex,
    Biber,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BibliographyControl {
    path: PathBuf,
    processor: BibliographyProcessor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BibliographyExecutable {
    path: PathBuf,
    library_dir: Option<PathBuf>,
    par_cache: Option<PathBuf>,
}

pub(super) struct BibliographyContext<'a> {
    pub(super) project_root: &'a Path,
    pub(super) manifest: &'a ProjectManifest,
    pub(super) toolchain: &'a ResolvedToolchain,
    pub(super) texmf: &'a Path,
    pub(super) output_dir: &'a Path,
    pub(super) recorder_path: &'a Path,
    pub(super) progress: &'a Progress,
    /// Shipout makes the bibliographies of BibTeX itself.
    pub(super) only_biber: bool,
}

pub(super) fn process_pending(
    context: &BibliographyContext<'_>,
    state: &mut ProcessorState,
) -> Result<bool, TexeError> {
    let controls = bibliography_controls(
        context.project_root,
        context.output_dir,
        context.recorder_path,
    )?;
    let mut ran = false;
    for control in controls {
        if context.only_biber && control.processor != BibliographyProcessor::Biber {
            continue;
        }
        let digest = persistent_control_digest(&control, context)?;
        let output = control.path.with_extension("bbl");
        let persistent_cache = persistent_cache_supported(&control, context.manifest);
        let cache_key = persistent_cache
            .then(|| auxiliary::relative_path(context.output_dir, &control.path))
            .flatten();
        let key = cache_key.as_deref();
        if state.up_to_date(&control.path, &digest, key, context.output_dir, &output) {
            continue;
        }
        let name = match control.processor {
            BibliographyProcessor::Bibtex => "BibTeX",
            BibliographyProcessor::Biber => "Biber",
        };
        let stem = control
            .path
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or("document");
        context.progress.phase(
            PhaseKind::Bibliography,
            format!("running {name} for {stem}"),
            || {
                run_bibliography_processor(
                    context.project_root,
                    context.manifest,
                    context.toolchain,
                    context.texmf,
                    context.output_dir,
                    &control,
                )
            },
        )?;
        state.finished(control.path, digest, cache_key, context.output_dir, &output);
        ran = true;
    }
    Ok(ran)
}

fn bibliography_controls(
    project_root: &Path,
    output_dir: &Path,
    recorder_path: &Path,
) -> Result<Vec<BibliographyControl>, TexeError> {
    let mut candidates = BTreeSet::new();
    let recorder = super::generated::optional(
        project_root,
        output_dir,
        recorder_path,
        super::generated::MAX_METADATA,
    )?;
    if let Some(recorder) = recorder {
        let recorder = String::from_utf8_lossy(&recorder);
        for line in recorder.lines() {
            let Some(path) = line.strip_prefix("OUTPUT ") else {
                continue;
            };
            let path = PathBuf::from(path);
            let path = if path.is_absolute() {
                path
            } else {
                project_root.join(path)
            };
            if path.starts_with(output_dir)
                && matches!(
                    path.extension().and_then(OsStr::to_str),
                    Some("aux" | "bcf")
                )
                && path.is_file()
            {
                candidates.insert(path);
            }
        }
    }
    if candidates.is_empty() {
        candidates.extend(files_below(output_dir, |path, kind| {
            let extension = path.extension().and_then(OsStr::to_str);
            kind.is_file() && matches!(extension, Some("aux" | "bcf"))
        })?);
    }

    let biber_stems = candidates
        .iter()
        .filter(|path| path.extension() == Some(OsStr::new("bcf")))
        .filter_map(|path| path.with_extension("").file_name().map(OsStr::to_os_string))
        .collect::<BTreeSet<_>>();
    let mut controls = Vec::new();
    for path in candidates {
        match path.extension().and_then(OsStr::to_str) {
            Some("bcf") => controls.push(BibliographyControl {
                path,
                processor: BibliographyProcessor::Biber,
            }),
            Some("aux")
                if path
                    .file_stem()
                    .is_none_or(|stem| !biber_stems.contains(stem))
                    && bibtex_control_file(&path)? =>
            {
                controls.push(BibliographyControl {
                    path,
                    processor: BibliographyProcessor::Bibtex,
                });
            }
            _ => {}
        }
    }
    Ok(controls)
}

fn bibtex_control_file(path: &Path) -> Result<bool, TexeError> {
    let bytes = super::generated::read_local(path, super::generated::MAX_METADATA)?;
    Ok(bytes
        .split(|byte| *byte == b'\n')
        .any(|line| line.starts_with(br"\bibdata{"))
        && bytes
            .split(|byte| *byte == b'\n')
            .any(|line| line.starts_with(br"\bibstyle{")))
}

fn bibliography_control_digest(
    control: &BibliographyControl,
    output_dir: &Path,
) -> Result<String, TexeError> {
    let mut hasher = Sha256::new();
    match control.processor {
        BibliographyProcessor::Biber => {
            let bytes =
                super::generated::read_local(&control.path, super::generated::MAX_METADATA)?;
            hasher.update(biber_control_identity(&bytes));
        }
        BibliographyProcessor::Bibtex => {
            let mut contents = Vec::new();
            flatten_bibtex_auxiliary(
                &control.path,
                output_dir,
                &mut BTreeSet::new(),
                &mut contents,
            )?;
            hasher.update(contents);
        }
    }
    Ok(hex::encode(hasher.finalize()))
}

/// What of a Biber control file (`.bcf`) Biber's output depends on.
///
/// Biber sorts entries by the sorting templates the file declares, so the
/// order and repetition of citations matter only to a template that sorts by
/// citation order (`citeorder`, as biblatex's `none` does). Otherwise each
/// section's set of cited keys is what counts: a later pass that cites the
/// same keys in another order (floats and captions move once the bibliography
/// exists) must not rerun Biber on unchanged input. Anything unexpected keeps
/// the whole file.
pub(super) fn biber_control_identity(bytes: &[u8]) -> Vec<u8> {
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

fn persistent_control_digest(
    control: &BibliographyControl,
    context: &BibliographyContext<'_>,
) -> Result<String, TexeError> {
    let mut hasher = Sha256::new();
    hasher.update(bibliography_control_digest(control, context.output_dir)?.as_bytes());
    if context.toolchain.managed.is_none()
        && control.processor == BibliographyProcessor::Bibtex
        && context.manifest.bibliography.bibtex == "bibtex"
    {
        let executable = resolve_executable(context.project_root, "bibtex")?;
        hasher.update(auxiliary::required_file_digest(&executable)?.as_bytes());
    }
    for path in project_bibliography_files(context.project_root, context.manifest)? {
        let relative = path.strip_prefix(context.project_root).unwrap_or(&path);
        hasher.update(relative.as_os_str().as_encoded_bytes());
        hasher.update(b"\0");
        hasher.update(auxiliary::required_file_digest(&path)?.as_bytes());
        hasher.update(b"\0");
    }
    Ok(hex::encode(hasher.finalize()))
}

fn persistent_cache_supported(control: &BibliographyControl, manifest: &ProjectManifest) -> bool {
    match control.processor {
        BibliographyProcessor::Bibtex => manifest.bibliography.bibtex == "bibtex",
        BibliographyProcessor::Biber => manifest.bibliography.biber == "biber",
    }
}

fn project_bibliography_files(
    project_root: &Path,
    manifest: &ProjectManifest,
) -> Result<BTreeSet<PathBuf>, TexeError> {
    let excluded = [
        project_root.join(&manifest.project.build_dir),
        project_root.join(&manifest.packages.texmf),
    ];
    let mut files = BTreeSet::new();
    let mut pending = vec![project_root.to_path_buf()];
    pending.extend(
        manifest
            .bibliography
            .roots
            .iter()
            .map(|root| project_root.join(root)),
    );
    let mut visited = BTreeSet::new();
    while let Some(directory) = pending.pop() {
        if excluded
            .iter()
            .any(|excluded| directory.starts_with(excluded))
            || !visited.insert(directory.clone())
        {
            continue;
        }
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(TexeError::Io {
                    path: directory,
                    source,
                });
            }
        };
        for entry in entries {
            let entry = entry.map_err(|source| TexeError::Io {
                path: directory.clone(),
                source,
            })?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(|source| TexeError::Io {
                path: path.clone(),
                source,
            })?;
            if file_type.is_dir() {
                pending.push(path);
            } else if matches!(
                path.extension().and_then(OsStr::to_str),
                Some("bib" | "bst")
            ) && path.is_file()
            {
                files.insert(path);
            }
        }
    }
    Ok(files)
}

fn bibtex_auxiliary_include(line: &[u8]) -> Option<&str> {
    let value = line
        .strip_prefix(br"\@input{")?
        .strip_suffix(b"}")
        .and_then(|value| std::str::from_utf8(value).ok())?;
    (!value.is_empty()).then_some(value)
}

#[allow(clippy::too_many_lines)]
fn run_bibliography_processor(
    project_root: &Path,
    manifest: &ProjectManifest,
    toolchain: &ResolvedToolchain,
    texmf: &Path,
    output_dir: &Path,
    control: &BibliographyControl,
) -> Result<(), TexeError> {
    let (name, configured) = match control.processor {
        BibliographyProcessor::Bibtex => ("BibTeX", manifest.bibliography.bibtex.as_str()),
        BibliographyProcessor::Biber => ("Biber", manifest.bibliography.biber.as_str()),
    };
    let executable =
        resolve_bibliography_executable(project_root, toolchain, control.processor, configured)?;
    let directory = control.path.parent().ok_or_else(|| {
        TexeError::Build(format!(
            "bibliography control file has no parent: {}",
            control.path.display()
        ))
    })?;
    let stem = control
        .path
        .file_stem()
        .and_then(OsStr::to_str)
        .ok_or_else(|| {
            TexeError::Build(format!(
                "bibliography control file must have a UTF-8 stem: {}",
                control.path.display()
            ))
        })?;
    let bibtex_proxy = if control.processor == BibliographyProcessor::Bibtex {
        Some(BibtexControlProxy::create(&control.path, output_dir)?)
    } else {
        None
    };
    let processor_stem = bibtex_proxy
        .as_ref()
        .map_or(stem, |proxy| proxy.stem.as_str());
    let protected = is_protected_build(
        project_root,
        &project_root.join(&manifest.project.build_dir),
    );
    let mut arguments = vec![OsString::from(processor_stem)];
    if protected && control.processor == BibliographyProcessor::Biber {
        arguments.insert(0, OsString::from("--noconf"));
    }
    let mut environment = bibliography_environment(project_root, manifest, texmf, directory);
    if let Some(managed) = &toolchain.managed {
        environment.push((
            OsString::from("PATH"),
            managed_bibliography_path(&executable.path, &managed.binary_dir)?,
        ));
    } else if executable.par_cache.is_some() && !protected {
        environment.push((
            OsString::from("PATH"),
            bundled_biber_path(&executable.path)?,
        ));
    }
    if let Some(library_dir) = &executable.library_dir
        && library_dir.is_dir()
    {
        environment.push((
            OsString::from("LD_LIBRARY_PATH"),
            library_dir.as_os_str().to_os_string(),
        ));
    }
    // Protected runs use the shared PAR runtime of the pinned executable
    // (outside every project, so also usable where hosted job filesystems are
    // non-executable). Only the trusted parent populates it, under the shared
    // cache guard; source interpreters receive read/exec and a per-run view in
    // the project's build directory.
    let shared = protected && cfg!(unix);
    let _shared_cache_guard =
        if shared {
            executable
                .par_cache
                .as_ref()
                .map(|cache| {
                    crate::guard::BuildGuard::acquire(cache.parent().ok_or_else(|| {
                        TexeError::Build("Invalid bibliography runtime cache".into())
                    })?)
                })
                .transpose()?
        } else {
            None
        };
    let private_cache = protected.then(|| {
        project_root
            .join(&manifest.project.build_dir)
            .join("biber-cache")
    });
    let par_cache = executable.par_cache.as_ref().map(|cache| {
        if shared {
            cache
        } else {
            private_cache.as_ref().unwrap_or(cache)
        }
    });
    if let Some(cache) = par_cache {
        create_par_cache(project_root, cache, protected && !shared)?;
        environment.push((
            OsString::from("PAR_GLOBAL_TEMP"),
            cache.as_os_str().to_os_string(),
        ));
        environment.push((
            OsString::from("PAR_GLOBAL_TMPDIR"),
            cache.as_os_str().to_os_string(),
        ));
    }
    let _places = (control.processor == BibliographyProcessor::Biber)
        .then(|| BiberPlaces::write(&control.path, &bibliography_roots(project_root, manifest)))
        .transpose()?;
    let output = if protected {
        if let Some(cache) = par_cache {
            // The shared runtime is written only by this trusted parent and is
            // read/execute-only to every compiler, so one that finished
            // unpacking stays valid for the same executable. Reuse it rather
            // than unpacking the PAR bundle again (about 12 s per Biber run).
            // A project-private runtime (where the shared one is unavailable)
            // is writable by that project's compilers and is always unpacked
            // afresh.
            if !(shared && par_cache_ready(cache, &executable.path)) {
                // Only the pinned processor's version mode runs before isolation,
                // so its executable PAR files can be extracted without exposing
                // compiler-driven chmod to the researcher's source tree.
                // An earlier compiler could have changed its writable PAR cache.
                // Never execute those bytes in the unsandboxed parent preparation.
                fs::remove_dir_all(cache).map_err(|source| TexeError::Io {
                    path: cache.clone(),
                    source,
                })?;
                create_par_cache(project_root, cache, !shared)?;
                let mut warm = crate::process::command(&executable.path);
                warm.env_clear()
                    .args(["--noconf", "--version"])
                    .current_dir(cache);
                for (name, value) in &environment {
                    warm.env(name, value);
                }
                warm.env("HOME", cache)
                    .env("TMPDIR", cache)
                    .env("TEMP", cache)
                    .env("TMP", cache);
                let warmed = warm.output().map_err(|source| TexeError::Spawn {
                    tool: executable.path.clone(),
                    source,
                })?;
                if !warmed.status.success() {
                    return Err(TexeError::Build(format!(
                        "Could not prepare the pinned bibliography processor: {}",
                        String::from_utf8_lossy(&warmed.stderr).trim()
                    )));
                }
                crate::compiler_sandbox::prepare_biber_native_libraries(project_root, cache)?;
                if shared {
                    mark_par_cache_ready(cache, &executable.path)?;
                }
            }
            #[cfg(unix)]
            if shared {
                let view = private_cache
                    .as_ref()
                    .ok_or_else(|| TexeError::Build("Missing bibliography cache view".into()))?;
                prepare_biber_runtime_view(project_root, cache, view)?;
                for (name, value) in &mut environment {
                    if matches!(name.to_str(), Some("PAR_GLOBAL_TEMP" | "PAR_GLOBAL_TMPDIR")) {
                        view.as_os_str().clone_into(value);
                    }
                }
            }
        }
        let reads = executable
            .library_dir
            .iter()
            .cloned()
            .chain(super::process::source_read_roots(project_root, manifest)?)
            .chain(par_cache.filter(|_| shared).cloned())
            .collect::<Vec<_>>();
        let executes = par_cache.into_iter().cloned().collect::<Vec<_>>();
        protected_output(
            project_root,
            toolchain,
            &executable.path,
            &arguments,
            directory,
            &environment,
            &[project_root.join(&manifest.project.build_dir)],
            &reads,
            &executes,
        )?
    } else if executable.par_cache.is_some() {
        raw_bundled_biber_output(&executable.path, &arguments, directory, &environment)?
    } else if toolchain.managed.is_some() {
        raw_engine_output(&executable.path, &arguments, directory, &environment)?
    } else {
        raw_output(&executable.path, &arguments, directory, &environment)?
    };
    if output.status.success() {
        if let Some(proxy) = &bibtex_proxy {
            proxy.publish(control)?;
        }
        return Ok(());
    }
    let published_log = control.path.with_extension("blg");
    let mut processor_log = published_log.clone();
    if let Some(proxy) = &bibtex_proxy {
        processor_log = proxy.blg();
        // Best effort: the error below is what matters.
        let _ = proxy.publish_log(control);
    }
    Err(super::processor_errors::failure(
        project_root,
        manifest,
        name,
        &super::generated::log_local(&processor_log).unwrap_or_default(),
        &output,
        &published_log,
    ))
}

/// Biber asks `kpsewhich` for a file that is not beside its control file, which
/// is there only with a TeX installation. As long as this lives, the control
/// file names the files of the paper by where they are. What nobody can find
/// here keeps its name, for `kpsewhich` or for the error of Biber.
struct BiberPlaces<'a> {
    control: &'a Path,
    before: Vec<u8>,
}

impl<'a> BiberPlaces<'a> {
    fn write(control: &'a Path, roots: &[PathBuf]) -> Result<Option<Self>, TexeError> {
        let before = super::generated::read_local(control, super::generated::MAX_METADATA)?;
        let Some(text) = std::str::from_utf8(&before).ok().and_then(|text| {
            let beside = control.parent()?;
            biber_control_with_places(text, |name| {
                // A file beside the control file is found, and may be of this run.
                if beside.join(name).is_file() {
                    return None;
                }
                let found = roots.iter().map(|root| root.join(name));
                std::path::absolute(found.into_iter().find(|path| path.is_file())?).ok()
            })
        }) else {
            return Ok(None);
        };
        write_absolute(control, text.as_bytes())?;
        Ok(Some(Self { control, before }))
    }
}

impl Drop for BiberPlaces<'_> {
    fn drop(&mut self) {
        // One that stays is only another control file: the next build writes it anew.
        let _ = write_absolute(self.control, &self.before);
    }
}

/// A Biber control file with the place of every file that `place` finds, or
/// None if it finds none.
fn biber_control_with_places(
    text: &str,
    place: impl Fn(&str) -> Option<PathBuf>,
) -> Option<String> {
    const END: &str = "</bcf:datasource>";
    let mut changed = false;
    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let place = line
            .trim_start()
            .strip_prefix("<bcf:datasource ")
            .and_then(|source| {
                let (attributes, rest) = source.split_once('>')?;
                let name = rest.trim_end().strip_suffix(END)?;
                let name = name
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&");
                let path = attributes
                    .contains("type=\"file\"")
                    .then(|| place(&name))??;
                let path = path.to_str()?.to_owned();
                Some((line.split_once('>')?.0, path))
            });
        let Some((start, path)) = place else {
            result.push_str(line);
            continue;
        };
        let path = path
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        for part in [start, ">", &path, END, "\n"] {
            result.push_str(part);
        }
        changed = true;
    }
    changed.then_some(result)
}

/// Write a generated file whose folder may be reached by no link.
fn write_absolute(path: &Path, bytes: &[u8]) -> Result<(), TexeError> {
    let absolute = std::path::absolute(path).map_err(|source| TexeError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let anchor = absolute
        .ancestors()
        .last()
        .ok_or_else(|| TexeError::Build("Invalid bibliography control path".into()))?;
    super::generated::write(anchor, &absolute, bytes)
}

/// BibTeX interprets a resource beginning with `./` relative to its process
/// directory and bypasses `BIBINPUTS`/`BSTINPUTS`. texe must run it beside the
/// generated `.aux` so the `.bbl` lands in the private output tree, while
/// upstream projects commonly assume BibTeX runs at the project root.
///
/// Feed BibTeX a private, flattened control file which strips only that
/// redundant leading marker. All other paths and citation order stay intact,
/// and the configured confined search roots still decide what can be read.
struct BibtexControlProxy {
    path: PathBuf,
    stem: String,
}

impl BibtexControlProxy {
    fn create(control: &Path, output_root: &Path) -> Result<Self, TexeError> {
        let mut contents = br"\relax
"
        .to_vec();
        flatten_bibtex_auxiliary(control, output_root, &mut BTreeSet::new(), &mut contents)?;
        let directory = control.parent().ok_or_else(|| {
            TexeError::Build(format!(
                "bibliography control file has no parent: {}",
                control.display()
            ))
        })?;
        let absolute = std::path::absolute(control).map_err(|source| TexeError::Io {
            path: control.into(),
            source,
        })?;
        let anchor = absolute
            .ancestors()
            .last()
            .ok_or_else(|| TexeError::Build("Invalid bibliography control path".into()))?;
        super::generated::validate_parent(anchor, &absolute)?;
        for nonce in 0..100u32 {
            let mut hasher = Sha256::new();
            hasher.update(control.as_os_str().as_encoded_bytes());
            hasher.update(std::process::id().to_le_bytes());
            hasher.update(nonce.to_le_bytes());
            let suffix = &hex::encode(hasher.finalize())[..16];
            let stem = format!("texe-bibtex-{suffix}");
            let path = directory.join(format!("{stem}.aux"));
            match fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)
            {
                Ok(mut file) => {
                    file.write_all(&contents)
                        .and_then(|()| file.sync_all())
                        .map_err(|source| TexeError::Io {
                            path: path.clone(),
                            source,
                        })?;
                    return Ok(Self { path, stem });
                }
                Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(source) => {
                    return Err(TexeError::Io {
                        path: path.clone(),
                        source,
                    });
                }
            }
        }
        Err(TexeError::Build(format!(
            "could not reserve a private BibTeX control beside {}",
            control.display()
        )))
    }

    fn bbl(&self) -> PathBuf {
        self.path.with_extension("bbl")
    }

    fn blg(&self) -> PathBuf {
        self.path.with_extension("blg")
    }

    fn publish(&self, control: &BibliographyControl) -> Result<(), TexeError> {
        let bbl = self.bbl();
        let bytes = super::generated::read_local(&bbl, super::generated::MAX_METADATA)?;
        write_absolute(&control.path.with_extension("bbl"), &bytes)?;
        self.publish_log(control)
    }

    /// Keep BibTeX's transcript beside the document's own `.aux`, where a
    /// failed run's error message points and the proxy's files do not last.
    fn publish_log(&self, control: &BibliographyControl) -> Result<(), TexeError> {
        let blg = self.blg();
        if let Ok(bytes) = super::generated::read_local(&blg, super::generated::MAX_METADATA) {
            write_absolute(&control.path.with_extension("blg"), &bytes)?;
        }
        Ok(())
    }
}

impl Drop for BibtexControlProxy {
    fn drop(&mut self) {
        for path in [&self.path, &self.bbl(), &self.blg()] {
            if let Ok(absolute) = std::path::absolute(path)
                && let Some(anchor) = absolute.ancestors().last()
            {
                let _ = super::generated::remove(anchor, &absolute);
            }
        }
    }
}

fn flatten_bibtex_auxiliary(
    path: &Path,
    output_root: &Path,
    visited: &mut BTreeSet<PathBuf>,
    output: &mut Vec<u8>,
) -> Result<(), TexeError> {
    let canonical = fs::canonicalize(path).map_err(|source| TexeError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let root = fs::canonicalize(output_root).map_err(|source| TexeError::Io {
        path: output_root.to_path_buf(),
        source,
    })?;
    if !canonical.starts_with(&root) || !visited.insert(canonical.clone()) {
        return Ok(());
    }
    let bytes = super::generated::read_local(path, super::generated::MAX_METADATA)?;
    for line in bytes.split(|byte| *byte == b'\n') {
        if output.len()
            > usize::try_from(super::generated::MAX_METADATA)
                .expect("bounded output limit fits usize")
            || visited.len() > 1000
        {
            return Err(TexeError::Build(
                "Flattened bibliography controls exceeded their size limit".into(),
            ));
        }
        if line.starts_with(br"\citation{") {
            output.extend_from_slice(line);
            output.push(b'\n');
        } else if line.starts_with(br"\bibdata{") || line.starts_with(br"\bibstyle{") {
            output.extend(normalize_bibtex_project_relative_paths(line));
            output.push(b'\n');
        } else if let Some(include) = bibtex_auxiliary_include(line) {
            let child = canonical.parent().unwrap_or(&root).join(include);
            if child.is_file() {
                flatten_bibtex_auxiliary(&child, &root, visited, output)?;
            }
        }
    }
    Ok(())
}

fn normalize_bibtex_project_relative_paths(line: &[u8]) -> Vec<u8> {
    let Some(open) = line.iter().position(|byte| *byte == b'{') else {
        return line.to_vec();
    };
    let Some(body) = line.get(open + 1..line.len().saturating_sub(1)) else {
        return line.to_vec();
    };
    if !line.ends_with(b"}") {
        return line.to_vec();
    }
    let mut normalized = line[..=open].to_vec();
    for (index, value) in body.split(|byte| *byte == b',').enumerate() {
        if index > 0 {
            normalized.push(b',');
        }
        let whitespace = value
            .iter()
            .position(|byte| !byte.is_ascii_whitespace())
            .unwrap_or(value.len());
        normalized.extend_from_slice(&value[..whitespace]);
        let mut path = &value[whitespace..];
        while path.starts_with(b"./") {
            path = &path[2..];
        }
        normalized.extend_from_slice(path);
    }
    normalized.push(b'}');
    normalized
}

fn resolve_bibliography_executable(
    project_root: &Path,
    toolchain: &ResolvedToolchain,
    processor: BibliographyProcessor,
    configured: &str,
) -> Result<BibliographyExecutable, TexeError> {
    if processor == BibliographyProcessor::Biber && configured == "biber" {
        let biber = if let Some(managed) = &toolchain.managed {
            ensure_managed_biber(managed)?
        } else {
            ensure_bundled_biber(toolchain.verification, toolchain.offline)?
        };
        return Ok(BibliographyExecutable {
            path: biber.executable,
            library_dir: Some(biber.library_dir),
            par_cache: Some(biber.cache_dir),
        });
    }
    if let Some(managed) = &toolchain.managed
        && processor == BibliographyProcessor::Bibtex
        && configured == "bibtex"
    {
        return Ok(BibliographyExecutable {
            path: managed.binary_dir.join("bibtex"),
            library_dir: None,
            par_cache: None,
        });
    }
    Ok(BibliographyExecutable {
        path: resolve_executable(project_root, configured)?,
        library_dir: None,
        par_cache: None,
    })
}

/// The folders of a paper with its bibliographies: its own, then those it names.
fn bibliography_roots(project_root: &Path, manifest: &ProjectManifest) -> Vec<PathBuf> {
    let named = &manifest.bibliography.roots;
    std::iter::once(project_root.to_path_buf())
        .chain(named.iter().map(|root| project_root.join(root)))
        .collect()
}

fn bibliography_environment(
    project_root: &Path,
    manifest: &ProjectManifest,
    texmf: &Path,
    working_directory: &Path,
) -> Vec<(OsString, OsString)> {
    let project_roots = bibliography_roots(project_root, manifest);
    let configured_roots = &project_roots[1..];
    let package_bibtex = texmf.join("bibtex/bib");
    let package_biblatex = texmf.join("biblatex/bib");
    let package_styles = texmf.join("bibtex/bst");
    let generated = working_directory.join(".texe-generated");
    // Biblatex writes <job>-blx.bib beside its auxiliary control. Include
    // this private output directory explicitly: setting BIBINPUTS replaces
    // kpathsea's default current-directory search.
    let mut bibliography_roots = vec![working_directory, generated.as_path(), project_root];
    bibliography_roots.extend(configured_roots.iter().map(PathBuf::as_path));
    bibliography_roots.extend([package_bibtex.as_path(), package_biblatex.as_path()]);
    let mut style_roots = vec![project_root];
    style_roots.extend(configured_roots.iter().map(PathBuf::as_path));
    style_roots.push(package_styles.as_path());
    let bibliography_inputs = search_path_from(&bibliography_roots, working_directory);
    let style_inputs = search_path_from(&style_roots, working_directory);
    vec![
        (OsString::from("BIBINPUTS"), bibliography_inputs),
        (OsString::from("BSTINPUTS"), style_inputs),
    ]
}

/// Biber's own folder and then those of the computer, for a Biber without a
/// managed TeX runtime. It has to find itself, see `managed_bibliography_path`.
fn bundled_biber_path(executable: &Path) -> Result<OsString, TexeError> {
    let folder = executable.parent().ok_or_else(|| {
        TexeError::Toolchain(format!("Biber is in no folder: {}", executable.display()))
    })?;
    Ok(super::process::shell_escape_path(folder))
}

/// Keep the selected processor discoverable alongside the managed TeX
/// runtime. PAR's macOS universal launcher re-executes an architecture-specific
/// image by command name, then uses that name to reopen its packed archive.
fn managed_bibliography_path(
    executable: &Path,
    runtime_binary_dir: &Path,
) -> Result<OsString, TexeError> {
    let executable_dir = executable.parent().ok_or_else(|| {
        TexeError::Toolchain(format!(
            "managed bibliography executable has no parent directory: {}",
            executable.display()
        ))
    })?;
    if executable_dir == runtime_binary_dir {
        return Ok(managed_path(runtime_binary_dir));
    }
    std::env::join_paths([executable_dir, runtime_binary_dir]).map_err(|error| {
        TexeError::Toolchain(format!(
            "managed bibliography path cannot be represented in PATH: {error}"
        ))
    })
}

fn create_par_cache(project_root: &Path, cache: &Path, private: bool) -> Result<(), TexeError> {
    if private {
        let relative = cache.strip_prefix(project_root).map_err(|_| {
            TexeError::Build("Private bibliography cache is outside the project".into())
        })?;
        return crate::build::generated::private_directory(project_root, relative);
    }
    fs::create_dir_all(cache).map_err(|source| TexeError::Io {
        path: cache.to_path_buf(),
        source,
    })
}

/// Marks a shared Biber PAR runtime whose unpacking and native-module
/// preparation completed, naming the executable it was unpacked from.
const PAR_READY_MARKER: &str = ".texe-par-ready";

/// Whether `cache` holds a completed runtime unpacked from exactly `executable`.
fn par_cache_ready(cache: &Path, executable: &Path) -> bool {
    let marker = cache.join(PAR_READY_MARKER);
    fs::symlink_metadata(&marker).is_ok_and(|metadata| metadata.is_file())
        && fs::read_to_string(&marker)
            .ok()
            .zip(auxiliary::required_file_digest(executable).ok())
            .is_some_and(|(recorded, digest)| recorded.trim() == digest)
}

fn mark_par_cache_ready(cache: &Path, executable: &Path) -> Result<(), TexeError> {
    let digest = auxiliary::required_file_digest(executable)?;
    crate::atomic::write(
        &cache.join(PAR_READY_MARKER),
        format!("{digest}\n").as_bytes(),
    )
}

/// PAR opens inc.lock for writing even when its entire runtime is present.
/// The job owns that lock; executable links still resolve to trusted cache bytes.
#[cfg(unix)]
fn prepare_biber_runtime_view(project: &Path, cache: &Path, view: &Path) -> Result<(), TexeError> {
    super::generated::validate_parent(project, view)?;
    if view.exists() {
        fs::remove_dir_all(view).map_err(|source| TexeError::Io {
            path: view.into(),
            source,
        })?;
    }
    crate::build::generated::private_directory(
        project,
        view.strip_prefix(project)
            .map_err(|_| TexeError::Build("Invalid bibliography cache view".into()))?,
    )?;
    for entry in fs::read_dir(cache).map_err(|source| TexeError::Io {
        path: cache.into(),
        source,
    })? {
        let entry = entry.map_err(|source| TexeError::Io {
            path: cache.into(),
            source,
        })?;
        if entry.file_name() == "inc.lock" || entry.file_name() == PAR_READY_MARKER {
            continue;
        }
        let target = view.join(entry.file_name());
        std::os::unix::fs::symlink(entry.path(), &target).map_err(|source| TexeError::Io {
            path: target,
            source,
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::fs;
    use std::path::{Path, PathBuf};

    use crate::ProjectManifest;
    use crate::build::bibliography::{
        BibliographyContext, BibliographyControl, BibliographyProcessor, BibtexControlProxy,
        bibliography_control_digest, bibliography_controls, bibliography_environment,
        managed_bibliography_path, normalize_bibtex_project_relative_paths,
        persistent_cache_supported, persistent_control_digest,
    };
    use crate::progress::{Progress, ProgressLayout};
    use crate::toolchain::ResolvedToolchain;

    #[test]
    fn tells_biber_where_the_files_of_a_paper_are() {
        let source = |attributes: &str, name: &str| {
            format!("    <bcf:datasource {attributes}>{name}</bcf:datasource>\n")
        };
        let file = "type=\"file\" datatype=\"bibtex\" glob=\"false\"";
        let remote = "type=\"remote\" datatype=\"bibtex\" glob=\"false\"";
        let control = |name: &str| {
            [
                "<bcf:bibdata section=\"0\">\n",
                &source(file, name),
                &source(file, "gone.bib"),
                &source(remote, "https://example.org/refs.bib"),
                "</bcf:bibdata>\n",
            ]
            .concat()
        };
        let place = |name: &str| (name == "R&D.bib").then(|| PathBuf::from("/a <b>/R&D.bib"));
        assert_eq!(
            super::biber_control_with_places(&control("R&amp;D.bib"), place),
            Some(control("/a &lt;b&gt;/R&amp;D.bib"))
        );
        assert_eq!(
            super::biber_control_with_places(&control("other.bib"), place),
            None
        );
    }

    #[test]
    fn detects_bibtex_controls_and_prefers_biber_for_the_same_job() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output_dir = directory.path().join(".texe/build/output");
        fs::create_dir_all(&output_dir).expect("output directory");
        let main_aux = output_dir.join("main.aux");
        let main_bcf = output_dir.join("main.bcf");
        let chapter_aux = output_dir.join("chapter.aux");
        fs::write(
            &main_aux,
            br"\relax
\bibstyle{plain}
\bibdata{references}
",
        )
        .expect("main aux");
        fs::write(&main_bcf, b"<bcf:controlfile />").expect("main bcf");
        fs::write(
            &chapter_aux,
            br"\relax
\bibdata{chapter-references}
\bibstyle{alpha}
",
        )
        .expect("chapter aux");
        let recorder = output_dir.join("main.fls");
        fs::write(
            &recorder,
            "OUTPUT .texe/build/output/main.aux\n\
             OUTPUT .texe/build/output/main.bcf\n\
             OUTPUT .texe/build/output/chapter.aux\n",
        )
        .expect("recorder");

        let controls =
            bibliography_controls(directory.path(), &output_dir, &recorder).expect("controls");

        assert_eq!(
            controls,
            vec![
                BibliographyControl {
                    path: chapter_aux,
                    processor: BibliographyProcessor::Bibtex,
                },
                BibliographyControl {
                    path: main_bcf,
                    processor: BibliographyProcessor::Biber,
                },
            ]
        );
    }

    fn system_toolchain() -> ResolvedToolchain {
        ResolvedToolchain {
            provider: "system".to_string(),
            engine: "pdflatex".to_string(),
            engine_executable: PathBuf::from("/usr/bin/pdflatex"),
            kpsewhich_executable: PathBuf::from("/usr/bin/kpsewhich"),
            texmf_dist: PathBuf::from("/usr/share/texmf-dist"),
            engine_roots: Vec::new(),
            identity: crate::toolchain::ToolchainIdentity {
                provider: "system".to_string(),
                engine: "pdflatex".to_string(),
                channel: "system".to_string(),
                target: "test".to_string(),
                fingerprint: "test".to_string(),
                registry_url: None,
                registry_metadata_digest: None,
                artifacts: Vec::new(),
            },
            managed: None,
            verification: crate::toolchain::VerificationPolicy::Interval,
            offline: false,
        }
    }

    #[test]
    fn bibliography_search_paths_are_frozen_to_project_and_package_tree() {
        let manifest: ProjectManifest = toml::from_str(
            r#"
schema = "texe.project/v1"
[project]
entry = "main.tex"
[toolchain]
provider = "system"
engine = "pdflatex"
"#,
        )
        .expect("manifest");
        let environment = bibliography_environment(
            Path::new("/tmp/project"),
            &manifest,
            Path::new("/tmp/project/.texe/texmf"),
            Path::new("/tmp/project/.texe/build/output"),
        );
        for (name, value) in environment {
            if matches!(name.to_str(), Some("BIBINPUTS" | "BSTINPUTS")) {
                let value = value.to_string_lossy();
                assert!(value.contains("/tmp/project//"));
                if name == "BIBINPUTS" {
                    // Generated biblatex control databases are available to
                    // the private BibTeX invocation beside its renamed aux.
                    assert!(value.contains("/tmp/project/.texe/build/output//"));
                }
                assert!(!value.ends_with(if cfg!(windows) { ';' } else { ':' }));
            }
        }
    }

    #[test]
    fn bibliography_search_paths_include_declared_project_roots() {
        let manifest: ProjectManifest = toml::from_str(
            r#"
schema = "texe.project/v1"
[project]
entry = "main.tex"
[toolchain]
provider = "system"
engine = "pdflatex"
[bibliography]
roots = ["vendor/natbib"]
"#,
        )
        .expect("manifest");
        let environment = bibliography_environment(
            Path::new("/tmp/project"),
            &manifest,
            Path::new("/tmp/project/.texe/texmf"),
            Path::new("/tmp/project/.texe/build/output"),
        )
        .into_iter()
        .collect::<BTreeMap<_, _>>();

        assert!(
            environment
                .get(OsStr::new("BSTINPUTS"))
                .is_some_and(|value| value
                    .to_string_lossy()
                    .contains("/tmp/project/vendor/natbib//"))
        );
    }

    #[test]
    fn managed_biber_stays_discoverable_without_host_tools() {
        let value = managed_bibliography_path(
            Path::new("/data/texe/components/biber/bin/biber"),
            Path::new("/data/texe/runtime/bin"),
        )
        .expect("managed path");
        assert_eq!(
            std::env::split_paths(&value).collect::<Vec<_>>(),
            [
                PathBuf::from("/data/texe/components/biber/bin"),
                PathBuf::from("/data/texe/runtime/bin"),
            ]
        );
    }

    #[test]
    fn biber_finds_itself_without_a_managed_runtime() {
        let folder = Path::new("/data/texe/components/biber/bin");
        let value = super::bundled_biber_path(&folder.join("biber")).expect("path");
        let folders = std::env::split_paths(&value).collect::<Vec<_>>();
        let host = std::env::var_os("PATH").unwrap_or_default();
        assert_eq!(folders[0], folder);
        assert!(
            folders[1..]
                .iter()
                .cloned()
                .eq(std::env::split_paths(&host))
        );
    }

    #[test]
    fn bibtex_proxy_flattens_auxiliaries_and_normalizes_explicit_project_paths() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output = directory.path().join(".texe/build/output");
        let chapter_dir = output.join("chapters");
        fs::create_dir_all(&chapter_dir).expect("output directories");
        let main = output.join("main.aux");
        fs::write(
            &main,
            br"\relax
\citation{root}
\@input{chapters/one.aux}
\bibstyle{././bib/natbib-oup}
\bibdata{./bib/references, ./bib/more}
\bibcite{old}{1}
",
        )
        .expect("main auxiliary");
        fs::write(
            chapter_dir.join("one.aux"),
            br"\citation{chapter}
\bibcite{chapter}{2}
",
        )
        .expect("chapter auxiliary");

        let proxy = BibtexControlProxy::create(&main, &output).expect("BibTeX proxy");

        assert_eq!(
            fs::read(&proxy.path).expect("proxy contents"),
            br"\relax
\citation{root}
\citation{chapter}
\bibstyle{bib/natbib-oup}
\bibdata{bib/references, bib/more}
"
        );
        assert!(proxy.path.starts_with(&output));
    }

    #[test]
    fn bibtex_path_normalization_leaves_non_explicit_paths_unchanged() {
        assert_eq!(
            normalize_bibtex_project_relative_paths(br"\bibdata{references, bib/more}"),
            br"\bibdata{references, bib/more}"
        );
    }

    #[test]
    fn bibtex_digest_tracks_inputs_but_ignores_generated_citation_labels() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let aux = directory.path().join("main.aux");
        fs::write(
            &aux,
            b"\\citation{first}\n\\bibstyle{plain}\n\\bibdata{references}\n",
        )
        .expect("initial aux");
        let control = BibliographyControl {
            path: aux.clone(),
            processor: BibliographyProcessor::Bibtex,
        };
        let initial =
            bibliography_control_digest(&control, directory.path()).expect("initial digest");

        fs::write(
            &aux,
            b"\\citation{first}\n\\bibstyle{plain}\n\\bibdata{references}\n\
              \\bibcite{first}{1}\n",
        )
        .expect("aux with generated label");
        let generated =
            bibliography_control_digest(&control, directory.path()).expect("generated digest");
        assert_eq!(initial, generated);

        fs::write(
            &aux,
            b"\\citation{second}\n\\bibstyle{plain}\n\\bibdata{references}\n",
        )
        .expect("changed citation");
        let changed =
            bibliography_control_digest(&control, directory.path()).expect("changed digest");
        assert_ne!(initial, changed);
    }

    /// The digest of a Biber run of a paper with these bibliography roots.
    fn digest(root: &Path, roots: &[&str]) -> String {
        let output = root.join(".texe/build/output");
        fs::create_dir_all(&output).expect("output");
        let control = BibliographyControl {
            path: output.join("main.bcf"),
            processor: BibliographyProcessor::Biber,
        };
        fs::write(&control.path, b"<bcf:controlfile />").expect("control");
        let mut manifest: ProjectManifest = toml::from_str(
            r#"
schema = "texe.project/v1"
[project]
entry = "main.tex"
[toolchain]
provider = "system"
engine = "pdflatex"
"#,
        )
        .expect("manifest");
        manifest.bibliography.roots = roots.iter().map(PathBuf::from).collect();
        let progress = Progress::new(
            output.join("timings.json"),
            "pdflatex",
            false,
            5,
            false,
            false,
            ProgressLayout::Standalone,
        );
        let context = BibliographyContext {
            project_root: root,
            manifest: &manifest,
            toolchain: &system_toolchain(),
            texmf: &root.join(".texe/texmf"),
            output_dir: &output,
            recorder_path: &output.join("main.fls"),
            progress: &progress,
            only_biber: false,
        };
        persistent_control_digest(&control, &context).expect("digest")
    }

    #[test]
    fn persistent_bibliography_digest_tracks_database_contents() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path();
        fs::write(root.join("references.bib"), b"@book{first,}").expect("database");
        let initial = digest(root, &[]);
        fs::write(root.join("references.bib"), b"@book{second,}").expect("changed database");
        assert_ne!(initial, digest(root, &[]));
    }

    #[cfg(unix)]
    #[test]
    fn a_bibliography_shared_through_a_link_is_read_and_tracked() {
        use std::os::unix::fs::symlink;
        let shared = tempfile::tempdir().expect("shared directory");
        let database = shared.path().join("references.bib");
        let tracked = |root: &Path, roots: &[&str]| {
            fs::write(&database, b"@book{first,}").expect("database");
            let initial = digest(root, roots);
            fs::write(&database, b"@book{second,}").expect("changed database");
            initial != digest(root, roots)
        };
        let paper = || tempfile::tempdir().expect("paper");

        let linked_root = paper();
        symlink(shared.path(), linked_root.path().join("library")).expect("linked root");
        assert!(tracked(linked_root.path(), &["library"]));

        let linked_file = paper();
        symlink(&database, linked_file.path().join("references.bib")).expect("linked file");
        symlink("absent", linked_file.path().join("absent.bib")).expect("dangling link");
        assert!(tracked(linked_file.path(), &[]));

        let hard_link = paper();
        fs::hard_link(&database, hard_link.path().join("references.bib")).expect("hard link");
        assert!(tracked(hard_link.path(), &[]));
    }

    #[test]
    fn persistent_cache_requires_the_default_bibliography_processor() {
        let mut manifest: ProjectManifest = toml::from_str(
            r#"
schema = "texe.project/v1"
[project]
entry = "main.tex"
[toolchain]
engine = "pdflatex"
"#,
        )
        .expect("manifest");
        let bibtex = BibliographyControl {
            path: PathBuf::from("main.aux"),
            processor: BibliographyProcessor::Bibtex,
        };
        let biber = BibliographyControl {
            path: PathBuf::from("main.bcf"),
            processor: BibliographyProcessor::Biber,
        };

        assert!(persistent_cache_supported(&bibtex, &manifest));
        assert!(persistent_cache_supported(&biber, &manifest));

        manifest.bibliography.bibtex = "./tools/bibtex".to_string();
        manifest.bibliography.biber = "./tools/biber".to_string();
        assert!(!persistent_cache_supported(&bibtex, &manifest));
        assert!(!persistent_cache_supported(&biber, &manifest));
    }

    #[test]
    fn biber_reruns_follow_the_cited_keys_not_their_order() {
        use super::biber_control_identity;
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
            biber_control_identity(control(citations, template).as_bytes())
        };
        assert_eq!(id(first, "nyt"), id(reordered, "nyt"));
        assert_ne!(id(first, "nyt"), id(added, "nyt"));
        // Sorting by citation order (biblatex's `none`) depends on the order.
        let by_citation = "nyt\"><bcf:sortitem order=\"1\">citeorder</bcf:sortitem><x name=\"";
        assert_ne!(id(first, by_citation), id(reordered, by_citation));
        // A citation outside any section keeps the whole file.
        let stray = "<bcf:citekey order=\"1\" intorder=\"1\">x</bcf:citekey>\n";
        assert_eq!(biber_control_identity(stray.as_bytes()), stray.as_bytes());
    }
}
