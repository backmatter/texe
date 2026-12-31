//! What Shipout asks for that is neither in the paper nor in its package set.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use super::sources::{Source, Sources, Stamp, inside};
use crate::TexeError;
use crate::build::auxiliary::files_below;
use crate::build::format::pdftex_map;

/// The font map, under the name that TeX has for it.
const FONT_MAP: &str = "pdftex.map";

/// The files of the locked packages by their names.
pub(super) struct Packages {
    files: HashMap<String, Vec<PathBuf>>,
    font_map: Option<Vec<u8>>,
}

impl Packages {
    pub(super) fn read(texmf: &Path, font_maps: &[String]) -> Result<Self, TexeError> {
        let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
        if texmf.is_dir() {
            for file in files_below(texmf, |_, kind| !kind.is_dir())? {
                if let Some(name) = file.file_name().and_then(|name| name.to_str()) {
                    files.entry(name.to_owned()).or_default().push(file);
                }
            }
        }
        // If a name is there twice, the variants are in deeper directories.
        for same in files.values_mut() {
            same.sort_by_key(|file| (file.as_os_str().len(), file.clone()));
        }
        let font_map = (!font_maps.is_empty()).then(|| pdftex_map(texmf, &[], font_maps));
        Ok(Self {
            files,
            font_map: font_map.transpose()?,
        })
    }

    /// Shipout takes these files before those of its package set.
    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    fn find(&self, name: &str) -> Option<&PathBuf> {
        let last = name.rsplit('/').next()?;
        let mut same = self.files.get(last)?.iter();
        same.find(|file| file.ends_with(name))
    }
}

/// The answers for one session, which asks for every name only once.
pub(super) struct Answers {
    pub(super) packages: Packages,
    /// The directory of the main file, as a path and as a name.
    pub(super) directory: PathBuf,
    pub(super) beside: String,
    /// The name of the main file without its end.
    pub(super) job: String,
    /// Whether the paper may read other files of this computer.
    pub(super) confined: bool,
    /// Files of the paper that Shipout only gets when it asks for them.
    pub(super) on_demand: Mutex<BTreeMap<String, PathBuf>>,
    /// The files that the session has got, except those of packages.
    pub(super) given: Mutex<BTreeMap<PathBuf, Option<Stamp>>>,
    /// What nobody has.
    pub(super) missing: Mutex<BTreeSet<String>>,
    /// Why Shipout did not get a file that it asked for.
    pub(super) unreadable: Mutex<Option<TexeError>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Answers {
    pub(super) fn find(&self, name: &str) -> Option<Vec<u8>> {
        if name == FONT_MAP {
            return self.packages.font_map.clone();
        }
        if let Some(path) = self.own(name) {
            let stamp = Stamp::of(&path);
            return match std::fs::read(&path) {
                Ok(bytes) => {
                    lock(&self.given).insert(path, stamp);
                    Some(bytes)
                }
                Err(source) => {
                    *lock(&self.unreadable) = Some(TexeError::Io { path, source });
                    None
                }
            };
        }
        let found = self.packages.find(name);
        let bytes = found.and_then(|file| std::fs::read(file).ok());
        if bytes.is_none() && !self.is_of_job(name) {
            lock(&self.missing).insert(name.to_owned());
        }
        bytes
    }

    /// Whether TeX looks for what an earlier pass has written, such as `main.aux`.
    fn is_of_job(&self, name: &str) -> bool {
        let end = name.strip_prefix(&*self.job);
        end.is_some_and(|end| end.starts_with('.')) && !super::is_package_file(name)
    }

    /// Whether a name leads out of the project, to where this paper may read.
    fn leaves(&self, name: &str) -> bool {
        !self.confined && inside(&self.beside, name).is_none()
    }

    /// A file that Shipout has not got with the paper, or one from beside the
    /// project.
    pub(super) fn own(&self, name: &str) -> Option<PathBuf> {
        let files = lock(&self.on_demand);
        let known = |directory: &str| {
            let path = inside(directory, name)?;
            let found = files.get(&path).cloned();
            // Shipout does not mind the case of the last part either.
            found.or_else(|| {
                let start = path.rfind('/').map_or(0, |at| at + 1);
                let (directory, last) = path.split_at(start);
                let mut same = files.iter().filter(|(path, _)| {
                    let rest = path.strip_prefix(directory);
                    rest.is_some_and(|rest| rest.eq_ignore_ascii_case(last))
                });
                same.next().map(|(_, path)| path.clone())
            })
        };
        if let Some(path) = known(&self.beside).or_else(|| known("")) {
            return Some(path);
        }
        let path = self.leaves(name).then(|| self.directory.join(name))?;
        path.is_file().then_some(path)
    }

    pub(super) fn put_off(&self, name: &str, source: &Source) {
        if let Some(path) = source.path.clone() {
            lock(&self.on_demand).insert(name.to_owned(), path);
        }
    }

    pub(super) fn set_on_demand(&self, sources: &Sources) {
        lock(&self.on_demand).clear();
        for (name, source) in sources.iter().filter(|(_, source)| source.on_demand) {
            self.put_off(name, source);
        }
    }

    /// Whether the session would get another answer now.
    pub(super) fn are_old(&self) -> bool {
        let given = lock(&self.given);
        given.iter().any(|(path, stamp)| Stamp::of(path) != *stamp)
            || lock(&self.missing)
                .iter()
                .any(|name| self.own(name).is_some())
    }

    /// Whether the session has looked for files beside the project.
    pub(super) fn are_from_elsewhere(&self) -> bool {
        let own = lock(&self.on_demand);
        let is_own = |path| own.values().any(|one| one == path);
        lock(&self.given).keys().any(|path| !is_own(path))
            || lock(&self.missing).iter().any(|name| self.leaves(name))
    }

    pub(super) fn unreadable(&self) -> Option<TexeError> {
        lock(&self.unreadable).take()
    }

    pub(super) fn missing(&self) -> BTreeSet<String> {
        lock(&self.missing).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn answers(root: &Path, confined: bool) -> Answers {
        Answers {
            packages: Packages::read(&root.join("texmf"), &["a.map".into()]).unwrap(),
            directory: root.join("project/paper"),
            beside: "paper".into(),
            job: "main".into(),
            confined,
            on_demand: Mutex::default(),
            given: Mutex::default(),
            missing: Mutex::default(),
            unreadable: Mutex::default(),
        }
    }

    #[test]
    fn an_answer_comes_from_the_packages_or_from_beside_the_project() {
        let place = tempfile::tempdir().unwrap();
        let root = place.path();
        write(&root.join("texmf/tex/latex/a/a.sty"), "a");
        write(&root.join("texmf/tex/latex/a/old/a.sty"), "old");
        write(&root.join("texmf/fonts/map/dvips/a/a.map"), "A A <a.pfb\n");
        write(&root.join("shared.bib"), "shared");
        std::fs::create_dir_all(root.join("project/paper")).unwrap();
        let open = answers(root, false);
        assert_eq!(open.find("a.sty").unwrap(), b"a");
        assert_eq!(open.find("old/a.sty").unwrap(), b"old");
        let map = String::from_utf8(open.find(FONT_MAP).unwrap()).unwrap();
        assert!(map.contains("\nA A <a.pfb\n"));
        assert_eq!(open.find("../../shared.bib").unwrap(), b"shared");
        assert!(!open.are_old());
        write(&root.join("shared.bib"), "more of it");
        assert!(open.are_old());
        assert!(open.are_from_elsewhere());
        assert_eq!(open.find("main.aux"), None);
        assert_eq!(open.find("none.sty"), None);
        assert_eq!(open.missing().into_iter().collect::<Vec<_>>(), ["none.sty"]);
        let later = answers(root, false);
        assert_eq!(later.find("../../later.bib"), None);
        assert!(!later.are_old());
        // A build that looked for it cannot say later that nothing has changed.
        assert!(later.are_from_elsewhere());
        write(&root.join("later.bib"), "now it is there");
        assert!(later.are_old());

        let confined = answers(root, true);
        assert_eq!(confined.find("../../shared.bib"), None);
        let absolute = root.join("shared.bib");
        assert_eq!(confined.find(absolute.to_str().unwrap()), None);
        assert!(!confined.are_from_elsewhere());
    }

    #[test]
    fn a_file_of_the_paper_comes_when_shipout_asks_for_it() {
        let place = tempfile::tempdir().unwrap();
        let path = place.path().join("project/paper/plots/One.png");
        write(&path, "picture");
        write(&place.path().join("texmf/fonts/map/dvips/a/a.map"), "");
        let mut source = Source::new(Some(path.clone()), Stamp::of(&path).unwrap());
        source.on_demand = true;
        let answers = answers(place.path(), true);
        answers.set_on_demand(&Sources::from([("paper/plots/One.png".into(), source)]));
        for name in ["plots/One.png", "plots/one.PNG", "paper/plots/One.png"] {
            assert_eq!(answers.find(name).unwrap(), b"picture");
        }
        assert_eq!(answers.find("Plots/One.png"), None);
        assert!(!answers.are_from_elsewhere());
        assert!(answers.unreadable().is_none());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(answers.find("plots/One.png"), None);
        assert!(matches!(answers.unreadable(), Some(TexeError::Io { .. })));
    }
}
