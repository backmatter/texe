//! Building with the native engine.
//!
//! The native engine is a compiler in the way rustc is: given a document and its package
//! tree it runs the passes, bibliography, and index stages it needs and reports
//! what it read as a `pqty.trace/v1` document. So texe drives it once rather
//! than sequencing passes, and only reconciles the trace with the package lock.
//!
//! `texe watch` keeps one engine process, whose warm engine sessions
//! resume from the checkpoint before an edit instead of starting over.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::TexeError;
use crate::build::bibliography::{self, BibliographyContext, BibliographyState};
use crate::build::errors::has_no_pages;
use crate::build::filesystem::{find_artifact, job_stem};
use crate::build::format::pdftex_map;
use crate::build::generated;
use crate::build::process::{
    is_portable_build, raw_output, source_date_environment, source_read_roots,
};
use crate::build::trace::accept_bundled_files;
use crate::build::warnings::remove_if_file;
use crate::build::{BuildContext, BuildState, EngineRun, MAX_CONVERGENCE_ROUNDS};
use crate::config::ProjectManifest;
use crate::diagnostics::{self, Diagnostic, Severity};
use crate::package::Convergence;
use crate::progress::PhaseKind;

static KEEP_ENGINE_WARM: AtomicBool = AtomicBool::new(false);
static SERVER: Mutex<Option<Server>> = Mutex::new(None);
/// Whether the paper needs the Biber of texe. The server keeps the files that
/// Biber reads and writes to itself, so it cannot build such a paper.
static NEEDS_BIBER: AtomicBool = AtomicBool::new(false);
/// What the last full build established, for edits that cannot affect it.
static PREPARED: Mutex<Option<PreparedBuild>> = Mutex::new(None);

/// Packages are declared in the preamble, so while that, `texe.toml`, the
/// toolchain and `texe.lock` are unchanged the locked environment is too and an
/// edit can go straight to the warm engine.
#[derive(Clone)]
pub(super) struct PreparedBuild {
    preamble: Vec<u8>,
    manifest: ProjectManifest,
    toolchain_fingerprint: String,
    environment_fingerprint: String,
    project_lock: Vec<u8>,
}

/// The part of the engine's result that texe needs.
#[derive(Default, Deserialize)]
pub(super) struct EngineResult {
    #[serde(default)]
    status: String,
    #[serde(default)]
    pub(super) passes: usize,
    #[serde(default)]
    pub(super) diagnostics: Vec<Diagnostic>,
}

/// What a compile in the warm server has come to.
enum Warm {
    Built(EngineResult),
    /// The paper has errors.
    Failed(EngineResult),
    /// There is no server, or it cannot know what is wrong.
    Unavailable,
}

/// The entry file up to `\\begin{document}`.
fn preamble(entry: &Path) -> Option<Vec<u8>> {
    let source = std::fs::read(entry).ok()?;
    let marker = b"\\begin{document}";
    let end = source
        .windows(marker.len())
        .position(|window| window == marker)?;
    Some(source[..end].to_vec())
}

/// Keep a native engine server for the life of this process.
pub(crate) fn keep_engine_warm() {
    KEEP_ENGINE_WARM.store(true, Ordering::Relaxed);
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Server {
    fn start(executable: &Path, environment: &[(OsString, OsString)]) -> Option<Self> {
        let mut child = Command::new(executable)
            .arg("serve")
            .envs(environment.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        let stdout = BufReader::new(child.stdout.take()?);
        Some(Self {
            child,
            stdin,
            stdout,
            next_id: 0,
        })
    }

    fn compile(&mut self, arguments: &[String], cwd: &Path) -> Option<Value> {
        self.next_id += 1;
        let request = json!({
            "id": self.next_id,
            "method": "compile",
            "params": {"args": arguments, "cwd": cwd},
        });
        writeln!(self.stdin, "{request}").ok()?;
        self.stdin.flush().ok()?;
        let mut line = String::new();
        self.stdout.read_line(&mut line).ok()?;
        serde_json::from_str::<Value>(&line)
            .ok()?
            .get("result")
            .cloned()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl PreparedBuild {
    pub(super) fn environment_fingerprint(&self) -> &str {
        &self.environment_fingerprint
    }

    pub(super) fn project_lock(&self) -> &[u8] {
        &self.project_lock
    }
}

impl BuildContext<'_> {
    /// Compile, reconcile packages with what the build read, and repeat while
    /// that changes the package environment.
    pub(super) fn native_build(
        &self,
        state: &mut BuildState,
        frozen: bool,
    ) -> Result<(PathBuf, Vec<Diagnostic>), TexeError> {
        self.materialize_generated_inputs(&self.output_dir)?;
        let stem = job_stem(&self.manifest.project.entry)?;
        let output = self.output_dir.join(format!("{stem}.pdf"));
        if let Some((artifact, result)) = self.warm_build()? {
            state.engine_passes += result.passes;
            return Ok((artifact, result.diagnostics));
        }
        let trace_path = self.build_root.join("frozen.trace.json");
        for round in 1..=MAX_CONVERGENCE_ROUNDS {
            remove_if_file(&output)?;
            let (mut run, passes) = self.progress.phase(
                PhaseKind::EngineFinal,
                format!("compiling ({round}/{MAX_CONVERGENCE_ROUNDS})"),
                || self.compile_once(&trace_path),
            )?;
            state.engine_passes += passes;
            if !run.status.success() {
                // Biber has not run yet, so nobody knows about the citations.
                let bibliography = self.output_dir.join(format!("{stem}.bbl"));
                if self.asks_for_biber(&stem) && !bibliography.is_file() {
                    run.diagnostics
                        .retain(|one| one.code != "undefined-citation");
                }
            }
            // Without a trace, the native engine has not even begun.
            if !run.status.success() && !trace_path.is_file() {
                return Err(self.engine_failure(&run));
            }
            accept_bundled_files(self.project_root, &trace_path, &self.texmf())?;
            match self.reconcile_run(state, &run, &trace_path, frozen)? {
                Convergence::Changed => {
                    state.convergence_rounds += 1;
                    self.refresh_environment(state)?;
                }
                Convergence::Stable if run.status.success() => {
                    if self.run_biber(&mut state.bibliography)? {
                        continue;
                    }
                    return match find_artifact(&self.output_dir, &self.manifest.project.entry) {
                        Some(artifact) => Ok((artifact, run.diagnostics)),
                        None => Err(self.missing_artifact(&run)),
                    };
                }
                Convergence::Stable => return Err(self.engine_failure(&run)),
            }
        }
        Err(TexeError::Build(format!(
            "package environment did not converge after {MAX_CONVERGENCE_ROUNDS} rounds"
        )))
    }

    /// Run the Biber of texe if the document asks for one. The native engine makes the
    /// other bibliographies itself, but Biber is a program of its own. Returns
    /// whether the bibliography is another one now, for another compile.
    fn run_biber(&self, state: &mut BibliographyState) -> Result<bool, TexeError> {
        let stem = job_stem(&self.manifest.project.entry)?;
        let file = |end: &str| self.output_dir.join(format!("{stem}.{end}"));
        let read = |end: &str| generated::read_local(&file(end), generated::MAX_METADATA).ok();
        // A control file can also be there from an earlier version of the paper.
        let asks = file("bcf").is_file() && self.asks_for_biber(&stem);
        if !asks {
            NEEDS_BIBER.store(false, Ordering::Relaxed);
            return Ok(false);
        }
        // The native engine signs the log of a Biber that it has found on this computer.
        let signed = read("blg").is_some_and(|log| {
            let log = String::from_utf8_lossy(&log);
            let last = log.trim_end().lines().next_back();
            last.is_some_and(|line| line.starts_with("SHIPOUT - "))
        });
        if signed && crate::toolchain::resolve_executable(self.project_root, "biber").is_ok() {
            return Ok(false);
        }
        NEEDS_BIBER.store(true, Ordering::Relaxed);
        let before = read("bbl");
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
        Ok(read("bbl") != before)
    }

    /// Remember what a completed full build established.
    pub(super) fn record_prepared_build(&self, fingerprint: &str, project_lock: &[u8]) {
        if !KEEP_ENGINE_WARM.load(Ordering::Relaxed) {
            return;
        }
        let prepared = preamble(&self.entry).map(|preamble| PreparedBuild {
            preamble,
            manifest: self.manifest.clone(),
            toolchain_fingerprint: self.toolchain.identity.fingerprint.clone(),
            environment_fingerprint: fingerprint.to_string(),
            project_lock: project_lock.to_vec(),
        });
        if let Ok(mut slot) = PREPARED.lock() {
            *slot = prepared;
        }
    }

    /// Compile through the warm server when nothing a package step would look
    /// at has changed. `None` means take the full path, which also finds the
    /// packages that are missing: that needs a trace, not just a report.
    pub(super) fn warm_edit(
        &self,
        project_lock: Option<&[u8]>,
    ) -> Result<Option<(PreparedBuild, PathBuf, EngineResult)>, TexeError> {
        let prepared = PREPARED.lock().ok().and_then(|slot| slot.clone());
        let Some(prepared) = prepared.filter(|prepared| {
            project_lock == Some(&*prepared.project_lock)
                && prepared.manifest == *self.manifest
                && prepared.toolchain_fingerprint == self.toolchain.identity.fingerprint
                && preamble(&self.entry).as_ref() == Some(&prepared.preamble)
        }) else {
            return Ok(None);
        };
        self.materialize_generated_inputs(&self.output_dir)?;
        let built = self.warm_build()?;
        Ok(built.map(|(artifact, result)| (prepared, artifact, result)))
    }

    /// The PDF of the warm server. The errors of the paper come back at once,
    /// without a second compile that finds the same.
    fn warm_build(&self) -> Result<Option<(PathBuf, EngineResult)>, TexeError> {
        let result = match self.warm_compile()? {
            Warm::Unavailable => return Ok(None),
            Warm::Built(result) => result,
            Warm::Failed(result) => {
                let stem = job_stem(&self.manifest.project.entry)?;
                let log = self.output_dir.join(format!("{stem}.log"));
                let details = generated::log_local(&log).unwrap_or_default();
                return Err(self.failure(result.diagnostics, Some(&log), details));
            }
        };
        // Without a page there is no PDF, or only one of an earlier build.
        if has_no_pages(&result.diagnostics) {
            return Ok(None);
        }
        let artifact = find_artifact(&self.output_dir, &self.manifest.project.entry);
        Ok(artifact.map(|artifact| (artifact, result)))
    }

    /// Whether TeX has written a control file for Biber.
    fn asks_for_biber(&self, stem: &str) -> bool {
        let log = self.output_dir.join(format!("{stem}.log"));
        let log = generated::read_local(&log, generated::MAX_METADATA).unwrap_or_default();
        String::from_utf8_lossy(&log).contains(&format!("{stem}.bcf"))
    }

    /// Whether the server has built a paper without the bibliography that only
    /// Biber can make, because it has found none that it can use.
    fn lacks_biber(&self, result: &EngineResult) -> Result<bool, TexeError> {
        let stem = job_stem(&self.manifest.project.entry)?;
        if !self.asks_for_biber(&stem) {
            return Ok(false);
        }
        let mut remarks = result.diagnostics.iter();
        let refused = remarks
            .any(|one| one.code == "generated-files" && one.message.contains("--shell-escape"));
        let found = crate::toolchain::resolve_executable(self.project_root, "biber").is_ok();
        Ok(refused || !found)
    }

    fn warm_compile(&self) -> Result<Warm, TexeError> {
        // A long-lived server cannot be confined to one build's policy, so a
        // protected build always takes the sandboxed path in `compile_once`.
        if !KEEP_ENGINE_WARM.load(Ordering::Relaxed)
            || self.confined()
            || NEEDS_BIBER.load(Ordering::Relaxed)
        {
            return Ok(Warm::Unavailable);
        }
        let mut arguments = self.native_engine_arguments()?;
        arguments.retain(|argument| argument != "--json");
        let environment = self.native_engine_environment();
        let mut server = SERVER
            .lock()
            .map_err(|_| TexeError::Build("engine lock".into()))?;
        if server.is_none() {
            *server = Server::start(&self.toolchain.engine_executable, &environment);
        }
        let result = server
            .as_mut()
            .and_then(|server| server.compile(&arguments, self.project_root));
        let Some(result) = result else {
            *server = None;
            return Ok(Warm::Unavailable);
        };
        let Ok(result) = self.result(result) else {
            return Ok(Warm::Unavailable);
        };
        if self.lacks_biber(&result)? {
            return Ok(Warm::Unavailable);
        }
        if result.status == "success" {
            return Ok(Warm::Built(result));
        }
        // Another package could have a missing file, and only a trace leads to
        // it. Errors that are not about the paper need another look too.
        let mut errors = result.diagnostics.iter();
        let mut errors = errors
            .by_ref()
            .filter(|one| one.severity == Severity::Error);
        let unclear = |one: &Diagnostic| {
            one.is_missing_file()
                || matches!(
                    &*one.code,
                    "engine" | "usage" | "file-access" | "unsupported"
                )
        };
        let known = errors.next().is_some_and(|first| !unclear(first)) && !errors.any(unclear);
        Ok(if known {
            Warm::Failed(result)
        } else {
            Warm::Unavailable
        })
    }

    /// Read what the native engine reports, with the paths of files from the project's
    /// root and the advice in the terms of texe.
    fn result(&self, value: Value) -> serde_json::Result<EngineResult> {
        let mut result: EngineResult = serde_json::from_value(value)?;
        diagnostics::rename_files(&mut result.diagnostics, &self.names());
        for one in &mut result.diagnostics {
            if one.code == "font-not-found" {
                one.help = Some(
                    "check its name, or put the font file into the project: this engine does not \
                     use the fonts of this computer"
                        .to_string(),
                );
            }
        }
        Ok(result)
    }

    /// The slides that this build has made beside its own PDF.
    pub(super) fn written_presentation(&self) -> Result<Option<PathBuf>, TexeError> {
        if !self.presentation {
            return Ok(None);
        }
        let stem = job_stem(&self.manifest.project.entry)?;
        let path = self.output_dir.join(format!("{stem}.presentation.json"));
        if !path.is_file() {
            return Err(TexeError::Build("the engine produced no slides".into()));
        }
        Ok(Some(path))
    }

    /// Compile in a process of its own, and return the passes that it ran.
    fn compile_once(&self, trace_path: &Path) -> Result<(EngineRun, usize), TexeError> {
        remove_if_file(trace_path)?;
        let mut arguments = vec![OsString::from("compile")];
        arguments.extend(
            self.native_engine_arguments()?
                .into_iter()
                .map(OsString::from),
        );
        arguments.push("--trace".into());
        arguments.push(trace_path.as_os_str().to_owned());
        let environment = self.native_engine_environment();
        let tool = &self.toolchain.engine_executable;
        let output = if self.confined() {
            let (reads, executes) = self.sandbox_roots()?;
            let policy = crate::compiler_sandbox::Policy::new(
                self.project_root,
                std::slice::from_ref(&self.build_root),
                &reads,
                &executes,
            )?
            .with_native_engine_arena(true);
            crate::compiler_sandbox::run(
                tool,
                &arguments,
                self.project_root,
                &environment,
                &policy,
            )?
        } else {
            raw_output(tool, &arguments, self.project_root, &environment)?
        };
        let stem = job_stem(&self.manifest.project.entry)?;
        let result = serde_json::from_slice(&output.stdout).and_then(|value| self.result(value));
        let result = match result {
            Err(source) if output.status.success() => {
                return Err(TexeError::Json {
                    path: PathBuf::from("<engine report>"),
                    source,
                });
            }
            // The log says why a failed engine has written no report.
            result => result.unwrap_or_default(),
        };
        let run = EngineRun {
            status: output.status,
            stdout: output.stdout,
            stderr: output.stderr,
            log_path: self.output_dir.join(format!("{stem}.log")),
            fls_path: self.output_dir.join(format!("{stem}.fls")),
            diagnostics: result.diagnostics,
        };
        Ok((run, result.passes))
    }

    fn confined(&self) -> bool {
        is_portable_build(self.project_root, &self.build_root)
    }

    /// The native engine carries its kernel and fonts next to its binary, so the sandbox
    /// has to let it read its own install, including through a symbolic link.
    fn sandbox_roots(&self) -> Result<(Vec<PathBuf>, Vec<PathBuf>), TexeError> {
        let tool = &self.toolchain.engine_executable;
        let installed = tool.canonicalize().map_err(|source| TexeError::Io {
            path: tool.clone(),
            source,
        })?;
        let bin = installed
            .parent()
            .ok_or_else(|| TexeError::Build("the engine has no install directory".into()))?;
        let mut reads = source_read_roots(self.project_root, self.manifest)?;
        reads.extend(self.toolchain.engine_roots.iter().cloned());
        reads.extend(
            bin.parent()
                .unwrap_or(bin)
                .join("share/shipout")
                .canonicalize(),
        );
        reads.push(bin.to_owned());
        Ok((reads, vec![bin.to_owned()]))
    }

    fn native_engine_environment(&self) -> Vec<(OsString, OsString)> {
        source_date_environment(&self.timestamp.effective.to_string()).to_vec()
    }

    fn native_engine_arguments(&self) -> Result<Vec<String>, TexeError> {
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let stem = job_stem(&self.manifest.project.entry)?;
        let cached = crate::portable::cached(self.project_root)?;
        let entry = crate::portable::entry_for_build(
            self.project_root,
            self.manifest,
            &self.output_dir,
            cached.as_ref(),
        )?;
        let mut arguments = vec![
            text(&entry),
            "--output".to_string(),
            text(&self.output_dir.join(format!("{stem}.pdf"))),
            "--out-dir".to_string(),
            text(&self.output_dir),
            "--texmf".to_string(),
            text(&self.texmf()),
            "--synctex".to_string(),
            "--json".to_string(),
        ];
        if self.presentation {
            arguments.push("--presentation".to_string());
        }
        let toolchain = &self.manifest.toolchain;
        if toolchain.shell_escape {
            arguments.push("--shell-escape".to_string());
        }
        if let Some(engine) = &toolchain.engine_mode {
            arguments.extend(["--engine".to_string(), engine.clone()]);
        }
        let roots = input_roots(self.project_root, self.manifest, &self.output_dir, &entry);
        for root in roots.into_iter().chain([font_map_root(&self.build_root)]) {
            arguments.push("--input-root".to_string());
            arguments.push(text(&root));
        }
        Ok(arguments)
    }
}

/// The directory for the font map of the locked packages.
fn font_map_root(build_root: &Path) -> PathBuf {
    build_root.join("shipout-fonts")
}

/// Give the native engine the font map of the locked packages. Its own map names only the
/// fonts that it ships with, and a package tree has the pieces of a map but no
/// finished one. An unchanged map keeps its time, so the engine does not read
/// it again.
pub(super) fn write_font_map(
    project_root: &Path,
    build_root: &Path,
    texmf: &Path,
    names: &[String],
) -> Result<(), TexeError> {
    let map = pdftex_map(texmf, &[], names)?;
    let path = font_map_root(build_root).join("pdftex.map");
    if generated::read_local(&path, generated::MAX_METADATA).is_ok_and(|old| old == map) {
        return Ok(());
    }
    generated::write(project_root, &path, &map)
}

/// The directories that hold a Paper's own files. The native engine looks beside the
/// entry first, but an entry with managed citations is a copy below the build
/// directory, so the place of the original one belongs here too. The other
/// engines run in the project's root, so names may begin there as well.
fn input_roots(
    project_root: &Path,
    manifest: &ProjectManifest,
    output_dir: &Path,
    entry: &Path,
) -> Vec<PathBuf> {
    let original = project_root.join(&manifest.project.entry);
    let generated = entry != original;
    let beside = original.parent().filter(|_| generated);
    let below = original.parent() != Some(project_root);
    let declared = manifest.inputs.roots.iter();
    let declared = declared.chain(&manifest.bibliography.roots);
    std::iter::once(output_dir.join(".texe-generated"))
        .chain(beside.map(Path::to_path_buf))
        .chain(below.then(|| project_root.to_owned()))
        .chain(declared.map(|root| project_root.join(root)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_font_map_of_the_packages_is_written_once() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let (build, texmf) = (root.join(".texe/build"), root.join(".texe/texmf"));
        let maps = texmf.join("fonts/map/dvips/cabin");
        std::fs::create_dir_all(&maps).unwrap();
        std::fs::write(
            maps.join("cabin.map"),
            "Cabin-Bold Cabin-Bold <Cabin-Bold.pfb",
        )
        .unwrap();
        std::fs::write(maps.join("other.map"), "Other Other <Other.pfb\n").unwrap();
        let write = |names: &[&str]| {
            let names = names.iter().map(ToString::to_string);
            write_font_map(root, &build, &texmf, &names.collect::<Vec<_>>())
        };
        let path = font_map_root(&build).join("pdftex.map");
        write(&["cabin.map"]).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\nCabin-Bold Cabin-Bold <Cabin-Bold.pfb\n"));
        assert!(!text.contains("Other"));
        let written = std::fs::metadata(&path).unwrap().modified().unwrap();
        write(&["cabin.map"]).unwrap();
        assert_eq!(
            written,
            std::fs::metadata(&path).unwrap().modified().unwrap()
        );
        write(&["cabin.map", "other.map"]).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("Other"));
        assert!(write(&["absent.map"]).is_err());
    }

    #[test]
    fn a_generated_entry_still_finds_the_files_of_the_paper() {
        let manifest: ProjectManifest = toml::from_str(
            "schema = \"texe.project/v1\"\n[project]\nentry = \"paper/main.tex\"\n\
             [toolchain]\nengine = \"shipout\"\n[inputs]\nroots = [\"shared\"]\n",
        )
        .unwrap();
        let output = Path::new("/work/.texe/build/output");
        let roots = |entry: &Path| input_roots(Path::new("/work"), &manifest, output, entry);
        // Compared as paths: Windows separates their parts in two ways.
        let generated = "/work/.texe/build/output/.texe-generated";
        assert_eq!(
            roots(Path::new("/work/paper/main.tex")),
            [generated, "/work", "/work/shared"].map(PathBuf::from)
        );
        assert_eq!(
            roots(&output.join(".texe-generated/main.tex")),
            [generated, "/work/paper", "/work", "/work/shared"].map(PathBuf::from)
        );
    }
}
