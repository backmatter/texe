mod bibliography;
pub(crate) mod fidelity;
mod format;
pub(crate) mod generated;
mod index;
mod languages;
pub(crate) mod native_engine;
pub(crate) mod process;
pub(crate) mod shared_tree;
mod synctex;
mod trace;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Instant;

use serde::Serialize;

use crate::TexeError;
use crate::config::ProjectManifest;
use crate::diagnostics::{Diagnostic, Severity};
use crate::guard::BuildGuard;
use crate::lockfile::{project_lock_bytes, restore_package_lock};
use crate::package::{
    Convergence, EnsureLockRequest, PackageEnvironment, PqtyClient, ReconcileRequest,
    Reconciliation, Requirements, registry_package_name,
};
use crate::progress::{PhaseKind, Progress};
use crate::state;
use crate::toolchain::ResolvedToolchain;
use bibliography::BibliographyState;
use fidelity::RegistryMisses;
use format::ManagedFormat;
use index::IndexState;

const MAX_CONVERGENCE_ROUNDS: usize = 16;

#[derive(Debug, Clone, Copy)]
struct AuxiliaryPassBudget {
    completed: usize,
    maximum: usize,
}

impl AuxiliaryPassBudget {
    const fn new(maximum: usize) -> Self {
        Self {
            completed: 0,
            maximum,
        }
    }

    const fn next(self) -> Option<usize> {
        if self.completed < self.maximum {
            Some(self.completed + 1)
        } else {
            None
        }
    }

    fn record_stable_environment_pass(&mut self) {
        self.completed += 1;
    }
}

#[allow(clippy::struct_excessive_bools)] // These are independent public CLI flags.
#[derive(Debug, Clone, Copy, Default)]
pub struct BuildOptions {
    /// Keep researcher sources read-only throughout compiler execution.
    pub protected: bool,
    /// Require the existing package lock and forbid convergence.
    pub frozen: bool,
    /// Rebuild even when nothing a rebuild would read has changed.
    pub force: bool,
    /// Forbid network access and require every runtime/package cache entry.
    pub offline: bool,
    /// Fail when the PDF cannot be what the document asks for (missing
    /// hyphenation patterns or font definitions) instead of warning.
    pub strict: bool,
    /// Also write the pages as slides, which only the native engine can do.
    pub presentation: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildReport {
    pub schema: String,
    pub engine: String,
    pub artifact: PathBuf,
    /// The slides, if the build should make them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation: Option<PathBuf>,
    pub engine_passes: usize,
    pub bibliography_runs: usize,
    pub index_runs: usize,
    pub convergence_rounds: usize,
    pub environment_fingerprint: String,
    /// True when the published artifact was already current and no engine,
    /// package, or bibliography work ran.
    pub cached: bool,
    pub duration_millis: u64,
    pub warning_count: usize,
    /// The warnings, and then the remarks, which do not count.
    pub diagnostics: Vec<Diagnostic>,
}

struct BuildContext<'a> {
    project_root: &'a Path,
    manifest: &'a ProjectManifest,
    toolchain: &'a ResolvedToolchain,
    tools: &'a PqtyClient,
    entry: PathBuf,
    lock: PathBuf,
    /// The package tree of the current environment: the Paper's own, or a
    /// shared one in hosted builds (`shared_tree`), which changes with it.
    texmf: std::cell::RefCell<PathBuf>,
    build_root: PathBuf,
    discovery_dir: PathBuf,
    output_dir: PathBuf,
    environment_path: PathBuf,
    state_path: PathBuf,
    auxiliary_cache_path: PathBuf,
    registry_misses_path: PathBuf,
    timestamp: BuildTimestamp,
    presentation: bool,
    progress: Progress,
}

struct BuildState {
    environment: PackageEnvironment,
    managed_format: Option<ManagedFormat>,
    convergence_rounds: usize,
    required_runtime_providers: BTreeSet<String>,
    /// Packages added from the pqty registry in this build.
    registry_packages: BTreeSet<String>,
    engine_passes: usize,
    bibliography: BibliographyState,
    index: IndexState,
    auxiliary_cache_key: String,
    /// Font definition questions in the trace of the last engine run.
    probes: Vec<trace::Probe>,
    languages: LanguageState,
}

#[derive(Debug, Default)]
struct LanguageState {
    /// What the registry snapshot is known not to have.
    registry_misses: RegistryMisses,
    /// The languages the document selects, as far as this build has seen.
    requests: BTreeSet<languages::LanguageRequest>,
    /// Hyphenation names this build already added to the lock.
    required: BTreeSet<String>,
}

#[derive(Debug)]
struct EngineRun {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    log_path: PathBuf,
    fls_path: PathBuf,
    /// What the native engine says about the paper. The other engines only have a log.
    diagnostics: Vec<Diagnostic>,
}

/// Resolve only derived paths in memory, then reject source aliases before the
/// protected caller creates a project lock, package tree or output directory.
pub(crate) fn protected_manifest(
    root: &Path,
    manifest: &ProjectManifest,
) -> Result<ProjectManifest, TexeError> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Err(TexeError::Build(
            "Protected local builds currently require Linux x86-64 with Landlock V3. Sources and the last PDF have been kept.".into(),
        ));
    }
    let mut effective = manifest.clone();
    if !effective.project.build_dir.starts_with(".texe") {
        effective.project.build_dir = ".texe/protected-build".into();
    }
    if !effective.packages.lock.starts_with(".texe") {
        effective.packages.lock = ".texe/protected-state/pqty.lock".into();
    }
    if !effective.packages.texmf.starts_with(".texe") {
        effective.packages.texmf = ".texe/protected-texmf".into();
    }
    effective.validate()?;
    if std::env::var_os("TEXE_HOSTED").is_some() {
        if effective.uses_unmanaged_commands()
            || effective.toolchain.shell_escape
            || !(effective.toolchain.provider == "managed"
                || (effective.toolchain.provider == "system"
                    && effective.toolchain.engine == "shipout"))
        {
            return Err(TexeError::Build(
                "Hosted Papers require managed tools with shell escape disabled".into(),
            ));
        }
        if !process::source_read_roots(root, &effective)?.is_empty() {
            return Err(TexeError::Build(
                "Hosted Paper inputs must stay inside the Paper directory".into(),
            ));
        }
    }
    let portable = crate::portable::active(root)?.is_some();
    let reserved = [
        ".texe/recovery",
        ".texe/editor",
        ".texe/project",
        ".texe/runtime",
        ".texe/descriptors",
        ".texe/environment.json",
        ".texe/published.json",
        ".texe/environment-retention.json",
    ];
    for path in [
        &effective.project.build_dir,
        &effective.packages.texmf,
        &effective.packages.lock,
    ]
    .into_iter()
    .chain(effective.packages.store.iter())
    {
        if reserved
            .iter()
            .any(|private| path.starts_with(private) || Path::new(private).starts_with(path))
            || (!portable && path.starts_with(".texe/environments"))
        {
            return Err(TexeError::Build(
                "Build paths cannot overlap recovery or editor metadata. Sources and the last PDF have been kept.".into(),
            ));
        }
    }
    let derived = [
        root.join(&effective.project.build_dir),
        root.join(&effective.packages.texmf),
        root.join(&effective.packages.lock),
        root.join(".texe/project"),
    ];
    for (position, path) in derived.iter().enumerate() {
        if position == 2 {
            generated::optional(root, root, path, generated::MAX_METADATA)?;
        } else {
            generated::validate_parent(root, &path.join(".protected-path-check"))?;
        }
    }
    for source in std::iter::once(&effective.project.entry)
        .chain(effective.inputs.roots.iter())
        .chain(effective.bibliography.roots.iter())
    {
        let lexical = root.join(source);
        let resolved = lexical.canonicalize().map_err(|source| TexeError::Io {
            path: lexical.clone(),
            source,
        })?;
        if derived
            .iter()
            .any(|private| lexical.starts_with(private) || resolved.starts_with(private))
        {
            return Err(TexeError::Build(
                "Research source paths cannot use private build state. Sources and the last PDF have been kept.".into(),
            ));
        }
    }
    Ok(effective)
}

#[allow(clippy::too_many_lines)]
pub fn build_project(
    project_root: &Path,
    manifest: &ProjectManifest,
    toolchain: &ResolvedToolchain,
    tools: &PqtyClient,
    options: BuildOptions,
    progress: Progress,
) -> Result<BuildReport, TexeError> {
    let _protection = process::ProtectionScope::enter(options.protected);
    let effective;
    let manifest = if options.protected {
        effective = protected_manifest(project_root, manifest)?;
        &effective
    } else {
        manifest
    };
    let portable = crate::portable::active(project_root)?;
    if let Some(descriptor) = &portable
        && crate::portable::manifest_for_project(project_root, descriptor)? != *manifest
    {
        return Err(TexeError::Build(
            "The build environment changed; retry this build".into(),
        ));
    }
    let options = BuildOptions {
        frozen: options.frozen || portable.is_some(),
        ..options
    };
    let adding_target = if portable.is_some() {
        false
    } else {
        crate::lockfile::adding_target(project_root, &toolchain.identity, options.frozen)?
    };
    let frozen_packages = options.frozen || adding_target;
    let original_project_lock = generated::optional(
        project_root,
        project_root,
        &project_root.join(crate::lockfile::LOCK_NAME),
        generated::MAX_METADATA,
    )?;
    let started = Instant::now();
    let mut context = BuildContext::new(project_root, manifest, toolchain, tools, progress)?;
    context.presentation = options.presentation;
    // Held for the whole build, including the fast path: the check reads the
    // published outputs another build could be replacing.
    let _guard = BuildGuard::acquire(&context.build_root)?;
    let built = run_build(
        &mut context,
        options,
        portable.as_ref(),
        frozen_packages,
        original_project_lock.as_deref(),
        started,
    );
    context.save_diagnostics(&built);
    built
}

/// The build itself, with the lock held.
#[allow(clippy::too_many_lines)]
fn run_build(
    context: &mut BuildContext<'_>,
    options: BuildOptions,
    portable: Option<&serde_json::Value>,
    frozen_packages: bool,
    original_project_lock: Option<&[u8]>,
    started: Instant,
) -> Result<BuildReport, TexeError> {
    let (project_root, manifest) = (context.project_root, context.manifest);
    let toolchain = context.toolchain;
    announce_configuration_warnings(manifest, &context.progress);
    let unmanaged_commands = manifest.uses_unmanaged_commands();
    let cacheable = manifest.toolchain.provider == "managed"
        && !manifest.toolchain.shell_escape
        && !unmanaged_commands
        && (!options.protected || process::source_read_roots(project_root, manifest)?.is_empty());
    if cacheable
        && !options.force
        && let Some(mut report) = context.current_build()
        // A PDF with a substituted language or font is only up to date for
        // a build that cannot repair it; any other build locks what it lacks.
        && (report.diagnostics.is_empty() || frozen_packages || options.offline)
    {
        if let Some(environment) = portable {
            report.environment_fingerprint = environment["id"].as_str().unwrap().into();
        }
        return Ok(report);
    }
    if toolchain.engine == "shipout"
        && let Some((prepared, artifact, result)) = context.warm_edit(original_project_lock)?
    {
        let published = publish_artifact(
            project_root,
            &manifest.project.entry,
            &artifact,
            prepared.project_lock(),
        )?;
        let environment_fingerprint = prepared.environment_fingerprint().to_string();
        return Ok(BuildReport {
            schema: "texe.build-report/v1".to_string(),
            engine: toolchain.engine.clone(),
            artifact: published.artifact,
            presentation: context.written_presentation()?,
            engine_passes: result.passes,
            convergence_rounds: 0,
            environment_fingerprint,
            bibliography_runs: 0,
            index_runs: 0,
            cached: false,
            duration_millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            warning_count: warning_count(&result.diagnostics),
            diagnostics: result.diagnostics,
        });
    }
    context.progress.announce_rebuild();
    // A save during compilation must not associate its new bytes with a PDF
    // the engine already rendered from the earlier source.
    let protected_publication = portable.is_some() || options.protected;
    let rendered_sources = if protected_publication {
        Some(capture_render_sources(project_root, manifest)?)
    } else if cacheable {
        state::source_fingerprint(project_root, manifest)
            .ok()
            .flatten()
    } else {
        None
    };
    let mut state = context.prepare(options.frozen, frozen_packages)?;
    let (internal_artifact, remarks) = if toolchain.engine == "shipout" {
        context.native_build(&mut state, frozen_packages)?
    } else {
        if !frozen_packages && context.discovery_required(&state) {
            context.discover_packages(&mut state)?;
        }
        context.frozen_build(&mut state, frozen_packages)?
    };
    let log_path = context
        .output_dir
        .join(format!("{}.log", job_stem(&manifest.project.entry)?));
    // What makes the PDF differ from the document leads the list.
    let wrong_output = context.wrong_output_warnings(&state, &log_path);
    let mut diagnostics = wrong_output.clone();
    // Babel says in its own way that patterns are missing.
    let told = |one: &Diagnostic| {
        let mut list = wrong_output.iter();
        list.any(|wrong| wrong.code == fidelity::MISSING_HYPHENATION)
            && one.message.contains("hyphenation patterns were")
    };
    diagnostics.extend(remarks.into_iter().filter(|one| !told(one)));
    let project_lock = project_lock_bytes(
        project_root,
        &context.lock,
        &toolchain.identity,
        context.timestamp.locked,
    )?;
    let publish = || {
        if portable.is_none()
            && generated::optional(
                project_root,
                project_root,
                &project_root.join(crate::lockfile::LOCK_NAME),
                generated::MAX_METADATA,
            )?
            .as_deref()
                != original_project_lock
        {
            return Err(TexeError::SourcesChanged);
        }
        if portable.is_some() {
            artifact::publish_artifact_at(
                project_root,
                &manifest.project.entry,
                &internal_artifact,
                &project_lock,
                &context.build_root.join("texe.lock"),
            )
        } else {
            publish_artifact(
                project_root,
                &manifest.project.entry,
                &internal_artifact,
                &project_lock,
            )
        }
    };
    let published = if protected_publication {
        match publish_if_sources_unchanged(
            project_root,
            manifest,
            rendered_sources.as_deref().unwrap(),
            publish,
        ) {
            Ok(published) => published,
            Err(error) => {
                let _ =
                    generated::remove(project_root, &context.build_root.join(state::STATE_NAME));
                return Err(error);
            }
        }
    } else {
        publish()?
    };
    if let Err(error) = context.record_build(
        &published,
        &state.environment.fingerprint,
        rendered_sources.as_deref(),
        &wrong_output,
    ) {
        eprintln!("texe: warning: could not save build cache: {error}");
    }
    let auxiliary_cache = auxiliary::AuxiliaryCache::from_entries(
        &state.auxiliary_cache_key,
        state.bibliography.cache_entries(),
        state.index.cache_entries(),
    );
    if let Err(error) = auxiliary::write(&context.auxiliary_cache_path, &auxiliary_cache) {
        eprintln!("texe: warning: could not save auxiliary build cache: {error}");
    }
    let bibliography_runs = state.bibliography.runs();
    if toolchain.engine == "shipout" {
        context.record_prepared_build(&state.environment.fingerprint, &project_lock);
    }
    let report = BuildReport {
        schema: "texe.build-report/v1".to_string(),
        engine: toolchain.engine.clone(),
        artifact: published.artifact,
        presentation: context.written_presentation()?,
        engine_passes: state.engine_passes,
        convergence_rounds: state.convergence_rounds,
        environment_fingerprint: portable.map_or(state.environment.fingerprint, |v| {
            v["id"].as_str().unwrap().into()
        }),
        bibliography_runs,
        index_runs: state.index.runs(),
        cached: false,
        duration_millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        warning_count: warning_count(&diagnostics),
        diagnostics,
    };
    context.progress.finish(
        report.engine_passes,
        report.bibliography_runs,
        report.index_runs,
        report.convergence_rounds,
        &report.environment_fingerprint,
    );
    Ok(report)
}

fn warning_count(diagnostics: &[Diagnostic]) -> usize {
    crate::diagnostics::count(diagnostics, Severity::Warning)
}

pub(crate) fn announce_configuration_warnings(manifest: &ProjectManifest, progress: &Progress) {
    if manifest.toolchain.shell_escape {
        progress.warning(
            "shell escape is enabled; external commands and their inputs are not pinned by \
             texe.lock",
        );
    }
    if manifest.uses_unmanaged_commands() {
        progress.warning(
            "unmanaged command overrides are enabled; project or host commands may execute and \
             the no-op build cache is disabled",
        );
    }
}

mod artifact;
mod auxiliary;
mod engine;
mod environment;
mod errors;
mod filesystem;
mod processor_errors;
mod saved;
mod warnings;

use artifact::{BuildTimestamp, PublishedBuild, publish_artifact, resolve_build_timestamp};
use errors::has_no_pages;
use filesystem::{
    auxiliary_settled, auxiliary_snapshot, find_artifact, job_stem, mirror_project_directories,
};

impl<'a> BuildContext<'a> {
    fn new(
        project_root: &'a Path,
        manifest: &'a ProjectManifest,
        toolchain: &'a ResolvedToolchain,
        tools: &'a PqtyClient,
        progress: Progress,
    ) -> Result<Self, TexeError> {
        let entry = project_root.join(&manifest.project.entry);
        if !entry.is_file() {
            return Err(TexeError::Build(format!(
                "entry file does not exist: {}",
                entry.display()
            )));
        }
        let build_root = project_root.join(&manifest.project.build_dir);
        let texmf = project_root.join(&manifest.packages.texmf);
        let discovery_dir = build_root.join("discovery");
        let output_dir = build_root.join("output");
        if process::is_portable_build(project_root, &build_root) {
            for directory in [&discovery_dir, &output_dir, &texmf] {
                crate::portable::private_directory(
                    project_root,
                    directory.strip_prefix(project_root).map_err(|_| {
                        TexeError::Build("Private build state is outside the project".into())
                    })?,
                )?;
            }
        }
        for directory in [&discovery_dir, &output_dir] {
            fs::create_dir_all(directory).map_err(|source| TexeError::Io {
                path: directory.clone(),
                source,
            })?;
            mirror_project_directories(project_root, directory, &[&build_root, &texmf])?;
        }
        Ok(Self {
            project_root,
            manifest,
            toolchain,
            tools,
            entry,
            lock: project_root.join(&manifest.packages.lock),
            texmf: std::cell::RefCell::new(texmf),
            environment_path: build_root.join("pqty.env.json"),
            state_path: build_root.join(state::STATE_NAME),
            auxiliary_cache_path: build_root.join(auxiliary::CACHE_NAME),
            registry_misses_path: build_root.join(fidelity::MISSES_NAME),
            build_root,
            discovery_dir,
            output_dir,
            timestamp: resolve_build_timestamp(project_root),
            presentation: false,
            progress,
        })
    }

    /// Leave what a build said beside the engine's log, for editors and others
    /// that did not start it.
    fn save_diagnostics(&self, built: &Result<BuildReport, TexeError>) {
        let Ok(stem) = job_stem(&self.manifest.project.entry) else {
            return;
        };
        let path = self.output_dir.join(format!("{stem}.diagnostics.json"));
        let (status, list) = match built {
            // A cached build does not say again what the PDF's own one said.
            Ok(report) if report.cached && saved::is_of_success(self.project_root, &path) => return,
            Ok(report) => ("success", report.diagnostics.as_slice()),
            Err(error) => {
                let failure = error.failure();
                (
                    "failure",
                    failure.map_or(&[][..], |one| one.diagnostics.as_slice()),
                )
            }
        };
        if let Err(error) = saved::write(self.project_root, &path, status, list) {
            eprintln!("texe: warning: could not save the diagnostics: {error}");
        }
    }

    /// Report the previous build when nothing a rebuild would read has moved
    /// since it finished. `texe build` sits in an editing loop, where a build
    /// with no edits behind it should not repeat a package scan, a
    /// materialization, and two engine passes to arrive at the same bytes.
    fn current_build(&self) -> Option<BuildReport> {
        let recorded = state::read(&self.state_path)?;
        let fingerprint = state::build_fingerprint(
            self.project_root,
            self.manifest,
            &self.toolchain.identity,
            self.tools.fingerprint(),
            self.timestamp.effective,
        )
        .ok()
        .flatten()?;
        if recorded.fingerprint != fingerprint {
            return None;
        }
        let artifact = state::verify_outputs(self.project_root, &recorded.outputs)?;
        if artifact.file_stem() != self.manifest.project.entry.file_stem() {
            return None;
        }
        Some(BuildReport {
            schema: "texe.build-report/v1".to_string(),
            engine: self.toolchain.engine.clone(),
            artifact,
            presentation: None,
            engine_passes: 0,
            bibliography_runs: 0,
            index_runs: 0,
            convergence_rounds: 0,
            environment_fingerprint: recorded.environment_fingerprint,
            cached: true,
            duration_millis: 0,
            // An unchanged build is still a wrong PDF if the last one was.
            warning_count: recorded.wrong_output.len(),
            diagnostics: recorded.wrong_output,
        })
    }

    /// What the finished build could not honour: selected languages without
    /// hyphenation patterns and font families without a definition.
    fn wrong_output_warnings(&self, state: &BuildState, log_path: &Path) -> Vec<Diagnostic> {
        if !self.manages_languages() {
            return Vec::new();
        }
        let log = generated::log_local(log_path).unwrap_or_default();
        let requests = state.languages.requests.iter().cloned().collect::<Vec<_>>();
        fidelity::warnings(
            &log,
            &requests,
            &languages::available(&state.environment.languages, &self.texmf()),
            &state.languages.registry_misses,
            &trace::missing_font_definitions(&log),
        )
    }

    /// Whether texe generates the format, and so owns its hyphenation
    /// patterns. The native engine carries a sealed format, and a system TeX its own.
    fn manages_languages(&self) -> bool {
        self.toolchain.engine != "shipout"
            && (self.toolchain.managed.is_some() || self.manifest.packages.remote)
    }

    /// Record what this build read and produced, so the next one can decide in
    /// a few file reads whether it has anything to do. Written after the
    /// composite lock, which the fingerprint covers.
    fn record_build(
        &self,
        published: &PublishedBuild,
        environment_fingerprint: &str,
        rendered_sources: Option<&str>,
        wrong_output: &[Diagnostic],
    ) -> Result<(), TexeError> {
        record_if_sources_unchanged(
            self.project_root,
            self.manifest,
            &self.state_path,
            rendered_sources,
            || self.record_unchanged_build(published, environment_fingerprint, wrong_output),
        )
    }

    fn record_unchanged_build(
        &self,
        published: &PublishedBuild,
        environment_fingerprint: &str,
        wrong_output: &[Diagnostic],
    ) -> Result<(), TexeError> {
        let Some(fingerprint) = state::build_fingerprint(
            self.project_root,
            self.manifest,
            &self.toolchain.identity,
            self.tools.fingerprint(),
            self.timestamp.effective,
        )?
        else {
            return Ok(());
        };
        state::write(
            &self.state_path,
            &fingerprint,
            environment_fingerprint,
            self.project_root,
            &published.paths(),
            wrong_output,
        )
    }

    fn prepare(&self, frozen: bool, frozen_packages: bool) -> Result<BuildState, TexeError> {
        if let Some(descriptor) = crate::portable::active(self.project_root)? {
            crate::portable::restore_package_lock_from_descriptor(
                self.project_root,
                self.manifest,
                &descriptor,
            )?;
        } else {
            restore_package_lock(
                self.project_root,
                &self.lock,
                &self.toolchain.identity,
                frozen,
            )?;
        }
        if frozen_packages {
            self.tools.ensure_lock(&EnsureLockRequest {
                project_root: self.project_root,
                manifest: self.manifest,
                toolchain: self.toolchain,
                entry: &self.entry,
                lock: &self.lock,
                frozen: true,
                registry_packages: &[],
                progress: &self.progress,
            })?;
        } else {
            let label = if self.lock.is_file() {
                "refreshing package lock"
            } else {
                "resolving package lock"
            };
            self.progress.phase(PhaseKind::Package, label, || {
                self.tools.ensure_lock(&EnsureLockRequest {
                    project_root: self.project_root,
                    manifest: self.manifest,
                    toolchain: self.toolchain,
                    entry: &self.entry,
                    lock: &self.lock,
                    frozen: false,
                    registry_packages: &[],
                    progress: &self.progress,
                })
            })?;
        }
        let mut environment = self.progress.phase(
            PhaseKind::Package,
            "fetching/materializing package environment",
            || self.materialize_environment(),
        )?;
        let mut languages = LanguageState {
            registry_misses: RegistryMisses::read(
                &self.registry_misses_path,
                &locked_registry(&self.lock),
            ),
            ..LanguageState::default()
        };
        // The languages the sources declare go into the lock before the
        // format is generated, so a first build makes its format once.
        if self.lock_languages(&environment, &mut languages, None, frozen_packages)? {
            environment = self.progress.phase(
                PhaseKind::Package,
                "fetching/materializing hyphenation patterns",
                || self.materialize_environment(),
            )?;
        }
        let managed_format = format::ensure(
            self.project_root,
            self.toolchain,
            &self.texmf(),
            &environment,
            &self.build_root,
            self.manifest.packages.remote,
            &self.progress,
        )?;
        let auxiliary_cache_key =
            auxiliary::cache_key(self.manifest, self.toolchain, &environment.fingerprint)?;
        let auxiliary_cache = auxiliary::read(&self.auxiliary_cache_path, &auxiliary_cache_key);
        Ok(BuildState {
            environment,
            managed_format,
            convergence_rounds: 0,
            required_runtime_providers: BTreeSet::new(),
            registry_packages: BTreeSet::new(),
            engine_passes: 0,
            bibliography: BibliographyState::from_cache(auxiliary_cache.bibliography),
            index: IndexState::from_cache(auxiliary_cache.index),
            auxiliary_cache_key,
            probes: Vec::new(),
            languages,
        })
    }

    /// Add the hyphenation patterns of the languages the document selects to
    /// the lock. `run` adds the language definitions an engine pass loaded to
    /// what the sources declare. Returns whether the lock changed; the caller
    /// then materializes the environment and regenerates the format.
    ///
    /// A frozen build changes nothing here: what it lacks is reported with
    /// the finished build (`fidelity`).
    fn lock_languages(
        &self,
        environment: &PackageEnvironment,
        state: &mut LanguageState,
        run: Option<&EngineRun>,
        frozen: bool,
    ) -> Result<bool, TexeError> {
        if !self.manages_languages() {
            return Ok(false);
        }
        let texmf = self.texmf();
        let mut requests = languages::requested(
            self.project_root,
            &self.lock,
            &texmf,
            &self.manifest.languages.hyphenation,
        );
        if let Some(run) = run
            && let Ok(recorder) = generated::text_local(&run.fls_path, generated::MAX_METADATA)
        {
            requests.extend(languages::loaded(&recorder, &texmf));
        }
        state.requests.extend(requests);
        if frozen {
            return Ok(false);
        }
        let available = languages::available(&environment.languages, &texmf);
        let asked = state
            .requests
            .iter()
            .flat_map(|request| fidelity::unserved(request, &available, &state.registry_misses))
            .filter(|name| !state.required.contains(*name))
            .map(str::to_string)
            .collect::<BTreeSet<_>>();
        if asked.is_empty() {
            return Ok(false);
        }
        let declared =
            self.progress
                .phase(PhaseKind::Package, "resolving hyphenation patterns", || {
                    self.tools
                        .declared_languages(self.project_root, &self.lock, &asked)
                })?;
        let undeclared = asked.difference(&declared).cloned().collect::<Vec<_>>();
        if !undeclared.is_empty() {
            state.registry_misses.languages.extend(undeclared);
            state
                .registry_misses
                .write(self.project_root, &self.registry_misses_path)?;
        }
        // A language named in texe.toml is a requirement, not a guess.
        for request in state
            .requests
            .iter()
            .filter(|request| request.origin == languages::Origin::Configured)
        {
            if !request
                .candidates
                .iter()
                .any(|name| available.contains(name) || declared.contains(name))
            {
                return Err(TexeError::Stage {
                    message: format!(
                        "texe.toml lists `{}` under [languages] hyphenation, but this TeX Live \
                         snapshot has no hyphenation patterns of that name",
                        request.name
                    ),
                    action: "use a TeX Live hyphenation name such as `ngerman`, `ukenglish` or \
                             `french`, or a Babel language name"
                        .to_string(),
                });
            }
        }
        if declared.is_empty() {
            return Ok(false);
        }
        let names = declared.iter().cloned().collect::<Vec<_>>();
        self.progress.phase(
            PhaseKind::Package,
            format!("adding hyphenation patterns: {}", names.join(", ")),
            || {
                self.tools.require(
                    self.project_root,
                    self.manifest,
                    self.toolchain,
                    &self.lock,
                    &Requirements {
                        languages: &names,
                        ..Requirements::default()
                    },
                    &self.progress,
                )
            },
        )?;
        state.required.extend(declared);
        Ok(true)
    }

    /// Whether this build needs a dedicated discovery phase before the frozen
    /// passes.
    ///
    /// Discovery exists to find packages the engine only asks for at runtime,
    /// which the static scan behind `pqty lock` cannot see. It costs a full
    /// engine pass, and in an editing loop it usually finds nothing: a project
    /// whose materialized package environment is byte for byte the one that
    /// last built successfully here has already converged. Anything the current
    /// edit newly requires is still caught, because the frozen loop reconciles
    /// its own trace after every pass and restarts on a changed environment —
    /// including when the pass failed on the missing input.
    ///
    /// A new `\usepackage` moves the environment fingerprint during
    /// `prepare`, so the statically visible case takes discovery as before.
    fn discovery_required(&self, state: &BuildState) -> bool {
        state::read(&self.state_path).is_none_or(|recorded| {
            recorded.environment_fingerprint != state.environment.fingerprint
        })
    }

    fn discover_packages(&self, state: &mut BuildState) -> Result<(), TexeError> {
        for round in 1..=MAX_CONVERGENCE_ROUNDS {
            let run = self.progress.phase(
                PhaseKind::EngineDiscovery,
                format!("discovering runtime packages ({round}/{MAX_CONVERGENCE_ROUNDS})"),
                || {
                    self.run_engine(
                        &self.discovery_dir,
                        state.managed_format.as_ref(),
                        true,
                        false,
                    )
                },
            )?;
            state.engine_passes += 1;
            let trace_path = self.build_root.join("discovery.trace.json");
            self.create_run_trace(state, &run, &trace_path, true, false)?;
            match self.reconcile_run(state, &run, &trace_path, false)? {
                Convergence::Stable => {
                    if self.require_runtime_providers(state, &run, false)? {
                        continue;
                    }
                    if run.status.success() {
                        return Ok(());
                    }
                    // Nonstop discovery can leave LuaTeX in an invalid
                    // recovery state after collecting several independent
                    // missing inputs. Once the package environment is stable,
                    // verify it from a fresh fail-fast invocation before
                    // treating that recovery-only crash as a document error.
                    let verified = self.progress.phase(
                        PhaseKind::EngineDiscovery,
                        "verifying converged package discovery",
                        || {
                            self.run_engine(
                                &self.discovery_dir,
                                state.managed_format.as_ref(),
                                true,
                                true,
                            )
                        },
                    )?;
                    state.engine_passes += 1;
                    self.create_run_trace(state, &verified, &trace_path, true, false)?;
                    match self.reconcile_run(state, &verified, &trace_path, false)? {
                        Convergence::Changed => {
                            state.convergence_rounds += 1;
                            self.refresh_environment(state)?;
                        }
                        Convergence::Stable => {
                            if self.require_runtime_providers(state, &verified, false)? {
                                continue;
                            }
                            if verified.status.success() {
                                return Ok(());
                            }
                            return Err(self.engine_failure(&verified));
                        }
                    }
                }
                Convergence::Changed => {
                    state.convergence_rounds += 1;
                    self.refresh_environment(state)?;
                }
            }
        }
        Err(TexeError::Build(format!(
            "package environment did not converge after {MAX_CONVERGENCE_ROUNDS} rounds"
        )))
    }

    /// Run engine passes until the auxiliary state stops moving.
    ///
    /// The comparison is seeded with what the previous build left in the output
    /// directory, so an edit that resolves to the same cross-references,
    /// citations, and table of contents — the common case in an editing loop —
    /// finishes in one pass instead of paying for a second one to discover that
    /// nothing moved. A first build, a changed reference, or a bibliography run
    /// still takes as many passes as it needs. Engine attempts that discover a
    /// changed package environment are bounded separately and do not consume
    /// this auxiliary-stabilization budget.
    fn frozen_build(
        &self,
        state: &mut BuildState,
        frozen: bool,
    ) -> Result<(PathBuf, Vec<Diagnostic>), TexeError> {
        let mut previous_auxiliary = Some(auxiliary_snapshot(&self.output_dir)?);
        let mut artifact: Option<PathBuf> = None;
        let mut pass_budget = AuxiliaryPassBudget::new(self.manifest.toolchain.max_passes);
        loop {
            let Some(pass) = pass_budget.next() else {
                return Err(TexeError::Build(format!(
                    "{} auxiliary state did not stabilize after {} frozen passes{}",
                    self.toolchain.engine,
                    self.manifest.toolchain.max_passes,
                    artifact.as_ref().map_or_else(String::new, |path| format!(
                        " (latest artifact: {})",
                        path.display()
                    ))
                )));
            };
            let run = self.progress.phase(
                PhaseKind::EngineFinal,
                format!(
                    "frozen {} pass {pass}/{}",
                    self.toolchain.engine, self.manifest.toolchain.max_passes
                ),
                || self.run_engine(&self.output_dir, state.managed_format.as_ref(), false, true),
            )?;
            state.engine_passes += 1;
            let trace_path = self.build_root.join("frozen.trace.json");
            self.create_run_trace(state, &run, &trace_path, false, frozen)?;
            match self.reconcile_run(state, &run, &trace_path, frozen)? {
                Convergence::Stable => {
                    if self.require_runtime_providers(state, &run, frozen)? {
                        previous_auxiliary = None;
                        continue;
                    }
                }
                Convergence::Changed => {
                    state.convergence_rounds += 1;
                    if state.convergence_rounds > MAX_CONVERGENCE_ROUNDS {
                        return Err(TexeError::Build(format!(
                            "package environment did not converge after \
                             {MAX_CONVERGENCE_ROUNDS} rounds"
                        )));
                    }
                    self.refresh_environment(state)?;
                    // The environment the last pass ran against is gone, so
                    // nothing it wrote is evidence of stability.
                    previous_auxiliary = None;
                    continue;
                }
            }
            if !run.status.success() {
                return Err(self.engine_failure(&run));
            }
            pass_budget.record_stable_environment_pass();
            artifact = find_artifact(&self.output_dir, &self.manifest.project.entry);
            if self.process_auxiliary_tools(state, &run)? {
                // A processor just rewrote derived state. Compare the next pass
                // against that, not against what preceded it.
                previous_auxiliary = Some(auxiliary_snapshot(&self.output_dir)?);
                continue;
            }
            let auxiliary = auxiliary_snapshot(&self.output_dir)?;
            if previous_auxiliary
                .as_ref()
                .is_some_and(|previous| auxiliary_settled(previous, &auxiliary))
            {
                let artifact = artifact.ok_or_else(|| self.missing_artifact(&run))?;
                return Ok((artifact, self.run_warnings(&run)));
            }
            previous_auxiliary = Some(auxiliary);
        }
    }

    /// Why a successful engine run left no PDF or DVI. An empty document is the
    /// usual cause.
    fn missing_artifact(&self, run: &EngineRun) -> TexeError {
        let log = fs::read(&run.log_path).unwrap_or_default();
        let empty = crate::diagnostics::log::says_no_pages(&String::from_utf8_lossy(&log));
        if empty || has_no_pages(&run.diagnostics) {
            return self.no_pages(&run.log_path, &run.diagnostics);
        }
        TexeError::Build(format!(
            "{} succeeded but produced no PDF or DVI in {}",
            self.toolchain.engine,
            self.output_dir.display()
        ))
    }

    fn create_run_trace(
        &self,
        state: &mut BuildState,
        run: &EngineRun,
        trace_path: &Path,
        discovery: bool,
        frozen: bool,
    ) -> Result<(), TexeError> {
        state.probes = trace::create(&trace::TraceRequest {
            project_root: self.project_root,
            tools: self.tools,
            toolchain: self.toolchain,
            environment_path: &self.environment_path,
            texmf: &self.texmf(),
            output_dir: if discovery {
                &self.discovery_dir
            } else {
                &self.output_dir
            },
            log_path: &run.log_path,
            recorder_path: &run.fls_path,
            managed_format_root: state
                .managed_format
                .as_ref()
                .map(|format| format.root.as_path()),
            discovery,
            trace_path,
            // A frozen build cannot add what a probe finds.
            font_definition_probes: (!frozen).then_some(&state.languages.registry_misses.files),
        })?;
        Ok(())
    }

    fn process_auxiliary_tools(
        &self,
        state: &mut BuildState,
        run: &EngineRun,
    ) -> Result<bool, TexeError> {
        let bibliography_ran = bibliography::process_pending(
            &bibliography::BibliographyContext {
                project_root: self.project_root,
                manifest: self.manifest,
                toolchain: self.toolchain,
                texmf: &self.texmf(),
                output_dir: &self.output_dir,
                recorder_path: &run.fls_path,
                progress: &self.progress,
                only_biber: false,
            },
            &mut state.bibliography,
        )?;
        let index_ran = index::process_pending(
            self.project_root,
            self.manifest,
            self.toolchain,
            &self.texmf(),
            &self.output_dir,
            &mut state.index,
            &self.progress,
        )?;
        Ok(bibliography_ran || index_ran)
    }

    /// The current package tree.
    fn texmf(&self) -> PathBuf {
        self.texmf.borrow().clone()
    }

    /// Materialize the lock's package environment and return it. Hosted
    /// protected builds use the environment's shared tree; every other build
    /// installs into the Paper's own.
    fn materialize_environment(&self) -> Result<PackageEnvironment, TexeError> {
        let environment = self.materialize_packages()?;
        if self.toolchain.engine == "shipout" {
            native_engine::write_font_map(
                self.project_root,
                &self.build_root,
                &self.texmf(),
                &environment.font_maps,
            )?;
        }
        Ok(environment)
    }

    fn materialize_packages(&self) -> Result<PackageEnvironment, TexeError> {
        if shared_tree::enabled(self.project_root, self.manifest, self.toolchain) {
            let environment =
                self.tools
                    .environment(self.project_root, &self.lock, &self.environment_path)?;
            let tree = shared_tree::ensure(
                self.tools,
                self.project_root,
                self.toolchain,
                &self.lock,
                &environment,
                &self.progress,
            )?;
            *self.texmf.borrow_mut() = tree;
            return Ok(environment);
        }
        self.tools.install(
            self.project_root,
            self.manifest,
            self.toolchain,
            &self.lock,
            &self.texmf(),
            &self.progress,
        )?;
        self.tools
            .environment(self.project_root, &self.lock, &self.environment_path)
    }

    fn refresh_environment(&self, state: &mut BuildState) -> Result<(), TexeError> {
        state.environment = self.progress.phase(
            PhaseKind::Package,
            "fetching/materializing updated package environment",
            || self.materialize_environment(),
        )?;
        let auxiliary_cache_key = auxiliary::cache_key(
            self.manifest,
            self.toolchain,
            &state.environment.fingerprint,
        )?;
        if auxiliary_cache_key != state.auxiliary_cache_key {
            state.bibliography = BibliographyState::default();
            state.index = IndexState::default();
            state.auxiliary_cache_key = auxiliary_cache_key;
        }
        state.managed_format = format::ensure(
            self.project_root,
            self.toolchain,
            &self.texmf(),
            &state.environment,
            &self.build_root,
            self.manifest.packages.remote,
            &self.progress,
        )?;
        Ok(())
    }

    /// Add what the engine run showed to be missing beyond its traced
    /// inputs: font providers named by its log, and the hyphenation patterns
    /// of the languages it loaded. Returns whether the environment changed.
    fn require_runtime_providers(
        &self,
        state: &mut BuildState,
        run: &EngineRun,
        frozen: bool,
    ) -> Result<bool, TexeError> {
        let providers = trace::runtime_provider_requirements(&run.log_path)
            .into_iter()
            .filter(|provider| !state.required_runtime_providers.contains(provider))
            .collect::<Vec<_>>();
        if !providers.is_empty() && frozen {
            return Err(TexeError::LockIncomplete {
                message: format!(
                    "the document needs the font package(s) {}, which texe.lock does not \
                     contain, and `--frozen` forbids changing the lock",
                    providers.join(", ")
                ),
                paper: None,
            });
        }
        let languages_changed =
            self.lock_languages(&state.environment, &mut state.languages, Some(run), frozen)?;
        if providers.is_empty() && !languages_changed {
            return Ok(false);
        }
        state.convergence_rounds += 1;
        if state.convergence_rounds > MAX_CONVERGENCE_ROUNDS {
            return Err(TexeError::Build(format!(
                "package environment did not converge after {MAX_CONVERGENCE_ROUNDS} rounds"
            )));
        }
        if !providers.is_empty() {
            self.progress.phase(
                PhaseKind::Package,
                format!("adding runtime provider(s): {}", providers.join(", ")),
                || {
                    self.tools.require(
                        self.project_root,
                        self.manifest,
                        self.toolchain,
                        &self.lock,
                        &Requirements {
                            providers: &providers,
                            ..Requirements::default()
                        },
                        &self.progress,
                    )
                },
            )?;
            state.required_runtime_providers.extend(providers);
        }
        self.refresh_environment(state)?;
        Ok(true)
    }

    /// Add the packages of the pqty registry that ship `files`, which TeX Live
    /// does not have, to the lock. Returns whether it changed.
    fn add_registry_packages(
        &self,
        state: &mut BuildState,
        files: &[String],
    ) -> Result<bool, TexeError> {
        let mut packages = Vec::new();
        for (file, package) in self.tools.registry_packages(self.project_root, files) {
            let name = registry_package_name(&package).to_string();
            if state.registry_packages.insert(name.clone()) {
                self.progress.warning(&format!(
                    "{file} is not in TeX Live; using {name} from the pqty registry"
                ));
                packages.push(package);
            }
        }
        if packages.is_empty() {
            return Ok(false);
        }
        self.progress.phase(
            PhaseKind::Package,
            "adding packages from the pqty registry",
            || {
                self.tools.ensure_lock(&EnsureLockRequest {
                    project_root: self.project_root,
                    manifest: self.manifest,
                    toolchain: self.toolchain,
                    entry: &self.entry,
                    lock: &self.lock,
                    frozen: false,
                    registry_packages: &packages,
                    progress: &self.progress,
                })
            },
        )?;
        Ok(true)
    }

    fn reconcile_run(
        &self,
        state: &mut BuildState,
        run: &EngineRun,
        trace_path: &Path,
        frozen: bool,
    ) -> Result<Convergence, TexeError> {
        loop {
            let reconciliation = self
                .progress
                .phase(
                    PhaseKind::Package,
                    "reconciling runtime package trace",
                    || {
                        self.tools.reconcile(&ReconcileRequest {
                            project_root: self.project_root,
                            manifest: self.manifest,
                            toolchain: self.toolchain,
                            lock: &self.lock,
                            trace: trace_path,
                            frozen,
                            progress: &self.progress,
                        })
                    },
                )
                .map_err(|error| self.package_error_with_engine_context(error, run))?;
            let unresolved = match reconciliation {
                Reconciliation::Stable => return Ok(Convergence::Stable),
                Reconciliation::Changed => return Ok(Convergence::Changed),
                Reconciliation::Unresolved(unresolved) => unresolved,
            };
            // A font definition no provider ships is an answer, not a
            // failure: LaTeX substitutes, as it does under a full TeX Live.
            // Take those questions out of the trace and reconcile the rest.
            let requested = unresolved
                .iter()
                .map(|input| input.requested.clone())
                .collect::<Vec<_>>();
            if trace::drop_unanswered_probes(
                self.project_root,
                trace_path,
                &requested,
                &mut state.probes,
                &mut state.languages.registry_misses.files,
            )? {
                state
                    .languages
                    .registry_misses
                    .write(self.project_root, &self.registry_misses_path)?;
                continue;
            }
            if self.add_registry_packages(state, &requested)? {
                return Ok(Convergence::Changed);
            }
            return Err(
                self.package_error_with_engine_context(self.unresolved_inputs(&unresolved), run)
            );
        }
    }
}

/// The registry metadata digest a pqty lock is bound to.
fn locked_registry(lock: &Path) -> String {
    generated::read_local(lock, generated::MAX_METADATA)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|lock| {
            lock["registries"][0]["metadata_digest"]
                .as_str()
                .map(str::to_string)
        })
        .unwrap_or_default()
}

pub(crate) fn capture_render_sources(
    root: &Path,
    manifest: &ProjectManifest,
) -> Result<String, TexeError> {
    state::source_fingerprint(root, manifest)?.ok_or_else(|| TexeError::Build(
        "The saved paper exceeds the source verification limit. Sources and the last PDF have been kept.".into(),
    ))
}

fn verify_render_sources(
    root: &Path,
    manifest: &ProjectManifest,
    expected: &str,
) -> Result<(), TexeError> {
    match state::source_fingerprint(root, manifest) {
        Ok(Some(current)) if current == expected => Ok(()),
        _ => Err(TexeError::SourcesChanged),
    }
}

pub(crate) fn publish_if_sources_unchanged<T>(
    root: &Path,
    manifest: &ProjectManifest,
    expected: &str,
    publish: impl FnOnce() -> Result<T, TexeError>,
) -> Result<T, TexeError> {
    verify_render_sources(root, manifest, expected)?;
    publish()
}

fn record_if_sources_unchanged(
    root: &Path,
    manifest: &ProjectManifest,
    state_path: &Path,
    rendered_sources: Option<&str>,
    record: impl FnOnce() -> Result<(), TexeError>,
) -> Result<(), TexeError> {
    let current_sources = state::source_fingerprint(root, manifest).ok().flatten();
    if rendered_sources.is_none() || current_sources.as_deref() != rendered_sources {
        // Removing the previous record also prevents the queued retry from
        // reusing a prior fingerprint after an edit that happens to yield the
        // same PDF bytes. Failure to establish a snapshot is a safe cache miss.
        generated::remove(root, state_path)?;
        return Ok(());
    }
    let result = record();
    let current_sources = state::source_fingerprint(root, manifest).ok().flatten();
    if current_sources.as_deref() != rendered_sources {
        generated::remove(root, state_path)?;
    }
    result
}

#[cfg(test)]
mod tests;
