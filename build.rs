use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    emit_version();
    emit_suite_metadata();
    embed_toolchain_recipes();
    embed_engine_code();
}

/// `TEXE_VERSION`: the package version for a release, and the version plus
/// the Git revision for anything else, so a build from `main` or a branch
/// cannot be mistaken for the release it follows.
///
/// A release is a build of the commit tagged `v<version>`, or of a source
/// tree without Git metadata (the crates.io package). `TEXE_BUILD_REVISION`
/// names the revision for such a tree when it is not a release, as in a
/// container build that copies the sources of a pinned commit.
///
/// Only release-profile builds ask Git for the revision. Watching the
/// checkout's `HEAD` would rebuild texe and every test binary on each commit,
/// checkout or reset, so a dev or test build without `TEXE_BUILD_REVISION`
/// carries the fixed `+dev` suffix instead.
fn emit_version() {
    println!("cargo:rerun-if-env-changed=TEXE_BUILD_REVISION");
    let version = env::var("CARGO_PKG_VERSION").expect("Cargo provides CARGO_PKG_VERSION");
    let release_profile = env::var("PROFILE").is_ok_and(|profile| profile == "release");
    let revision = env::var("TEXE_BUILD_REVISION")
        .ok()
        .map(|revision| revision.trim().chars().take(12).collect::<String>())
        .filter(|revision| !revision.is_empty());
    let revision = match revision {
        Some(revision) => Some(revision),
        None if release_profile => {
            checkout_revision().map(|revision| revision.chars().take(12).collect())
        }
        None => Some(DEV_REVISION.to_string()),
    };
    let version = match revision {
        Some(revision) => format!("{version}+{revision}"),
        None => version,
    };
    println!("cargo:rustc-env=TEXE_VERSION={version}");
}

/// The revision suffix of a dev or test build, which does not ask Git.
const DEV_REVISION: &str = "dev";

/// The checked-out commit, unless it is the one tagged as this version.
fn checkout_revision() -> Option<String> {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR")?);
    let git = |arguments: &[&str]| {
        let output = Command::new("git")
            .current_dir(&manifest_dir)
            .args(arguments)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    // An unpacked crate inside someone else's repository is not a checkout.
    let top = PathBuf::from(git(&["rev-parse", "--show-toplevel"])?);
    if top.canonicalize().ok()? != manifest_dir.canonicalize().ok()? {
        return None;
    }
    for path in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--git-path", path]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let revision = git(&["rev-parse", "HEAD"])?;
    let release_tag = format!("v{}", env::var("CARGO_PKG_VERSION").ok()?);
    let tagged = git(&["tag", "--points-at", "HEAD"])
        .is_some_and(|tags| tags.lines().any(|tag| tag.trim() == release_tag));
    (!tagged).then_some(revision)
}

fn emit_suite_metadata() {
    println!("cargo:rerun-if-changed=suite.lock.toml");
    let target = env::var("TARGET").unwrap_or_else(|_| "unknown-target".to_string());
    println!("cargo:rustc-env=TEXE_BUILD_TARGET={target}");

    let suite = fs::read_to_string("suite.lock.toml").expect("read suite.lock.toml");
    for (key, environment) in [
        ("pqty_version", "TEXE_PQTY_VERSION"),
        ("pqty_revision", "TEXE_PQTY_REVISION"),
        ("pqty_capabilities_schema", "TEXE_PQTY_CAPABILITIES"),
    ] {
        let value = suite
            .lines()
            .find_map(|line| {
                line.strip_prefix(&format!("{key} = \""))
                    .and_then(|value| value.strip_suffix('"'))
            })
            .unwrap_or_else(|| panic!("suite.lock.toml is missing {key}"));
        // The pinned revision says which pqty this is; its version alone is
        // also the version of every unreleased commit after that release.
        let value = if key == "pqty_revision" {
            value.chars().take(12).collect::<String>()
        } else {
            value.to_string()
        };
        println!("cargo:rustc-env={environment}={value}");
    }
}

/// What `cargo xtask package engine` has put into `TEXE_ENGINE_CODE`. Without
/// it, texe compiles the engine when it first runs on a computer.
fn embed_engine_code() {
    println!("cargo:rerun-if-env-changed=TEXE_ENGINE_CODE");
    let mut generated = String::from("static CODE: &[(&str, &[u8])] = &[\n");
    if let Some(directory) = env::var_os("TEXE_ENGINE_CODE").filter(|value| !value.is_empty()) {
        let directory = std::path::absolute(directory).expect("TEXE_ENGINE_CODE is a path");
        println!("cargo:rerun-if-changed={}", directory.display());
        let mut files = fs::read_dir(&directory)
            .unwrap_or_else(|error| panic!("could not read {}: {error}", directory.display()))
            .map(|entry| entry.expect("read TEXE_ENGINE_CODE").path())
            .collect::<Vec<_>>();
        files.sort();
        assert!(!files.is_empty(), "TEXE_ENGINE_CODE has no code");
        for file in files {
            let name = file.file_stem().and_then(|name| name.to_str());
            let name = name.expect("the code has a UTF-8 name");
            let path = file.to_str().expect("TEXE_ENGINE_CODE must be UTF-8");
            writeln!(&mut generated, "    ({name:?}, include_bytes!({path:?})),")
                .expect("writing to a String cannot fail");
        }
    }
    generated.push_str("];\n");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"))
        .join("engine_code.rs");
    fs::write(&output, generated)
        .unwrap_or_else(|error| panic!("could not write {}: {error}", output.display()));
}

fn embed_toolchain_recipes() {
    println!("cargo:rerun-if-changed=toolchains/recipes");

    let manifest_dir = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("Cargo provides CARGO_MANIFEST_DIR"),
    );
    let recipe_dir = manifest_dir.join("toolchains/recipes");
    let mut recipes = fs::read_dir(&recipe_dir)
        .unwrap_or_else(|error| panic!("could not read {}: {error}", recipe_dir.display()))
        .map(|entry| {
            entry
                .expect("could not read toolchain recipe directory entry")
                .path()
        })
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "toml")
        })
        .collect::<Vec<_>>();
    recipes.sort();
    assert!(
        !recipes.is_empty(),
        "toolchains/recipes must contain at least one TOML recipe"
    );

    let mut generated = String::from("const RECIPE_DOCUMENTS: &[(&str, &str, &[u8])] = &[\n");
    for path in recipes {
        println!("cargo:rerun-if-changed={}", path.display());
        let filename = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("toolchain recipe filename must be UTF-8");
        let names = path.with_extension("names");
        println!("cargo:rerun-if-changed={}", names.display());
        let names = names.to_str().expect("toolchain recipe path must be UTF-8");
        let path = path.to_str().expect("toolchain recipe path must be UTF-8");
        writeln!(
            &mut generated,
            "    ({filename:?}, include_str!({path:?}), include_bytes!({names:?})),"
        )
        .expect("writing to a String cannot fail");
    }
    generated.push_str("];\n");

    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"))
        .join("toolchain_recipe_documents.rs");
    fs::write(&output, generated)
        .unwrap_or_else(|error| panic!("could not write {}: {error}", output.display()));
}
