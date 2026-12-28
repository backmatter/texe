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
mod records;
mod session;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use serde::Deserialize;

use crate::TexeError;
use files::Files;
use index::Index;
use module::Module;
pub(crate) use records::auxiliary_file;
pub(crate) use session::{Request, Session, stop};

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
    index: Arc<Index>,
    files: Arc<Files>,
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
    if let Some(shipout) = &*loaded
        && shipout.files.is_offline() == offline
    {
        return Ok(shipout.clone());
    }
    let directory = directory()?;
    let files = Arc::new(Files::new(&directory, &RELEASE.source, offline));
    let shipout = Arc::new(Shipout {
        module: Module::load(&directory, &files, &RELEASE)?,
        index: Arc::new(Index::new(files.get(&RELEASE.index)?)?),
        files,
    });
    *loaded = Some(shipout.clone());
    Ok(shipout)
}

/// The files that a first build has to download, and about how many bytes.
pub(crate) fn missing_downloads() -> Result<(usize, u64), TexeError> {
    let files = Files::new(&directory()?, &RELEASE.source, true);
    let wanted = [
        (&RELEASE.module, 3_000_000),
        (&RELEASE.cold, 2_400_000),
        (&RELEASE.index, 2_000_000),
    ];
    let missing = wanted.iter().filter(|(name, _)| !files.has(name));
    Ok(missing.fold((0, 0), |(count, sum), (_, size)| (count + 1, sum + size)))
}

/// A list of the files in Shipout, one name per line, for pqty.
pub(crate) fn provided_names(offline: bool) -> Result<PathBuf, TexeError> {
    let directory = directory()?;
    let path = directory.join("names").join(&RELEASE.index);
    if !path.is_file() {
        let files = Files::new(&directory, &RELEASE.source, offline);
        let index = Index::new(files.get(&RELEASE.index)?)?;
        let names: Vec<_> = index.names().collect();
        crate::atomic::write(&path, names.join("\n").as_bytes())?;
    }
    Ok(path)
}

/// The names of the stored files that this version of texe uses. Compiled code
/// has the name of its module first.
pub(crate) fn current_files() -> Result<BTreeSet<String>, TexeError> {
    let files = Files::new(&directory()?, &RELEASE.source, true);
    let pinned = [&RELEASE.module, &RELEASE.cold, &RELEASE.index];
    let mut current: BTreeSet<_> = pinned.into_iter().cloned().collect();
    if let Ok(index) = files.get(&RELEASE.index).and_then(Index::new) {
        current.extend((0..).map_while(|part| Some(index.part(part)?.0)));
    }
    Ok(current)
}
