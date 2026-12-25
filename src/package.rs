use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::TexeError;
use crate::build::generated;
use crate::build::process::{checked_output, raw_output, raw_output_streaming};
use crate::config::ProjectManifest;
use crate::progress::Progress;
use crate::toolchain::{ResolvedToolchain, locked_format_bootstrap_providers, resolve_executable};

const CAPABILITIES_SCHEMA: &str = "pqty.capabilities/v1";
mod filename_database;

const LOCK_SCHEMA: &str = "pqty.lock/v1";
/// Lock with packages from the pqty registry on top of TeX Live.
const REGISTRY_LOCK_SCHEMA: &str = "pqty.lock/v2";
const ENVIRONMENT_SCHEMA: &str = "pqty.env/v1";
const REGISTRY_ENVIRONMENT_SCHEMA: &str = "pqty.env/v2";
const SUGGESTIONS_SCHEMA: &str = "pqty.suggestions/v1";
const TRACE_SCHEMA: &str = "pqty.trace/v1";
const TRACE_REPORT_SCHEMA: &str = "pqty.trace-report/v1";
const CONVERGENCE_REPORT_SCHEMA: &str = "pqty.convergence-report/v1";
const PROGRESS_SCHEMA: &str = "pqty.progress/v1";

/// Whether `lock` is an exact package lock of a version texe understands.
pub(crate) fn is_exact_lock(lock: &serde_json::Value) -> bool {
    matches!(
        lock["schema"].as_str(),
        Some(LOCK_SCHEMA | REGISTRY_LOCK_SCHEMA)
    ) && lock["stage"] == "exact"
}

#[derive(Debug, Clone)]
pub struct PqtyClient {
    pub manager: PathBuf,
    pub trace_adapter: PathBuf,
    fingerprint: String,
    offline: bool,
    cache_home: PathBuf,
    install_reuse_matching_tree: bool,
}

#[derive(Debug, Deserialize, Serialize)]
struct Capabilities {
    schema: String,
    version: String,
    lock_schema: String,
    environment_schema: String,
    trace_schema: String,
    trace_report_schema: String,
    convergence_report_schema: String,
    progress_schema: String,
    #[serde(default)]
    bundle_schema: String,
    #[serde(default)]
    install_reuse_matching_tree: bool,
}

impl Capabilities {
    fn validate(&self, manager: &Path) -> Result<(), TexeError> {
        if self.schema == CAPABILITIES_SCHEMA
            && self.lock_schema == LOCK_SCHEMA
            && self.environment_schema == ENVIRONMENT_SCHEMA
            && self.trace_schema == TRACE_SCHEMA
            && self.trace_report_schema == TRACE_REPORT_SCHEMA
            && self.convergence_report_schema == CONVERGENCE_REPORT_SCHEMA
            && self.progress_schema == PROGRESS_SCHEMA
            && !self.version.trim().is_empty()
        {
            return Ok(());
        }
        Err(TexeError::Build(format!(
            "incompatible pqty protocol from {}: expected {CAPABILITIES_SCHEMA} with \
             {LOCK_SCHEMA}, {ENVIRONMENT_SCHEMA}, {TRACE_SCHEMA}, \
             {TRACE_REPORT_SCHEMA}, {CONVERGENCE_REPORT_SCHEMA}, and {PROGRESS_SCHEMA}",
            manager.display()
        )))
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PackageEnvironment {
    pub(crate) schema: String,
    pub(crate) fingerprint: String,
    #[serde(default)]
    pub(crate) font_maps: Vec<String>,
    #[serde(default)]
    pub(crate) languages: Vec<LockedLanguage>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct LockedLanguage {
    pub(crate) provider: String,
    pub(crate) declaration: LanguageDeclaration,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct LanguageDeclaration {
    pub(crate) name: String,
    pub(crate) synonyms: Vec<String>,
    pub(crate) loader: String,
    pub(crate) patterns: Vec<String>,
    pub(crate) exceptions: Vec<String>,
    pub(crate) left_hyphen_min: u8,
    pub(crate) right_hyphen_min: u8,
    pub(crate) attributes: Vec<LanguageAttribute>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct LanguageAttribute {
    pub(crate) name: String,
    pub(crate) value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Convergence {
    Stable,
    Changed,
}

/// What reconciling an engine trace with the lock found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reconciliation {
    Stable,
    Changed,
    /// The trace names inputs the registry cannot add; the lock is unchanged.
    Unresolved(Vec<UnresolvedInput>),
}

/// A traced input that convergence could not turn into a locked package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnresolvedInput {
    pub(crate) requested: String,
    pub(crate) reason: String,
}

impl UnresolvedInput {
    fn from_report(value: &serde_json::Value) -> Option<Self> {
        Some(Self {
            requested: value.get("requested")?.as_str()?.to_string(),
            reason: value
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
        })
    }
}

/// Additions to an exact lock.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Requirements<'a> {
    pub(crate) providers: &'a [String],
    pub(crate) files: &'a [String],
    /// TeX Live hyphenation language names or synonyms.
    pub(crate) languages: &'a [String],
}

impl Requirements<'_> {
    fn is_empty(&self) -> bool {
        self.providers.is_empty() && self.files.is_empty() && self.languages.is_empty()
    }
}

pub(crate) struct EnsureLockRequest<'a> {
    pub(crate) project_root: &'a Path,
    pub(crate) manifest: &'a ProjectManifest,
    pub(crate) toolchain: &'a ResolvedToolchain,
    pub(crate) entry: &'a Path,
    pub(crate) lock: &'a Path,
    pub(crate) frozen: bool,
    /// Registry packages to add to those the lock already has.
    pub(crate) registry_packages: &'a [String],
    pub(crate) progress: &'a Progress,
}

pub(crate) struct ReconcileRequest<'a> {
    pub(crate) project_root: &'a Path,
    pub(crate) manifest: &'a ProjectManifest,
    pub(crate) toolchain: &'a ResolvedToolchain,
    pub(crate) lock: &'a Path,
    pub(crate) trace: &'a Path,
    pub(crate) frozen: bool,
    pub(crate) progress: &'a Progress,
}

#[derive(Debug, Deserialize)]
struct Suggestions {
    schema: String,
    files: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct ConvergenceReport {
    schema: String,
    status: String,
    #[serde(default)]
    unresolved: Vec<serde_json::Value>,
}

impl PqtyClient {
    pub fn resolve(
        project_root: &Path,
        manifest: &ProjectManifest,
        offline: bool,
    ) -> Result<Self, TexeError> {
        let require_bundled =
            manifest.toolchain.provider == "managed" && !manifest.uses_unmanaged_commands();
        let manager =
            resolve_suite_executable(project_root, &manifest.packages.manager, require_bundled)?;
        let trace_adapter = resolve_suite_executable(
            project_root,
            &manifest.packages.trace_adapter,
            require_bundled,
        )?;
        let manager =
            crate::toolchain::protected_manifest_executable(project_root, manifest, &manager)?;
        let trace_adapter = crate::toolchain::protected_manifest_executable(
            project_root,
            manifest,
            &trace_adapter,
        )?;
        let capabilities = Self::inspect_capabilities(&manager, project_root)?;
        capabilities.validate(&manager)?;
        let client = Self {
            fingerprint: command_suite_fingerprint(&manager, &trace_adapter, &capabilities)?,
            manager,
            trace_adapter,
            offline,
            cache_home: crate::toolchain::texe_data_home()?,
            install_reuse_matching_tree: capabilities.install_reuse_matching_tree,
        };
        Ok(client)
    }

    fn inspect_capabilities(
        manager: &Path,
        project_root: &Path,
    ) -> Result<Capabilities, TexeError> {
        let output = crate::executable::remember(manager, "capabilities", || {
            let output = checked_output(
                manager,
                &[
                    OsString::from("--no-config"),
                    OsString::from("capabilities"),
                ],
                project_root,
                &[],
            )
            .map_err(|error| {
                TexeError::Toolchain(format!(
                    "could not read the package manager's capabilities: {error}"
                ))
            })?;
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        })?;
        serde_json::from_str(&output).map_err(|source| TexeError::Json {
            path: PathBuf::from("<pqty capabilities>"),
            source,
        })
    }

    pub(crate) fn import_bundle(
        &self,
        root: &Path,
        bundle: &Path,
        lock: &Path,
    ) -> Result<(), TexeError> {
        generated::optional(root, root, lock, generated::MAX_METADATA)?;
        let capabilities = Self::inspect_capabilities(&self.manager, root)?;
        if capabilities.bundle_schema != "pqty.bundle/v1" {
            return Err(TexeError::Build(
                "This pqty version cannot prepare a portable environment; update texe.".into(),
            ));
        }
        let store = self.cache_home.join("pqty/store");
        checked_output(
            &self.manager,
            &[
                "--no-config".into(),
                "--offline".into(),
                "import".into(),
                "--bundle".into(),
                bundle.as_os_str().to_owned(),
                "--lock".into(),
                lock.as_os_str().to_owned(),
                "--store".into(),
                store.as_os_str().to_owned(),
            ],
            root,
            &self.process_environment(),
        )?;
        Ok(())
    }

    pub(crate) fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub(crate) fn ensure_lock(&self, request: &EnsureLockRequest<'_>) -> Result<(), TexeError> {
        let lock = request.lock;
        let existing = generated::optional(
            request.project_root,
            request.project_root,
            lock,
            generated::MAX_METADATA,
        )?;
        if request.frozen {
            if existing.is_some() {
                return Ok(());
            }
            return Err(TexeError::Stage {
                message: format!("--frozen requires an existing lock: {}", lock.display()),
                action: "build once without `--frozen` to resolve the paper and create \
                         texe.lock, then commit it"
                    .to_string(),
            });
        }
        // Runtime requirements are intentionally monotonic. A warm engine
        // trace cannot prove that an input is unnecessary on a clean build,
        // because TeX sources may load files conditionally on auxiliary state.
        //
        // The lock's own requirements go back to pqty unchanged: a project
        // whose sources ask for the same packages then refreshes its lock
        // without reading the registry, hashing a container or moving the
        // environment fingerprint. Folding the files convergence discovered
        // into that request made every project's second build resolve again
        // and repeat discovery.
        let locked = locked_requirements(lock);
        let mut requirements = locked.explicit;
        requirements.extend(baseline_consumer_requirements(
            request.manifest,
            request.toolchain,
        )?);
        let mut packages = locked.registry_packages;
        packages.extend(
            request
                .registry_packages
                .iter()
                .map(|package| (registry_package_name(package).to_string(), package.clone())),
        );
        self.write_lock(request, &requirements, &packages)?;
        // A changed package scan resolves the closure again from the sources
        // and those requirements alone. Put back what earlier engine runs
        // loaded, or a new `\usepackage` would cost another round of
        // discovery for everything found before it.
        let dropped = files_absent_from_lock(lock, &locked.runtime_files);
        if dropped.is_empty() {
            return Ok(());
        }
        self.require(
            request.project_root,
            request.manifest,
            request.toolchain,
            lock,
            &Requirements {
                files: &dropped,
                ..Requirements::default()
            },
            request.progress,
        )
    }

    /// Packages of the pqty registry that ship `files`, by file. The registry's
    /// packages are reviewed, its index is signed, and no two of them ship a
    /// file with the same name, so a missing file names its package. A registry
    /// that cannot be read has no answer: the caller then reports the files.
    pub(crate) fn registry_packages(
        &self,
        project_root: &Path,
        files: &[String],
    ) -> Vec<(String, String)> {
        let mut arguments = vec![OsString::from("--no-config"), OsString::from("suggest")];
        arguments.extend(files.iter().map(OsString::from));
        self.append_offline(&mut arguments);
        raw_output(
            &self.manager,
            &arguments,
            project_root,
            &self.process_environment(),
        )
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice::<Suggestions>(&output.stdout).ok())
        .filter(|suggestions| suggestions.schema == SUGGESTIONS_SCHEMA)
        .map(|suggestions| suggestions.files)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(file, packages)| match packages.as_slice() {
            [package] => Some((file, package.clone())),
            _ => None,
        })
        .collect()
    }

    fn write_lock(
        &self,
        request: &EnsureLockRequest<'_>,
        requirements: &LockedConsumerRequirements,
        packages: &BTreeMap<String, String>,
    ) -> Result<(), TexeError> {
        let project_root = request.project_root;
        let arguments = lock_arguments(request, requirements, packages)?;
        let pinned_registry = arguments
            .iter()
            .any(|argument| argument == "--tlpdb-sha256");
        // A registry snapshot pinned by its digest cannot change, so what is
        // already downloaded answers first. pqty otherwise asks the registry
        // host whether its metadata moved on every resolution, which made a
        // fully cached project fail without a network.
        let mut uncached = None;
        if pinned_registry && !self.offline {
            let mut cached = arguments.clone();
            cached.insert(0, OsString::from("--offline"));
            if let Ok(output) = raw_output(
                &self.manager,
                &cached,
                project_root,
                &self.process_environment(),
            ) {
                if output.status.success() {
                    return Ok(());
                }
                uncached = uncached_requirement(&String::from_utf8_lossy(&output.stderr));
            }
        }
        self.checked_output_with_progress(&arguments, project_root, request.progress)
            .map(|_| ())
            .map_err(|error| {
                name_uncached_requirement(
                    self.package_failure("resolving the paper's packages", error),
                    uncached,
                )
            })
    }

    fn project_arguments(
        command: &str,
        project_root: &Path,
        entry: &Path,
        input_roots: &[PathBuf],
    ) -> Result<Vec<OsString>, TexeError> {
        let entry = entry.strip_prefix(project_root).map_err(|_| {
            TexeError::Build(format!(
                "project entry {} is outside {}",
                entry.display(),
                project_root.display()
            ))
        })?;
        let mut arguments = vec![
            OsString::from("--no-config"),
            OsString::from("--progress"),
            OsString::from("json"),
            OsString::from("--project-root"),
            project_root.as_os_str().to_os_string(),
        ];
        for root in input_roots {
            arguments.push(OsString::from("--input-root"));
            arguments.push(root.as_os_str().to_os_string());
        }
        arguments.extend([OsString::from(command), entry.as_os_str().to_os_string()]);
        Ok(arguments)
    }

    pub(crate) fn install(
        &self,
        project_root: &Path,
        manifest: &ProjectManifest,
        toolchain: &ResolvedToolchain,
        lock: &Path,
        texmf: &Path,
        progress: &Progress,
    ) -> Result<(), TexeError> {
        generated::read(project_root, project_root, lock, generated::MAX_METADATA)?;
        generated::validate_parent(project_root, &texmf.join(".pqty-output"))?;
        let mut arguments = vec![
            OsString::from("--no-config"),
            OsString::from("--progress"),
            OsString::from("json"),
            OsString::from("install"),
            OsString::from("--lock"),
            lock.as_os_str().to_os_string(),
            OsString::from("--out"),
            texmf.as_os_str().to_os_string(),
            OsString::from("--link"),
            OsString::from(&manifest.packages.link),
        ];
        // Shipout's edit loop installs on every rebuild; the tree is texe's own.
        if toolchain.engine == "shipout" && self.install_reuse_matching_tree {
            arguments.push(OsString::from("--reuse-matching-tree"));
        }
        append_registry_transport_argument(&mut arguments, toolchain);
        append_store_argument(&mut arguments, project_root, manifest);
        self.checked_output_with_progress(&arguments, project_root, progress)
            .map(|_| ())
            .map_err(|error| self.package_failure("installing the paper's packages", error))?;
        filename_database::refresh(texmf)
    }

    /// Install a lock's closure into a tree shared between hosted Papers
    /// (`crate::build::shared_tree`). The tree is always copied from the
    /// trusted default store, never a project-configured one, so no project
    /// directory can supply its bytes; pqty verifies each provider's integrity
    /// while materializing.
    pub(crate) fn install_shared(
        &self,
        project_root: &Path,
        toolchain: &ResolvedToolchain,
        lock: &Path,
        texmf: &Path,
        progress: &Progress,
    ) -> Result<(), TexeError> {
        generated::read(project_root, project_root, lock, generated::MAX_METADATA)?;
        let mut arguments = vec![
            OsString::from("--no-config"),
            OsString::from("--progress"),
            OsString::from("json"),
            OsString::from("install"),
            OsString::from("--lock"),
            lock.as_os_str().to_os_string(),
            OsString::from("--out"),
            texmf.as_os_str().to_os_string(),
            OsString::from("--link"),
            OsString::from("copy"),
        ];
        append_registry_transport_argument(&mut arguments, toolchain);
        self.checked_output_with_progress(&arguments, project_root, progress)
            .map(|_| ())
            .map_err(|error| self.package_failure("installing the paper's packages", error))?;
        filename_database::refresh(texmf)
    }

    pub(crate) fn environment(
        &self,
        project_root: &Path,
        lock: &Path,
        output_path: &Path,
    ) -> Result<PackageEnvironment, TexeError> {
        generated::read(project_root, project_root, lock, generated::MAX_METADATA)?;
        generated::validate_parent(project_root, output_path)?;
        let mut arguments = vec![
            OsString::from("--no-config"),
            OsString::from("env"),
            OsString::from("--lock"),
            lock.as_os_str().to_os_string(),
        ];
        self.append_offline(&mut arguments);
        let environment = self.process_environment();
        let output = checked_output(&self.manager, &arguments, project_root, &environment)
            .map_err(|error| self.package_failure("reading the locked packages", error))?;
        if output.stdout.len() as u64 > generated::MAX_METADATA {
            return Err(TexeError::Build(
                "The package environment exceeds its metadata size limit".into(),
            ));
        }
        let environment: PackageEnvironment =
            serde_json::from_slice(&output.stdout).map_err(|source| TexeError::Json {
                path: output_path.to_path_buf(),
                source,
            })?;
        if ![ENVIRONMENT_SCHEMA, REGISTRY_ENVIRONMENT_SCHEMA].contains(&environment.schema.as_str())
        {
            return Err(TexeError::Build(format!(
                "pqty emitted the unsupported environment schema {}",
                environment.schema
            )));
        }
        generated::write(project_root, output_path, &output.stdout)?;
        Ok(environment)
    }

    pub(crate) fn reconcile(
        &self,
        request: &ReconcileRequest<'_>,
    ) -> Result<Reconciliation, TexeError> {
        let project_root = request.project_root;
        let manifest = request.manifest;
        let toolchain = request.toolchain;
        let lock = request.lock;
        let trace = request.trace;
        let frozen = request.frozen;
        let progress = request.progress;
        generated::read(project_root, project_root, lock, generated::MAX_METADATA)?;
        generated::read(project_root, project_root, trace, generated::MAX_METADATA)?;
        if frozen {
            let mut arguments = vec![
                OsString::from("--no-config"),
                OsString::from("check-trace"),
                OsString::from("--lock"),
                lock.as_os_str().to_os_string(),
                OsString::from("--trace"),
                trace.as_os_str().to_os_string(),
            ];
            self.append_offline(&mut arguments);
            let environment = self.process_environment();
            checked_output(&self.manager, &arguments, project_root, &environment)
                .map(|_| Reconciliation::Stable)
                .map_err(|error| frozen_trace_failure(&error, self.offline))
        } else {
            let mut arguments = vec![
                OsString::from("--no-config"),
                OsString::from("--progress"),
                OsString::from("json"),
                OsString::from("converge"),
                OsString::from("--lock"),
                lock.as_os_str().to_os_string(),
                OsString::from("--trace"),
                trace.as_os_str().to_os_string(),
            ];
            append_registry_transport_argument(&mut arguments, toolchain);
            append_store_argument(&mut arguments, project_root, manifest);
            let output = self.raw_output_with_progress(&arguments, project_root, progress)?;
            let report: ConvergenceReport =
                serde_json::from_slice(&output.stdout).map_err(|source| {
                    if output.status.success() {
                        TexeError::Json {
                            path: trace.to_path_buf(),
                            source,
                        }
                    } else {
                        self.package_failure(
                            "adding packages the document loads while it compiles",
                            TexeError::Process {
                                tool: self.manager.clone(),
                                status: output.status.code(),
                                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
                            },
                        )
                    }
                })?;
            if report.schema != CONVERGENCE_REPORT_SCHEMA {
                return Err(TexeError::Build(format!(
                    "pqty emitted convergence schema {}",
                    report.schema
                )));
            }
            match report.status.as_str() {
                "stable" if output.status.success() => Ok(Reconciliation::Stable),
                "changed" if output.status.success() => Ok(Reconciliation::Changed),
                "unresolved" => Ok(Reconciliation::Unresolved(
                    report
                        .unresolved
                        .iter()
                        .filter_map(UnresolvedInput::from_report)
                        .collect(),
                )),
                status => Err(self.package_failure(
                    "adding packages the document loads while it compiles",
                    TexeError::Process {
                        tool: self.manager.clone(),
                        status: output.status.code(),
                        stderr: format!(
                            "unexpected convergence status {status}; {}",
                            String::from_utf8_lossy(&output.stderr).trim()
                        ),
                    },
                )),
            }
        }
    }

    /// Add files, providers and hyphenation languages to an exact lock.
    pub(crate) fn require(
        &self,
        project_root: &Path,
        manifest: &ProjectManifest,
        toolchain: &ResolvedToolchain,
        lock: &Path,
        requirements: &Requirements<'_>,
        progress: &Progress,
    ) -> Result<(), TexeError> {
        if requirements.is_empty() {
            return Ok(());
        }
        generated::read(project_root, project_root, lock, generated::MAX_METADATA)?;
        let mut arguments = vec![
            OsString::from("--no-config"),
            OsString::from("--progress"),
            OsString::from("json"),
            OsString::from("require"),
            OsString::from("--lock"),
            lock.as_os_str().to_os_string(),
        ];
        for (flag, values) in [
            ("--provider", requirements.providers),
            ("--file", requirements.files),
            ("--language", requirements.languages),
        ] {
            for value in values {
                arguments.push(OsString::from(flag));
                arguments.push(OsString::from(value));
            }
        }
        append_registry_transport_argument(&mut arguments, toolchain);
        append_store_argument(&mut arguments, project_root, manifest);
        self.checked_output_with_progress(&arguments, project_root, progress)
            .map(|_| ())
            .map_err(|error| self.package_failure("adding packages the document needs", error))
    }

    /// Which of `names` the lock's registry snapshot declares hyphenation
    /// patterns for, under that name or a synonym. Reads registry metadata
    /// only; nothing is downloaded or changed.
    pub(crate) fn declared_languages(
        &self,
        project_root: &Path,
        lock: &Path,
        names: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, TexeError> {
        generated::read(project_root, project_root, lock, generated::MAX_METADATA)?;
        let mut pending = names.clone();
        // pqty names the first language it cannot resolve; ask again without it.
        while !pending.is_empty() {
            let mut arguments = vec![
                OsString::from("--no-config"),
                OsString::from("languages"),
                OsString::from("--lock"),
                lock.as_os_str().to_os_string(),
            ];
            for name in &pending {
                arguments.push(OsString::from("--language"));
                arguments.push(OsString::from(name));
            }
            self.append_offline(&mut arguments);
            let output = raw_output(
                &self.manager,
                &arguments,
                project_root,
                &self.process_environment(),
            )?;
            if output.status.success() {
                break;
            }
            let stderr = String::from_utf8_lossy(&output.stderr);
            let Some(undeclared) = undeclared_language(&stderr, &pending) else {
                return Err(self.package_failure(
                    "looking up hyphenation patterns",
                    TexeError::Process {
                        tool: self.manager.clone(),
                        status: output.status.code(),
                        stderr: stderr.trim().to_string(),
                    },
                ));
            };
            pending.remove(&undeclared);
        }
        Ok(pending)
    }

    fn package_failure(&self, doing: &str, error: TexeError) -> TexeError {
        match error {
            TexeError::Process { status, stderr, .. } => {
                describe_package_failure(doing, &stderr, status, self.offline)
            }
            error => error,
        }
    }

    fn raw_output_with_progress(
        &self,
        arguments: &[OsString],
        project_root: &Path,
        progress: &Progress,
    ) -> Result<std::process::Output, TexeError> {
        let mut arguments = arguments.to_vec();
        self.append_offline(&mut arguments);
        let environment = self.process_environment();
        let output = raw_output_streaming(
            &self.manager,
            &arguments,
            project_root,
            &environment,
            |line| progress.handle_pqty_line(line),
        );
        crate::progress::clear_waiting_host();
        output
    }

    fn checked_output_with_progress(
        &self,
        arguments: &[OsString],
        project_root: &Path,
        progress: &Progress,
    ) -> Result<std::process::Output, TexeError> {
        let output = self.raw_output_with_progress(arguments, project_root, progress)?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(TexeError::Process {
                tool: self.manager.clone(),
                status: output.status.code(),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            })
        }
    }

    fn append_offline(&self, arguments: &mut Vec<OsString>) {
        if self.offline && !arguments.iter().any(|argument| argument == "--offline") {
            arguments.insert(0, OsString::from("--offline"));
        }
    }

    /// pqty follows the XDG cache convention on every supported platform.
    /// Giving the child process texe's data home makes its default `pqty/`
    /// directory part of the same owned, inspectable storage tree as managed
    /// runtimes and downloads.
    fn process_environment(&self) -> [(OsString, OsString); 1] {
        [(
            OsString::from("XDG_CACHE_HOME"),
            self.cache_home.as_os_str().to_os_string(),
        )]
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LockedConsumerRequirements {
    providers: BTreeSet<String>,
    files: BTreeSet<String>,
}

impl LockedConsumerRequirements {
    fn extend(&mut self, other: Self) {
        self.providers.extend(other.providers);
        self.files.extend(other.files);
    }
}

/// The `pqty lock` command for a paper that uses the registry's `packages`.
fn lock_arguments(
    request: &EnsureLockRequest<'_>,
    requirements: &LockedConsumerRequirements,
    packages: &BTreeMap<String, String>,
) -> Result<Vec<OsString>, TexeError> {
    let project_root = request.project_root;
    let manifest = request.manifest;
    let toolchain = request.toolchain;
    let entry = request.entry;
    generated::validate_parent(project_root, request.lock)?;
    if let Some(parent) = request.lock.parent() {
        fs::create_dir_all(parent).map_err(|source| TexeError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let input_roots = package_input_roots(manifest);
    let mut arguments = PqtyClient::project_arguments("lock", project_root, entry, &input_roots)?;
    arguments.extend([
        OsString::from("--output"),
        request.lock.as_os_str().to_os_string(),
    ]);
    if let Some(managed) = &toolchain.managed {
        arguments.push(OsString::from("--tlpdb-url"));
        arguments.push(OsString::from(&managed.registry_url));
        arguments.push(OsString::from("--tlpdb-sha256"));
        arguments.push(OsString::from(&managed.registry_metadata_sha256));
    } else if manifest.packages.remote
        && let (Some(base), Some(digest)) = (
            &toolchain.identity.registry_url,
            &toolchain.identity.registry_metadata_digest,
        )
    {
        arguments.extend([
            "--tlpdb-url".into(),
            format!("{base}/tlpkg/texlive.tlpdb.xz").into(),
            "--tlpdb-sha256".into(),
            digest.trim_start_matches("sha256:").into(),
        ]);
    } else if manifest.packages.remote {
        arguments.push(OsString::from("--remote"));
        arguments.push(OsString::from("latest"));
    }
    append_consumer_requirement_arguments(&mut arguments, requirements);
    for package in packages.values() {
        arguments.extend([OsString::from("--package"), OsString::from(package)]);
    }
    append_registry_transport_argument(&mut arguments, toolchain);
    append_store_argument(&mut arguments, project_root, manifest);
    Ok(arguments)
}

/// What an existing lock asks to keep across a refresh.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LockedRequirements {
    /// The requirements the lock itself records.
    explicit: LockedConsumerRequirements,
    /// Files convergence added to closure entries because an engine run
    /// loaded them: the locked owner's exact path, or the request when the
    /// lock does not show which file answered it.
    runtime_files: BTreeSet<String>,
    /// Packages from the pqty registry that the paper uses, as the exact
    /// release to ask for again.
    registry_packages: BTreeMap<String, String>,
}

fn locked_requirements(lock: &Path) -> LockedRequirements {
    let Ok(bytes) = generated::read_local(lock, generated::MAX_METADATA) else {
        return LockedRequirements::default();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return LockedRequirements::default();
    };
    let explicit = value
        .get("consumer_requirements")
        .map(|value| LockedConsumerRequirements {
            providers: string_set(value, "providers"),
            files: string_set(value, "files"),
        })
        .unwrap_or_default();
    let mut runtime_files = BTreeSet::new();
    if let Some(closure) = value.get("closure").and_then(serde_json::Value::as_array) {
        for entry in closure {
            for request in string_set(entry, "runtime_requests") {
                let owned_paths = entry
                    .get("files")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|file| file.get("tds_path").and_then(serde_json::Value::as_str))
                    .filter(|path| {
                        *path == request || path.rsplit('/').next() == Some(request.as_str())
                    })
                    .map(str::to_string)
                    .collect::<BTreeSet<_>>();
                if owned_paths.is_empty() {
                    runtime_files.insert(request);
                } else {
                    // Keep the locked owner's exact paths when another
                    // provider also ships the same basename.
                    runtime_files.extend(owned_paths);
                }
            }
        }
    }
    LockedRequirements {
        explicit,
        runtime_files,
        registry_packages: locked_registry_packages(&value),
    }
}

/// `neurips` from `neurips@2025`.
pub(crate) fn registry_package_name(package: &str) -> &str {
    package.split_once('@').map_or(package, |(name, _)| name)
}

/// The locked releases of registry packages. One that the paper no longer
/// loads is left out, so that it leaves the lock.
fn locked_registry_packages(lock: &serde_json::Value) -> BTreeMap<String, String> {
    let used = lock["closure"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["provider"].as_str())
        .collect::<BTreeSet<_>>();
    lock["selections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|selection| {
            let name = selection["package"].as_str()?;
            let version = selection["version"].as_str()?;
            used.contains(name)
                .then(|| (name.to_string(), format!("{name}@{version}")))
        })
        .collect()
}

/// The `files` (exact TDS paths, or bare names) that no provider in the lock
/// ships.
fn files_absent_from_lock(lock: &Path, files: &BTreeSet<String>) -> Vec<String> {
    if files.is_empty() {
        return Vec::new();
    }
    let Some(value) = generated::read_local(lock, generated::MAX_METADATA)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    else {
        return Vec::new();
    };
    let mut paths = BTreeSet::new();
    let mut names = BTreeSet::new();
    for path in value
        .get("closure")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("files").and_then(serde_json::Value::as_array))
        .flatten()
        .filter_map(|file| file.get("tds_path").and_then(serde_json::Value::as_str))
    {
        paths.insert(path);
        names.insert(path.rsplit('/').next().unwrap_or(path));
    }
    files
        .iter()
        .filter(|file| !paths.contains(file.as_str()) && !names.contains(file.as_str()))
        .cloned()
        .collect()
}

/// The language pqty reported as undeclared, when it is one that was asked for.
fn undeclared_language(stderr: &str, asked: &BTreeSet<String>) -> Option<String> {
    stderr.lines().find_map(|line| {
        let name = line
            .split_once("for required language ")
            .map(|(_, name)| name)
            .or_else(|| {
                line.split_once("required language ")
                    .and_then(|(_, rest)| rest.strip_suffix(" is ambiguous"))
            })?
            .trim();
        asked.contains(name).then(|| name.to_string())
    })
}

/// What an `--offline` pqty run found missing from the local caches, in the
/// user's words.
fn uncached_requirement(stderr: &str) -> Option<String> {
    stderr.lines().find_map(|line| {
        let (_, missing) = line.split_once("offline mode requires cached ")?;
        Some(
            missing
                .trim()
                .replace(
                    "Registry Snapshot metadata for",
                    "the TeX Live package index from",
                )
                .replace("container content for provider", "the package"),
        )
    })
}

/// Add what the paper was missing to a failed download, which matters more
/// than the host that could not be reached. A failed package archive already
/// names what is missing; what the caches lacked before it is then stale.
fn name_uncached_requirement(error: TexeError, uncached: Option<String>) -> TexeError {
    match (error, uncached) {
        (
            TexeError::Packages {
                message,
                action,
                network: true,
                forbidden,
            },
            Some(needed),
        ) if !message.contains("/archive/") => TexeError::Packages {
            message: format!("{message}\n  needed: {needed}"),
            action,
            network: true,
            forbidden,
        },
        (error, _) => error,
    }
}

/// Turn a failed pqty run into what the user was waiting for and what to do,
/// instead of the helper's name and exit status.
fn describe_package_failure(
    doing: &str,
    stderr: &str,
    status: Option<i32>,
    offline: bool,
) -> TexeError {
    let lines = stderr
        .lines()
        .map(|line| line.trim().strip_prefix("pqty: ").unwrap_or(line.trim()))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    if let Some(missing) = uncached_requirement(stderr) {
        return TexeError::Packages {
            message: if offline {
                format!(
                    "could not fetch {missing} because the build is offline (`--offline`); \
                     {doing} needs it and it has not been downloaded yet"
                )
            } else {
                format!("{doing} needs {missing}, which has not been downloaded yet")
            },
            action: "build once without `--offline` while connected; after that the same \
                     paper builds without a network"
                .to_string(),
            network: !offline,
            forbidden: offline,
        };
    }
    // pqty reports a failed download as `fetch <url>: <reason>`, bare or
    // after the attempt it belongs to. The last attempt is the current state.
    if let Some((url, reason)) = lines.iter().rev().find_map(|line| {
        let start = line.find("fetch http")?;
        line[start + "fetch ".len()..].split_once(": ")
    }) {
        let host = url
            .split_once("://")
            .map_or(url, |(_, rest)| rest)
            .split('/')
            .next()
            .unwrap_or(url);
        return TexeError::Packages {
            message: format!("could not download from {host} while {doing}\n  {url}\n  {reason}"),
            action: "check the connection and build again; everything already downloaded is \
                     kept. A paper whose packages are all downloaded builds without a network. \
                     `--offline` forbids downloads and `--frozen` forbids changing texe.lock, so \
                     neither can fetch what is missing"
                .to_string(),
            network: true,
            forbidden: false,
        };
    }
    if let Some(names) = lines.iter().find_map(|line| {
        line.split_once("cannot lock unresolved package request(s): ")
            .map(|(_, names)| names.trim())
    }) {
        return TexeError::Packages {
            message: format!(
                "the paper loads {names}, which is neither in the project nor in this TeX Live \
                 snapshot"
            ),
            action: "check the spelling of the package or class name; for a file of your own, \
                     put it in the project or list its folder under `[inputs].roots`"
                .to_string(),
            network: false,
            forbidden: false,
        };
    }
    let detail = if lines.is_empty() {
        status.map_or_else(
            || "the package manager was stopped before it finished".to_string(),
            |code| format!("the package manager exited with status {code}"),
        )
    } else {
        lines.join("\n  ")
    };
    TexeError::Packages {
        message: format!("{doing} failed\n  {detail}"),
        action: "run `texe doctor` to check the project and tools, then build again".to_string(),
        network: false,
        forbidden: false,
    }
}

fn frozen_trace_failure(error: &TexeError, offline: bool) -> TexeError {
    // A registry that could not be reached is the failure, not the lock.
    if let TexeError::Process { stderr, status, .. } = error
        && stderr.contains("fetch http")
    {
        return describe_package_failure(
            "checking the document against texe.lock",
            stderr,
            *status,
            offline,
        );
    }
    let detail = match error {
        TexeError::Process { stderr, .. } => stderr
            .lines()
            .map(|line| line.trim().strip_prefix("pqty: ").unwrap_or(line.trim()))
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n  "),
        error => error.to_string(),
    };
    TexeError::Packages {
        message: format!(
            "the document loaded files that texe.lock does not contain, and `--frozen` forbids \
             changing the lock\n  {detail}"
        ),
        action: "build once without `--frozen` to add them to texe.lock, then commit the lock"
            .to_string(),
        network: false,
        forbidden: true,
    }
}

fn baseline_consumer_requirements(
    manifest: &ProjectManifest,
    toolchain: &ResolvedToolchain,
) -> Result<LockedConsumerRequirements, TexeError> {
    let mut providers: BTreeSet<String> = if let Some(managed) = &toolchain.managed {
        managed.bootstrap_providers.iter().cloned().collect()
    } else if manifest.packages.remote {
        locked_format_bootstrap_providers(&toolchain.engine)?
            .iter()
            .cloned()
            .collect()
    } else {
        BTreeSet::new()
    };
    if !providers.is_empty() {
        providers.extend(
            document_font_providers(&toolchain.engine)
                .iter()
                .map(ToString::to_string),
        );
    }
    Ok(LockedConsumerRequirements {
        providers,
        files: BTreeSet::new(),
    })
}

/// Font packages every document of `engine` may need that its format
/// bootstrap does not lock. `LuaLaTeX` sets text in `OpenType` Latin Modern
/// (`lm`, already bootstrapped), but its math still uses the Computer Modern
/// math fonts: `amsfonts` ships their Type 1 outlines and `cm.map`, without
/// which `LuaTeX` draws bitmaps it cannot make (`font cmr10 at 657 not found`),
/// and the 5–9 pt `cmex` metrics amsmath loads (`cmex8 not loadable`). The
/// pdfLaTeX and `XeLaTeX` bootstraps already include it. It stays out of the
/// recipe because that would change the runtime identity every texe.lock
/// records.
fn document_font_providers(engine: &str) -> &'static [&'static str] {
    match engine {
        "lualatex" => &["amsfonts"],
        _ => &[],
    }
}

fn string_set(value: &serde_json::Value, field: &str) -> BTreeSet<String> {
    value
        .get(field)
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

fn append_consumer_requirement_arguments(
    arguments: &mut Vec<OsString>,
    requirements: &LockedConsumerRequirements,
) {
    for provider in &requirements.providers {
        arguments.push(OsString::from("--require-provider"));
        arguments.push(OsString::from(provider));
    }
    for file in &requirements.files {
        arguments.push(OsString::from("--require-file"));
        arguments.push(OsString::from(file));
    }
}

fn package_input_roots(manifest: &ProjectManifest) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for root in manifest
        .inputs
        .roots
        .iter()
        .chain(&manifest.bibliography.roots)
    {
        if !roots.contains(root) {
            roots.push(root.clone());
        }
    }
    roots
}

pub(crate) fn unresolved_runtime_input_summary(unresolved: &[UnresolvedInput]) -> String {
    let details = unresolved
        .iter()
        .take(8)
        .map(|input| format!("{} ({})", input.requested, input.reason))
        .collect::<Vec<_>>();
    if details.is_empty() {
        return String::new();
    }
    let remainder = unresolved.len().saturating_sub(details.len());
    format!(
        ": {}{}",
        details.join(", "),
        if remainder == 0 {
            String::new()
        } else {
            format!(", and {remainder} more")
        }
    )
}

fn resolve_suite_executable(
    project_root: &Path,
    command: &str,
    require_bundled: bool,
) -> Result<PathBuf, TexeError> {
    let configured = Path::new(command);
    if configured.components().count() == 1
        && !configured.is_absolute()
        && let Ok(current) = std::env::current_exe()
        && let Some(directory) = current.parent()
    {
        let candidate = directory.join(command);
        if candidate.is_file() {
            return Ok(candidate);
        }
        #[cfg(windows)]
        {
            let candidate = directory.join(format!("{command}.exe"));
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    if require_bundled {
        return Err(TexeError::ToolNotFound(format!(
            "{command} beside the texe executable; install the complete texe command suite"
        )));
    }
    resolve_executable(project_root, command)
}

fn command_suite_fingerprint(
    manager: &Path,
    trace_adapter: &Path,
    capabilities: &Capabilities,
) -> Result<String, TexeError> {
    let mut hasher = Sha256::new();
    hasher.update(b"texe.command-suite-fingerprint/v1");
    hasher.update(
        serde_json::to_vec(capabilities).map_err(|source| TexeError::Json {
            path: PathBuf::from("<pqty capabilities>"),
            source,
        })?,
    );
    hash_executable(&mut hasher, manager)?;
    hash_executable(&mut hasher, trace_adapter)?;
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

fn hash_executable(hasher: &mut Sha256, path: &Path) -> Result<(), TexeError> {
    let identity_path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    hasher.update(identity_path.as_os_str().as_encoded_bytes());
    hasher.update(b"\0");
    let mut file = fs::File::open(path).map_err(|source| TexeError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|source| TexeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    hasher.update(b"\0");
    Ok(())
}

fn append_store_argument(
    arguments: &mut Vec<OsString>,
    project_root: &Path,
    manifest: &ProjectManifest,
) {
    if let Some(store) = &manifest.packages.store {
        arguments.push(OsString::from("--store"));
        arguments.push(project_root.join(store).into_os_string());
    }
}

fn append_registry_transport_argument(
    arguments: &mut Vec<OsString>,
    toolchain: &ResolvedToolchain,
) {
    if toolchain
        .managed
        .as_ref()
        .is_some_and(|managed| managed.registry_url.starts_with("http://"))
    {
        arguments.push(OsString::from("--allow-insecure-registry"));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};

    use crate::package::{
        CAPABILITIES_SCHEMA, CONVERGENCE_REPORT_SCHEMA, Capabilities, ENVIRONMENT_SCHEMA,
        LOCK_SCHEMA, LockedConsumerRequirements, LockedRequirements, PROGRESS_SCHEMA, PqtyClient,
        TRACE_REPORT_SCHEMA, TRACE_SCHEMA, UnresolvedInput, append_consumer_requirement_arguments,
        describe_package_failure, files_absent_from_lock, is_exact_lock, locked_registry_packages,
        locked_requirements, name_uncached_requirement, package_input_roots, registry_package_name,
        uncached_requirement, undeclared_language, unresolved_runtime_input_summary,
    };
    use crate::ux::ErrorCategory;
    use crate::{ProjectManifest, TexeError};

    #[test]
    fn unresolved_runtime_inputs_name_the_actionable_requests() {
        let unresolved = [
            serde_json::json!({"requested": "Version.tex", "reason": "no-provider"}),
            serde_json::json!({"requested": "example.sty", "reason": "ambiguous-provider"}),
            serde_json::json!({"reason": "no request to name"}),
        ]
        .iter()
        .filter_map(UnresolvedInput::from_report)
        .collect::<Vec<_>>();

        assert_eq!(
            unresolved_runtime_input_summary(&unresolved),
            ": Version.tex (no-provider), example.sty (ambiguous-provider)"
        );
    }

    #[test]
    fn a_failed_download_names_the_host_and_not_the_helper() {
        let error = describe_package_failure(
            "resolving the paper's packages",
            "pqty: fetch https://texlive.info/tlnet-archive/2026/07/26/tlnet/tlpkg/texlive.tlpdb.xz: io: Cannot assign requested address\n",
            Some(1),
            false,
        );
        assert_eq!(error.category(), ErrorCategory::Network);
        let message = error.to_string();
        assert!(
            message.starts_with("could not download from texlive.info"),
            "{message}"
        );
        assert!(
            message.contains("Cannot assign requested address"),
            "{message}"
        );
        assert!(!message.contains("pqty"), "{message}");
        assert!(!message.contains("status"), "{message}");
        let action = error.action().unwrap();
        assert!(action.contains("`--offline` forbids downloads"), "{action}");
        assert!(
            action.contains("`--frozen` forbids changing texe.lock"),
            "{action}"
        );
    }

    #[test]
    fn a_download_that_failed_after_retries_is_a_network_failure() {
        let error = describe_package_failure(
            "adding packages the document needs",
            "pqty: container fetch failed for dehyph-exptl across 1 checked source(s), after 3 attempt(s):\n  \
             https://texlive.info/a/dehyph-exptl.tar.xz (attempt 1): fetch https://texlive.info/a/dehyph-exptl.tar.xz: timeout: connect\n  \
             https://texlive.info/a/dehyph-exptl.tar.xz (attempt 3): fetch https://texlive.info/a/dehyph-exptl.tar.xz: timeout: connect\n",
            Some(1),
            false,
        );
        assert_eq!(error.category(), ErrorCategory::Network);
        assert_eq!(
            error.to_string(),
            "could not download from texlive.info while adding packages the document needs\n  \
             https://texlive.info/a/dehyph-exptl.tar.xz\n  timeout: connect"
        );
    }

    #[test]
    fn a_failed_download_names_what_the_caches_lacked_unless_it_names_the_package() {
        let failed = |url: &str| {
            name_uncached_requirement(
                describe_package_failure(
                    "resolving the paper's packages",
                    &format!("pqty: fetch {url}: timeout: connect\n"),
                    Some(1),
                    false,
                ),
                uncached_requirement(
                    "pqty: offline mode requires cached container content for provider sudoku\n",
                ),
            )
            .to_string()
        };
        let registry = failed("https://texlive.info/tlnet/tlpkg/texlive.tlpdb.xz");
        assert!(
            registry.ends_with("\n  timeout: connect\n  needed: the package sudoku"),
            "{registry}"
        );
        // The archive that failed is what is missing now.
        let archive = failed("https://texlive.info/tlnet/archive/tools.tar.xz");
        assert!(archive.ends_with("\n  timeout: connect"), "{archive}");
    }

    #[test]
    fn a_frozen_check_that_cannot_revalidate_the_snapshot_is_a_network_failure() {
        let error = TexeError::Process {
            tool: "pqty".into(),
            status: Some(1),
            stderr: "pqty: the package host did not answer after 3 attempt(s):\n  \
                     fetch https://texlive.info/tlnet-archive/2026/07/26/tlnet/tlpkg/texlive.tlpdb.xz: \
                     timeout: connect\n"
                .into(),
        };
        let error = super::frozen_trace_failure(&error, false);
        assert_eq!(error.category(), ErrorCategory::Network);
        assert_eq!(error.category().exit_code(), 5);
        let message = error.to_string();
        assert!(
            message.starts_with("could not download from texlive.info"),
            "{message}"
        );
        assert!(!message.contains("texe.lock does not contain"), "{message}");

        let missing = TexeError::Process {
            tool: "pqty".into(),
            status: Some(1),
            stderr: "pqty: lock is missing tikz.sty\n".into(),
        };
        let missing = super::frozen_trace_failure(&missing, false);
        assert_eq!(missing.category(), ErrorCategory::Build);
        assert!(matches!(
            missing,
            TexeError::Packages {
                forbidden: true,
                ..
            }
        ));
    }

    #[test]
    fn an_offline_cache_miss_says_what_has_not_been_downloaded() {
        let stderr =
            "pqty: offline mode requires cached container content for provider hyphen-german\n";
        let offline = describe_package_failure("installing packages", stderr, Some(1), true);
        assert_eq!(offline.category(), ErrorCategory::Build);
        assert_eq!(
            offline.to_string(),
            "could not fetch the package hyphen-german because the build is offline \
             (`--offline`); installing packages needs it and it has not been downloaded yet"
        );
        // texe tried the cache first on its own: the user asked for nothing.
        let online = describe_package_failure("installing packages", stderr, Some(1), false);
        assert!(!online.to_string().contains("--offline"), "{online}");
    }

    #[test]
    fn an_unknown_package_is_named() {
        let error = describe_package_failure(
            "resolving the paper's packages",
            "pqty: cannot lock unresolved package request(s): nonexistentpkgxyz.sty\n",
            Some(1),
            false,
        );
        assert!(matches!(error, TexeError::Packages { network: false, .. }));
        assert!(
            error.to_string().contains("nonexistentpkgxyz.sty"),
            "{error}"
        );
        assert!(error.action().unwrap().contains("spelling"));
    }

    #[test]
    fn an_unrecognised_failure_keeps_its_text_without_the_helper_status() {
        let error = describe_package_failure(
            "installing packages",
            "pqty: disk is full\n",
            Some(1),
            false,
        );
        assert_eq!(
            error.to_string(),
            "installing packages failed\n  disk is full"
        );
        let silent = describe_package_failure("installing packages", "", None, false);
        assert!(
            silent.to_string().contains("stopped before it finished"),
            "{silent}"
        );
    }

    #[test]
    fn the_language_pqty_rejects_is_found_among_those_asked() {
        let asked = ["ngerman".to_string(), "klingon".to_string()]
            .into_iter()
            .collect::<BTreeSet<_>>();
        assert_eq!(
            undeclared_language(
                "pqty: no AddHyphen declaration for required language klingon\n",
                &asked
            ),
            Some("klingon".to_string())
        );
        assert_eq!(
            undeclared_language("pqty: required language ngerman is ambiguous\n", &asked),
            Some("ngerman".to_string())
        );
        assert_eq!(
            undeclared_language(
                "pqty: no AddHyphen declaration for required language other",
                &asked
            ),
            None
        );
        assert_eq!(undeclared_language("pqty: fetch failed", &asked), None);
    }

    #[test]
    fn project_commands_are_isolated_and_project_root_relative() {
        let arguments = PqtyClient::project_arguments(
            "scan",
            Path::new("/work/project"),
            Path::new("/work/project/paper/main.tex"),
            &[PathBuf::from("vendor/natbib")],
        )
        .expect("project arguments");
        assert_eq!(
            arguments,
            [
                "--no-config",
                "--progress",
                "json",
                "--project-root",
                "/work/project",
                "--input-root",
                "vendor/natbib",
                "scan",
                "paper/main.tex"
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn project_commands_reject_an_entry_outside_the_project() {
        assert!(
            PqtyClient::project_arguments(
                "lock",
                Path::new("/work/project"),
                Path::new("/work/other/main.tex"),
                &[]
            )
            .is_err()
        );
    }

    #[test]
    fn refreshed_locks_keep_their_explicit_requirements() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let lock = directory.path().join("pqty.lock");
        fs::write(
            &lock,
            serde_json::to_vec(&serde_json::json!({
                "schema": "pqty.lock/v1",
                "consumer_requirements": {
                    "providers": ["runtime-font", "static-package", "runtime-font", ""],
                    "files": ["fonts/map/runtime.map", "fonts/map/runtime.map", ""]
                },
                "closure": [{"provider": "converged-but-not-explicit"}]
            }))
            .expect("lock JSON"),
        )
        .expect("lock");

        let requirements = locked_requirements(&lock);
        assert_eq!(
            requirements.explicit,
            LockedConsumerRequirements {
                providers: ["runtime-font".to_string(), "static-package".to_string()]
                    .into_iter()
                    .collect(),
                files: ["fonts/map/runtime.map".to_string()].into_iter().collect(),
            }
        );
        assert!(requirements.runtime_files.is_empty());
        let mut arguments = Vec::new();
        append_consumer_requirement_arguments(&mut arguments, &requirements.explicit);
        assert_eq!(
            arguments,
            [
                "--require-provider",
                "runtime-font",
                "--require-provider",
                "static-package",
                "--require-file",
                "fonts/map/runtime.map",
            ]
            .map(OsString::from)
        );
    }

    /// Passing converged files as lock requirements made the second build of
    /// every project resolve again and change its environment fingerprint.
    #[test]
    fn converged_files_are_not_explicit_requirements() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let lock = directory.path().join("pqty.lock");
        fs::write(
            &lock,
            serde_json::to_vec(&serde_json::json!({
                "consumer_requirements": {"providers": ["bootstrap"]},
                "closure": [
                    {"provider": "l3backend", "runtime_requests": ["l3backend-pdftex.def", ""]},
                    {"provider": "static-only", "runtime_requests": []},
                    {"provider": "duplicate", "runtime_requests": ["l3backend-pdftex.def"]},
                    {
                        "provider": "selected",
                        "runtime_requests": ["shared.def"],
                        "files": [{"tds_path": "tex/selected/shared.def"}]
                    }
                ]
            }))
            .expect("lock JSON"),
        )
        .expect("lock");
        let requirements = locked_requirements(&lock);
        assert_eq!(
            requirements.explicit,
            LockedConsumerRequirements {
                providers: ["bootstrap".to_string()].into_iter().collect(),
                files: BTreeSet::new(),
            }
        );
        // The locked owner's exact path survives an ambiguous basename.
        assert_eq!(
            requirements.runtime_files,
            [
                "l3backend-pdftex.def".to_string(),
                "tex/selected/shared.def".to_string()
            ]
            .into_iter()
            .collect()
        );
    }

    #[test]
    fn only_converged_files_a_refresh_dropped_are_required_again() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let lock = directory.path().join("pqty.lock");
        fs::write(
            &lock,
            serde_json::to_vec(&serde_json::json!({
                "closure": [{
                    "provider": "psnfss",
                    "files": [
                        {"tds_path": "tex/latex/psnfss/ot1ptm.fd"},
                        {"tds_path": "tex/selected/shared.def"}
                    ]
                }]
            }))
            .expect("lock JSON"),
        )
        .expect("lock");
        let kept = [
            "ot1ptm.fd".to_string(),
            "tex/selected/shared.def".to_string(),
            "tex/other/shared.def".to_string(),
            "l3backend-pdftex.def".to_string(),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            files_absent_from_lock(&lock, &kept),
            ["l3backend-pdftex.def", "tex/other/shared.def"]
        );
        assert_eq!(
            files_absent_from_lock(&lock, &BTreeSet::new()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn registry_packages_stay_at_their_locked_release_while_they_are_used() {
        let lock = serde_json::json!({
            "schema": "pqty.lock/v2",
            "stage": "exact",
            "closure": [{ "provider": "neurips" }, { "provider": "natbib" }],
            "selections": [
                { "package": "neurips", "version": "2025", "sequence": 2 },
                { "package": "icml", "version": "2026", "sequence": 4 },
            ],
        });
        assert!(is_exact_lock(&lock));
        assert_eq!(
            locked_registry_packages(&lock)
                .into_iter()
                .collect::<Vec<_>>(),
            [("neurips".to_string(), "neurips@2025".to_string())]
        );
        assert_eq!(registry_package_name("neurips@2025"), "neurips");
        assert_eq!(registry_package_name("acl"), "acl");
        assert!(!is_exact_lock(
            &serde_json::json!({ "schema": "pqty.lock/v3", "stage": "exact" })
        ));
    }

    #[test]
    fn lualatex_locks_the_computer_modern_math_fonts_its_bootstrap_lacks() {
        let recipe = crate::toolchain::locked_format_bootstrap_providers("lualatex")
            .expect("LuaLaTeX recipe");
        assert!(!recipe.iter().any(|provider| provider == "amsfonts"));
        assert_eq!(super::document_font_providers("lualatex"), ["amsfonts"]);
        assert_eq!(super::document_font_providers("pdflatex"), &[] as &[&str]);
    }

    #[test]
    fn absent_or_invalid_locks_have_no_requirements_to_preserve() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let lock = directory.path().join("pqty.lock");
        assert_eq!(locked_requirements(&lock), LockedRequirements::default());

        fs::write(&lock, b"not JSON").expect("invalid lock");
        assert_eq!(locked_requirements(&lock), LockedRequirements::default());
    }

    #[test]
    fn pqty_processes_use_the_texe_owned_cache_home() {
        let client = PqtyClient {
            manager: PathBuf::from("/suite/pqty"),
            trace_adapter: PathBuf::from("/suite/pqty-fls"),
            fingerprint: "sha256:test".to_string(),
            offline: false,
            cache_home: PathBuf::from("/managed/texe"),
            install_reuse_matching_tree: false,
        };

        assert_eq!(
            client.process_environment(),
            [(
                OsString::from("XDG_CACHE_HOME"),
                OsString::from("/managed/texe")
            )]
        );
    }

    #[test]
    fn package_input_roots_preserve_order_and_deduplicate_across_sections() {
        let manifest: ProjectManifest = toml::from_str(
            r#"
schema = "texe.project/v1"

[project]
entry = "main.tex"

[toolchain]
engine = "pdflatex"

[inputs]
roots = ["styles", "shared"]

[bibliography]
roots = ["shared", "bibliography"]
"#,
        )
        .expect("manifest");

        assert_eq!(
            package_input_roots(&manifest),
            [
                PathBuf::from("styles"),
                PathBuf::from("shared"),
                PathBuf::from("bibliography")
            ]
        );
    }

    #[test]
    fn capabilities_require_every_consumed_schema() {
        let compatible = Capabilities {
            install_reuse_matching_tree: false,
            schema: CAPABILITIES_SCHEMA.to_string(),
            version: "0.1.0".to_string(),
            lock_schema: LOCK_SCHEMA.to_string(),
            environment_schema: ENVIRONMENT_SCHEMA.to_string(),
            trace_schema: TRACE_SCHEMA.to_string(),
            trace_report_schema: TRACE_REPORT_SCHEMA.to_string(),
            convergence_report_schema: CONVERGENCE_REPORT_SCHEMA.to_string(),
            progress_schema: PROGRESS_SCHEMA.to_string(),
            bundle_schema: "pqty.bundle/v1".to_string(),
        };
        assert!(compatible.validate(Path::new("/suite/pqty")).is_ok());

        let incompatible = Capabilities {
            install_reuse_matching_tree: false,
            trace_schema: "pqty.trace/v2".to_string(),
            ..compatible
        };
        assert!(incompatible.validate(Path::new("/suite/pqty")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn package_helpers_reject_aliased_engine_locks_before_execution() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let client = PqtyClient {
            manager: root.join("missing-pqty"),
            trace_adapter: root.join("missing-adapter"),
            fingerprint: "test".into(),
            offline: true,
            cache_home: root.join("home"),
            install_reuse_matching_tree: false,
        };
        let research = root.join("research.json");
        let original =
            br#"{"schema":"pqty.lock/v1","consumer_requirements":{"providers":["private"]}}"#;
        fs::write(&research, original).unwrap();
        let lock = root.join("pqty.lock");
        symlink(&research, &lock).unwrap();
        assert_eq!(
            locked_requirements(&lock).explicit,
            LockedConsumerRequirements::default()
        );
        let error = client
            .environment(root, &lock, &root.join("pqty.env.json"))
            .unwrap_err();
        assert!(!matches!(error, crate::TexeError::Spawn { .. }));
        fs::remove_file(&lock).unwrap();
        fs::hard_link(&research, &lock).unwrap();
        assert_eq!(
            locked_requirements(&lock).explicit,
            LockedConsumerRequirements::default()
        );
        let error = client
            .environment(root, &lock, &root.join("pqty.env.json"))
            .unwrap_err();
        assert!(!matches!(error, crate::TexeError::Spawn { .. }));
        assert!(!root.join("pqty.env.json").exists());
        assert_eq!(fs::read(&research).unwrap(), original);
    }

    #[cfg(unix)]
    #[test]
    fn package_environment_parent_alias_is_rejected_before_helper_execution() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let client = PqtyClient {
            manager: root.join("missing-pqty"),
            trace_adapter: root.join("missing-adapter"),
            fingerprint: "test".into(),
            offline: true,
            cache_home: root.join("home"),
            install_reuse_matching_tree: false,
        };
        let lock = root.join("pqty.lock");
        fs::write(&lock, br#"{"schema":"pqty.lock/v1"}"#).unwrap();
        let research = root.join("research");
        fs::create_dir(&research).unwrap();
        fs::write(research.join("pqty.env.json"), b"research notes").unwrap();
        symlink(&research, root.join("derived")).unwrap();
        let error = client
            .environment(root, &lock, &root.join("derived/pqty.env.json"))
            .unwrap_err();
        assert!(!matches!(error, crate::TexeError::Spawn { .. }));
        assert_eq!(
            fs::read(research.join("pqty.env.json")).unwrap(),
            b"research notes"
        );
    }
}
