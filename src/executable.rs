//! What texe derives from the bytes of a tool, once for each version of it.
//!
//! `texe watch` resolves its tools again for every edit, so that an update of
//! one of them takes effect. Hashing a compiler with an embedded format or
//! asking a tool for its version takes longer than the native engine needs for the edit,
//! and gives the same answer until somebody replaces the file.

use std::collections::HashMap;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
#[cfg(unix)]
use std::time::{Duration, SystemTime};

use crate::TexeError;

/// A clock need not tell two changes apart that are closer than this.
#[cfg(unix)]
const TICK: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 2000 });

type Answers = HashMap<(PathBuf, &'static str), (Vec<u64>, String)>;

static ANSWERS: Mutex<Option<Answers>> = Mutex::new(None);

/// What changes with every change of a file, unless the last one is so recent
/// that another one could look the same.
#[cfg(unix)]
fn version(data: &Metadata) -> Option<Vec<u64>> {
    use std::os::unix::fs::MetadataExt as _;
    let times = [
        data.mtime(),
        data.mtime_nsec(),
        data.ctime(),
        data.ctime_nsec(),
    ];
    let [seconds, nanoseconds] = [times[0], times[1]].max([times[2], times[3]]);
    let changed = SystemTime::UNIX_EPOCH
        + Duration::from_secs(u64::try_from(seconds).ok()?)
        + Duration::from_nanos(u64::try_from(nanoseconds).ok()?);
    settled(changed).then(|| {
        let mut version = vec![data.dev(), data.ino(), data.size()];
        version.extend(times.map(i64::cast_unsigned));
        version
    })
}

/// Other systems do not tell when the contents were put in place, so a file
/// with an old modification time could replace this one unnoticed.
#[cfg(not(unix))]
fn version(_: &Metadata) -> Option<Vec<u64>> {
    None
}

#[cfg(unix)]
fn settled(changed: SystemTime) -> bool {
    SystemTime::now()
        .duration_since(changed)
        .is_ok_and(|age| age >= TICK)
}

/// The answer to `question` about the tool at `path`. `ask` gives it if this
/// process has not asked yet or if the file has changed since.
pub(crate) fn remember(
    path: &Path,
    question: &'static str,
    ask: impl FnOnce() -> Result<String, TexeError>,
) -> Result<String, TexeError> {
    let look = || {
        let path = path.canonicalize().ok()?;
        let version = version(&path.metadata().ok()?)?;
        Some((path, version))
    };
    let Some((path, version)) = look() else {
        return ask();
    };
    let key = (path, question);
    if let Ok(answers) = ANSWERS.lock()
        && let Some((known, answer)) = answers.as_ref().and_then(|answers| answers.get(&key))
        && *known == version
    {
        return Ok(answer.clone());
    }
    let answer = ask()?;
    // The file may have been replaced while it was read.
    if look().is_some_and(|(_, now)| now == version)
        && let Ok(mut answers) = ANSWERS.lock()
    {
        answers
            .get_or_insert_default()
            .insert(key, (version, answer.clone()));
    }
    Ok(answer)
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::time::{Duration, SystemTime};

    use super::{TICK, remember, settled};

    #[test]
    fn a_tool_is_asked_once_for_each_version_and_question() {
        let scratch = tempfile::tempdir().unwrap();
        let tool = scratch.path().join("tool");
        let link = scratch.path().join("link");
        std::os::unix::fs::symlink(&tool, &link).unwrap();
        let asked = Cell::new(0);
        let ask = |path: &std::path::Path, question| {
            remember(path, question, || {
                asked.set(asked.get() + 1);
                Ok(fs::read_to_string(path).unwrap())
            })
            .unwrap()
        };
        fs::write(&tool, "one").unwrap();
        // A file that has just changed could change again unnoticed.
        assert_eq!([ask(&tool, "text"), ask(&tool, "text")], ["one", "one"]);
        assert_eq!(asked.get(), 2);
        let wait = || std::thread::sleep(TICK * 3 / 2);
        wait();
        for path in [&tool, &link, &tool] {
            assert_eq!(ask(path, "text"), "one");
        }
        assert_eq!(asked.get(), 3);
        ask(&tool, "other");
        assert_eq!(asked.get(), 4);
        // The same size and modification time, as an unpacked archive has.
        let time = fs::metadata(&tool).unwrap().modified().unwrap();
        fs::write(&tool, "two").unwrap();
        fs::File::options()
            .write(true)
            .open(&tool)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert_eq!(ask(&tool, "text"), "two");
        wait();
        assert_eq!([ask(&tool, "text"), ask(&tool, "text")], ["two", "two"]);
        assert_eq!(asked.get(), 6);
    }

    #[test]
    fn a_time_in_the_future_never_settles() {
        let now = SystemTime::now();
        assert!(settled(now - Duration::from_secs(10)));
        assert!(!settled(now) && !settled(now + Duration::from_secs(10)));
    }
}
