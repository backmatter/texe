//! The parts of the packages and fonts, which all sessions of this process share.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use super::Files;
use crate::TexeError;

/// How many parts come at the same time.
const DOWNLOADS: usize = 8;
/// How many bytes stay in memory for files that are read again.
const KEPT: usize = 64 * 1024 * 1024;

pub(super) type Part = Result<Arc<Vec<u8>>, TexeError>;

pub(super) struct Parts {
    files: Arc<Files>,
    kept: Arc<Mutex<Kept>>,
    /// Threads that get parts until this is gone. They stay for the next paper:
    /// every new one would keep memory of its own.
    queue: OnceLock<Sender<Job>>,
}

#[derive(Default)]
struct Kept {
    parts: HashMap<String, Arc<Vec<u8>>>,
    size: usize,
}

struct Job {
    sha256: String,
    offline: bool,
    done: Sender<Part>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Kept {
    fn keep(&mut self, sha256: String, bytes: &Arc<Vec<u8>>) {
        if self.size + bytes.len() > KEPT {
            self.parts.clear();
            self.size = 0;
        }
        if self.parts.insert(sha256, bytes.clone()).is_none() {
            self.size += bytes.len();
        }
    }
}

impl Parts {
    pub(super) fn new(files: Files) -> Self {
        Self {
            files: Arc::new(files),
            kept: Arc::default(),
            queue: OnceLock::new(),
        }
    }

    /// A part that is in memory.
    pub(super) fn kept(&self, sha256: &str) -> Option<Arc<Vec<u8>>> {
        lock(&self.kept).parts.get(sha256).cloned()
    }

    /// Begin to get a part.
    pub(super) fn begin(&self, sha256: &str, offline: bool) -> Receiver<Part> {
        let (done, result) = channel();
        // If all threads are gone, so is `done`, and the receiver knows it.
        let _ = self.queue().send(Job {
            sha256: sha256.to_owned(),
            offline,
            done,
        });
        result
    }

    fn queue(&self) -> &Sender<Job> {
        self.queue.get_or_init(|| {
            let (sender, jobs) = channel::<Job>();
            let jobs = Arc::new(Mutex::new(jobs));
            for _ in 0..DOWNLOADS {
                let (jobs, files) = (jobs.clone(), self.files.clone());
                let kept = self.kept.clone();
                std::thread::spawn(move || {
                    let next = || lock(&jobs).recv();
                    while let Ok(job) = next() {
                        let part = files.get(&job.sha256, job.offline).map(Arc::new);
                        if let Ok(bytes) = &part {
                            lock(&kept).keep(job.sha256, bytes);
                        }
                        let _ = job.done.send(part);
                    }
                });
            }
            sender
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, KEPT, Kept};

    #[test]
    fn what_stays_in_memory_has_a_limit() {
        let mut kept = Kept::default();
        let part = Arc::new(vec![0; KEPT / 2]);
        for name in ["a", "a", "b"] {
            kept.keep(name.into(), &part);
        }
        assert_eq!((kept.parts.len(), kept.size), (2, KEPT));
        kept.keep("c".into(), &part);
        assert_eq!((kept.parts.len(), kept.size), (1, KEPT / 2));
    }
}
