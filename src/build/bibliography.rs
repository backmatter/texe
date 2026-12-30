use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use crate::TexeError;
use crate::build::auxiliary::{self, ProcessorState, files_below};
use crate::build::process::{
    is_protected_build, managed_path, protected_output, raw_engine_output, raw_output,
    search_path_from,
};
use crate::config::ProjectManifest;
use crate::progress::{PhaseKind, Progress};
use crate::toolchain::{ResolvedToolchain, resolve_executable};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BibliographyProcessor {
    Bibtex,
    /// Shipout makes those of biblatex.
    Shipout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BibliographyControl {
    path: PathBuf,
    processor: BibliographyProcessor,
}

pub(super) struct BibliographyContext<'a> {
    pub(super) project_root: &'a Path,
    pub(super) manifest: &'a ProjectManifest,
    pub(super) toolchain: &'a ResolvedToolchain,
    pub(super) texmf: &'a Path,
    pub(super) output_dir: &'a Path,
    pub(super) recorder_path: &'a Path,
    pub(super) progress: &'a Progress,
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
        if control.processor == BibliographyProcessor::Shipout {
            ran |= super::biblatex::make(context, &control.path, state)?;
            continue;
        }
        let digest = persistent_control_digest(&control, context)?;
        let output = control.path.with_extension("bbl");
        let persistent_cache = context.manifest.bibliography.bibtex == "bibtex";
        let cache_key = persistent_cache
            .then(|| auxiliary::relative_path(context.output_dir, &control.path))
            .flatten();
        let key = cache_key.as_deref();
        if state.up_to_date(&control.path, &digest, key, context.output_dir, &output) {
            continue;
        }
        let stem = control
            .path
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or("document");
        context.progress.phase(
            PhaseKind::Bibliography,
            format!("running BibTeX for {stem}"),
            || {
                run_bibtex(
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

    let biblatex_stems = candidates
        .iter()
        .filter(|path| path.extension() == Some(OsStr::new("bcf")))
        .filter_map(|path| path.with_extension("").file_name().map(OsStr::to_os_string))
        .collect::<BTreeSet<_>>();
    let mut controls = Vec::new();
    for path in candidates {
        match path.extension().and_then(OsStr::to_str) {
            Some("bcf") => controls.push(BibliographyControl {
                path,
                processor: BibliographyProcessor::Shipout,
            }),
            Some("aux")
                if path
                    .file_stem()
                    .is_none_or(|stem| !biblatex_stems.contains(stem))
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
    let mut contents = Vec::new();
    flatten_bibtex_auxiliary(
        &control.path,
        output_dir,
        &mut BTreeSet::new(),
        &mut contents,
    )?;
    Ok(hex::encode(Sha256::digest(contents)))
}

fn persistent_control_digest(
    control: &BibliographyControl,
    context: &BibliographyContext<'_>,
) -> Result<String, TexeError> {
    let mut hasher = Sha256::new();
    hasher.update(bibliography_control_digest(control, context.output_dir)?.as_bytes());
    if context.toolchain.managed.is_none() && context.manifest.bibliography.bibtex == "bibtex" {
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

pub(super) fn project_bibliography_files(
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
fn run_bibtex(
    project_root: &Path,
    manifest: &ProjectManifest,
    toolchain: &ResolvedToolchain,
    texmf: &Path,
    output_dir: &Path,
    control: &BibliographyControl,
) -> Result<(), TexeError> {
    let executable = resolve_bibtex(project_root, toolchain, &manifest.bibliography.bibtex)?;
    let directory = control.path.parent().ok_or_else(|| {
        TexeError::Build(format!(
            "bibliography control file has no parent: {}",
            control.path.display()
        ))
    })?;
    let proxy = BibtexControlProxy::create(&control.path, output_dir)?;
    let protected = is_protected_build(
        project_root,
        &project_root.join(&manifest.project.build_dir),
    );
    let arguments = vec![OsString::from(&proxy.stem)];
    let mut environment = bibliography_environment(project_root, manifest, texmf, directory);
    if let Some(managed) = &toolchain.managed {
        environment.push((
            OsString::from("PATH"),
            managed_bibliography_path(&executable, &managed.binary_dir)?,
        ));
    }
    let output = if protected {
        protected_output(
            project_root,
            toolchain,
            &executable,
            &arguments,
            directory,
            &environment,
            &[project_root.join(&manifest.project.build_dir)],
            &super::process::source_read_roots(project_root, manifest)?,
            &[],
        )?
    } else if toolchain.managed.is_some() {
        raw_engine_output(&executable, &arguments, directory, &environment)?
    } else {
        raw_output(&executable, &arguments, directory, &environment)?
    };
    if output.status.success() {
        return proxy.publish(control);
    }
    let published_log = control.path.with_extension("blg");
    // Best effort: the error below is what matters.
    let _ = proxy.publish_log(control);
    Err(super::processor_errors::failure(
        project_root,
        manifest,
        "BibTeX",
        &super::generated::log_local(&proxy.blg()).unwrap_or_default(),
        &output,
        &published_log,
    ))
}

/// Write a generated file whose folder may be reached by no link.
pub(super) fn write_absolute(path: &Path, bytes: &[u8]) -> Result<(), TexeError> {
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

fn resolve_bibtex(
    project_root: &Path,
    toolchain: &ResolvedToolchain,
    configured: &str,
) -> Result<PathBuf, TexeError> {
    match &toolchain.managed {
        Some(managed) if configured == "bibtex" => Ok(managed.binary_dir.join("bibtex")),
        _ => resolve_executable(project_root, configured),
    }
}

/// The folders of a paper with its bibliographies: its own, then those it names.
fn bibliography_roots(project_root: &Path, manifest: &ProjectManifest) -> Vec<PathBuf> {
    let named = &manifest.bibliography.roots;
    std::iter::once(project_root.to_path_buf())
        .chain(named.iter().map(|root| project_root.join(root)))
        .collect()
}

/// Where the databases of a paper can be: with what TeX has written, and then in its
/// own folders.
///
/// Biblatex writes `<job>-blx.bib` beside its auxiliary control. That is in the private
/// output directory, which is not in the paper.
pub(super) fn search_roots(
    project_root: &Path,
    manifest: &ProjectManifest,
    beside: &Path,
) -> Vec<PathBuf> {
    let mut roots = vec![beside.to_path_buf(), beside.join(".texe-generated")];
    roots.extend(bibliography_roots(project_root, manifest));
    roots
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
    let own = search_roots(project_root, manifest, working_directory);
    let mut bibliography_roots: Vec<_> = own.iter().map(PathBuf::as_path).collect();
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

/// Keep the selected processor discoverable alongside the managed TeX runtime.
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
        persistent_control_digest,
    };
    use crate::progress::{Progress, ProgressLayout};
    use crate::toolchain::ResolvedToolchain;

    #[test]
    fn detects_bibtex_controls_and_prefers_those_of_biblatex() {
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
                    processor: BibliographyProcessor::Shipout,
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
    fn a_processor_stays_discoverable_without_host_tools() {
        let value = managed_bibliography_path(
            Path::new("/data/texe/tools/bin/bibtex8"),
            Path::new("/data/texe/runtime/bin"),
        )
        .expect("managed path");
        assert_eq!(
            std::env::split_paths(&value).collect::<Vec<_>>(),
            [
                PathBuf::from("/data/texe/tools/bin"),
                PathBuf::from("/data/texe/runtime/bin"),
            ]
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

    /// The digest of a BibTeX run of a paper with these bibliography roots.
    fn digest(root: &Path, roots: &[&str]) -> String {
        let output = root.join(".texe/build/output");
        fs::create_dir_all(&output).expect("output");
        let control = BibliographyControl {
            path: output.join("main.aux"),
            processor: BibliographyProcessor::Bibtex,
        };
        fs::write(&control.path, b"\\relax").expect("control");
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
        // The one of the system is part of the digest, and not every system has one.
        manifest.bibliography.bibtex = "tools/bibtex".to_string();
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
}
