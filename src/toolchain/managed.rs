use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::TexeError;
use crate::atomic;
use crate::toolchain::artifact::{
    download_artifact, extract_archive, remove_staging, write_new_file,
};
use crate::toolchain::catalog::ManagedArtifact;
use crate::toolchain::component::runtime_file_identities;
use crate::toolchain::{
    READY_MARKER, RuntimeFileIdentity, RuntimeMarker, ToolchainIdentity,
    VERIFICATION_INTERVAL_SECONDS, VERIFICATION_SCHEMA, VerificationPolicy, VerificationStamp,
};

/// A kind of directory that texe fills once, with a marker that lists its files.
pub(super) struct TreeKind {
    pub(super) name: &'static str,
    pub(super) full_name: &'static str,
    pub(super) marker: &'static str,
    pub(super) staging_prefix: &'static str,
}

const RUNTIME: TreeKind = TreeKind {
    name: "runtime",
    full_name: "runtime",
    marker: READY_MARKER,
    staging_prefix: ".runtime-",
};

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
    install_tree(
        &RUNTIME,
        root,
        &identity.fingerprint,
        verification,
        |verification| verify_installed_runtime(root, identity, verification),
        |staging| {
            for artifact in artifacts {
                let archive = download_artifact(&downloads, artifact, sources, offline)?;
                extract_archive(&archive, staging)?;
            }
            Ok(RuntimeMarker {
                schema: "texe.runtime/v1".to_string(),
                identity: identity.clone(),
                files: runtime_file_identities(staging)?,
            })
        },
    )
}

/// Verify the tree at `root`, or let `fill` make it in a staging directory and
/// write the marker that it returns. `digest` identifies the contents.
pub(super) fn install_tree<M: Serialize>(
    kind: &TreeKind,
    root: &Path,
    digest: &str,
    verification: VerificationPolicy,
    verify: impl Fn(VerificationPolicy) -> Result<(), TexeError>,
    fill: impl FnOnce(&Path) -> Result<M, TexeError>,
) -> Result<(), TexeError> {
    if root.join(kind.marker).is_file() {
        return verify(verification);
    }
    if root.exists() {
        return Err(TexeError::Toolchain(format!(
            "managed {} exists without a ready marker: {}; remove that exact directory and retry",
            kind.full_name,
            root.display()
        )));
    }
    let parent = root.parent().ok_or_else(|| {
        TexeError::Toolchain(format!(
            "managed {} path has no parent: {}",
            kind.full_name,
            root.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|source| TexeError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    let staging = parent.join(format!(
        "{}{}.{}.tmp",
        kind.staging_prefix,
        &digest[..16],
        std::process::id()
    ));
    if staging.exists() {
        remove_staging(&staging, kind.staging_prefix)?;
    }
    fs::create_dir(&staging).map_err(|source| TexeError::Io {
        path: staging.clone(),
        source,
    })?;

    let result = (|| {
        let marker_path = staging.join(kind.marker);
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
            Err(_) if root.join(kind.marker).is_file() => {
                remove_staging(&staging, kind.staging_prefix)?;
                verify(VerificationPolicy::Deep)
            }
            Err(source) => Err(TexeError::Io {
                path: root.to_path_buf(),
                source,
            }),
        }
    })();
    if result.is_err() && staging.exists() {
        let _ = remove_staging(&staging, kind.staging_prefix);
    }
    result
}

pub(super) fn verify_installed_runtime(
    root: &Path,
    identity: &ToolchainIdentity,
    verification: VerificationPolicy,
) -> Result<(), TexeError> {
    verify_tree(
        &RUNTIME,
        root,
        &identity.fingerprint,
        verification,
        |marker: RuntimeMarker| {
            (marker.schema == "texe.runtime/v1" && marker.identity == *identity)
                .then_some(marker.files)
        },
    )
}

/// `expected_files` gives the files of the marker, if it is the marker of the
/// pinned recipe.
pub(super) fn verify_tree<M: DeserializeOwned>(
    kind: &TreeKind,
    root: &Path,
    digest: &str,
    verification: VerificationPolicy,
    expected_files: impl FnOnce(M) -> Option<Vec<RuntimeFileIdentity>>,
) -> Result<(), TexeError> {
    let marker_path = root.join(kind.marker);
    let bytes = fs::read(&marker_path).map_err(|source| TexeError::Io {
        path: marker_path.clone(),
        source,
    })?;
    let marker = serde_json::from_slice(&bytes).map_err(|source| TexeError::Json {
        path: marker_path,
        source,
    })?;
    let files = expected_files(marker).ok_or_else(|| {
        TexeError::Toolchain(format!(
            "managed {} identity does not match its pinned recipe: {}",
            kind.name,
            root.display()
        ))
    })?;
    if !deep_verification_due(root, digest, verification) {
        return Ok(());
    }
    if runtime_file_identities(root)? != files {
        return Err(TexeError::Toolchain(format!(
            "managed {} failed installed-file verification: {}",
            kind.name,
            root.display()
        )));
    }
    record_verification(root, digest);
    Ok(())
}

/// Decide whether an already-identified runtime or component is due for a full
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
