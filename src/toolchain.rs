use std::collections::BTreeSet;
use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::TexeError;
use crate::config::ToolchainConfig;

/// Give up on a source that will not answer rather than hanging a build, and
/// bound the wait a stalled connection can impose on one read. texlive.info
/// has taken up to 35 s to finish a TLS handshake.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_mins(1);
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 60 });
/// Retry a temporarily unavailable snapshot source before reporting an outage.
pub(crate) const DOWNLOAD_ATTEMPTS: u32 = 3;
pub(crate) const RETRY_BACKOFF: Duration = Duration::from_millis(500);
const READY_MARKER: &str = ".texe-runtime.json";
const COMPONENT_MARKER: &str = ".texe-component.json";
const VERIFIED_MARKER: &str = ".texe-verified.json";
const VERIFICATION_SCHEMA: &str = "texe.verification/v1";
/// A managed runtime is immutable and owned by the account that installed it,
/// so rehashing every installed file on every resolve costs a build loop far
/// more than it defends. Rehash on this interval instead, or on demand.
const VERIFICATION_INTERVAL_SECONDS: u64 = 7 * 24 * 60 * 60;

/// Package providers needed to dump a format whose LaTeX/L3 layer comes from
/// pqty rather than a prebuilt system format.
pub(crate) fn locked_format_bootstrap_providers(
    engine: &str,
) -> Result<&'static [String], TexeError> {
    match engine {
        "pdflatex" | "lualatex" | "xelatex" => Ok(&catalog::select("stable", engine)?
            .engine
            .bootstrap_providers),
        // Shipout brings its format.
        "shipout" => Ok(&[]),
        _ => Err(TexeError::Toolchain(format!(
            "remote packages require a locked format, but engine `{engine}` has no format recipe"
        ))),
    }
}

/// How much of an already-installed managed runtime or component to reverify
/// when it is resolved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VerificationPolicy {
    /// Check the recipe identity on every resolve and rehash every installed
    /// file only when the recorded verification interval has elapsed.
    #[default]
    Interval,
    /// Rehash every installed file now.
    Deep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchainIdentity {
    pub provider: String,
    pub engine: String,
    pub channel: String,
    pub target: String,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_metadata_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ToolchainArtifactIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchainArtifactIdentity {
    pub provider: String,
    pub sha512: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedRuntime {
    /// Exact embedded snapshot used by lazily installed components.
    pub snapshot: String,
    pub root: PathBuf,
    /// Recipe-selected platform binary directory. Keeping it explicit avoids
    /// pretending the managed provider can infer unsupported targets.
    pub binary_dir: PathBuf,
    pub format_cache: PathBuf,
    pub component_cache: PathBuf,
    pub downloads: PathBuf,
    pub registry_url: String,
    pub registry_metadata_sha256: String,
    pub bootstrap_providers: Vec<String>,
    /// Applied to components installed lazily below this runtime, so a Biber
    /// download is verified exactly as deeply as the runtime that needs it.
    pub verification: VerificationPolicy,
    /// Forbid every managed component network request.
    pub offline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedBiber {
    pub executable: PathBuf,
    pub library_dir: PathBuf,
    pub cache_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedToolchain {
    pub provider: String,
    pub engine: String,
    pub engine_executable: PathBuf,
    pub kpsewhich_executable: PathBuf,
    pub texmf_dist: PathBuf,
    pub engine_roots: Vec<PathBuf>,
    pub identity: ToolchainIdentity,
    pub managed: Option<ManagedRuntime>,
    pub(crate) verification: VerificationPolicy,
    pub(crate) offline: bool,
}

impl ResolvedToolchain {
    /// The font folders of the system and the user, such as `~/.fonts`.
    pub(crate) fn font_roots(&self) -> impl Iterator<Item = &PathBuf> {
        self.engine_roots.iter().filter(|root| {
            root.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| {
                    name.eq_ignore_ascii_case("fonts") || name.eq_ignore_ascii_case(".fonts")
                })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadPreflight {
    pub engine: String,
    pub missing_components: usize,
    pub missing_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RuntimeMarker {
    schema: String,
    identity: ToolchainIdentity,
    files: Vec<RuntimeFileIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RuntimeFileIdentity {
    path: String,
    sha256: String,
}

/// Records when every installed file below a runtime or component directory
/// last hashed as expected. Excluded from the hashed file set, so writing it
/// cannot invalidate the directory it describes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct VerificationStamp {
    schema: String,
    fingerprint: String,
    verified_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ComponentMarker {
    schema: String,
    artifacts: Vec<ToolchainArtifactIdentity>,
    files: Vec<RuntimeFileIdentity>,
}

/// Describe editor package roots without resolving or downloading the runtime.
pub(crate) fn editor_texmf_roots(
    project_root: &Path,
    manifest: &crate::config::ProjectManifest,
) -> Result<Vec<PathBuf>, TexeError> {
    let mut roots = vec![project_root.join(&manifest.packages.texmf)];
    if manifest.toolchain.provider == "managed" && manifest.toolchain.engine != "shipout" {
        let selection = catalog::select(&manifest.toolchain.channel, &manifest.toolchain.engine)?;
        let identity = managed_identity(selection);
        roots.push(
            texe_data_home()?
                .join("toolchains")
                .join(runtime_name(selection, &identity))
                .join("texmf-dist"),
        );
    }
    roots
        .into_iter()
        .map(|path| std::path::absolute(&path).map_err(|source| TexeError::Io { path, source }))
        .collect()
}

pub(crate) fn resolve_managed(
    request: &ToolchainConfig,
    verification: VerificationPolicy,
    offline: bool,
) -> Result<ResolvedToolchain, TexeError> {
    if request.adapter != "kpathsea" {
        return Err(TexeError::Toolchain(format!(
            "managed engine adapter {} is unavailable; use `kpathsea`",
            request.adapter
        )));
    }
    if request.engine == "shipout" {
        return resolve_shipout(request, verification, offline);
    }
    let selection = catalog::select(&request.channel, &request.engine)?;
    let identity = managed_identity(selection);
    let home = texe_data_home()?;
    let root = home
        .join("toolchains")
        .join(runtime_name(selection, &identity));
    install_managed_runtime(
        &home,
        &root,
        &identity,
        selection.artifacts(),
        &selection.snapshot.sources,
        verification,
        offline,
    )?;

    let binary_dir = root.join("bin").join(selection.target);
    let executable =
        |name: &str| binary_dir.join(format!("{}{}", name, selection.platform.executable_suffix));
    let engine_executable = executable(&selection.engine.executable);
    let kpsewhich_executable = executable("kpsewhich");
    let bibtex_executable = executable("bibtex");
    let makeindex_executable = executable("makeindex");
    let texmf_dist = root.join("texmf-dist");
    for required in [
        &engine_executable,
        &kpsewhich_executable,
        &bibtex_executable,
        &makeindex_executable,
    ] {
        if !required.is_file() {
            return Err(TexeError::Toolchain(format!(
                "managed runtime is incomplete: {} is missing",
                required.display()
            )));
        }
    }

    Ok(ResolvedToolchain {
        provider: "managed".to_string(),
        engine: request.engine.clone(),
        engine_executable,
        kpsewhich_executable,
        texmf_dist,
        engine_roots: vec![root.clone()],
        identity,
        managed: Some(ManagedRuntime {
            snapshot: selection.snapshot.snapshot.clone(),
            binary_dir,
            root,
            format_cache: home.join("formats"),
            component_cache: home.join("components"),
            downloads: home.join("downloads"),
            registry_url: format!("{}/tlpkg/texlive.tlpdb.xz", selection.snapshot.tlnet_base),
            registry_metadata_sha256: selection.snapshot.registry_sha256.clone(),
            bootstrap_providers: selection.engine.bootstrap_providers.clone(),
            verification,
            offline,
        }),
        verification,
        offline,
    })
}

/// The TeX Live release of the package registry that `identity` pins.
pub(crate) fn registry_release(identity: &ToolchainIdentity) -> Result<&'static str, TexeError> {
    Ok(&catalog::select_snapshot(&identity.channel)?.registry_release)
}

/// Whether the package registry with this digest can have a file of this name.
/// A snapshot never changes, so a no is certain and needs no download.
pub(crate) fn registry_may_have(digest: &str, name: &str) -> bool {
    let digest = digest.trim_start_matches("sha256:");
    let Some(snapshot) = catalog::catalog().ok().and_then(|catalog| {
        let mut snapshots = catalog.snapshots.values();
        snapshots.find(|snapshot| snapshot.registry_sha256 == digest)
    }) else {
        return true;
    };
    let name = name.rsplit('/').next().unwrap_or(name);
    // Fonts can also be asked for by their family or without an end.
    if Path::new(name).extension().is_none() || name.contains(' ') {
        return true;
    }
    let digest = Sha256::digest(name.to_lowercase());
    let key = &digest[..4];
    snapshot
        .registry_names
        .binary_search_by(|known| known[..].cmp(key))
        .is_ok()
}

/// Shipout is a part of texe and the same on every platform. It has no
/// executables, so only the snapshot of its packages and Biber are left.
fn resolve_shipout(
    request: &ToolchainConfig,
    verification: VerificationPolicy,
    offline: bool,
) -> Result<ResolvedToolchain, TexeError> {
    let snapshot = catalog::select_snapshot(&request.channel)?;
    let release = &*crate::shipout::RELEASE;
    let mut hasher = Sha256::new();
    for part in [
        &release.module,
        &release.cold,
        &release.index,
        &snapshot.biber.version,
        &snapshot.biber.component_recipe,
    ] {
        hasher.update(part.as_bytes());
        hasher.update(b"\n");
    }
    Ok(ResolvedToolchain {
        provider: "managed".to_string(),
        engine: request.engine.clone(),
        engine_executable: PathBuf::new(),
        kpsewhich_executable: PathBuf::new(),
        texmf_dist: PathBuf::new(),
        engine_roots: Vec::new(),
        identity: ToolchainIdentity {
            provider: "managed".to_string(),
            engine: request.engine.clone(),
            channel: snapshot.snapshot.clone(),
            target: "any".to_string(),
            fingerprint: hex::encode(hasher.finalize()),
            registry_url: Some(snapshot.tlnet_base.clone()),
            registry_metadata_digest: Some(format!("sha256:{}", snapshot.registry_sha256)),
            artifacts: Vec::new(),
        },
        managed: None,
        verification,
        offline,
    })
}

/// Inspect the immutable managed-runtime recipe and local cache without
/// opening a network connection.
pub fn download_preflight(
    request: &ToolchainConfig,
) -> Result<Option<DownloadPreflight>, TexeError> {
    if request.provider != "managed" {
        return Ok(None);
    }
    if request.engine == "shipout" {
        let (missing_components, missing_bytes) = crate::shipout::missing_downloads()?;
        return Ok(Some(DownloadPreflight {
            engine: request.engine.clone(),
            missing_components,
            missing_bytes,
        }));
    }
    let selection = catalog::select(&request.channel, &request.engine)?;
    let identity = managed_identity(selection);
    let home = texe_data_home()?;
    let root = home
        .join("toolchains")
        .join(runtime_name(selection, &identity));
    let (missing_components, missing_bytes) = if root.join(READY_MARKER).is_file() {
        (0, 0)
    } else {
        selection
            .artifacts()
            .iter()
            .filter(|artifact| {
                !home
                    .join("downloads")
                    .join(format!("{}.tar.xz", artifact.sha512))
                    .is_file()
            })
            .fold((0, 0), |(items, bytes), artifact| {
                (items + 1, bytes + artifact.size)
            })
    };
    Ok(Some(DownloadPreflight {
        engine: request.engine.clone(),
        missing_components,
        missing_bytes,
    }))
}

/// What a cache sweep must keep: the directory name of every managed runtime a
/// current recipe resolves to, the full toolchain fingerprint that names its
/// format cache, and the download file names its artifacts occupy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveToolchainArtifacts {
    pub home: PathBuf,
    pub runtimes: BTreeSet<String>,
    pub fingerprints: BTreeSet<String>,
    pub components: BTreeSet<String>,
    pub downloads: BTreeSet<String>,
    /// SHA-256 of every file of Shipout.
    pub shipout: BTreeSet<String>,
}

/// Describe everything below `TEXE_HOME` that a current recipe still needs.
///
/// Anything else there was installed by a recipe this binary no longer has, so
/// no lock can name it and no build can reach it.
///
/// # Errors
///
/// Returns an error when the managed storage directory cannot be chosen.
pub fn live_toolchain_artifacts() -> Result<LiveToolchainArtifacts, TexeError> {
    let target = platform::current_target()?;
    let catalog = catalog::catalog()?;
    let mut live = LiveToolchainArtifacts {
        home: texe_data_home()?,
        runtimes: BTreeSet::new(),
        fingerprints: BTreeSet::new(),
        components: BTreeSet::new(),
        downloads: BTreeSet::new(),
        shipout: crate::shipout::current_files()?,
    };
    for snapshot in catalog.snapshots.values() {
        let Some(platform_recipe) = snapshot.platforms.get(target) else {
            continue;
        };
        let platform_selection = catalog::PlatformSelection {
            snapshot,
            target,
            platform: platform_recipe,
        };
        live.components
            .insert(biber_component_name(platform_selection));
        live.downloads.insert(format!(
            "{}.tar.xz",
            platform_selection.platform.biber.sha512
        ));
        for (engine_name, engine) in &snapshot.engines {
            let selection = catalog::ManagedSelection {
                snapshot,
                engine_name,
                engine,
                target,
                platform: platform_recipe,
            };
            let identity = managed_identity(selection);
            live.runtimes.insert(runtime_name(selection, &identity));
            live.fingerprints.insert(identity.fingerprint);
            for artifact in selection.artifacts() {
                live.downloads.insert(format!("{}.tar.xz", artifact.sha512));
            }
        }
    }
    Ok(live)
}

fn runtime_name(selection: catalog::ManagedSelection<'_>, identity: &ToolchainIdentity) -> String {
    format!(
        "{}-{}-{}-{}",
        selection.snapshot.snapshot,
        selection.engine.runtime_name,
        selection.target,
        &identity.fingerprint[..16]
    )
}

fn biber_component_name(selection: catalog::PlatformSelection<'_>) -> String {
    format!(
        "biber-{}-{}-{}-{}",
        selection.snapshot.biber.version,
        selection.target,
        selection.snapshot.biber.component_recipe,
        &selection.platform.biber.sha512[..16]
    )
}

fn managed_identity(selection: catalog::ManagedSelection<'_>) -> ToolchainIdentity {
    let runtime_artifacts = selection.artifacts();
    let mut artifacts = runtime_artifacts
        .iter()
        .map(|artifact| ToolchainArtifactIdentity {
            provider: artifact.provider.clone(),
            sha512: format!("sha512:{}", artifact.sha512),
        })
        .collect::<Vec<_>>();
    artifacts.push(ToolchainArtifactIdentity {
        provider: selection.platform.biber.provider.clone(),
        sha512: format!("sha512:{}", selection.platform.biber.sha512),
    });
    let mut hasher = Sha256::new();
    hasher.update(selection.snapshot.snapshot.as_bytes());
    hasher.update(selection.target.as_bytes());
    hasher.update(selection.engine_name.as_bytes());
    hasher.update(selection.snapshot.registry_sha256.as_bytes());
    hasher.update(selection.engine.format_recipe.as_bytes());
    for provider in &selection.engine.bootstrap_providers {
        hasher.update(provider.as_bytes());
    }
    for artifact in runtime_artifacts {
        hasher.update(artifact.provider.as_bytes());
        hasher.update(artifact.sha512.as_bytes());
    }
    hasher.update(selection.platform.biber.provider.as_bytes());
    hasher.update(selection.platform.biber.sha512.as_bytes());
    hasher.update(selection.snapshot.biber.component_recipe.as_bytes());
    ToolchainIdentity {
        provider: "managed".to_string(),
        engine: selection.engine_name.to_string(),
        channel: selection.snapshot.snapshot.clone(),
        target: selection.target.to_string(),
        fingerprint: hex::encode(hasher.finalize()),
        registry_url: Some(selection.snapshot.tlnet_base.clone()),
        registry_metadata_digest: Some(format!("sha256:{}", selection.snapshot.registry_sha256)),
        artifacts,
    }
}

pub(crate) fn texe_data_home() -> Result<PathBuf, TexeError> {
    if let Some(path) = env::var_os("TEXE_HOME").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    #[cfg(target_os = "windows")]
    if let Some(path) = env::var_os("LOCALAPPDATA").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path).join("texe"));
    }
    #[cfg(target_os = "macos")]
    if let Some(path) = env::var_os("HOME").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path).join("Library/Application Support/texe"));
    }
    if let Some(path) = env::var_os("XDG_DATA_HOME").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path).join("texe"));
    }
    env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(path).join(".local/share/texe"))
        .ok_or_else(|| {
            TexeError::Toolchain(
                "cannot choose managed toolchain storage; set TEXE_HOME or HOME".to_string(),
            )
        })
}

mod artifact;
mod catalog;
mod component;
mod managed;
mod platform;
mod system;

pub use component::{ensure_bundled_biber, ensure_managed_biber};
use managed::install_managed_runtime;
pub use system::{executable_version, resolve_executable};
pub(crate) use system::{protected_manifest_executable, resolve_system, validate_protected_tools};

#[cfg(test)]
mod tests {
    #[test]
    fn a_pinned_registry_is_known_not_to_have_a_file() {
        let snapshot = super::catalog::select_snapshot("stable").unwrap();
        let has = |name| super::registry_may_have(&snapshot.registry_sha256, name);
        assert!(snapshot.registry_names.is_sorted());
        for there in [
            "amsmath.sty",
            "AMSMATH.STY",
            "tex/latex/base/article.cls",
            "x a.otf",
            "a",
        ] {
            assert!(has(there), "{there}");
        }
        assert!(!has("hyperref.cfg"));
        // Nobody knows about another registry.
        assert!(super::registry_may_have(&"0".repeat(64), "hyperref.cfg"));
    }

    use std::fs;
    use std::path::Path;

    use crate::TexeError;
    use crate::toolchain::artifact::download_artifact;
    use crate::toolchain::catalog::{self, ManagedArtifact};
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    use crate::toolchain::component::extract_biber_compatibility_library;
    use crate::toolchain::component::{
        biber_artifact_identities, runtime_file_identities, verify_managed_component,
    };
    use crate::toolchain::managed::{
        install_managed_runtime, record_verification, unix_time, verification_stamp_path,
        verify_installed_runtime,
    };
    use crate::toolchain::{
        COMPONENT_MARKER, ComponentMarker, READY_MARKER, RuntimeMarker, ToolchainIdentity,
        VERIFICATION_INTERVAL_SECONDS, VERIFICATION_SCHEMA, VerificationPolicy, VerificationStamp,
        managed_identity, resolve_executable,
    };
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    use std::io::Write as _;

    #[test]
    fn a_system_xelatex_starts_with_the_packages_of_its_own_recipe() {
        let providers = super::locked_format_bootstrap_providers("xelatex").unwrap();
        for provider in ["lm", "xetex"] {
            assert!(providers.iter().any(|name| name == provider), "{provider}");
        }
    }

    #[test]
    fn managed_identities_are_fully_pinned_and_engine_specific() {
        for engine in ["pdflatex", "lualatex"] {
            let selection = catalog::select("stable", engine).expect("managed selection");
            let identity = managed_identity(selection);
            assert_eq!(identity.provider, "managed");
            assert_eq!(identity.engine, engine);
            assert_eq!(identity.channel, "texlive-2026-07-26");
            assert_eq!(
                identity.artifacts.len(),
                selection
                    .platform
                    .artifacts
                    .get(engine)
                    .expect("engine artifacts")
                    .len()
                    + 1
            );
            assert!(
                identity
                    .artifacts
                    .iter()
                    .any(|artifact| artifact.provider == selection.platform.biber.provider)
            );
            assert_eq!(
                identity.registry_metadata_digest.as_deref(),
                Some(concat!(
                    "sha256:",
                    "f62de536a6da5ff49d6e56d9fc0f526da21addcdd59d420b4a4b19b8983e18cf"
                ))
            );
        }
        let pdf =
            managed_identity(catalog::select("stable", "pdflatex").expect("pdfLaTeX selection"));
        let lua =
            managed_identity(catalog::select("stable", "lualatex").expect("LuaLaTeX selection"));
        assert_ne!(pdf.fingerprint, lua.fingerprint);
        let pdf_runtime = format!("pdftex.{}", pdf.target);
        let lua_runtime = format!("luahbtex.{}", lua.target);
        assert!(
            pdf.artifacts
                .iter()
                .any(|artifact| artifact.provider == pdf_runtime)
        );
        assert!(
            lua.artifacts
                .iter()
                .any(|artifact| artifact.provider == lua_runtime)
        );
        assert!(
            lua.artifacts
                .iter()
                .all(|artifact| !artifact.provider.starts_with("pdftex"))
        );
    }

    #[test]
    fn every_snapshot_source_is_a_usable_archive_base() {
        for snapshot in catalog::catalog()
            .expect("embedded catalog")
            .snapshots
            .values()
        {
            assert!(snapshot.sources.contains(&snapshot.tlnet_base));
            for source in &snapshot.sources {
                assert!(
                    source.starts_with("https://"),
                    "{source} is not an absolute HTTPS URL"
                );
                assert!(!source.ends_with('/'), "{source} has a trailing slash");
            }
        }
    }

    /// The fingerprint names the directory an installed runtime lives in and
    /// is what a lock pins, so it must change when the recipe changes and only
    /// then. Pinning it here makes both halves of that visible in review: a
    /// source or timeout edit leaves this test passing, and a snapshot,
    /// artifact, or format-recipe edit fails it until the value is updated
    /// deliberately.
    #[test]
    fn the_recipe_fingerprint_is_pinned() {
        let pdf =
            managed_identity(catalog::select("stable", "pdflatex").expect("pdfLaTeX selection"));
        let lua =
            managed_identity(catalog::select("stable", "lualatex").expect("LuaLaTeX selection"));
        let expected = match pdf.target.as_str() {
            "x86_64-linux" => (
                "e5a62dc62ece5a0767fc1a6f0f32e099d14bed1893b3d7ea99f73a0ec4e1f029",
                "042d2d619304efb52f44a6c7c486247be2a2ee386fedf7fca5afcb65a71f18c1",
            ),
            "windows" => (
                "550cbf9b6f5848d272fc43e3965a352ceb2e28bd3cef7e821c40ca0c1581f8fc",
                "62c60da8b98fa07458bba2c13e4187761b0d0f89c92dd8160b4c9e4aa914d998",
            ),
            "universal-darwin" => (
                "2c756c020bd350fb5689b516e2edde1a0c92ae28f6eb43fe75678415d825109b",
                "df3c9239dd35b05cd6e92cc31f69e326237561d7d7b6aa95d4199c8789777b0f",
            ),
            target => panic!("unexpected managed target {target}"),
        };
        assert_eq!(
            pdf.fingerprint, expected.0,
            "the managed pdfLaTeX recipe changed; update this value if that was intended"
        );
        assert_eq!(
            lua.fingerprint, expected.1,
            "the managed LuaLaTeX recipe changed; update this value if that was intended"
        );
    }

    fn installed_runtime(root: &Path) -> ToolchainIdentity {
        fs::create_dir_all(root.join("bin")).expect("bin directory");
        fs::write(root.join("bin/pdftex"), b"engine").expect("runtime file");
        let identity =
            managed_identity(catalog::select("stable", "pdflatex").expect("managed selection"));
        let marker = RuntimeMarker {
            schema: "texe.runtime/v1".to_string(),
            identity: identity.clone(),
            files: runtime_file_identities(root).expect("runtime identity"),
        };
        fs::write(
            root.join(READY_MARKER),
            serde_json::to_vec(&marker).expect("marker JSON"),
        )
        .expect("marker");
        identity
    }

    #[test]
    fn installed_runtime_verification_detects_tampering() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path();
        let identity = installed_runtime(root);
        verify_installed_runtime(root, &identity, VerificationPolicy::Deep)
            .expect("untampered runtime");
        fs::write(root.join("bin/pdftex"), b"changed").expect("tamper runtime");
        assert!(verify_installed_runtime(root, &identity, VerificationPolicy::Deep).is_err());
    }

    #[test]
    fn a_runtime_that_another_process_installed_first_is_verified() {
        use sha2::Digest as _;
        use std::io::{Read as _, Write as _};

        let home = tempfile::tempdir().expect("temporary directory");
        let root = home.path().join("toolchains/runtime");
        let mut archive = tar::Builder::new(xz2::write::XzEncoder::new(Vec::new(), 6));
        archive.finish().expect("tar");
        let bytes = archive.into_inner().expect("tar").finish().expect("XZ");
        let artifact = ManagedArtifact {
            provider: "fixture".to_string(),
            sha512: hex::encode(sha2::Sha512::digest(&bytes)),
            size: bytes.len() as u64,
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let source = format!("http://{}", listener.local_addr().expect("address"));
        let other = root.clone();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("connection");
            let _ = socket.read(&mut [0_u8; 4096]).expect("request");
            installed_runtime(&other);
            fs::write(other.join("bin/pdftex"), b"changed").expect("tamper runtime");
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                bytes.len()
            )
            .expect("headers");
            socket.write_all(&bytes).expect("body");
        });
        let error = install_managed_runtime(
            home.path(),
            &root,
            &managed_identity(catalog::select("stable", "pdflatex").expect("managed selection")),
            &[artifact],
            &[source],
            VerificationPolicy::Interval,
            false,
        )
        .expect_err("the other runtime is damaged");
        assert!(
            error
                .to_string()
                .contains("failed installed-file verification"),
            "{error}"
        );
        assert_eq!(
            fs::read_dir(home.path().join("toolchains"))
                .expect("toolchains")
                .count(),
            1,
            "the staging directory is removed"
        );
    }

    #[test]
    fn an_unstamped_runtime_is_rehashed_even_under_the_interval_policy() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path();
        let identity = installed_runtime(root);
        fs::write(root.join("bin/pdftex"), b"changed").expect("tamper runtime");
        assert!(verify_installed_runtime(root, &identity, VerificationPolicy::Interval).is_err());
    }

    #[test]
    fn a_recent_stamp_skips_the_rehash_until_the_interval_elapses() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path();
        let identity = installed_runtime(root);
        verify_installed_runtime(root, &identity, VerificationPolicy::Deep)
            .expect("untampered runtime");
        assert!(verification_stamp_path(root).expect("stamp path").is_file());

        // The stamp is what the interval policy trusts; the deep check and an
        // expired stamp both still read the files.
        fs::write(root.join("bin/pdftex"), b"changed").expect("tamper runtime");
        verify_installed_runtime(root, &identity, VerificationPolicy::Interval)
            .expect("a fresh stamp is trusted");
        assert!(verify_installed_runtime(root, &identity, VerificationPolicy::Deep).is_err());

        let stamp = VerificationStamp {
            schema: VERIFICATION_SCHEMA.to_string(),
            fingerprint: identity.fingerprint.clone(),
            verified_at: unix_time().expect("clock") - VERIFICATION_INTERVAL_SECONDS - 1,
        };
        fs::write(
            verification_stamp_path(root).expect("stamp path"),
            serde_json::to_vec(&stamp).expect("stamp JSON"),
        )
        .expect("expired stamp");
        assert!(verify_installed_runtime(root, &identity, VerificationPolicy::Interval).is_err());
    }

    #[test]
    fn the_verification_stamp_is_not_part_of_the_verified_file_set() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path();
        let identity = installed_runtime(root);
        let before = runtime_file_identities(root).expect("file identities");
        record_verification(root, &identity.fingerprint);
        assert!(verification_stamp_path(root).expect("stamp path").is_file());
        assert_eq!(before, runtime_file_identities(root).expect("identities"));
        verify_installed_runtime(root, &identity, VerificationPolicy::Deep)
            .expect("stamped runtime still verifies");
    }

    #[test]
    fn concurrent_stamp_temporary_does_not_change_payload_verification() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().join("runtime");
        fs::create_dir(&root).expect("runtime directory");
        let identity = installed_runtime(&root);
        record_verification(&root, &identity.fingerprint);
        let stamp = verification_stamp_path(&root).expect("stamp path");
        let temporary = stamp.with_file_name(".runtime.json.texe-1.2.3.tmp");
        fs::write(&temporary, fs::read(&stamp).expect("stamp")).expect("pending stamp");
        verify_installed_runtime(&root, &identity, VerificationPolicy::Deep)
            .expect("concurrent metadata writer does not affect payload");
        // An arbitrary temporary file *inside* the runtime remains a failure.
        fs::write(root.join("unexpected.tmp"), b"untrusted").expect("extra file");
        assert!(verify_installed_runtime(&root, &identity, VerificationPolicy::Deep).is_err());
        fs::remove_file(root.join("unexpected.tmp")).expect("remove extra file");
        fs::write(root.join("bin/pdftex"), b"tampered").expect("changed binary");
        assert!(verify_installed_runtime(&root, &identity, VerificationPolicy::Deep).is_err());
    }

    #[test]
    fn installed_component_verification_detects_tampering() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path();
        fs::create_dir_all(root.join("bin")).expect("bin directory");
        fs::write(root.join("bin/biber"), b"processor").expect("component file");
        let artifacts =
            biber_artifact_identities(catalog::select_platform("stable").expect("stable platform"));
        let marker = ComponentMarker {
            schema: "texe.component/v1".to_string(),
            artifacts: artifacts.clone(),
            files: runtime_file_identities(root).expect("component identity"),
        };
        fs::write(
            root.join(COMPONENT_MARKER),
            serde_json::to_vec(&marker).expect("marker JSON"),
        )
        .expect("marker");
        verify_managed_component(root, &artifacts, VerificationPolicy::Deep)
            .expect("untampered component");
        fs::write(root.join("bin/biber"), b"changed").expect("tamper component");
        assert!(verify_managed_component(root, &artifacts, VerificationPolicy::Deep).is_err());
    }

    #[test]
    fn offline_missing_runtime_component_fails_before_creating_a_download() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let artifact = ManagedArtifact {
            provider: "offline-fixture".to_string(),
            sha512: "00".to_string(),
            size: 1,
        };
        let error = download_artifact(directory.path(), &artifact, &[], true)
            .expect_err("an empty offline cache must fail");
        assert!(error.to_string().contains("offline mode requires"));
        assert!(
            fs::read_dir(directory.path())
                .expect("downloads")
                .next()
                .is_none(),
            "offline mode must not create a partial download"
        );
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn biber_install_extracts_its_pinned_bootstrap_library() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let executable = directory.path().join("biber");
        let selection = catalog::select_platform("stable").expect("stable platform");
        let entry = selection
            .platform
            .biber_compatibility_library_entry
            .as_deref()
            .expect("Linux compatibility library");
        let mut archive =
            zip::ZipWriter::new(fs::File::create(&executable).expect("Biber fixture"));
        archive
            .start_file(
                entry,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .expect("library entry");
        archive.write_all(b"pinned libcrypt byte").expect("library");
        archive.finish().expect("finish archive");

        let destination = directory.path().join("lib");
        extract_biber_compatibility_library(&executable, &destination, entry)
            .expect("extract compatibility library");

        assert_eq!(
            fs::read(destination.join("libcrypt.so.1")).expect("extracted library"),
            b"pinned libcrypt byte"
        );
    }

    #[test]
    fn explicit_missing_executable_is_rejected() {
        let error = resolve_executable(Path::new("/tmp"), "./definitely-missing")
            .expect_err("missing executable should fail");
        assert!(matches!(error, TexeError::ToolNotFound(_)));
    }
}
