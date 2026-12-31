//! Shipout, the compiler of Citet, as a part of texe.
//!
//! Shipout is one WebAssembly module, the same one that builds papers in a
//! browser. It has neither a file system nor a network: it asks its host for
//! everything, so a paper cannot run anything on this computer, and it reads what
//! texe gives it. A protected build only gives it the files of the project.
//!
//! The packages and fonts are those of a package set of pqty, in parts with some
//! files each. All files of Shipout and of the set have the SHA-256 of their
//! contents as their names. texe downloads each of them once.

mod files;
mod module;
mod parts;
mod records;
mod session;
mod settled;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use serde::Deserialize;

use crate::TexeError;
use files::Files;
use module::Module;
use parts::Parts;
use pqty_set::Index;
pub(crate) use session::{Output, Request, Session, bibliography, stop};

/// The release that this version of texe uses.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Release {
    pub(crate) version: String,
    source: String,
    pub(crate) module: String,
    pub(crate) cold: String,
    /// The files that belong to the module, such as the formats.
    pub(crate) index: String,
    /// Which parts a class or a package reads.
    pub(crate) needs: String,
    /// The packages and fonts.
    pub(crate) set: String,
}

impl Release {
    /// Every build needs these files, and all others are parts.
    pub(crate) fn files(&self) -> [&String; 5] {
        [
            &self.module,
            &self.cold,
            &self.index,
            &self.needs,
            &self.set,
        ]
    }
}

pub(crate) static RELEASE: LazyLock<Release> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../toolchains/shipout.json"))
        .expect("the embedded release of Shipout is valid")
});

/// Shipout, ready to begin sessions.
pub(crate) struct Shipout {
    module: Module,
    index: List,
    needs: Vec<u8>,
    set: List,
    parts: Parts,
}

impl Shipout {
    /// The SHA-256 of a part. Those of the set come after those of the module.
    fn part(&self, number: usize) -> Option<String> {
        let mut parts = self.index.parts.iter().chain(&self.set.parts);
        parts.nth(number).map(hex::encode)
    }
}

/// The index of some parts of Shipout.
struct List {
    bytes: Vec<u8>,
    /// The SHA-256 of each part.
    parts: Vec<[u8; 32]>,
}

impl List {
    fn get(files: &Files, sha256: &str, offline: bool) -> Result<Self, TexeError> {
        let bytes = files.get(sha256, offline)?;
        let index = Index::new(&bytes).ok_or_else(|| {
            TexeError::Toolchain(
                "this version of texe cannot read the package set of Shipout".into(),
            )
        })?;
        let parts = (0..index.parts()).filter_map(|part| index.part(part));
        let parts = parts.map(|part| part.sha256).collect();
        Ok(Self { bytes, parts })
    }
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
    // The first time, all of them come from the network.
    let (module, index, needs, set) = std::thread::scope(|scope| {
        let set = scope.spawn(|| List::get(&files, &RELEASE.set, offline));
        let index = scope.spawn(|| List::get(&files, &RELEASE.index, offline));
        let needs = scope.spawn(|| files.get(&RELEASE.needs, offline));
        let module = Module::load(&directory, &files, &RELEASE, offline);
        (module, index.join(), needs.join(), set.join())
    });
    let ended = |_| TexeError::Toolchain("Shipout could not be loaded".into());
    let shipout = Arc::new(Shipout {
        module: module?,
        index: index.map_err(ended)??,
        needs: needs.map_err(ended)??,
        set: set.map_err(ended)??,
        parts: Parts::new(files),
    });
    *loaded = Some(shipout.clone());
    Ok(shipout)
}

/// Begin to load the engine for a build that has other things to do first. That
/// only uses what is on this computer, and `load` tells what is wrong with it.
pub(crate) fn load_ahead() {
    std::thread::spawn(|| drop(load(true)));
}

/// Check everything that is on this computer.
pub(crate) fn check() -> Result<(), TexeError> {
    Files::new(&directory()?, &RELEASE.source).check()
}

/// Let go of the engine, which `load` gets again from the disk.
pub(crate) fn unload() {
    *LOADED.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// The files that a first build has to download, and about how many bytes.
pub(crate) fn missing_downloads() -> Result<(usize, u64), TexeError> {
    let files = Files::new(&directory()?, &RELEASE.source);
    let wanted = [
        (&RELEASE.module, 3_100_000),
        (&RELEASE.cold, 2_200_000),
        (&RELEASE.index, 10_000),
        (&RELEASE.needs, 100_000),
        (&RELEASE.set, 1_300_000),
    ];
    let mut missing: Vec<_> = wanted.iter().filter(|(name, _)| !files.has(name)).collect();
    // A release brings the code of the other two along.
    if !missing.is_empty() && module::is_ready(&RELEASE) {
        missing.retain(|(name, _)| ![&RELEASE.module, &RELEASE.cold].contains(name));
    }
    let missing = missing.iter();
    Ok(missing.fold((0, 0), |(count, sum), (_, size)| (count + 1, sum + size)))
}

/// The names of the stored files that this version of texe uses. Compiled code
/// has the name of its module first.
pub(crate) fn current_files() -> Result<BTreeSet<String>, TexeError> {
    let files = Files::new(&directory()?, &RELEASE.source);
    let mut current: BTreeSet<_> = RELEASE.files().into_iter().cloned().collect();
    for index in [&RELEASE.index, &RELEASE.set] {
        let Ok(bytes) = files.get(index, true) else {
            continue;
        };
        if let Some(index) = Index::new(&bytes) {
            let parts = (0..index.parts()).filter_map(|part| index.part(part));
            current.extend(parts.map(|part| hex::encode(part.sha256)));
        }
    }
    Ok(current)
}
