//! The module as code of this computer.

use std::path::Path;

use crate::TexeError;
use crate::shipout::{Files, Release};

/// TeX goes deep into groups and macros.
pub(super) const WASM_STACK: usize = 16 * 1024 * 1024;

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
    /// Load the compiled code, or make it if this version has not run here yet.
    pub(super) fn load(
        directory: &Path,
        files: &Files,
        release: &Release,
    ) -> Result<Self, TexeError> {
        let mut config = wasmtime::Config::new();
        config.max_wasm_stack(WASM_STACK);
        // Nothing runs on such a stack here, but Wasmtime compares the two.
        config.async_stack_size(WASM_STACK);
        // So that somebody can stop a document that never ends.
        config.epoch_interruption(true);
        let engine = wasmtime::Engine::new(&config).map_err(|source| error(&source))?;
        let compiled = directory.join("compiled");
        let load = |name: &str| compile(&engine, &compiled, files, name);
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

fn compile(
    engine: &wasmtime::Engine,
    directory: &Path,
    files: &Files,
    sha256: &str,
) -> Result<wasmtime::Module, TexeError> {
    // Another version of Wasmtime or another processor makes other code.
    let path = directory.join(format!("{sha256}-{}", compatibility(engine)));
    if path.is_file()
        && let Ok(module) = from_compiled(engine, &path)
    {
        return Ok(module);
    }
    let bytes = files.get(sha256)?;
    let module = wasmtime::Module::new(engine, bytes).map_err(|source| error(&source))?;
    let code = module.serialize().map_err(|source| error(&source))?;
    // Without this file, the next build only takes longer.
    if crate::atomic::write(&path, &code).is_ok()
        && let Ok(module) = from_compiled(engine, &path)
    {
        // This one shares its memory with other processes.
        return Ok(module);
    }
    Ok(module)
}

fn compatibility(engine: &wasmtime::Engine) -> String {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::hash::DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

#[allow(unsafe_code)]
fn from_compiled(engine: &wasmtime::Engine, path: &Path) -> wasmtime::Result<wasmtime::Module> {
    // SAFETY: only `compile` writes files with these names, below the directory
    // that also has the other programs that texe runs. Wasmtime checks that its
    // own version and this configuration have made the code.
    unsafe { wasmtime::Module::deserialize_file(engine, path) }
}
