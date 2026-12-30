use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use crate::TexeError;
use crate::atomic;
use crate::toolchain::artifact::{
    download_artifact, extract_archive, remove_staging, write_new_file,
};
use crate::toolchain::catalog::ManagedArtifact;
use crate::toolchain::{
    READY_MARKER, RuntimeFileIdentity, RuntimeMarker, ToolchainIdentity,
    VERIFICATION_INTERVAL_SECONDS, VERIFICATION_SCHEMA, VERIFIED_MARKER, VerificationPolicy,
    VerificationStamp,
};

const STAGING_PREFIX: &str = ".runtime-";

pub(super) fn install_managed_runtime(
    home: &Path,
    root: &Path,
    identity: &ToolchainIdentity,
    artifacts: &[ManagedArtifact],
    sources: &[String],
    verification: VerificationPolicy,
    offline: bool,
) -> Result<(), TexeError> {
    let downloads = home.join("downloads");
    let fill = |staging: &Path| {
        for artifact in artifacts {
            let archive = download_artifact(&downloads, artifact, sources, offline)?;
            extract_archive(&archive, staging)?;
        }
        Ok(RuntimeMarker {
            schema: "texe.runtime/v1".to_string(),
            identity: identity.clone(),
            files: runtime_file_identities(staging)?,
        })
    };
    let digest = &identity.fingerprint;
    if root.join(READY_MARKER).is_file() {
        return verify_installed_runtime(root, identity, verification);
    }
    if root.exists() {
        return Err(TexeError::Toolchain(format!(
            "managed runtime exists without a ready marker: {}; remove that exact directory and retry",
            root.display()
        )));
    }
    let parent = root.parent().ok_or_else(|| {
        TexeError::Toolchain(format!(
            "managed runtime path has no parent: {}",
            root.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|source| TexeError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    let staging = parent.join(format!(
        "{STAGING_PREFIX}{}.{}.tmp",
        &digest[..16],
        std::process::id()
    ));
    if staging.exists() {
        remove_staging(&staging, STAGING_PREFIX)?;
    }
    fs::create_dir(&staging).map_err(|source| TexeError::Io {
        path: staging.clone(),
        source,
    })?;

    let result = (|| {
        let marker_path = staging.join(READY_MARKER);
        let marker =
            serde_json::to_vec_pretty(&fill(&staging)?).map_err(|source| TexeError::Json {
                path: marker_path.clone(),
                source,
            })?;
        write_new_file(&marker_path, &marker, None)?;
        match fs::rename(&staging, root) {
            // The marker was built by hashing every file, so the tree is
            // verified as of now.
            Ok(()) => {
                record_verification(root, digest);
                Ok(())
            }
            Err(_) if root.join(READY_MARKER).is_file() => {
                remove_staging(&staging, STAGING_PREFIX)?;
                verify_installed_runtime(root, identity, VerificationPolicy::Deep)
            }
            Err(source) => Err(TexeError::Io {
                path: root.to_path_buf(),
                source,
            }),
        }
    })();
    if result.is_err() && staging.exists() {
        let _ = remove_staging(&staging, STAGING_PREFIX);
    }
    result
}

pub(super) fn verify_installed_runtime(
    root: &Path,
    identity: &ToolchainIdentity,
    verification: VerificationPolicy,
) -> Result<(), TexeError> {
    let marker_path = root.join(READY_MARKER);
    let bytes = fs::read(&marker_path).map_err(|source| TexeError::Io {
        path: marker_path.clone(),
        source,
    })?;
    let marker: RuntimeMarker =
        serde_json::from_slice(&bytes).map_err(|source| TexeError::Json {
            path: marker_path,
            source,
        })?;
    if marker.schema != "texe.runtime/v1" || marker.identity != *identity {
        return Err(TexeError::Toolchain(format!(
            "managed runtime identity does not match its pinned recipe: {}",
            root.display()
        )));
    }
    let digest = &identity.fingerprint;
    if !deep_verification_due(root, digest, verification) {
        return Ok(());
    }
    if runtime_file_identities(root)? != marker.files {
        return Err(TexeError::Toolchain(format!(
            "managed runtime failed installed-file verification: {}",
            root.display()
        )));
    }
    record_verification(root, digest);
    Ok(())
}

/// Decide whether an already-identified runtime is due for a full
/// rehash. Anything unknown — no stamp, a stamp from another recipe, an
/// unreadable or backwards clock — reads as due, so the cheap path is only
/// taken on evidence that the deep check ran recently.
fn deep_verification_due(root: &Path, fingerprint: &str, verification: VerificationPolicy) -> bool {
    if verification == VerificationPolicy::Deep {
        return true;
    }
    let Some(stamp) = read_verification_stamp(root) else {
        return true;
    };
    if stamp.schema != VERIFICATION_SCHEMA || stamp.fingerprint != fingerprint {
        return true;
    }
    let Some(now) = unix_time() else {
        return true;
    };
    now < stamp.verified_at || now - stamp.verified_at >= VERIFICATION_INTERVAL_SECONDS
}

// Verification metadata and atomic replacement files live beside the immutable
// payload, never inside the tree that a concurrent verifier enumerates.
// Canonicalize the trusted cache root so aliases share the same stamp.
pub(super) fn verification_stamp_path(root: &Path) -> Option<PathBuf> {
    let root = fs::canonicalize(root).ok()?;
    let name = root.file_name()?;
    let mut filename = name.to_os_string();
    filename.push(".json");
    Some(root.parent()?.join(".texe-verification").join(filename))
}

fn read_verification_stamp(root: &Path) -> Option<VerificationStamp> {
    let bytes = fs::read(verification_stamp_path(root)?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Record that every installed file below `root` hashed as expected. Best
/// effort: a runtime directory that cannot be stamped — a read-only cache, a
/// stopped clock — simply gets the deep check again on the next resolve.
pub(super) fn record_verification(root: &Path, fingerprint: &str) {
    let Some(verified_at) = unix_time() else {
        return;
    };
    let stamp = VerificationStamp {
        schema: VERIFICATION_SCHEMA.to_string(),
        fingerprint: fingerprint.to_string(),
        verified_at,
    };
    if let Ok(mut bytes) = serde_json::to_vec_pretty(&stamp) {
        bytes.push(b'\n');
        if let Some(path) = verification_stamp_path(root) {
            let _ = atomic::write(&path, &bytes);
        }
    }
}

pub(super) fn unix_time() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|since_epoch| since_epoch.as_secs())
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
                Some(READY_MARKER | VERIFIED_MARKER)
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
