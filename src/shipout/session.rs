//! A session with the module: it builds one version of a paper after the other,
//! and keeps what two of them have in common.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use wasmtime::{AsContextMut as _, Caller, Instance, Linker, Memory, Store, Table};

use super::module::{Module, WASM_STACK};
use super::records::{self, Record};
use super::{Files, Index, LOADED, Shipout};
use crate::TexeError;
use crate::diagnostics::Diagnostic;

/// How many parts of the packages come at the same time.
const DOWNLOADS: usize = 8;
/// How many bytes of the packages stay in memory for files that are read again.
const KEPT: usize = 64 * 1024 * 1024;

/// What a piece of a result is, as in Shipout's `next/browser/src/host.rs`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    End = 0,
    Pdf = 1,
    Log = 2,
    Synctex = 3,
    Presentation = 4,
    State = 5,
    Panic = 6,
}

/// Finds a file that is neither in the paper nor in Shipout.
pub(crate) type Find = Arc<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

/// A version of a paper.
pub(crate) struct Request<'a> {
    /// The name of its main file.
    pub(crate) main: &'a str,
    /// `auto`, `pdftex` or `unicode`.
    pub(crate) engine: &'a str,
    /// Seconds since 1970, for `\today` and the PDF.
    pub(crate) time: u64,
    pub(crate) presentation: bool,
    /// The files that the last version did not have in this way.
    pub(crate) changed: Vec<(String, Vec<u8>)>,
    pub(crate) removed: Vec<String>,
    pub(crate) find: Find,
    /// How long the build may take.
    pub(crate) limit: Option<Duration>,
}

/// What a build has made.
#[derive(Default)]
pub(crate) struct Output {
    pub(crate) pdf: Vec<u8>,
    pub(crate) log: Vec<u8>,
    /// As a `.synctex.gz` file.
    pub(crate) synctex: Vec<u8>,
    pub(crate) presentation: Vec<u8>,
    /// What the next session should get, if it is not the same as before.
    pub(crate) state: Vec<u8>,
    pub(crate) passes: usize,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

#[derive(Deserialize)]
struct End {
    passes: usize,
    diagnostics: Vec<Diagnostic>,
}

/// It ends when nobody has it any more.
pub(crate) struct Session {
    versions: Sender<Version>,
    results: Receiver<Result<Output, TexeError>>,
    waiting: Arc<Mutex<Waiting>>,
}

/// How long a session has waited for its parts, which is no work of its own.
#[derive(Default)]
struct Waiting {
    before: Duration,
    since: Option<Instant>,
}

impl Waiting {
    fn begin(waiting: &Mutex<Self>) {
        let mut waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.since = Some(Instant::now());
    }

    fn end(waiting: &Mutex<Self>) {
        let mut waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let last = waiting.since.take().map(|since| since.elapsed());
        waiting.before += last.unwrap_or_default();
    }

    fn total(waiting: &Mutex<Self>) -> Duration {
        let waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.before
            + waiting
                .since
                .map(|since| since.elapsed())
                .unwrap_or_default()
    }
}

struct Version {
    request: Vec<u8>,
    find: Find,
}

fn request(list: &[Record<'_>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for record in list {
        records::add(&mut bytes, *record);
    }
    bytes
}

/// The minutes of the day, the day, month and year, the seconds, and the
/// distance to UTC, which is none.
fn calendar(time: u64) -> String {
    let (days, seconds) = (time / 86_400, time % 86_400);
    // Years begin in March here, so that a leap day is at the end of one.
    let day = days + 719_468;
    let (era, day) = (day / 146_097, day % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + u64::from(month <= 2);
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    format!("{minutes},{date},{month},{year},{seconds},0")
}

/// Whether nothing more is to be built.
static STOPPED: AtomicBool = AtomicBool::new(false);

fn stopped() -> TexeError {
    TexeError::Build("the build was stopped".into())
}

/// Stop the build of this moment, or the next one if Shipout still loads.
pub(crate) fn stop() {
    STOPPED.store(true, Ordering::SeqCst);
    cancel();
}

/// Stop the session that builds something now. It fails, and is of no use then.
fn cancel() {
    if let Ok(loaded) = LOADED.try_lock()
        && let Some(shipout) = &*loaded
    {
        shipout.module.engine.increment_epoch();
    }
}

impl Session {
    /// Begin with what an earlier session has left, or with nothing.
    pub(crate) fn start(shipout: Arc<Shipout>, state: &[u8]) -> Result<Self, TexeError> {
        let mut first = vec![
            (b'o', &b"identity"[..], super::RELEASE.module.as_bytes()),
            (b'o', b"index", shipout.index.bytes()),
        ];
        if !state.is_empty() {
            first.push((b'o', b"state", state));
        }
        let first = request(&first);
        let (versions, next) = channel();
        let (sender, results) = channel();
        let waiting = Arc::new(Mutex::default());
        let parts = Parts::new(shipout.index.clone(), shipout.files.clone(), &waiting);
        std::thread::Builder::new()
            .name("shipout".into())
            .stack_size(2 * WASM_STACK)
            .spawn(move || {
                let error = run(&shipout, first, next, sender.clone(), parts);
                let _ = sender.send(Err(error));
            })
            .map_err(|source| TexeError::Io {
                path: "<thread for Shipout>".into(),
                source,
            })?;
        Ok(Self {
            versions,
            results,
            waiting,
        })
    }

    /// Build a version. After an error, the session is over.
    pub(crate) fn build(&mut self, version: Request<'_>) -> Result<Output, TexeError> {
        let calendar = calendar(version.time);
        let presentation = version.presentation.to_string();
        let mut list = vec![
            (b'o', &b"main"[..], version.main.as_bytes()),
            (b'o', b"engine", version.engine.as_bytes()),
            (b'o', b"date", calendar.as_bytes()),
            (b'o', b"synctex", b"true"),
            (b'o', b"presentation", presentation.as_bytes()),
        ];
        let removed = version.removed.iter();
        list.extend(removed.map(|name| (b'd', name.as_bytes(), &b""[..])));
        let changed = version.changed.iter();
        list.extend(changed.map(|(name, contents)| (b'w', name.as_bytes(), &contents[..])));
        let ended = || TexeError::Build("the session of Shipout has ended".into());
        let request = request(&list);
        let find = version.find;
        self.versions
            .send(Version { request, find })
            .map_err(|_| ended())?;
        let Some(limit) = version.limit else {
            return self.results.recv().map_err(|_| ended())?;
        };
        let waited = Waiting::total(&self.waiting);
        let start = Instant::now();
        loop {
            let worked = (start.elapsed() + waited).saturating_sub(Waiting::total(&self.waiting));
            let Some(rest) = limit.checked_sub(worked).filter(|rest| !rest.is_zero()) else {
                cancel();
                return Err(TexeError::Build(format!(
                    "compilation exceeded {} seconds",
                    limit.as_secs()
                )));
            };
            match self.results.recv_timeout(rest) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(ended()),
            }
        }
    }
}

/// The parts of the packages and fonts that a session needs.
struct Parts {
    index: Arc<Index>,
    files: Arc<Files>,
    here: HashMap<usize, Arc<Vec<u8>>>,
    size: usize,
    coming: HashMap<usize, Receiver<Result<Vec<u8>, TexeError>>>,
    queue: Option<Sender<Job>>,
    waiting: Arc<Mutex<Waiting>>,
}

struct Job {
    sha256: String,
    done: Sender<Result<Vec<u8>, TexeError>>,
}

impl Parts {
    fn new(index: Arc<Index>, files: Arc<Files>, waiting: &Arc<Mutex<Waiting>>) -> Self {
        Self {
            waiting: waiting.clone(),
            index,
            files,
            here: HashMap::new(),
            size: 0,
            coming: HashMap::new(),
            queue: None,
        }
    }

    /// Threads that work until this is gone.
    fn queue(&mut self) -> &Sender<Job> {
        self.queue.get_or_insert_with(|| {
            let (sender, jobs) = channel::<Job>();
            let jobs = Arc::new(Mutex::new(jobs));
            for _ in 0..DOWNLOADS {
                let (jobs, files) = (jobs.clone(), self.files.clone());
                std::thread::spawn(move || {
                    let next = || jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    while let Ok(Job { sha256, done }) = next() {
                        let _ = done.send(files.get(&sha256));
                    }
                });
            }
            sender
        })
    }

    /// Begin to get a part that the module is going to read.
    fn expect(&mut self, part: usize) {
        if self.here.contains_key(&part) || self.coming.contains_key(&part) {
            return;
        }
        if let Some((sha256, _)) = self.index.part(part) {
            let (done, result) = channel();
            if self.queue().send(Job { sha256, done }).is_ok() {
                self.coming.insert(part, result);
            }
        }
    }

    fn get(&mut self, part: usize) -> Result<Arc<Vec<u8>>, TexeError> {
        if let Some(bytes) = self.here.get(&part) {
            return Ok(bytes.clone());
        }
        self.expect(part);
        Waiting::begin(&self.waiting);
        let result = self.coming.remove(&part).and_then(|part| part.recv().ok());
        Waiting::end(&self.waiting);
        let absent =
            || TexeError::Toolchain("Shipout asks for a part that it does not have".into());
        let bytes = Arc::new(result.ok_or_else(absent)??);
        if self.size + bytes.len() > KEPT {
            self.here.clear();
            self.size = 0;
        }
        self.size += bytes.len();
        self.here.insert(part, bytes.clone());
        Ok(bytes)
    }
}

/// What the functions have that the module calls.
struct Host {
    first: Option<Vec<u8>>,
    versions: Receiver<Version>,
    results: Sender<Result<Output, TexeError>>,
    find: Option<Find>,
    /// What the module gets with its next `take`.
    answer: Vec<u8>,
    pieces: HashMap<u32, Vec<u8>>,
    parts: Parts,
    /// Why the module cannot go on.
    failure: Option<TexeError>,
    instance: Option<Instance>,
    memory: Option<Memory>,
    /// The cold code, once something has called it.
    cold: Option<Table>,
}

fn size(bytes: Option<&Vec<u8>>) -> wasmtime::Result<i32> {
    let size = bytes.map(|bytes| i32::try_from(bytes.len()));
    let size = size.transpose();
    let size = size.map_err(|_| wasmtime::Error::msg("a file is larger than 2 GB"))?;
    Ok(size.unwrap_or(-1))
}

impl Host {
    /// Wait for the next version. There are no more if this is over.
    fn next(&mut self) -> Option<Vec<u8>> {
        if let Some(first) = self.first.take() {
            return Some(first);
        }
        let version = self.versions.recv().ok()?;
        self.find = Some(version.find);
        Some(version.request)
    }

    fn give(&mut self, kind: u32, piece: Vec<u8>) {
        if kind == Kind::Panic as u32 {
            let text = String::from_utf8_lossy(&piece);
            self.failure = Some(TexeError::Build(format!("Shipout has crashed: {text}")));
        } else if kind == Kind::End as u32 {
            let mut take = |kind: Kind| self.pieces.remove(&(kind as u32)).unwrap_or_default();
            let output = Output {
                pdf: take(Kind::Pdf),
                log: take(Kind::Log),
                synctex: take(Kind::Synctex),
                presentation: take(Kind::Presentation),
                state: take(Kind::State),
                ..Output::default()
            };
            let end = serde_json::from_slice(&piece).map_err(|source| TexeError::Json {
                path: "<report of Shipout>".into(),
                source,
            });
            self.pieces.clear();
            let _ = self.results.send(end.map(|end: End| Output {
                passes: end.passes,
                diagnostics: end.diagnostics,
                ..output
            }));
        } else {
            self.pieces.entry(kind).or_default().extend(piece);
        }
    }
}

/// Run a session to its end, and say why it has ended.
fn run(
    shipout: &Shipout,
    first: Vec<u8>,
    versions: Receiver<Version>,
    results: Sender<Result<Output, TexeError>>,
    parts: Parts,
) -> TexeError {
    let host = Host {
        first: Some(first),
        versions,
        results,
        find: None,
        answer: Vec::new(),
        pieces: HashMap::new(),
        parts,
        failure: None,
        instance: None,
        memory: None,
        cold: None,
    };
    let mut store = Store::new(&shipout.module.engine, host);
    store.set_epoch_deadline(1);
    let ended = serve(&shipout.module, &mut store);
    let failure = store.data_mut().failure.take();
    failure.unwrap_or_else(|| {
        TexeError::Build(match ended {
            Ok(()) => "the session of Shipout has ended".into(),
            Err(error) => format!("Shipout could not finish the build: {error:#}"),
        })
    })
}

fn serve(module: &Module, store: &mut Store<Host>) -> wasmtime::Result<()> {
    let mut linker = Linker::new(&module.engine);
    host_functions(&mut linker)?;
    placeholders(&mut linker, module)?;
    let instance = linker.instantiate(&mut *store, &module.main)?;
    let memory = instance.get_memory(&mut *store, "memory");
    store.data_mut().instance = Some(instance);
    store.data_mut().memory = memory;
    let run = instance.get_typed_func::<(), ()>(&mut *store, "run")?;
    run.call(store, ())
}

fn at(place: i32) -> usize {
    place.cast_unsigned() as usize
}

fn read_memory(caller: &Caller<'_, Host>, place: i32, size: i32) -> wasmtime::Result<Vec<u8>> {
    let memory = caller.data().memory.expect("the module has a memory");
    let mut bytes = vec![0; at(size)];
    memory.read(caller, at(place), &mut bytes)?;
    Ok(bytes)
}

fn write_memory(caller: &mut Caller<'_, Host>, place: i32, bytes: &[u8]) -> wasmtime::Result<()> {
    let memory = caller.data().memory.expect("the module has a memory");
    memory.write(caller, at(place), bytes)?;
    Ok(())
}

/// The bytes of a part. An error of theirs is the reason why the session ends.
fn part(caller: &mut Caller<'_, Host>, part: i32) -> wasmtime::Result<Arc<Vec<u8>>> {
    let host = caller.data_mut();
    host.parts.get(at(part)).map_err(|error| {
        let text = error.to_string();
        host.failure = Some(error);
        wasmtime::Error::msg(text)
    })
}

fn host_functions(linker: &mut Linker<Host>) -> wasmtime::Result<()> {
    const HOST: &str = "shipout";
    linker.func_wrap(HOST, "next", |mut caller: Caller<'_, Host>| {
        let next = caller.data_mut().next();
        // Whoever wants to stop this version does so from this moment on.
        caller.as_context_mut().set_epoch_deadline(1);
        if STOPPED.load(Ordering::SeqCst) {
            caller.data_mut().failure = Some(stopped());
            return Err(wasmtime::Error::msg("nothing more is to be built"));
        }
        let answer = size(next.as_ref())?;
        caller.data_mut().answer = next.unwrap_or_default();
        Ok(answer)
    })?;
    linker.func_wrap(HOST, "take", |mut caller: Caller<'_, Host>, place: i32| {
        let answer = std::mem::take(&mut caller.data_mut().answer);
        write_memory(&mut caller, place, &answer)
    })?;
    linker.func_wrap(
        HOST,
        "find",
        |mut caller: Caller<'_, Host>, name: i32, length: i32| {
            let name = read_memory(&caller, name, length)?;
            let find = caller.data().find.clone();
            let name = std::str::from_utf8(&name).ok();
            let found = find.zip(name).and_then(|(find, name)| find(name));
            let answer = size(found.as_ref())?;
            caller.data_mut().answer = found.unwrap_or_default();
            wasmtime::Result::Ok(answer)
        },
    )?;
    linker.func_wrap(
        HOST,
        "read",
        |mut caller: Caller<'_, Host>, number: i32, start: i32, place: i32, size: i32| {
            let bytes = part(&mut caller, number)?;
            let range = at(start)..at(start) + at(size);
            let bytes = bytes.get(range).ok_or_else(|| {
                wasmtime::Error::msg("Shipout reads beyond the end of one of its parts")
            })?;
            write_memory(&mut caller, place, bytes)?;
            wasmtime::Result::Ok(1)
        },
    )?;
    linker.func_wrap(
        HOST,
        "fetch",
        |mut caller: Caller<'_, Host>, number: i32| part(&mut caller, number).map(drop),
    )?;
    linker.func_wrap(HOST, "expect", |mut caller: Caller<'_, Host>, part: i32| {
        caller.data_mut().parts.expect(at(part));
    })?;
    linker.func_wrap(
        HOST,
        "give",
        |mut caller: Caller<'_, Host>, kind: i32, place: i32, size: i32| {
            let piece = read_memory(&caller, place, size)?;
            caller.data_mut().give(kind.cast_unsigned(), piece);
            wasmtime::Result::Ok(())
        },
    )?;
    Ok(())
}

/// What the module calls instead of the code that few documents need. The first
/// call loads that code, which has a table with a function for each of these.
fn placeholders(linker: &mut Linker<Host>, module: &Module) -> wasmtime::Result<()> {
    const PLACEHOLDER: &str = "placeholder";
    let imports = module.main.imports();
    let list: Vec<_> = imports
        .filter(|import| import.module() == PLACEHOLDER)
        .filter_map(|import| Some((import.name().to_owned(), import.ty().func()?.clone())))
        .collect();
    let count = list.len() as u64;
    for (name, kind) in list {
        let place: u64 = name.parse()?;
        let cold = module.cold.clone();
        linker.func_new(
            PLACEHOLDER,
            &name,
            kind,
            move |mut caller, values, results| {
                let table = match caller.data().cold {
                    Some(table) => table,
                    None => load_cold(&mut caller, &cold, count)?,
                };
                let function = table.get(&mut caller, place);
                let function = function
                    .as_ref()
                    .and_then(|one| one.as_func().flatten().copied());
                let function = function
                    .ok_or_else(|| wasmtime::Error::msg("Shipout lacks one of its functions"))?;
                function.call(&mut caller, values, results)
            },
        )?;
    }
    Ok(())
}

fn load_cold(
    caller: &mut Caller<'_, Host>,
    cold: &wasmtime::Module,
    count: u64,
) -> wasmtime::Result<Table> {
    let main = caller.data().instance.expect("the module runs");
    let absent = || wasmtime::Error::msg("the two parts of Shipout do not belong together");
    let mut imports = Vec::new();
    for import in cold.imports() {
        let export = main.get_export(&mut *caller, import.name());
        imports.push(export.ok_or_else(absent)?);
    }
    let exports = main.exports(&mut *caller);
    let tables: Vec<_> = exports.filter_map(wasmtime::Export::into_table).collect();
    Instance::new(&mut *caller, cold, &imports)?;
    let table = tables
        .into_iter()
        .find(|table| table.size(&*caller) == count);
    let table = table.ok_or_else(absent)?;
    caller.data_mut().cold = Some(table);
    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::{Duration, Mutex, Waiting, calendar};

    #[test]
    fn waiting_for_parts_is_no_work() {
        let waiting = Mutex::new(Waiting::default());
        assert_eq!(Waiting::total(&waiting), Duration::ZERO);
        Waiting::begin(&waiting);
        std::thread::sleep(Duration::from_millis(5));
        let during = Waiting::total(&waiting);
        assert!(during >= Duration::from_millis(5));
        Waiting::end(&waiting);
        let after = Waiting::total(&waiting);
        assert!(after >= during);
        assert_eq!(Waiting::total(&waiting), after);
    }

    #[test]
    fn a_time_has_a_date() {
        assert_eq!(calendar(0), "0,1,1,1970,0,0");
        // 29 February 2024, 12:34:56.
        assert_eq!(calendar(1_709_210_096), "754,29,2,2024,56,0");
        assert_eq!(calendar(1_735_689_599), "1439,31,12,2024,59,0");
        assert_eq!(calendar(4_107_542_400), "0,1,3,2100,0,0");
    }
}
