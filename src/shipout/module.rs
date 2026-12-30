//! The module as code of this computer.

use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::TexeError;
use crate::shipout::{Files, Release};

/// TeX goes deep into groups and macros.
pub(super) const WASM_STACK: usize = 16 * 1024 * 1024;

/// What only some processors have, and Shipout is not faster with. Without it,
/// almost all computers of the last ten years run the same code.
const UNUSED: &[&str] = if cfg!(target_arch = "x86_64") {
    &[
        "has_avx_vnni",
        "has_avx512bitalg",
        "has_avx512dq",
        "has_avx512f",
        "has_avx512vbmi",
        "has_avx512vl",
        "has_avx512vnni",
    ]
} else if cfg!(target_arch = "aarch64") {
    &["has_i8mm"]
} else {
    &[]
};

// `CODE`: the code that a release of texe brings along, compressed, with the
// name that `compile` gives it. See `cargo xtask package engine`.
include!(concat!(env!("OUT_DIR"), "/engine_code.rs"));

pub(super) struct Module {
    pub(super) engine: wasmtime::Engine,
    pub(super) main: wasmtime::Module,
    /// The code that few documents need. It stands in for functions of `main`.
    pub(super) cold: wasmtime::Module,
}

pub(super) fn error(error: &wasmtime::Error) -> TexeError {
    TexeError::Toolchain(format!("Shipout does not run on this computer: {error:#}"))
}

impl Module {
    /// Load the compiled code, or make it if neither this version has run here
    /// nor the release has it.
    pub(super) fn load(
        directory: &Path,
        files: &Files,
        release: &Release,
        offline: bool,
    ) -> Result<Self, TexeError> {
        let engine = engine()?;
        let compiled = directory.join("compiled");
        let load = |name: &str| compile(&engine, &compiled, files, name, offline);
        let (main, cold) = std::thread::scope(|scope| {
            let cold = scope.spawn(|| load(&release.cold));
            (load(&release.module), cold.join())
        });
        let cold =
            cold.map_err(|_| TexeError::Toolchain("Shipout could not be compiled".into()))?;
        Ok(Self {
            engine,
            main: main?,
            cold: cold?,
        })
    }
}

#[allow(unsafe_code)]
fn engine() -> Result<wasmtime::Engine, TexeError> {
    let mut config = wasmtime::Config::new();
    config.max_wasm_stack(WASM_STACK);
    // Nothing runs on such a stack here, but Wasmtime compares the two.
    config.async_stack_size(WASM_STACK);
    // So that somebody can stop a document that never ends.
    config.epoch_interruption(true);
    for feature in UNUSED {
        // SAFETY: code that uses less of the processor runs on it as well.
        unsafe { config.cranelift_flag_set(feature, "false") };
    }
    wasmtime::Engine::new(&config).map_err(|source| error(&source))
}

/// Whether this release brings the code for this computer along, so that it
/// needs no module.
pub(super) fn is_ready(release: &Release) -> bool {
    let Ok(engine) = engine() else {
        return false;
    };
    let mut modules = [&release.module, &release.cold].into_iter();
    modules.all(|sha256| ready(&name(&engine, sha256)).is_some())
}

fn ready(name: &str) -> Option<&'static [u8]> {
    CODE.iter()
        .find_map(|(one, code)| (*one == name).then_some(*code))
}

fn unpack(code: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    xz2::read::XzDecoder::new(code).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn compile(
    engine: &wasmtime::Engine,
    directory: &Path,
    files: &Files,
    sha256: &str,
    offline: bool,
) -> Result<wasmtime::Module, TexeError> {
    let name = name(engine, sha256);
    if let Some(module) = stored(engine, directory, &name) {
        return Ok(module);
    }
    if let Some(code) = ready(&name)
        && let Ok(code) = unpack(code)
        && let Some(module) =
            store(engine, directory, &name, &code).or_else(|| from_release(engine, &code))
    {
        return Ok(module);
    }
    let bytes = files.get(sha256, offline)?;
    let module = wasmtime::Module::new(engine, bytes).map_err(|source| error(&source))?;
    let code = module.serialize().map_err(|source| error(&source))?;
    // Without this file, the next build only takes longer.
    Ok(store(engine, directory, &name, &code).unwrap_or(module))
}

/// Ends the name of code that may not be on the disk yet. The SHA-256 of the
/// code is before it.
const UNSURE: &str = "unsure";

/// When the system has written a file to the disk by itself.
const SETTLED: Duration = Duration::from_mins(1);

/// Leave the code for all later processes, which share its memory. A disk can
/// take many times longer for it than the whole build, so nobody waits.
fn store(
    engine: &wasmtime::Engine,
    directory: &Path,
    name: &str,
    code: &[u8],
) -> Option<wasmtime::Module> {
    let sha256 = hex::encode(Sha256::digest(code));
    let path = directory.join(format!("{name}.{sha256}.{UNSURE}"));
    crate::atomic::write_checked(&path, code).ok()?;
    from_compiled(engine, &path).ok()
}

/// Give code its own name once it is on the disk, which takes no time by now.
fn keep(unsure: &Path, path: &Path) -> std::io::Result<()> {
    // Windows only does this for a file that can be written.
    let file = std::fs::File::options().append(true).open(unsure)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(unsure, path)
}

/// The code that an earlier process has left. Nothing checks it again once it is
/// on the disk; until then, a power failure can have damaged it.
fn stored(engine: &wasmtime::Engine, directory: &Path, name: &str) -> Option<wasmtime::Module> {
    let path = directory.join(name);
    if path.is_file()
        && let Ok(module) = from_compiled(engine, &path)
    {
        return Some(module);
    }
    for file in directory.read_dir().ok()?.filter_map(Result::ok) {
        let file_name = file.file_name();
        let sha256 = file_name.to_str().and_then(|file| {
            let rest = file.strip_prefix(name)?.strip_prefix('.')?;
            rest.strip_suffix(UNSURE)?.strip_suffix('.')
        });
        let Some(sha256) = sha256 else { continue };
        let unsure = file.path();
        if crate::package::sha256(&unsure).ok().as_deref() != Some(sha256) {
            let _ = std::fs::remove_file(&unsure);
            continue;
        }
        let modified = file.metadata().and_then(|data| data.modified()).ok();
        let age = modified.and_then(|time| time.elapsed().ok());
        // Windows does not rename a file whose code runs, so this comes first.
        let is_kept = age.is_some_and(|age| age > SETTLED) && keep(&unsure, &path).is_ok();
        let Ok(module) = from_compiled(engine, if is_kept { &path } else { &unsure }) else {
            continue;
        };
        return Some(module);
    }
    None
}

/// Another version of Wasmtime or another processor makes other code.
fn name(engine: &wasmtime::Engine, sha256: &str) -> String {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::hash::DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut hasher);
    format!("{sha256}-{:016x}", hasher.finish())
}

/// For a disk that takes no more files.
#[allow(unsafe_code)]
fn from_release(engine: &wasmtime::Engine, code: &[u8]) -> Option<wasmtime::Module> {
    // SAFETY: this code is a part of this program.
    unsafe { wasmtime::Module::deserialize(engine, code) }.ok()
}

#[allow(unsafe_code)]
fn from_compiled(engine: &wasmtime::Engine, path: &Path) -> wasmtime::Result<wasmtime::Module> {
    // SAFETY: only `compile` writes files with these names, below the directory
    // that also has the other programs that texe runs. Wasmtime checks that its
    // own version and this configuration have made the code.
    unsafe { wasmtime::Module::deserialize_file(engine, path) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_checked_until_it_is_on_the_disk() {
        let place = tempfile::tempdir().unwrap();
        let directory = place.path();
        let engine = engine().unwrap();
        // The smallest module.
        let module = wasmtime::Module::new(&engine, b"\0asm\x01\0\0\0").unwrap();
        let code = module.serialize().unwrap();
        let names = || {
            let files = directory.read_dir().unwrap();
            let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
            names.collect::<Vec<_>>()
        };
        assert!(stored(&engine, directory, "a-1").is_none());
        assert!(store(&engine, directory, "a-1", &code).is_some());
        assert!(stored(&engine, directory, "a-2").is_none());
        assert!(stored(&engine, directory, "a-1").is_some());
        let unsure = names().remove(0);
        assert!(unsure.ends_with(UNSURE));

        // Zeros in the place of its end, as after a power failure.
        let mut damaged = code.clone();
        let half = code.len() / 2;
        damaged[half..].fill(0);
        std::fs::write(directory.join(&unsure), damaged).unwrap();
        assert!(stored(&engine, directory, "a-1").is_none());
        assert_eq!(names(), [] as [&str; 0]);

        store(&engine, directory, "a-1", &code).unwrap();
        let before = std::time::SystemTime::now() - 2 * SETTLED;
        let mut file = std::fs::File::options();
        let file = file.append(true).open(directory.join(&unsure)).unwrap();
        file.set_modified(before).unwrap();
        drop(file);
        assert!(stored(&engine, directory, "a-1").is_some());
        assert_eq!(names(), ["a-1"]);
        assert!(stored(&engine, directory, "a-1").is_some());
    }
}
