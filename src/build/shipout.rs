//! Building with Shipout.
//!
//! Shipout runs the passes, bibliographies and indexes of a paper by itself, and
//! has most packages and fonts. It asks for each other file by its name. The
//! answer is a file of a locked package, or nothing. Then pqty looks for the
//! package that has the file, and the paper gets another build. Only Biber is a
//! program of its own, which texe runs between two builds.
//!
//! `texe watch` keeps the session, which only builds again what an edit changes.
//! What a session leaves in `.texe` makes the next one begin faster.

mod packages;
mod source_map;
mod sources;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::TexeError;
use crate::build::auxiliary::{self, ProcessorState};
use crate::build::bibliography::{self, BibliographyContext};
use crate::build::errors::has_no_pages;
use crate::build::fidelity::RegistryMisses;
use crate::build::filesystem::job_stem;
use crate::build::generated;
use crate::build::process::{self, is_protected_build};
use crate::build::{
    BuildContext, BuildState, MAX_CONVERGENCE_ROUNDS, Made, not_converged, synctex,
};
use crate::compiler_sandbox;
use crate::config::ProjectManifest;
use crate::diagnostics::{self, Diagnostic, Failure, Severity};
use crate::package::{Convergence, PackageEnvironment, ReconcileRequest};
use crate::progress::PhaseKind;
use crate::shipout::{Output, Request, Session, auxiliary_file};
use crate::toolchain::{ensure_bundled_biber, registry_may_have};
use packages::{Answers, Packages};
use sources::{Source, Sources, Stamp};

/// What a session leaves for the next one.
const STATE_NAME: &str = "shipout-state";
/// A bibliography can change which entries it needs, but not for ever.
const MOST_BIBER_RUNS: usize = 4;
/// What a file that a package needs can end in. The registry of pqty has nothing
/// else, and TeX asks for many more names that nobody has.
const PACKAGE_FILES: [&str; 8] = ["sty", "cls", "bst", "bbx", "cbx", "lbx", "clo", "def"];

fn is_package_file(name: &str) -> bool {
    let end = Path::new(name).extension().and_then(|end| end.to_str());
    end.is_some_and(|end| PACKAGE_FILES.contains(&end))
}

/// The session of the last build.
static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
/// A session with more memory than this costs more than a new one.
const MOST_MEMORY: usize = 512 * 1024 * 1024;

/// Give back the memory of the last build. The next one begins with what it has
/// left on the disk.
pub(crate) fn forget_session() {
    *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) = None;
    PREPARED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    crate::shipout::unload();
}

/// What the last complete build of each paper has established about its
/// packages, with the paper of the last one at the end.
static PREPARED: Mutex<Vec<PreparedBuild>> = Mutex::new(Vec::new());
/// Nobody goes back and forth between more papers than this.
const MOST_PREPARED: usize = 16;

struct Running {
    key: String,
    session: Session,
    answers: Arc<Answers>,
    /// The files that the session has.
    given: BTreeMap<String, Stamp>,
}

/// An edit goes straight to the session while `texe.toml`, `texe.lock` and
/// Shipout are the same: the session says itself if it lacks a file.
#[derive(Clone)]
struct PreparedBuild {
    /// Another project can have the same lock, and other files in its tree.
    project_root: PathBuf,
    manifest: ProjectManifest,
    toolchain_fingerprint: String,
    environment: PackageEnvironment,
    /// The tree with those packages, which papers on a server share.
    texmf: PathBuf,
    has_packages: bool,
    project_lock: Vec<u8>,
}

/// The files of the paper at one moment.
pub(super) struct Seen {
    sources: Sources,
    /// Another one after every change of a file.
    pub(super) stamp: String,
}

/// What a finished build has made.
pub(super) struct Built {
    pub(super) artifact: PathBuf,
    pub(super) diagnostics: Vec<Diagnostic>,
}

/// Why a paper failed that may not look for more packages. Another build could
/// find the files, if the paper really misses some.
fn lacks_packages(mut failure: Box<Failure>, names: &BTreeSet<String>) -> TexeError {
    if !failure.diagnostics.iter().any(Diagnostic::is_missing_file) {
        return TexeError::Diagnostic(failure);
    }
    failure.lack_of_the_lock();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    TexeError::LockIncomplete {
        message: format!(
            "the document asks for files that texe.lock does not contain, and this build must \
             not change the lock: {}",
            names.join(", ")
        ),
        paper: Some(failure),
    }
}

/// The rest of the paper is right without Biber, so there is a PDF.
fn without_biber(mut found: Vec<Diagnostic>) -> Vec<Diagnostic> {
    // The package only knows that somebody should run it.
    found.retain(|one| !one.message.contains("run Biber"));
    let message = "the bibliography is not up to date: it needs Biber, and a protected build \
                   only runs programs on Linux x86-64";
    let warning = Diagnostic::warning("bibliography-not-made", message);
    let help = "load biblatex with `backend=bibtex`, or build without `--protected` if you \
                trust this paper";
    found.insert(0, warning.help(help));
    found
}

enum Settled {
    Built(Built),
    /// The names that nobody has looked for yet.
    Lacks(BTreeSet<String>),
}

/// How a build is going on.
struct Course<'a> {
    environment: &'a PackageEnvironment,
    misses: &'a RegistryMisses,
    frozen: bool,
    bibliography: &'a mut ProcessorState,
    passes: &'a mut usize,
}

impl BuildContext<'_> {
    pub(super) fn confined(&self) -> bool {
        is_protected_build(self.project_root, &self.build_root)
    }

    /// Build, and add the packages that the paper turns out to need.
    pub(super) fn build_with_shipout(
        &self,
        state: &mut BuildState,
        frozen: bool,
    ) -> Result<Built, TexeError> {
        for _ in 0..=MAX_CONVERGENCE_ROUNDS {
            let settled = self.settle(&mut Course {
                environment: &state.environment,
                misses: &state.languages.registry_misses,
                frozen,
                bibliography: &mut state.bibliography,
                passes: &mut state.engine_passes,
            })?;
            let names = match settled {
                Settled::Built(built) => return Ok(built),
                Settled::Lacks(names) => names,
            };
            match self.lock_missing(state, &names) {
                Ok(Convergence::Changed) => {
                    state.next_convergence_round()?;
                    self.refresh_environment(state)?;
                }
                Ok(Convergence::Stable) => {}
                // Without a network, or without the permission to use it.
                Err(
                    error @ TexeError::Packages {
                        network, forbidden, ..
                    },
                ) if network || forbidden => return self.settle_offline(state, error),
                Err(error) => return Err(error),
            }
        }
        Err(not_converged())
    }

    /// Nobody could be asked for more packages. Most papers only look whether
    /// there is such a file, and what they have makes their PDF.
    fn settle_offline(
        &self,
        state: &mut BuildState,
        unreachable: TexeError,
    ) -> Result<Built, TexeError> {
        let settled = self.settle(&mut Course {
            environment: &state.environment,
            misses: &state.languages.registry_misses,
            frozen: true,
            bibliography: &mut state.bibliography,
            passes: &mut state.engine_passes,
        });
        match settled {
            Ok(Settled::Built(built)) => Ok(built),
            Ok(Settled::Lacks(_)) | Err(TexeError::LockIncomplete { .. }) => Err(unreachable),
            Err(error) => Err(error),
        }
    }

    /// Build an edited version without a look at the packages. Without an
    /// answer, the paper needs the whole way.
    pub(super) fn build_edit(
        &self,
        project_lock: Option<&[u8]>,
    ) -> Result<Option<Made>, TexeError> {
        let prepared = PREPARED.lock().unwrap_or_else(PoisonError::into_inner);
        let mut papers = prepared.iter();
        let own = papers.find(|prepared| prepared.project_root == self.project_root);
        let own = own.cloned();
        drop(prepared);
        let Some(prepared) = own.filter(|prepared| {
            project_lock == Some(&*prepared.project_lock)
                && prepared.manifest == *self.manifest
                && prepared.toolchain_fingerprint == self.toolchain.identity.fingerprint
                // `texe clean` takes the packages away.
                && prepared.has_packages == super::has_packages(&prepared.texmf)
        }) else {
            return Ok(None);
        };
        self.texmf.borrow_mut().clone_from(&prepared.texmf);
        let misses = RegistryMisses::read(
            &self.registry_misses_path,
            &super::locked_registry(&self.lock),
        );
        let key = auxiliary::cache_key(
            self.manifest,
            self.toolchain,
            &prepared.environment.fingerprint,
        )?;
        let cache = auxiliary::read(&self.auxiliary_cache_path, &key);
        let mut bibliography = ProcessorState::from_cache(cache.bibliography);
        let mut passes = 0;
        let settled = self.settle(&mut Course {
            environment: &prepared.environment,
            misses: &misses,
            frozen: false,
            bibliography: &mut bibliography,
            passes: &mut passes,
        })?;
        let Settled::Built(built) = settled else {
            return Ok(None);
        };
        let bibliography_runs = bibliography.runs();
        let auxiliary_cache = (bibliography_runs > 0).then(|| {
            let entries = bibliography.cache_entries();
            auxiliary::AuxiliaryCache::from_entries(&key, entries, cache.index)
        });
        Ok(Some(Made {
            artifact: built.artifact,
            diagnostics: built.diagnostics,
            wrong_output: Vec::new(),
            environment: prepared.environment,
            project_lock: prepared.project_lock,
            auxiliary_cache,
            engine_passes: passes,
            convergence_rounds: 0,
            bibliography_runs,
            index_runs: 0,
        }))
    }

    /// Remember what a complete build has established.
    pub(super) fn record_prepared_build(
        &self,
        environment: &PackageEnvironment,
        project_lock: &[u8],
    ) {
        let mut prepared = PREPARED.lock().unwrap_or_else(PoisonError::into_inner);
        prepared.retain(|prepared| prepared.project_root != self.project_root);
        if prepared.len() == MOST_PREPARED {
            prepared.remove(0);
        }
        prepared.push(PreparedBuild {
            project_root: self.project_root.to_owned(),
            manifest: self.manifest.clone(),
            toolchain_fingerprint: self.toolchain.identity.fingerprint.clone(),
            environment: environment.clone(),
            texmf: self.texmf(),
            has_packages: super::has_packages(&self.texmf()),
            project_lock: project_lock.to_vec(),
        });
    }

    /// Build with the packages that are there, until the bibliography settles.
    fn settle(&self, course: &mut Course<'_>) -> Result<Settled, TexeError> {
        let stem = job_stem(&self.manifest.project.entry)?;
        let mut rounds = 0;
        loop {
            rounds += 1;
            let (mut found, missing) =
                self.progress
                    .phase(PhaseKind::EngineFinal, "compiling with Shipout", || {
                        self.compile(&stem, course)
                    })?;
            let misses = course.misses;
            let mut unknown: BTreeSet<_> = missing.difference(&misses.files).cloned().collect();
            unknown
                .retain(|name| is_package_file(name) || registry_may_have(&misses.registry, name));
            if !course.frozen && !unknown.is_empty() {
                return Ok(Settled::Lacks(unknown));
            }
            let log = self.output_dir.join(format!("{stem}.log"));
            let has_failed = found.iter().any(|one| one.severity == Severity::Error);
            if has_failed {
                // Biber has not run yet, so nobody knows about the citations.
                let bibliography = self.output_dir.join(format!("{stem}.bbl"));
                if self.asks_for_biber(&stem) && !bibliography.is_file() {
                    found.retain(|one| one.code != "undefined-citation");
                }
                let details = generated::log_local(&log).unwrap_or_default();
                return Err(match self.failure(found, Some(&log), details) {
                    TexeError::Diagnostic(failure) if !unknown.is_empty() => {
                        lacks_packages(failure, &unknown)
                    }
                    other => other,
                });
            }
            if rounds <= MOST_BIBER_RUNS && self.run_biber(&stem, course.bibliography)? {
                continue;
            }
            if self.lacks_biber(&stem) {
                found = without_biber(found);
            }
            let artifact = self.output_dir.join(format!("{stem}.pdf"));
            if has_no_pages(&found) || !artifact.is_file() {
                return Err(self.no_pages(&log, &found));
            }
            return Ok(Settled::Built(Built {
                artifact,
                diagnostics: found,
            }));
        }
    }

    /// Build this version once, and leave what comes out in the output
    /// directory. Returns the diagnostics and the names that nobody has.
    fn compile(
        &self,
        stem: &str,
        course: &mut Course<'_>,
    ) -> Result<(Vec<Diagnostic>, BTreeSet<String>), TexeError> {
        let mut sources = self.seen()?.sources.clone();
        self.add_bibliography(&mut sources, stem);
        let main = self.main_name();
        let key = [
            &*self.project_root.to_string_lossy(),
            &main,
            &self.toolchain.identity.fingerprint,
            &course.environment.fingerprint,
            // What a session may read.
            if self.confined() { "confined" } else { "" },
        ]
        .join("\n");
        let mut slot = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        // A session that fails is gone, so it leaves its place first.
        let running = slot.take().filter(|running| {
            running.answers.set_on_demand(&sources);
            running.key == key && !running.answers.are_old()
        });
        let mut running = match running {
            Some(running) => running,
            None => self.begin(key, stem, &sources, course.environment)?,
        };
        let mut changed = Vec::new();
        let mut now = BTreeMap::new();
        for (name, source) in &sources {
            if source.on_demand {
                continue;
            }
            if running.given.get(name) != Some(&source.stamp) {
                match source.read() {
                    Ok(bytes) => changed.push((name.clone(), bytes)),
                    Err(error) if *name == main => return Err(error),
                    // This only matters if the paper needs the file.
                    Err(_) => {
                        running.answers.put_off(name, source);
                        continue;
                    }
                }
            }
            now.insert(name.clone(), source.stamp.clone());
        }
        let gone = running.given.keys().filter(|name| !now.contains_key(*name));
        let removed = gone.cloned().collect();
        let answers = running.answers.clone();
        // Only a protected build has a document that nobody here has written.
        let limit = self.confined().then(compiler_sandbox::compiler_timeout);
        let limit = limit.transpose()?.map(Duration::from_secs);
        let mode = self.manifest.toolchain.engine_mode.as_deref();
        let output = running.session.build(Request {
            main: &main,
            engine: mode.unwrap_or("auto"),
            time: self.timestamp.effective,
            presentation: self.presentation,
            source_map: self.source_map,
            changed,
            removed,
            find: Arc::new(move |name| answers.find(name)),
            offline: self.toolchain.offline,
            limit,
        });
        let output = match output {
            Ok(output) => output,
            Err(error) => {
                // What the last session has kept may be the reason, and the next
                // build works without it. It is not if somebody has stopped this.
                if !process::is_stopped() {
                    let _ = generated::remove(self.project_root, &self.state_file());
                }
                return Err(error);
            }
        };
        if let Some(error) = running.answers.unreadable() {
            return Err(error);
        }
        running.given = now;
        let missing = running.answers.missing();
        let paths = running.answers.clone();
        self.has_read_elsewhere.set(paths.are_from_elsewhere());
        *slot = (output.memory <= MOST_MEMORY).then_some(running);
        drop(slot);

        *course.passes += output.passes;
        self.write_state(stem, &output.state)?;
        self.write_made(stem, &output, &sources, &paths)?;
        Ok((self.for_people(output.diagnostics, &sources), missing))
    }

    /// Leave the PDF, and what belongs to it, for the publication.
    fn write_made(
        &self,
        stem: &str,
        output: &Output,
        sources: &Sources,
        paths: &Answers,
    ) -> Result<(), TexeError> {
        let synctex = synctex::with_paths(&output.synctex, |name| {
            let path = sources.get(name).and_then(|source| source.path.clone());
            let path = path.or_else(|| paths.own(name))?;
            Some(process::engine_path(&path).to_string_lossy().into_owned())
        });
        let synctex = synctex.unwrap_or_default();
        let source_map = source_map::with_names(&output.source_map, |name| {
            let named = self.name_in_project(name, sources);
            (named != name).then_some(named)
        });
        // The PDF is right without it, and a jump then says that there is none.
        let source_map = source_map.unwrap_or_default();
        for (end, bytes) in [
            ("pdf", &output.pdf),
            ("log", &output.log),
            ("synctex.gz", &synctex),
            ("presentation.json", &output.presentation),
            ("source-map.json.gz", &source_map),
        ] {
            let path = self.output_dir.join(format!("{stem}.{end}"));
            if bytes.is_empty() {
                generated::remove(self.project_root, &path)?;
            } else {
                generated::write(self.project_root, &path, bytes)?;
            }
        }
        Ok(())
    }

    /// The path from the project of a file that Shipout may know by another name, as
    /// one below an input root.
    fn name_in_project(&self, name: &str, sources: &Sources) -> String {
        let path = sources.get(name).and_then(|source| source.path.as_deref());
        let path = path.and_then(|path| path.strip_prefix(self.project_root).ok());
        path.map_or_else(
            || name.to_owned(),
            |path| path.to_string_lossy().replace('\\', "/"),
        )
    }

    /// Name the files as the project does, and say what texe knows of its own.
    fn for_people(&self, mut found: Vec<Diagnostic>, sources: &Sources) -> Vec<Diagnostic> {
        diagnostics::rename_files(&mut found, |name| self.name_in_project(name, sources));
        for one in &mut found {
            if one.code == "font-not-found" {
                one.help = Some(
                    "check its name, or put the font file next to the main file: Shipout does \
                     not use the fonts of this computer"
                        .to_string(),
                );
            }
        }
        found
    }

    fn begin(
        &self,
        key: String,
        stem: &str,
        sources: &Sources,
        environment: &PackageEnvironment,
    ) -> Result<Running, TexeError> {
        let shipout = crate::shipout::load(self.toolchain.offline)?;
        let beside = self.beside_entry();
        let answers = Answers {
            packages: Packages::read(&self.texmf(), &environment.font_maps)?,
            directory: self.project_root.join(&beside),
            beside,
            job: stem.to_owned(),
            confined: self.confined(),
            on_demand: Mutex::default(),
            given: Mutex::default(),
            missing: Mutex::default(),
            unreadable: Mutex::default(),
        };
        answers.set_on_demand(sources);
        let state = generated::read_local(&self.state_file(), generated::MAX_ARTIFACT);
        Ok(Running {
            key,
            session: Session::start(shipout, &state.unwrap_or_default())?,
            answers: Arc::new(answers),
            given: BTreeMap::new(),
        })
    }

    fn state_file(&self) -> PathBuf {
        self.build_root.join(STATE_NAME)
    }

    /// Keep what the next session needs, and the control file for Biber.
    fn write_state(&self, stem: &str, state: &[u8]) -> Result<(), TexeError> {
        if state.is_empty() {
            return Ok(());
        }
        generated::write(self.project_root, &self.state_file(), state)?;
        let path = self.output_dir.join(format!("{stem}.bcf"));
        match auxiliary_file(state, &format!("{stem}.bcf")) {
            Some(control) => generated::write(self.project_root, &path, control),
            None => generated::remove(self.project_root, &path),
        }
    }

    /// Give the paper the bibliography that Biber has made for it.
    fn add_bibliography(&self, sources: &mut Sources, stem: &str) {
        let file = |end: &str| self.output_dir.join(format!("{stem}.{end}"));
        if !file("bcf").is_file() {
            return;
        }
        if let Ok(bytes) = generated::read_local(&file("bbl"), generated::MAX_ARTIFACT)
            && let Some(name) = sources::inside(&self.beside_entry(), &format!("{stem}.bbl"))
        {
            let stamp = Stamp::Bytes(bytes);
            sources.insert(name, Source::new(None, stamp));
        }
    }

    /// Whether TeX has written a control file for Biber.
    fn asks_for_biber(&self, stem: &str) -> bool {
        let log = self.output_dir.join(format!("{stem}.log"));
        let log = generated::log_local(&log).unwrap_or_default();
        log.contains(&format!("{stem}.bcf"))
    }

    /// Whether the paper needs Biber, which this build may not run.
    fn lacks_biber(&self, stem: &str) -> bool {
        self.confined() && !compiler_sandbox::IS_SUPPORTED && self.asks_for_biber(stem)
    }

    /// Run Biber if the paper asks for it. Shipout makes all other
    /// bibliographies itself. Returns whether there is another one now.
    fn run_biber(&self, stem: &str, state: &mut ProcessorState) -> Result<bool, TexeError> {
        let file = |end: &str| self.output_dir.join(format!("{stem}.{end}"));
        // A control file can also be there from an earlier version of the paper.
        if !file("bcf").is_file() || !self.asks_for_biber(stem) {
            return Ok(false);
        }
        if self.lacks_biber(stem) {
            // The program is all that a later build could need of this one.
            if self.only_fetches {
                ensure_bundled_biber(self.toolchain.verification, self.toolchain.offline)?;
            }
            return Ok(false);
        }
        let read = || generated::read_local(&file("bbl"), generated::MAX_ARTIFACT).ok();
        let before = read();
        let context = BibliographyContext {
            project_root: self.project_root,
            manifest: self.manifest,
            toolchain: self.toolchain,
            texmf: &self.texmf(),
            output_dir: &self.output_dir,
            recorder_path: &file("fls"),
            progress: &self.progress,
            only_biber: true,
        };
        bibliography::process_pending(&context, state)?;
        Ok(read() != before)
    }

    /// Lock the packages that have these files. If nobody has them, no later
    /// build asks for them again.
    fn lock_missing(
        &self,
        state: &mut BuildState,
        names: &BTreeSet<String>,
    ) -> Result<Convergence, TexeError> {
        let registry = &state.languages.registry_misses.registry;
        let in_registry: BTreeSet<_> = names
            .iter()
            .filter(|name| registry_may_have(registry, name))
            .cloned()
            .collect();
        let found = if in_registry.is_empty() {
            Convergence::Stable
        } else {
            let label = "looking for more packages";
            self.progress.phase(PhaseKind::Package, label, || {
                let request = ReconcileRequest {
                    project_root: self.project_root,
                    manifest: self.manifest,
                    toolchain: self.toolchain,
                    lock: &self.lock,
                    trace: &self.build_root.join("missing.trace.json"),
                    frozen: false,
                    progress: &self.progress,
                };
                self.tools.require_known(&request, &in_registry)
            })?
        };
        if found == Convergence::Changed {
            return Ok(found);
        }
        let packages = names.iter().filter(|name| is_package_file(name));
        let packages: Vec<_> = packages.cloned().collect();
        if !packages.is_empty() && self.add_registry_packages(state, &packages)? {
            return Ok(Convergence::Changed);
        }
        let misses = &mut state.languages.registry_misses;
        misses.files.extend(names.iter().cloned());
        misses.write(self.project_root, &self.registry_misses_path)?;
        Ok(Convergence::Stable)
    }

    /// The files of the paper when this build began. It is of this version, so
    /// it only looks once.
    pub(super) fn seen(&self) -> Result<&Seen, TexeError> {
        if let Some(seen) = self.seen.get() {
            return Ok(seen);
        }
        let seen = self.look_at_sources()?;
        Ok(self.seen.get_or_init(|| seen))
    }

    /// The files of the paper now. The stamp covers every file that Shipout could
    /// read: pqty only finds those that a paper names in the usual ways, and TeX
    /// tells of no other.
    pub(super) fn look_at_sources(&self) -> Result<Seen, TexeError> {
        let sources = self.sources()?;
        let mut hasher = Sha256::new();
        for (name, source) in &sources {
            // Texe writes this itself, and compares all of it.
            if name != crate::lockfile::LOCK_NAME {
                hasher.update(format!("{name}\0{:?}\0", source.stamp));
            }
        }
        let stamp = hex::encode(hasher.finalize());
        Ok(Seen { sources, stamp })
    }
}

#[cfg(test)]
mod tests {
    use super::{Diagnostic, without_biber};

    #[test]
    fn a_paper_without_biber_says_what_to_do() {
        let found = vec![
            Diagnostic::warning("latex-warning", "Please (re)run Biber on the file main"),
            Diagnostic::warning("undefined-citation", "there is no entry `a`"),
        ];
        let codes: Vec<_> = without_biber(found)
            .into_iter()
            .map(|one| one.code)
            .collect();
        assert_eq!(codes, ["bibliography-not-made", "undefined-citation"]);
    }
}
