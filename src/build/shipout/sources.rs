//! The files of a paper, under the names that Shipout knows them by.
//!
//! A name is a path from the project's root. Files from elsewhere, such as the
//! declared input roots, get a name beside the main file.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use crate::TexeError;
use crate::build::{BuildContext, process};

/// Data next to a paper can be large. Shipout gets files above this size when
/// it asks for them, and all others with the paper.
const LARGE: u64 = 8 * 1024 * 1024;
/// How much it gets with the paper. The largest files wait until it asks.
const MOST_BYTES: u64 = 64 * 1024 * 1024;
/// Shipout knows fonts by the names inside of them, so it cannot ask for one.
const FONTS: [&str; 4] = ["otf", "ttf", "otc", "ttc"];
/// More files and folders than this are no paper.
const MOST_FILES: usize = 65_536;
/// Folders that never belong to a paper.
const SKIPPED: [&str; 2] = ["node_modules", "__pycache__"];

/// What is another one after every change of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Stamp {
    File {
        size: u64,
        modified: Option<SystemTime>,
        #[cfg(unix)]
        changed: (i64, i64),
        #[cfg(unix)]
        inode: u64,
        /// Another file in its place can have the size and time of the one before.
        #[cfg(not(unix))]
        created: Option<SystemTime>,
    },
    Bytes(Vec<u8>),
}

impl Stamp {
    pub(super) fn of(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        let data = fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
        Some(Self::File {
            size: data.len(),
            modified: data.modified().ok(),
            #[cfg(unix)]
            changed: (data.ctime(), data.ctime_nsec()),
            #[cfg(unix)]
            inode: data.ino(),
            #[cfg(not(unix))]
            created: data.created().ok(),
        })
    }
}

#[derive(Clone)]
pub(super) struct Source {
    /// Where the file is, unless texe has made it.
    pub(super) path: Option<PathBuf>,
    pub(super) stamp: Stamp,
    /// Whether Shipout only gets this when it asks for it.
    pub(super) on_demand: bool,
}

impl Source {
    pub(super) const fn new(path: Option<PathBuf>, stamp: Stamp) -> Self {
        Self {
            path,
            stamp,
            on_demand: false,
        }
    }

    const fn size(&self) -> u64 {
        match &self.stamp {
            Stamp::File { size, .. } => *size,
            Stamp::Bytes(_) => 0,
        }
    }

    pub(super) fn read(&self) -> Result<Vec<u8>, TexeError> {
        match (&self.stamp, &self.path) {
            (Stamp::Bytes(bytes), _) => Ok(bytes.clone()),
            (Stamp::File { .. }, path) => {
                let path = path.clone().unwrap_or_default();
                fs::read(&path).map_err(|source| TexeError::Io { path, source })
            }
        }
    }
}

pub(super) type Sources = BTreeMap<String, Source>;

/// Leave what is too much until Shipout asks for it, but not the main file.
fn put_off(sources: &mut Sources, main: &str) {
    let mut list: Vec<_> = sources.iter_mut().collect();
    list.sort_by_key(|(name, source)| (*name != main, source.size()));
    let mut sum = 0;
    for (name, source) in list {
        let end = name.rsplit('.').next().unwrap_or_default();
        let is_font = FONTS.iter().any(|font| end.eq_ignore_ascii_case(font));
        let is_large = source.size() > LARGE && !is_font;
        source.on_demand = name != main && (is_large || sum + source.size() > MOST_BYTES);
        if !source.on_demand {
            sum += source.size();
        }
    }
}

/// Whether a name says where a file is on a computer, as `/home/a.bib` and
/// `C:/a.bib` do.
fn is_absolute(name: &str) -> bool {
    match name.as_bytes() {
        [b'/', ..] => true,
        [drive, b':', b'/', ..] => drive.is_ascii_alphabetic(),
        _ => false,
    }
}

/// The path that a name in a directory leads to, unless it leaves the project.
pub(super) fn inside(directory: &str, name: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in directory.split('/').chain(name.split('/')) {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()?),
            _ => parts.push(part),
        }
    }
    (!is_absolute(name)).then(|| parts.join("/"))
}

/// A path as a name, or nothing if TeX cannot write it.
fn name(path: &Path) -> Option<String> {
    let parts = path.components().map(|part| match part {
        Component::Normal(part) => part.to_str(),
        _ => None,
    });
    Some(parts.collect::<Option<Vec<_>>>()?.join("/"))
}

/// The files below a directory with their paths from there.
struct Walk<'a> {
    /// Links must not lead out of these directories.
    within: Option<&'a [PathBuf]>,
    /// The directory of this moment and those above it.
    entered: Vec<PathBuf>,
    count: usize,
    files: Vec<(PathBuf, PathBuf)>,
}

impl Walk<'_> {
    fn allows(&self, path: &Path) -> bool {
        self.within.is_none_or(|roots| {
            let path = path.canonicalize();
            path.is_ok_and(|path| roots.iter().any(|root| path.starts_with(root)))
        })
    }

    fn enter(&mut self, directory: &Path, below: &Path) -> Result<(), TexeError> {
        let io = |source| TexeError::Io {
            path: directory.to_owned(),
            source,
        };
        let entries = match fs::read_dir(directory) {
            // What nobody can read is not of this paper.
            Err(error)
                if error.kind() == ErrorKind::PermissionDenied && !self.entered.is_empty() =>
            {
                return Ok(());
            }
            entries => entries.map_err(io)?,
        };
        // A link can lead back to a directory above it.
        let real = directory.canonicalize().map_err(io)?;
        if self.entered.contains(&real) {
            return Ok(());
        }
        self.entered.push(real);
        for entry in entries {
            let entry = entry.map_err(io)?;
            let (path, name) = (entry.path(), entry.file_name());
            let hidden = name.as_encoded_bytes().starts_with(b".");
            let kind = entry.file_type().map_err(io)?;
            if kind.is_symlink() && !self.allows(&path) {
                continue;
            }
            self.count += 1;
            if self.count > MOST_FILES {
                return Err(TexeError::Build(format!(
                    "the folder of this paper has more than {MOST_FILES} files; give the \
                     paper a folder of its own"
                )));
            }
            let below = below.join(&name);
            // Only a link has to be followed to know what is there.
            let (is_directory, is_file) = if kind.is_symlink() {
                (path.is_dir(), path.is_file())
            } else {
                (kind.is_dir(), kind.is_file())
            };
            if is_directory {
                if !hidden && !SKIPPED.iter().any(|skipped| name == *skipped) {
                    self.enter(&path, &below)?;
                }
            } else if is_file {
                self.files.push((path, below));
            }
        }
        self.entered.pop();
        Ok(())
    }
}

impl BuildContext<'_> {
    /// The directory of the main file as a name, or nothing if it is the root.
    pub(super) fn beside_entry(&self) -> String {
        let directory = self.manifest.project.entry.parent();
        directory.and_then(name).unwrap_or_default()
    }

    /// The name of the main file.
    pub(super) fn main_name(&self) -> String {
        let main = self.manifest.project.entry.to_string_lossy();
        main.replace('\\', "/")
    }

    /// Everything that Shipout can read, without the packages.
    pub(super) fn sources(&self) -> Result<Sources, TexeError> {
        let root = self.project_root;
        let allowed = if self.confined() {
            let mut allowed = process::source_read_roots(root, self.manifest)?;
            allowed.extend(root.canonicalize());
            Some(allowed)
        } else {
            None
        };
        let walk = |directory: &Path| {
            let mut walk = Walk {
                within: allowed.as_deref(),
                entered: Vec::new(),
                count: 0,
                files: Vec::new(),
            };
            walk.enter(directory, Path::new(""))?;
            walk.files.sort();
            Ok::<_, TexeError>(walk.files)
        };
        let artifact = self.manifest.project.entry.with_extension("pdf");
        let artifact = Path::new(artifact.file_name().unwrap_or_default());
        let synctex = artifact.with_extension("synctex.gz");
        let mut sources = Sources::new();
        for (path, below) in walk(root)? {
            // What the last build has made is no source.
            if below == artifact || below == synctex {
                continue;
            }
            if let (Some(name), Some(stamp)) = (name(&below), Stamp::of(&path)) {
                sources.insert(name, Source::new(Some(path), stamp));
            }
        }
        let beside = self.beside_entry();
        let beside = |name: &str| inside(&beside, name);
        for made in &self.manifest.project.generated {
            let bytes = made.content.clone().into_bytes();
            if let Some(name) = name(&made.path).and_then(|name| beside(&name)) {
                let source = Source::new(None, Stamp::Bytes(bytes));
                sources.entry(name).or_insert(source);
            }
        }
        // TeX finds a file below an input root by its name alone.
        let roots = self.manifest.inputs.roots.iter();
        for declared in roots.chain(&self.manifest.bibliography.roots) {
            for (path, below) in walk(&root.join(declared))? {
                let last = below.file_name().map(Path::new).and_then(name);
                for name in [name(&below), last].into_iter().flatten() {
                    if let (Some(name), Some(stamp)) = (beside(&name), Stamp::of(&path)) {
                        let source = Source::new(Some(path.clone()), stamp);
                        sources.entry(name).or_insert(source);
                    }
                }
            }
        }
        put_off(&mut sources, &self.main_name());
        Ok(sources)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_stays_in_the_project() {
        assert_eq!(inside("paper", "../a.tex").as_deref(), Some("a.tex"));
        assert_eq!(
            inside("paper", "./b//c.tex").as_deref(),
            Some("paper/b/c.tex")
        );
        assert_eq!(inside("paper", "../../a.tex"), None);
        assert_eq!(inside("", "/a.tex"), None);
        assert_eq!(inside("", "C:/a.tex"), None);
    }

    #[test]
    fn shipout_gets_the_small_files_with_the_paper() {
        const MIB: u64 = 1024 * 1024;
        let file = |size| {
            let stamp = Stamp::File {
                size,
                modified: None,
                #[cfg(unix)]
                changed: (0, 0),
                #[cfg(unix)]
                inode: 0,
                #[cfg(not(unix))]
                created: None,
            };
            Source::new(None, stamp)
        };
        let mut sources = Sources::from([
            ("main.tex".into(), file(9 * MIB)),
            ("font.OTF".into(), file(20 * MIB)),
            ("photo.png".into(), file(9 * MIB)),
        ]);
        for number in 0..10 {
            sources.insert(format!("data/{number}.csv"), file(7 * MIB));
        }
        put_off(&mut sources, "main.tex");
        let on_demand = |name: &str| sources[name].on_demand;
        assert!(!on_demand("main.tex"));
        assert!(on_demand("photo.png"));
        assert!(!on_demand("data/6.csv"));
        assert!(on_demand("data/7.csv"));
        assert!(on_demand("font.OTF"));
        sources.retain(|name, _| !name.starts_with("data/"));
        put_off(&mut sources, "main.tex");
        assert!(!sources["font.OTF"].on_demand);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_leads_nowhere_else_in_a_protected_build() {
        let place = tempfile::tempdir().unwrap();
        let root = place.path().canonicalize().unwrap();
        let (paper, other) = (root.join("paper"), root.join("other"));
        for directory in [&paper.join("parts"), &paper.join(".git"), &other] {
            fs::create_dir_all(directory).unwrap();
        }
        for file in [
            paper.join("main.tex"),
            paper.join("parts/a.tex"),
            paper.join(".git/b.tex"),
            other.join("secret.tex"),
        ] {
            fs::write(file, "x").unwrap();
        }
        std::os::unix::fs::symlink(&other, paper.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(&paper, paper.join("parts/again")).unwrap();
        std::os::unix::fs::symlink(paper.join("parts"), paper.join("same")).unwrap();
        std::os::unix::fs::symlink(paper.join("main.tex"), paper.join("copy.tex")).unwrap();
        let files = |within: Option<&[PathBuf]>| {
            let mut walk = Walk {
                within,
                entered: Vec::new(),
                count: 0,
                files: Vec::new(),
            };
            walk.enter(&paper, Path::new("")).unwrap();
            let mut names: Vec<_> = walk
                .files
                .iter()
                .filter_map(|(_, path)| name(path))
                .collect();
            names.sort();
            names
        };
        let within = [paper.clone()];
        assert_eq!(
            files(Some(&within)),
            ["copy.tex", "main.tex", "parts/a.tex", "same/a.tex"]
        );
        assert!(files(None).contains(&"elsewhere/secret.tex".to_string()));
    }
}
