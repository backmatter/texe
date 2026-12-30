//! Shipout, the compiler of Citet, as a part of texe.
//!
//! Shipout is one WebAssembly module, the same one that builds papers in a
//! browser. It has neither a file system nor a network: it asks its host for
//! everything, so a paper cannot run anything on this computer, and it reads what
//! texe gives it. A protected build only gives it the files of the project. The
//! module, its index and the parts of its packages and fonts have the SHA-256 of
//! their contents as their names. texe downloads each of them once.

mod files;
mod index;
mod module;
mod parts;
mod records;
mod session;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use serde::Deserialize;

use crate::TexeError;
use files::Files;
use index::Index;
use module::Module;
use parts::Parts;
pub(crate) use records::auxiliary_file;
pub(crate) use session::{Output, Request, Session, stop};

/// The release that this version of texe uses.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Release {
    pub(crate) version: String,
    source: String,
    pub(crate) module: String,
    pub(crate) cold: String,
    pub(crate) index: String,
}

pub(crate) static RELEASE: LazyLock<Release> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../toolchains/shipout.json"))
        .expect("the embedded release of Shipout is valid")
});

/// Shipout, ready to begin sessions.
pub(crate) struct Shipout {
    module: Module,
    index: Index,
    parts: Parts,
}

/// One for the whole process, because `texe watch` builds many times.
static LOADED: Mutex<Option<Arc<Shipout>>> = Mutex::new(None);

pub(crate) fn directory() -> Result<PathBuf, TexeError> {
    Ok(crate::toolchain::texe_data_home()?.join("shipout"))
}

/// Get what is not here yet, and return the engine.
pub(crate) fn load(offline: bool) -> Result<Arc<Shipout>, TexeError> {
    let mut loaded = LOADED
        .lock()
        .map_err(|_| TexeError::Toolchain("Shipout could not be loaded".into()))?;
    if let Some(shipout) = &*loaded {
        return Ok(shipout.clone());
    }
    let directory = directory()?;
    let files = Files::new(&directory, &RELEASE.source);
    let shipout = Arc::new(Shipout {
        module: Module::load(&directory, &files, &RELEASE, offline)?,
        index: Index::new(files.get(&RELEASE.index, offline)?)?,
        parts: Parts::new(files),
    });
    *loaded = Some(shipout.clone());
    Ok(shipout)
}

/// Let go of the engine, which `load` gets again from the disk.
pub(crate) fn unload() {
    *LOADED.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// The files that a first build has to download, and about how many bytes.
pub(crate) fn missing_downloads() -> Result<(usize, u64), TexeError> {
    let files = Files::new(&directory()?, &RELEASE.source);
    let wanted = [
        (&RELEASE.module, 3_000_000),
        (&RELEASE.cold, 2_400_000),
        (&RELEASE.index, 2_000_000),
    ];
    let mut missing: Vec<_> = wanted.iter().filter(|(name, _)| !files.has(name)).collect();
    // A release brings the code of the other two along.
    if !missing.is_empty() && module::is_ready(&RELEASE) {
        missing.retain(|(name, _)| *name == &RELEASE.index);
    }
    let missing = missing.iter();
    Ok(missing.fold((0, 0), |(count, sum), (_, size)| (count + 1, sum + size)))
}

/// A list of the files in Shipout, one name per line, for pqty.
pub(crate) fn provided_names(offline: bool) -> Result<PathBuf, TexeError> {
    let directory = directory()?;
    let path = directory.join("names").join(&RELEASE.index);
    if !std::fs::read(&path).is_ok_and(|names| is_whole(&names)) {
        let files = Files::new(&directory, &RELEASE.source);
        let index = Index::new(files.get(&RELEASE.index, offline)?)?;
        let names: Vec<_> = index.names().chain([LAST_NAME]).collect();
        crate::atomic::write_checked(&path, names.join("\n").as_bytes())?;
    }
    Ok(path)
}

/// Ends the list of names. No package has a file with this one.
const LAST_NAME: &str = "that-is-all.texe";

/// Whether a list has all of its names. After a power failure, a file can lack
/// its end, or have zeros where the disk has not written.
fn is_whole(names: &[u8]) -> bool {
    names.ends_with(LAST_NAME.as_bytes()) && !names.contains(&0)
}

/// The names of the stored files that this version of texe uses. Compiled code
/// has the name of its module first.
pub(crate) fn current_files() -> Result<BTreeSet<String>, TexeError> {
    let files = Files::new(&directory()?, &RELEASE.source);
    let pinned = [&RELEASE.module, &RELEASE.cold, &RELEASE.index];
    let mut current: BTreeSet<_> = pinned.into_iter().cloned().collect();
    if let Ok(index) = files.get(&RELEASE.index, true).and_then(Index::new) {
        current.extend((0..).map_while(|part| Some(index.part(part)?.0)));
    }
    Ok(current)
}
