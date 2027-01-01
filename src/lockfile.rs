use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::TexeError;
use crate::build::generated;
use crate::toolchain::ToolchainIdentity;

pub const LOCK_SCHEMA: &str = "texe.lock/v1";
pub const LOCK_NAME: &str = "texe.lock";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectLock {
    schema: String,
    generated_with: String,
    /// Build timestamp handed to the engine so date-dependent output remains
    /// stable across locked builds.
    source_date_epoch: u64,
    runtimes: BTreeMap<String, ToolchainIdentity>,
    packages: serde_json::Value,
}

/// Reads the pinned build timestamp from an existing project lock. Any
/// unreadable or malformed lock yields `None`; `restore_package_lock` reports
/// those failures with their real cause.
pub fn read_source_date_epoch(project_root: &Path) -> Option<u64> {
    let bytes = generated::read(
        project_root,
        project_root,
        &project_root.join(LOCK_NAME),
        generated::MAX_METADATA,
    )
    .ok()?;
    let lock: ProjectLock = serde_json::from_slice(&bytes).ok()?;
    Some(lock.source_date_epoch)
}

fn target_key(target: &str) -> &str {
    match target {
        "x86_64-linux" => "linux-x64",
        "aarch64-linux" => "linux-arm64",
        "universal-darwin" if cfg!(target_arch = "x86_64") => "macos-x64",
        "universal-darwin" => "macos-arm64",
        "windows" | "x86_64-windows" => "windows-x64",
        other => other,
    }
}

/// Read the lock that this toolchain can use. A frozen build insists on it. Any
/// other build goes on without the lock of another engine or package snapshot,
/// and keeps the packages if only the runtime is another version.
fn read_project_lock(
    project_root: &Path,
    toolchain: &ToolchainIdentity,
    frozen: bool,
) -> Result<Option<ProjectLock>, TexeError> {
    let path = project_root.join(LOCK_NAME);
    let bytes = generated::optional(project_root, project_root, &path, generated::MAX_METADATA)?;
    let Some(bytes) = bytes else {
        if frozen {
            return Err(TexeError::Stage {
                message: format!("--frozen requires an existing {}", path.display()),
                action: "build once without `--frozen` to resolve the paper and create \
                         texe.lock, then commit it"
                    .to_string(),
            });
        }
        return Ok(None);
    };
    let lock: ProjectLock =
        serde_json::from_slice(&bytes).map_err(|source| TexeError::Json { path, source })?;
    if lock.schema != LOCK_SCHEMA {
        return Err(TexeError::Build(format!(
            "unsupported lock schema {}; expected {LOCK_SCHEMA}",
            lock.schema
        )));
    }
    validate_runtimes(&lock.runtimes)?;
    if !have_selection_of(&lock.runtimes, toolchain) {
        return if frozen {
            Err(TexeError::Build(
                "texe.lock is for another engine or package snapshot; run `texe build` without \
                 `--frozen` to lock this one"
                    .into(),
            ))
        } else {
            Ok(None)
        };
    }
    let target = target_key(&toolchain.target);
    match lock.runtimes.get(target) {
        Some(locked) if frozen && locked != toolchain => {
            return Err(TexeError::Build(format!(
                "texe.lock runtime identity for {target} does not match the resolved toolchain; \
                 run `texe build` without `--frozen` to lock this version"
            )));
        }
        None if frozen => {
            return Err(TexeError::Build(format!(
                "texe.lock has no runtime identity for {target}; run `texe build` on this target to add it without changing packages"
            )));
        }
        _ => {}
    }
    validate_package_lock(&lock.packages)?;
    Ok(Some(lock))
}

/// Validate before consulting cached artifacts, and keep a new target frozen
/// to the existing package selection throughout its first build.
pub(crate) fn adding_target(
    project_root: &Path,
    toolchain: &ToolchainIdentity,
    frozen: bool,
) -> Result<bool, TexeError> {
    Ok(read_project_lock(project_root, toolchain, frozen)?
        .is_some_and(|lock| !lock.runtimes.contains_key(target_key(&toolchain.target))))
}

pub fn restore_package_lock(
    project_root: &Path,
    package_lock: &Path,
    toolchain: &ToolchainIdentity,
    frozen: bool,
) -> Result<(), TexeError> {
    let Some(lock) = read_project_lock(project_root, toolchain, frozen)? else {
        if project_root.join(LOCK_NAME).is_file() {
            // The packages of another engine or snapshot are of no use.
            generated::remove(project_root, package_lock)?;
        }
        return Ok(());
    };
    generated::validate_parent(project_root, package_lock)?;
    let mut package_bytes =
        serde_json::to_vec_pretty(&lock.packages).map_err(|source| TexeError::Json {
            path: package_lock.to_path_buf(),
            source,
        })?;
    package_bytes.push(b'\n');
    generated::write(project_root, package_lock, &package_bytes)
}

pub(crate) fn project_lock_bytes(
    project_root: &Path,
    package_lock: &Path,
    toolchain: &ToolchainIdentity,
    source_date_epoch: u64,
) -> Result<Vec<u8>, TexeError> {
    let package_bytes = generated::read_local(package_lock, generated::MAX_METADATA)?;
    let packages: serde_json::Value =
        serde_json::from_slice(&package_bytes).map_err(|source| TexeError::Json {
            path: package_lock.to_path_buf(),
            source,
        })?;
    validate_package_lock(&packages)?;
    let mut runtimes = BTreeMap::new();
    if let Some(bytes) = generated::optional(
        project_root,
        project_root,
        &project_root.join(LOCK_NAME),
        generated::MAX_METADATA,
    )? {
        let prior: ProjectLock =
            serde_json::from_slice(&bytes).map_err(|source| TexeError::Json {
                path: project_root.join(LOCK_NAME),
                source,
            })?;
        validate_runtimes(&prior.runtimes)?;
        if prior.runtimes.get(target_key(&toolchain.target)) == Some(toolchain)
            && prior.packages == packages
            && prior.source_date_epoch == source_date_epoch
        {
            // A frozen replay is read-only even when texe versions or JSON
            // formatting differ. Do not make clients rewrite each other's stamp.
            return Ok(bytes);
        }
        // Source scan metadata may change without changing package bytes.
        // Runtime identities describe this exact closure. A changed closure must
        // be verified again on every target, rather than retaining stale claims.
        let same_selection = have_selection_of(&prior.runtimes, toolchain);
        if same_selection
            && ["set", "closure", "registries", "environment"]
                .iter()
                .all(|key| prior.packages[*key] == packages[*key])
        {
            runtimes = prior.runtimes;
        } else if same_selection && !prior.runtimes.contains_key(target_key(&toolchain.target)) {
            return Err(TexeError::Build(
                "adding a runtime target must not change the locked package closure".into(),
            ));
        }
    }
    runtimes.insert(target_key(&toolchain.target).into(), toolchain.clone());
    let lock = ProjectLock {
        schema: LOCK_SCHEMA.to_string(),
        generated_with: format!("texe/{}", env!("CARGO_PKG_VERSION")),
        source_date_epoch,
        runtimes,
        packages,
    };
    let mut bytes = serde_json::to_vec_pretty(&lock).map_err(|source| TexeError::Json {
        path: PathBuf::from(LOCK_NAME),
        source,
    })?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Whether two locks have the same packages and runtimes. They can still say
/// different things of the sources, which every edit changes.
pub(crate) fn lock_the_same(one: &[u8], other: &[u8]) -> bool {
    let read = |bytes| serde_json::from_slice::<ProjectLock>(bytes).ok();
    let (Some(one), Some(other)) = (read(one), read(other)) else {
        return false;
    };
    let of_packages = [
        "set",
        "closure",
        "registries",
        "environment",
        "selections",
        "consumer_requirements",
    ];
    one.runtimes == other.runtimes
        && one.source_date_epoch == other.source_date_epoch
        && (of_packages.iter()).all(|key| one.packages[*key] == other.packages[*key])
}

fn validate_runtimes(runtimes: &BTreeMap<String, ToolchainIdentity>) -> Result<(), TexeError> {
    if runtimes.is_empty()
        || runtimes
            .iter()
            .any(|(target, runtime)| target != target_key(&runtime.target))
    {
        return Err(TexeError::Build(
            "texe.lock has invalid runtime target identities".into(),
        ));
    }
    Ok(())
}

/// Whether the runtimes have the same engine and package snapshot as this one.
fn have_selection_of(
    runtimes: &BTreeMap<String, ToolchainIdentity>,
    toolchain: &ToolchainIdentity,
) -> bool {
    runtimes.values().all(|runtime| {
        runtime.provider == toolchain.provider
            && runtime.engine == toolchain.engine
            && runtime.channel == toolchain.channel
            && runtime.registry_url == toolchain.registry_url
            && runtime.registry_metadata_digest == toolchain.registry_metadata_digest
    })
}

fn validate_package_lock(packages: &serde_json::Value) -> Result<(), TexeError> {
    if !crate::package::is_exact_lock(packages) {
        return Err(TexeError::Build(
            "texe.lock packages must contain an exact pqty.lock object that this texe version \
             supports"
                .to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crate::TexeError;
    use crate::lockfile::{
        LOCK_NAME, LOCK_SCHEMA, project_lock_bytes, read_source_date_epoch, restore_package_lock,
    };
    use crate::toolchain::ToolchainArtifactIdentity;
    use crate::toolchain::ToolchainIdentity;

    fn write_project_lock(
        root: &Path,
        package_lock: &Path,
        toolchain: &ToolchainIdentity,
        source_date_epoch: u64,
    ) -> Result<(), TexeError> {
        let bytes = project_lock_bytes(root, package_lock, toolchain, source_date_epoch)?;
        fs::write(root.join(LOCK_NAME), bytes).expect("write the project lock");
        Ok(())
    }

    fn identity() -> ToolchainIdentity {
        ToolchainIdentity {
            provider: "managed".to_string(),
            engine: "pdflatex".to_string(),
            channel: "snapshot".to_string(),
            target: "test".to_string(),
            fingerprint: "abc".to_string(),
            registry_url: None,
            registry_metadata_digest: None,
            artifacts: vec![ToolchainArtifactIdentity {
                provider: "pdftex".to_string(),
                sha512: "sha512:abc".to_string(),
            }],
        }
    }

    #[test]
    fn an_edit_of_the_paper_locks_the_same() {
        let lock = |sources: &str, set: &str, epoch: u64| {
            serde_json::to_vec(&serde_json::json!({
                "schema": LOCK_SCHEMA,
                "generated_with": "texe",
                "source_date_epoch": epoch,
                "runtimes": {"any": identity()},
                "packages": {"set": set, "sources": [sources]},
            }))
            .unwrap()
        };
        let before = lock("a", "one", 1);
        let same = |after: &[u8]| super::lock_the_same(&before, after);
        assert!(same(&lock("b", "one", 1)));
        assert!(!same(&lock("a", "two", 1)));
        assert!(!same(&lock("a", "one", 2)));
        assert!(!same(b"") && !super::lock_the_same(b"", &before));
    }

    #[test]
    fn composite_lock_restores_the_internal_package_lock() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let internal = directory.path().join(".texe/state/pqty.lock");
        let packages =
            serde_json::json!({"schema": "pqty.lock/v1", "stage": "exact", "closure": []});
        fs::create_dir_all(internal.parent().expect("parent")).expect("state directory");
        fs::write(
            &internal,
            serde_json::to_vec(&packages).expect("serialize packages"),
        )
        .expect("write internal lock");
        write_project_lock(directory.path(), &internal, &identity(), 1_700_000_000)
            .expect("write project lock");
        fs::remove_file(&internal).expect("remove internal lock");
        restore_package_lock(directory.path(), &internal, &identity(), true)
            .expect("restore internal lock");
        let restored: serde_json::Value =
            serde_json::from_slice(&fs::read(&internal).expect("read restored internal lock"))
                .expect("parse restored internal lock");
        assert_eq!(restored, packages);
    }

    #[test]
    fn adding_a_target_preserves_the_exact_package_closure_and_existing_runtime() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let internal = root.join("pqty.lock");
        let packages = serde_json::json!({
            "schema": "pqty.lock/v1", "stage": "exact",
            "closure": [{"name": "latex", "revision": 123, "sha512": "abc"}],
        });
        fs::write(&internal, serde_json::to_vec(&packages).unwrap()).unwrap();
        let mut linux = identity();
        linux.target = "linux-x64".into();
        write_project_lock(root, &internal, &linux, 42).unwrap();
        let mut macos = identity();
        macos.target = "macos-arm64".into();
        macos.fingerprint = "mac-runtime".into();
        macos.artifacts[0].sha512 = "sha512:mac".into();
        assert!(super::adding_target(root, &macos, false).unwrap());
        let error = restore_package_lock(root, &internal, &macos, true).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("no runtime identity for macos-arm64")
        );
        restore_package_lock(root, &internal, &macos, false).unwrap();
        write_project_lock(root, &internal, &macos, 42).unwrap();
        let lock: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(LOCK_NAME)).unwrap()).unwrap();
        assert_eq!(lock["packages"], packages);
        assert_eq!(lock["source_date_epoch"], 42);
        assert_eq!(
            lock["runtimes"]["linux-x64"],
            serde_json::to_value(&linux).unwrap()
        );
        assert_eq!(
            lock["runtimes"]["macos-arm64"],
            serde_json::to_value(&macos).unwrap()
        );
        restore_package_lock(root, &internal, &linux, true).unwrap();
        restore_package_lock(root, &internal, &macos, true).unwrap();
    }

    #[test]
    fn a_newer_runtime_keeps_the_packages_and_another_engine_does_not() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let internal = root.join("pqty.lock");
        let packages = br#"{"schema":"pqty.lock/v1","stage":"exact","closure":["amsmath"]}"#;
        fs::write(&internal, packages).unwrap();
        write_project_lock(root, &internal, &identity(), 42).unwrap();
        let read = || {
            let bytes = fs::read(root.join(LOCK_NAME)).unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };

        let mut newer = identity();
        newer.fingerprint = "newer".into();
        let error = restore_package_lock(root, &internal, &newer, true).unwrap_err();
        assert!(error.to_string().contains("without `--frozen`"), "{error}");
        fs::remove_file(&internal).unwrap();
        restore_package_lock(root, &internal, &newer, false).unwrap();
        assert!(!super::adding_target(root, &newer, false).unwrap());
        write_project_lock(root, &internal, &newer, 42).unwrap();
        assert_eq!(read()["runtimes"]["test"]["fingerprint"], "newer");
        assert_eq!(read()["packages"]["closure"][0], "amsmath");

        let mut other = identity();
        other.engine = "shipout".into();
        other.target = "any".into();
        let error = restore_package_lock(root, &internal, &other, true).unwrap_err();
        assert!(error.to_string().contains("another engine"), "{error}");
        assert!(!super::adding_target(root, &other, false).unwrap());
        restore_package_lock(root, &internal, &other, false).unwrap();
        assert!(!internal.exists(), "the packages of the other engine");
        fs::write(&internal, packages).unwrap();
        write_project_lock(root, &internal, &other, 42).unwrap();
        assert_eq!(read()["runtimes"].as_object().unwrap().len(), 1);
        assert_eq!(read()["runtimes"]["any"]["engine"], "shipout");
        assert_eq!(read_source_date_epoch(root), Some(42));
    }

    #[test]
    fn tex_live_target_names_use_portable_runtime_keys() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let internal = root.join("pqty.lock");
        fs::write(&internal, br#"{"schema":"pqty.lock/v1","stage":"exact"}"#).unwrap();
        let mut linux = identity();
        linux.target = "x86_64-linux".into();
        write_project_lock(root, &internal, &linux, 42).unwrap();
        let lock: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(LOCK_NAME)).unwrap()).unwrap();
        assert!(lock["runtimes"].get("linux-x64").is_some());
        assert!(!super::adding_target(root, &linux, true).unwrap());
    }

    #[test]
    fn a_changed_closure_requires_other_targets_to_be_verified_again() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let internal = root.join("pqty.lock");
        fs::write(
            &internal,
            br#"{"schema":"pqty.lock/v1","stage":"exact","closure":[]}"#,
        )
        .unwrap();
        let linux = identity();
        write_project_lock(root, &internal, &linux, 42).unwrap();
        let mut macos = identity();
        macos.target = "macos-arm64".into();
        write_project_lock(root, &internal, &macos, 42).unwrap();
        fs::write(
            &internal,
            br#"{"schema":"pqty.lock/v1","stage":"exact","closure":["new-package"]}"#,
        )
        .unwrap();
        write_project_lock(root, &internal, &linux, 42).unwrap();
        restore_package_lock(root, &internal, &linux, true).unwrap();
        assert!(super::adding_target(root, &macos, false).unwrap());
        assert!(restore_package_lock(root, &internal, &macos, true).is_err());
    }

    #[test]
    fn a_new_target_cannot_rewrite_packages() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let internal = root.join("pqty.lock");
        fs::write(
            &internal,
            br#"{"schema":"pqty.lock/v1","stage":"exact","closure":[]}"#,
        )
        .unwrap();
        write_project_lock(root, &internal, &identity(), 42).unwrap();
        let original = fs::read(root.join(LOCK_NAME)).unwrap();
        fs::write(
            &internal,
            br#"{"schema":"pqty.lock/v1","stage":"exact","closure":["new-package"]}"#,
        )
        .unwrap();
        let mut other = identity();
        other.target = "another-target".into();
        assert!(write_project_lock(root, &internal, &other, 42).is_err());
        assert_eq!(fs::read(root.join(LOCK_NAME)).unwrap(), original);
    }

    #[test]
    fn build_timestamp_survives_a_lock_rewrite() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let internal = directory.path().join(".texe/state/pqty.lock");
        fs::create_dir_all(internal.parent().expect("parent")).expect("state directory");
        fs::write(
            &internal,
            br#"{"schema": "pqty.lock/v1", "stage": "exact"}"#,
        )
        .expect("write internal lock");

        assert_eq!(read_source_date_epoch(directory.path()), None);
        write_project_lock(directory.path(), &internal, &identity(), 1_700_000_000)
            .expect("write project lock");

        assert_eq!(
            read_source_date_epoch(directory.path()),
            Some(1_700_000_000)
        );
    }

    #[test]
    fn locks_without_a_build_timestamp_are_rejected() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let internal = directory.path().join(".texe/state/pqty.lock");
        fs::create_dir_all(internal.parent().expect("parent")).expect("state directory");
        let lock = serde_json::json!({
            "schema": LOCK_SCHEMA,
            "generated_with": "texe/0.1.0",
            "runtimes": {"test": identity()},
            "packages": {"schema": "pqty.lock/v1"},
        });
        fs::write(
            directory.path().join(LOCK_NAME),
            serde_json::to_vec(&lock).expect("serialize lock"),
        )
        .expect("write incomplete lock");

        assert_eq!(read_source_date_epoch(directory.path()), None);
        let error = restore_package_lock(directory.path(), &internal, &identity(), true)
            .expect_err("incomplete lock is rejected");
        assert!(error.to_string().contains("source_date_epoch"));
    }

    #[cfg(unix)]
    #[test]
    fn generated_package_lock_aliases_cannot_enter_the_published_lock() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let original = br#"{"schema":"pqty.lock/v1","private":"research"}"#;
        let research = directory.path().join("research.json");
        let internal = directory.path().join("pqty.lock");
        fs::write(&research, original).unwrap();
        symlink(&research, &internal).unwrap();
        assert!(super::project_lock_bytes(directory.path(), &internal, &identity(), 1).is_err());
        fs::remove_file(&internal).unwrap();
        fs::hard_link(&research, &internal).unwrap();
        assert!(super::project_lock_bytes(directory.path(), &internal, &identity(), 1).is_err());
        assert_eq!(fs::read(&research).unwrap(), original);
        assert!(!directory.path().join(LOCK_NAME).exists());
    }

    #[test]
    fn oversized_generated_package_lock_is_rejected_before_parsing() {
        let directory = tempfile::tempdir().unwrap();
        let internal = directory.path().join("pqty.lock");
        fs::File::create(&internal)
            .unwrap()
            .set_len(super::generated::MAX_METADATA + 1)
            .unwrap();
        assert!(super::project_lock_bytes(directory.path(), &internal, &identity(), 1).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn restoring_package_lock_cannot_write_through_a_parent_alias() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let research = root.join("research");
        fs::create_dir(&research).unwrap();
        fs::write(research.join("pqty.lock"), b"research source").unwrap();
        let valid = root.join("valid-pqty.lock");
        fs::write(&valid, br#"{"schema":"pqty.lock/v1","stage":"exact"}"#).unwrap();
        write_project_lock(root, &valid, &identity(), 1).unwrap();
        symlink(&research, root.join("derived")).unwrap();
        assert!(
            restore_package_lock(root, &root.join("derived/pqty.lock"), &identity(), true).is_err()
        );
        assert_eq!(
            fs::read(research.join("pqty.lock")).unwrap(),
            b"research source"
        );
    }
}
