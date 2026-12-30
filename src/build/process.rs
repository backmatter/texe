use std::ffi::{OsStr, OsString};
use std::io::{BufRead as _, Read as _};
use std::path::Path;
use std::path::PathBuf;
use std::process::{Child, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use crate::TexeError;

thread_local! {
    static PROTECTED_INVOCATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The programs that run now without a sandbox, such as pqty.
static RUNNING: Mutex<Vec<Arc<Mutex<Child>>>> = Mutex::new(Vec::new());
static STOPPED: AtomicBool = AtomicBool::new(false);

/// End these programs and all later ones. Whoever starts them gets an error.
pub(crate) fn stop_running() {
    STOPPED.store(true, Ordering::SeqCst);
    for child in &*RUNNING.lock().unwrap_or_else(PoisonError::into_inner) {
        // One that is waited for has come to its end already.
        if let Ok(mut child) = child.try_lock() {
            let _ = child.kill();
        }
    }
}

pub(crate) fn is_stopped() -> bool {
    STOPPED.load(Ordering::SeqCst)
}

/// A program for as long as it is among those that run.
struct Listed(Arc<Mutex<Child>>);

impl Listed {
    fn new(child: Child) -> Self {
        let child = Arc::new(Mutex::new(child));
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        running.push(child.clone());
        if STOPPED.load(Ordering::SeqCst) {
            let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
        }
        Self(child)
    }

    fn wait(&self) -> std::io::Result<std::process::ExitStatus> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).wait()
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        running.retain(|child| !Arc::ptr_eq(child, &self.0));
    }
}

/// The build pipeline is synchronous on its calling thread. Scope an explicit
/// protected invocation across its engine, format and auxiliary helper calls.
pub(crate) struct ProtectionScope(bool);

impl ProtectionScope {
    pub(crate) fn enter(protected: bool) -> Self {
        Self(PROTECTED_INVOCATION.with(|state| state.replace(state.get() || protected)))
    }
}

impl Drop for ProtectionScope {
    fn drop(&mut self) {
        PROTECTED_INVOCATION.with(|state| state.set(self.0));
    }
}

pub(crate) fn protection_requested() -> bool {
    PROTECTED_INVOCATION.with(std::cell::Cell::get)
}

/// Protected builds run source interpreters with a read-only source tree. Others
/// keep their explicit tool and shell-escape choices.
pub(super) fn is_protected_build(root: &Path, build_root: &Path) -> bool {
    let private = root.join(".texe");
    protection_requested() && build_root.starts_with(&private) && build_root != private
}

pub(super) fn source_read_roots(
    root: &Path,
    manifest: &crate::config::ProjectManifest,
) -> Result<Vec<PathBuf>, TexeError> {
    let mut sources = Vec::new();
    for source in std::iter::once(&manifest.project.entry)
        .chain(manifest.inputs.roots.iter())
        .chain(manifest.bibliography.roots.iter())
    {
        let source = root.join(source);
        let resolved = source.canonicalize().map_err(|error| TexeError::Io {
            path: source,
            source: error,
        })?;
        if !resolved.starts_with(root) {
            sources.push(resolved);
        }
    }
    Ok(sources)
}

/// Trees outside the project that every compiler of this build may read but
/// never write: the shared package trees of hosted builds.
static SHARED_READ_ROOTS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn add_shared_read_root(root: PathBuf) {
    let mut roots = SHARED_READ_ROOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !roots.contains(&root) {
        roots.push(root);
    }
}

fn shared_read_roots() -> Vec<PathBuf> {
    SHARED_READ_ROOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn protected_output(
    root: &Path,
    toolchain: &crate::toolchain::ResolvedToolchain,
    tool: &Path,
    arguments: &[OsString],
    cwd: &Path,
    environment: &[(OsString, OsString)],
    writes: &[PathBuf],
    extra_reads: &[PathBuf],
    extra_executes: &[PathBuf],
) -> Result<Output, TexeError> {
    let mut reads = extra_reads.to_vec();
    reads.extend(shared_read_roots());
    let mut executes = extra_executes.to_vec();
    if let Some(runtime) = &toolchain.managed {
        reads.push(runtime.root.clone());
        executes.push(runtime.binary_dir.clone());
    }
    if let Some(parent) = tool.parent() {
        reads.push(parent.to_owned());
        executes.push(parent.to_owned());
    }
    let policy = crate::compiler_sandbox::Policy::new(root, writes, &reads, &executes)?;
    crate::compiler_sandbox::run(tool, arguments, cwd, environment, &policy)
}

pub(crate) fn checked_output(
    tool: &Path,
    arguments: &[OsString],
    cwd: &Path,
    environment: &[(OsString, OsString)],
) -> Result<Output, TexeError> {
    let output = raw_output(tool, arguments, cwd, environment)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(TexeError::Process {
            tool: tool.to_path_buf(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }
}

pub(crate) fn raw_output(
    tool: &Path,
    arguments: &[OsString],
    cwd: &Path,
    environment: &[(OsString, OsString)],
) -> Result<Output, TexeError> {
    output_with_removed_environment(tool, arguments, cwd, environment, |_| false)
}

fn output_with_removed_environment(
    tool: &Path,
    arguments: &[OsString],
    cwd: &Path,
    environment: &[(OsString, OsString)],
    remove: impl Fn(&OsStr) -> bool,
) -> Result<Output, TexeError> {
    let mut command = crate::process::command(tool);
    command.args(arguments).current_dir(cwd);
    for (name, _) in std::env::vars_os() {
        if remove(&name) {
            command.env_remove(name);
        }
    }
    for (name, value) in environment {
        command.env(name, value);
    }
    output_of(tool, command, |_| false)
}

pub(crate) fn raw_output_streaming(
    tool: &Path,
    arguments: &[OsString],
    cwd: &Path,
    environment: &[(OsString, OsString)],
    consume_stderr_line: impl FnMut(&str) -> bool,
) -> Result<Output, TexeError> {
    let mut command = crate::process::command(tool);
    command.args(arguments).current_dir(cwd);
    for (name, value) in environment {
        command.env(name, value);
    }
    output_of(tool, command, consume_stderr_line)
}

/// Run a program that `stop_running` can end. Its output has the lines of
/// stderr that nobody has consumed.
fn output_of(
    tool: &Path,
    mut command: std::process::Command,
    mut consume_stderr_line: impl FnMut(&str) -> bool,
) -> Result<Output, TexeError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|source| TexeError::Spawn {
        tool: tool.to_path_buf(),
        source,
    })?;
    let stdout = child
        .stdout
        .take()
        .expect("stdout was configured as a pipe");
    let stderr = child
        .stderr
        .take()
        .expect("stderr was configured as a pipe");
    let child = Listed::new(child);
    let stdout_reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = std::io::BufReader::new(stdout).read_to_end(&mut bytes);
        (result, bytes)
    });

    let mut captured_stderr = Vec::new();
    let mut stderr = std::io::BufReader::new(stderr);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = stderr
            .read_until(b'\n', &mut line)
            .map_err(|source| TexeError::Io {
                path: tool.to_path_buf(),
                source,
            })?;
        if read == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        if !consume_stderr_line(text.trim_end_matches(['\r', '\n'])) {
            captured_stderr.extend_from_slice(&line);
        }
    }
    let status = child.wait().map_err(|source| TexeError::Io {
        path: tool.to_path_buf(),
        source,
    })?;
    let (stdout_result, stdout) = stdout_reader.join().map_err(|_| {
        TexeError::Build(format!(
            "stdout reader for {} terminated unexpectedly",
            tool.display()
        ))
    })?;
    stdout_result.map_err(|source| TexeError::Io {
        path: tool.to_path_buf(),
        source,
    })?;
    Ok(Output {
        status,
        stdout,
        stderr: captured_stderr,
    })
}

pub(crate) fn raw_engine_output(
    tool: &Path,
    arguments: &[OsString],
    cwd: &Path,
    environment: &[(OsString, OsString)],
) -> Result<Output, TexeError> {
    output_with_removed_environment(tool, arguments, cwd, environment, is_engine_search_variable)
}

/// The official Biber binaries are self-contained PAR executables. Keep their
/// internal loader state and Perl module search independent of the caller,
/// just as managed TeX runs ignore inherited Kpathsea searches.
pub(crate) fn raw_bundled_biber_output(
    tool: &Path,
    arguments: &[OsString],
    cwd: &Path,
    environment: &[(OsString, OsString)],
) -> Result<Output, TexeError> {
    output_with_removed_environment(tool, arguments, cwd, environment, |name| {
        is_engine_search_variable(name) || is_standalone_perl_variable(name)
    })
}

pub(super) fn search_path_from(roots: &[&Path], working_directory: &Path) -> OsString {
    let separator = if cfg!(windows) { ';' } else { ':' };
    let value = roots
        .iter()
        .map(|root| {
            if *root == Path::new(".") {
                ".".to_string()
            } else {
                let path = engine_path_from(root, working_directory);
                let path = path.to_string_lossy();
                format!("{path}//")
            }
        })
        .collect::<Vec<_>>()
        .join(&separator.to_string());
    OsString::from(value)
}

/// TeX Live accepts forward slashes on every supported platform, while some
/// Kpathsea command-line inputs interpret native Windows backslashes
/// inconsistently.
pub(super) fn engine_path(path: &Path) -> OsString {
    #[cfg(windows)]
    {
        let path = path.to_string_lossy();
        let path = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            format!("//{unc}")
        } else if let Some(local) = path.strip_prefix(r"\\?\") {
            local.to_string()
        } else {
            path.into_owned()
        };
        OsString::from(path.replace('\\', "/"))
    }
    #[cfg(not(windows))]
    {
        path.as_os_str().to_os_string()
    }
}

/// Keep Windows search variables free of non-ASCII ancestor names. Kpathsea's
/// Windows environment parser is not Unicode-safe, while relative paths are
/// resolved from the Unicode-aware process working directory.
///
/// Elsewhere, only paths with characters that Kpathsea gives a meaning become
/// relative, and only when that leaves these characters out.
pub(super) fn engine_path_from(path: &Path, working_directory: &Path) -> OsString {
    if (cfg!(windows) || has_search_syntax(path))
        && let Some(relative) = relative_path(path, working_directory)
        && (cfg!(windows) || !has_search_syntax(&relative))
    {
        return engine_path(&relative);
    }
    engine_path(path)
}

/// Kpathsea has no way to quote these: separators of a search path, brace
/// expansion, variables, home folders and comments.
fn has_search_syntax(path: &Path) -> bool {
    path.to_string_lossy()
        .contains([',', ';', ':', '{', '}', '$', '~', '%'])
}

fn relative_path(path: &Path, working_directory: &Path) -> Option<PathBuf> {
    if path.is_relative() {
        return Some(path.to_path_buf());
    }
    if !working_directory.is_absolute() {
        return None;
    }

    let mut ancestor = working_directory;
    let mut relative = PathBuf::new();
    loop {
        if let Ok(suffix) = path.strip_prefix(ancestor) {
            if !suffix.as_os_str().is_empty() {
                if relative.as_os_str().is_empty() {
                    relative.push(".");
                }
                relative.push(suffix);
            }
            return Some(if relative.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                relative
            });
        }
        ancestor = ancestor.parent()?;
        relative.push("..");
    }
}

/// Kpathsea gives a program-qualified search variable precedence over the
/// generic one. Set both so a locked search path remains authoritative when
/// the engine selects a format-specific program name.
pub(super) fn engine_input_environment(
    program: &str,
    search: OsString,
) -> [(OsString, OsString); 4] {
    [
        (OsString::from("TEXINPUTS"), search.clone()),
        (
            OsString::from(format!("TEXINPUTS_{program}")),
            search.clone(),
        ),
        (OsString::from("LUAINPUTS"), search.clone()),
        (OsString::from(format!("LUAINPUTS_{program}")), search),
    ]
}

/// A managed run sees only the managed binaries. Adding the host's `/usr/bin`
/// here would reintroduce exactly the ambient dependency the managed provider
/// exists to remove.
pub(super) fn managed_path(binary_dir: &Path) -> OsString {
    binary_dir.as_os_str().to_os_string()
}

/// Shell escape is an explicit reproducibility opt-out, so in that mode the
/// project may reach host commands after the pinned managed binaries. So may
/// Biber where there is no managed runtime.
pub(super) fn shell_escape_path(binary_dir: &Path) -> OsString {
    let paths = std::iter::once(binary_dir.to_path_buf()).chain(
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>()),
    );
    std::env::join_paths(paths).unwrap_or_else(|_| managed_path(binary_dir))
}

/// TeX wraps its log at 79 columns (80 for `LuaTeX`), splitting the paths and
/// messages that texe, editors and hosts read from it. Write each line whole, and
/// as much of the text around an error as TeX can show, half of it for what it has
/// not read yet.
pub(super) fn unwrapped_log_environment() -> [(OsString, OsString); 3] {
    [
        ("max_print_line", "10000"),
        ("error_line", "254"),
        ("half_error_line", "127"),
    ]
    .map(|(name, value)| (OsString::from(name), OsString::from(value)))
}

/// Pins every clock the engine can observe: `SOURCE_DATE_EPOCH` fixes the PDF
/// `/CreationDate`, `/ModDate`, and `/ID`, while `FORCE_SOURCE_DATE` also fixes
/// `\today` and friends so the typeset content matches.
pub(super) fn source_date_environment(epoch: &str) -> [(OsString, OsString); 2] {
    [
        (
            OsString::from("SOURCE_DATE_EPOCH"),
            OsString::from(epoch.to_string()),
        ),
        (OsString::from("FORCE_SOURCE_DATE"), OsString::from("1")),
    ]
}

fn is_engine_search_variable(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name.starts_with("TEX")
            || name.starts_with("LUA")
            || name.starts_with("FONTCONFIG")
            || name == "OSFONTDIR"
    })
}

fn is_standalone_perl_variable(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| name.starts_with("PAR_") || name.starts_with("PERL"))
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};
    use std::path::Path;

    #[cfg(not(windows))]
    use crate::build::process::search_path_from;
    use crate::build::process::{
        engine_input_environment, engine_path, engine_path_from, is_engine_search_variable,
        is_standalone_perl_variable, managed_path, shell_escape_path,
    };

    #[test]
    fn managed_path_exposes_no_host_binaries() {
        let value = managed_path(Path::new("/data/texe/toolchains/runtime/bin/x86_64-linux"));
        let value = value.to_string_lossy();
        assert_eq!(value, "/data/texe/toolchains/runtime/bin/x86_64-linux");
        assert!(!value.contains("/usr/bin"));
    }

    #[test]
    fn shell_escape_path_places_the_pinned_tools_first() {
        let value = shell_escape_path(Path::new("/managed/bin"));
        assert_eq!(
            std::env::split_paths(&value).next().as_deref(),
            Some(Path::new("/managed/bin"))
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn folders_with_search_syntax_are_named_from_the_working_directory() {
        for name in ["Cats, dogs", "a;b", "a:b", "{a}", "~a", "100%", "$HOME"] {
            let project = Path::new("/home/ada").join(name);
            let output = project.join(".texe/build/output");
            let texmf = project.join(".texe/texmf");
            assert_eq!(engine_path_from(&texmf, &project), "./.texe/texmf");
            assert_eq!(engine_path_from(&texmf, &output), "../../texmf");
            assert_eq!(
                search_path_from(
                    &[Path::new("."), &texmf, Path::new("/data/texmf-dist")],
                    &project
                ),
                ".:./.texe/texmf//:/data/texmf-dist//"
            );
        }
        // Others keep their absolute paths, and so do those that this does not help.
        for path in ["/home/ada/Über #1 & co/.texe", "/other, data/texmf"] {
            assert_eq!(
                engine_path_from(Path::new(path), Path::new("/home/ada/Über #1 & co")),
                path
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn kpathsea_search_paths_use_windows_separators_and_portable_slashes() {
        assert_eq!(
            crate::build::process::search_path_from(
                &[
                    Path::new("."),
                    Path::new(r"C:\project\.texe\build\output"),
                    Path::new(r"C:\project\.texe\texmf"),
                    Path::new(r"D:\runtime\texmf-dist"),
                ],
                Path::new(r"C:\project"),
            ),
            ".;./.texe/build/output//;./.texe/texmf//;D:/runtime/texmf-dist//"
        );
    }

    #[cfg(windows)]
    #[test]
    fn kpathsea_paths_can_escape_to_project_siblings_without_repeating_unicode_ancestors() {
        let project = Path::new(r"\\?\C:\Users\Ada\Research Δ Results");
        let output = project.join(r".texe\build\output\chapters");
        assert_eq!(
            engine_path_from(&project.join(".texe/texmf"), &output),
            "../../../texmf"
        );
        assert_eq!(engine_path_from(project, &output), "../../../..");
    }

    #[test]
    fn managed_engine_clears_inherited_tex_lua_and_font_searches() {
        for name in [
            "TEXINPUTS",
            "TEXMFHOME",
            "LUAINPUTS",
            "LUA_PATH",
            "LUA_CPATH",
            "FONTCONFIG_FILE",
            "FONTCONFIG_PATH",
            "OSFONTDIR",
        ] {
            assert!(is_engine_search_variable(OsStr::new(name)), "{name}");
        }
        assert!(!is_engine_search_variable(OsStr::new("PATH")));
        assert!(!is_engine_search_variable(OsStr::new("SOURCE_DATE_EPOCH")));
    }

    #[test]
    fn bundled_biber_clears_inherited_par_and_perl_loader_state() {
        for name in [
            "PAR_INITIALIZED",
            "PAR_TEMP",
            "PAR_GLOBAL_TMPDIR",
            "PERL5LIB",
            "PERLLIB",
            "PERL5OPT",
            "PERLIO",
        ] {
            assert!(is_standalone_perl_variable(OsStr::new(name)), "{name}");
        }
        assert!(!is_standalone_perl_variable(OsStr::new("PATH")));
        assert!(!is_standalone_perl_variable(OsStr::new("BIBINPUTS")));
    }

    #[test]
    fn engine_inputs_override_generic_and_program_specific_searches() {
        assert_eq!(
            engine_input_environment("pdflatex", OsString::from("/locked//")),
            [
                ("TEXINPUTS", "/locked//"),
                ("TEXINPUTS_pdflatex", "/locked//"),
                ("LUAINPUTS", "/locked//"),
                ("LUAINPUTS_pdflatex", "/locked//"),
            ]
            .map(|(name, value)| (OsString::from(name), OsString::from(value)))
        );
    }

    #[test]
    fn engine_paths_use_the_platforms_kpathsea_spelling() {
        let path = engine_path(Path::new(r"C:\project\texmf\pdflatex.ini"));
        if cfg!(windows) {
            assert_eq!(path, "C:/project/texmf/pdflatex.ini");
            assert_eq!(
                engine_path(Path::new(r"\\?\C:\project\texmf\pdflatex.ini")),
                "C:/project/texmf/pdflatex.ini"
            );
            assert_eq!(
                engine_path(Path::new(r"\\?\UNC\server\share\texmf\pdflatex.ini")),
                "//server/share/texmf/pdflatex.ini"
            );
        } else {
            assert_eq!(path, r"C:\project\texmf\pdflatex.ini");
        }
    }
}
