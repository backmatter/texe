use std::ffi::OsStr;
use std::fs;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::io::Read as _;
use std::path::Path;

use sha2::{Digest as _, Sha256};

use crate::TexeError;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use crate::toolchain::artifact::write_new_file;
use crate::toolchain::artifact::{download_artifact, extract_archive};
use crate::toolchain::catalog;
use crate::toolchain::managed::{TreeKind, install_tree, verify_tree};
use crate::toolchain::{
    COMPONENT_MARKER, ComponentMarker, ManagedBiber, ManagedRuntime, READY_MARKER,
    RuntimeFileIdentity, ToolchainArtifactIdentity, VERIFIED_MARKER, VerificationPolicy,
    biber_component_name, texe_data_home,
};

const COMPONENT: TreeKind = TreeKind {
    name: "component",
    full_name: "Biber component",
    marker: COMPONENT_MARKER,
    staging_prefix: ".biber-",
};

pub fn ensure_bundled_biber(
    verification: VerificationPolicy,
    offline: bool,
) -> Result<ManagedBiber, TexeError> {
    let home = texe_data_home()?;
    let selection = catalog::select_platform("stable")?;
    ensure_biber_component(
        &home.join("components"),
        &home.join("downloads"),
        selection,
        verification,
        offline,
    )
}

pub fn ensure_managed_biber(runtime: &ManagedRuntime) -> Result<ManagedBiber, TexeError> {
    let selection = catalog::select_platform(&runtime.snapshot)?;
    ensure_biber_component(
        &runtime.component_cache,
        &runtime.downloads,
        selection,
        runtime.verification,
        runtime.offline,
    )
}

fn ensure_biber_component(
    component_cache: &Path,
    downloads: &Path,
    selection: catalog::PlatformSelection<'_>,
    verification: VerificationPolicy,
    offline: bool,
) -> Result<ManagedBiber, TexeError> {
    let artifact = &selection.platform.biber;
    let name = biber_component_name(selection);
    let target = component_cache.join(&name);
    let artifacts = biber_artifact_identities(selection);
    install_tree(
        &COMPONENT,
        &target,
        &artifact.sha512,
        verification,
        |verification| verify_managed_component(&target, &artifacts, verification),
        |staging| {
            let archive =
                download_artifact(downloads, artifact, &selection.snapshot.sources, offline)?;
            extract_archive(&archive, staging)?;
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if let Some(entry) = &selection.platform.biber_compatibility_library_entry {
                extract_biber_compatibility_library(
                    &staging.join("bin").join(selection.target).join("biber"),
                    &staging.join("lib"),
                    entry,
                )?;
            }
            Ok(ComponentMarker {
                schema: "texe.component/v1".to_string(),
                artifacts: artifacts.clone(),
                files: runtime_file_identities(staging)?,
            })
        },
    )?;
    Ok(ManagedBiber {
        executable: target
            .join("bin")
            .join(selection.target)
            .join(format!("biber{}", selection.platform.executable_suffix)),
        library_dir: target.join("lib"),
        cache_dir: component_cache.join(".par-cache").join(name),
    })
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) fn extract_biber_compatibility_library(
    executable: &Path,
    destination: &Path,
    entry: &str,
) -> Result<(), TexeError> {
    let file = fs::File::open(executable).map_err(|source| TexeError::Io {
        path: executable.to_path_buf(),
        source,
    })?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| {
        TexeError::Toolchain(format!(
            "managed Biber component is not a readable PAR archive: {error}"
        ))
    })?;
    let mut library = archive.by_name(entry).map_err(|error| {
        TexeError::Toolchain(format!(
            "managed Biber component is missing {entry}: {error}"
        ))
    })?;
    if library.size() > 1024 * 1024 {
        return Err(TexeError::Toolchain(format!(
            "managed Biber compatibility library is unexpectedly large: {} bytes",
            library.size()
        )));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(library.size()).unwrap_or_default());
    library
        .read_to_end(&mut bytes)
        .map_err(|source| TexeError::Io {
            path: executable.to_path_buf(),
            source,
        })?;
    fs::create_dir_all(destination).map_err(|source| TexeError::Io {
        path: destination.to_path_buf(),
        source,
    })?;
    write_new_file(&destination.join("libcrypt.so.1"), &bytes, Some(0o644))
}

pub(super) fn biber_artifact_identities(
    selection: catalog::PlatformSelection<'_>,
) -> Vec<ToolchainArtifactIdentity> {
    let artifact = &selection.platform.biber;
    vec![ToolchainArtifactIdentity {
        provider: artifact.provider.clone(),
        sha512: format!("sha512:{}", artifact.sha512),
    }]
}

pub(super) fn verify_managed_component(
    root: &Path,
    expected_artifacts: &[ToolchainArtifactIdentity],
    verification: VerificationPolicy,
) -> Result<(), TexeError> {
    let artifact_digest = expected_artifacts
        .first()
        .and_then(|artifact| artifact.sha512.strip_prefix("sha512:"))
        .ok_or_else(|| {
            TexeError::Toolchain("managed component recipe has no SHA-512 identity".to_string())
        })?;
    verify_tree(
        &COMPONENT,
        root,
        artifact_digest,
        verification,
        |marker: ComponentMarker| {
            (marker.schema == "texe.component/v1" && marker.artifacts == expected_artifacts)
                .then_some(marker.files)
        },
    )
}

pub(super) fn runtime_file_identities(root: &Path) -> Result<Vec<RuntimeFileIdentity>, TexeError> {
    let mut files = Vec::new();
    collect_runtime_files(root, root, &mut files)?;
    files.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(files)
}

fn collect_runtime_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<RuntimeFileIdentity>,
) -> Result<(), TexeError> {
    let entries = fs::read_dir(directory).map_err(|source| TexeError::Io {
        path: directory.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| TexeError::Io {
            path: directory.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|source| TexeError::Io {
            path: path.clone(),
            source,
        })?;
        if file_type.is_symlink() {
            return Err(TexeError::Toolchain(format!(
                "managed runtime contains an unexpected symlink: {}",
                path.display()
            )));
        }
        if file_type.is_dir() {
            collect_runtime_files(root, &path, files)?;
        } else if file_type.is_file() {
            if matches!(
                path.file_name().and_then(OsStr::to_str),
                Some(READY_MARKER | COMPONENT_MARKER | VERIFIED_MARKER)
            ) {
                continue;
            }
            let relative = path.strip_prefix(root).map_err(|_| {
                TexeError::Toolchain(format!(
                    "managed runtime file escaped its root: {}",
                    path.display()
                ))
            })?;
            let portable = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let bytes = fs::read(&path).map_err(|source| TexeError::Io {
                path: path.clone(),
                source,
            })?;
            files.push(RuntimeFileIdentity {
                path: portable,
                sha256: format!("sha256:{}", hex::encode(Sha256::digest(&bytes))),
            });
        } else {
            return Err(TexeError::Toolchain(format!(
                "managed runtime contains an unsupported filesystem entry: {}",
                path.display()
            )));
        }
    }
    Ok(())
}
