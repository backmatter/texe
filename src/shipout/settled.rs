//! Files that nobody waits for, because a disk can take longer than a whole build.
//! Such a file has a name that says so, and every reader checks it: a power failure
//! can have damaged it. Once it is on the disk, it gets its own name, and nothing
//! checks it again.

use std::path::Path;
use std::time::Duration;

/// Ends the name of a file that may not be on the disk yet.
pub(super) const UNSURE: &str = "unsure";

/// When the system has written a file to the disk by itself.
pub(super) const SETTLED: Duration = Duration::from_mins(1);

/// Give a sound file its own name if it is old enough. That takes no time by then.
pub(super) fn keep(unsure: &Path, path: &Path) -> bool {
    let modified = unsure.metadata().and_then(|data| data.modified()).ok();
    let age = modified.and_then(|time| time.elapsed().ok());
    age.is_some_and(|age| age > SETTLED) && name(unsure, path).is_ok()
}

fn name(unsure: &Path, path: &Path) -> std::io::Result<()> {
    // Windows only does this for a file that can be written.
    let file = std::fs::File::options().append(true).open(unsure)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(unsure, path)
}

/// Let a file look as if it had been there for long.
#[cfg(test)]
pub(super) fn age(path: &Path) {
    let file = std::fs::File::options().append(true).open(path).unwrap();
    let before = std::time::SystemTime::now() - 2 * SETTLED;
    file.set_modified(before).unwrap();
}
