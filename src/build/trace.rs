use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
#[cfg(windows)]
use std::path::Component;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::TexeError;
use crate::build::process::checked_output;
use crate::build::warnings::ErrorContext as _;
use crate::package::PqtyClient;
use crate::toolchain::ResolvedToolchain;

const TRACE_SCHEMA: &str = "pqty.trace/v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InputTrace {
    schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    producer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment_fingerprint: Option<String>,
    inputs: Vec<TraceInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TraceInput {
    requested: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved: Option<String>,
    scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TraceEnvironment {
    fingerprint: String,
}

pub(super) struct TraceRequest<'a> {
    pub(super) project_root: &'a Path,
    pub(super) tools: &'a PqtyClient,
    pub(super) toolchain: &'a ResolvedToolchain,
    pub(super) environment_path: &'a Path,
    pub(super) texmf: &'a Path,
    pub(super) output_dir: &'a Path,
    pub(super) log_path: &'a Path,
    pub(super) recorder_path: &'a Path,
    pub(super) managed_format_root: Option<&'a Path>,
    pub(super) discovery: bool,
    pub(super) trace_path: &'a Path,
    /// Ask the registry for the font definitions LaTeX looked for and did not
    /// find, except those already known to be absent from the registry
    /// snapshot. `None` (a frozen build) asks nothing.
    pub(super) font_definition_probes: Option<&'a BTreeSet<String>>,
}

/// A question to the registry rather than a requirement: LaTeX continues
/// without the file, so an input no provider ships must not fail the build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Probe {
    pub(super) requested: String,
    /// The spelling to ask for when this one has no provider.
    pub(super) fallback: Option<String>,
}

pub(super) fn create(request: &TraceRequest<'_>) -> Result<Vec<Probe>, TexeError> {
    let recorder = super::generated::optional(
        request.project_root,
        request.output_dir,
        request.recorder_path,
        super::generated::MAX_METADATA,
    )?;
    let environment = read_environment(request.environment_path)?;
    super::generated::optional(
        request.project_root,
        request.project_root,
        request.trace_path,
        super::generated::MAX_METADATA,
    )?;
    super::generated::validate_parent(request.project_root, request.trace_path)?;
    let mut trace = if recorder.is_some() {
        let mut arguments = vec![
            OsString::from("--fls"),
            request.recorder_path.as_os_str().to_os_string(),
            OsString::from("--environment"),
            request.environment_path.as_os_str().to_os_string(),
        ];
        let mut roots = vec![
            ClassificationRoot::new("--project-root", request.project_root)?,
            ClassificationRoot::new("--output-root", request.output_dir)?,
            ClassificationRoot::new("--package-root", request.texmf)?,
        ];
        if request.discovery && request.toolchain.managed.is_none() {
            roots.push(ClassificationRoot::new(
                "--package-root",
                &request.toolchain.texmf_dist,
            )?);
        }
        for root in &request.toolchain.engine_roots {
            roots.push(ClassificationRoot::new("--engine-root", root)?);
        }
        if let Some(format_root) = request.managed_format_root {
            roots.push(ClassificationRoot::new("--engine-root", format_root)?);
        }
        add_recorder_root_aliases(&mut roots, request.recorder_path, request.project_root);
        push_classification_roots(&mut arguments, &roots);
        arguments.push(OsString::from("--output"));
        arguments.push(request.trace_path.as_os_str().to_os_string());
        checked_output(
            &request.tools.trace_adapter,
            &arguments,
            request.project_root,
            &[],
        )
        .map_err(|error| error.context("could not adapt engine recorder trace"))?;
        read_trace(request.trace_path)?
    } else {
        InputTrace {
            schema: TRACE_SCHEMA.to_string(),
            producer: Some(format!("texe/{}", env!("CARGO_PKG_VERSION"))),
            environment_fingerprint: Some(environment.fingerprint),
            inputs: Vec::new(),
        }
    };

    let log = super::generated::optional(
        request.project_root,
        request.output_dir,
        request.log_path,
        super::generated::MAX_METADATA,
    )?
    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    .unwrap_or_default();
    let existing = trace
        .inputs
        .iter()
        .map(|input| input.requested.clone())
        .collect::<BTreeSet<_>>();
    for (requested, kind) in missing_package_inputs(&log, request.texmf) {
        if !existing.contains(&requested) {
            trace.inputs.push(TraceInput {
                requested,
                resolved: None,
                scope: "package".to_string(),
                kind: Some(kind),
            });
        }
    }
    let probes = request
        .font_definition_probes
        .map(|absent| add_font_definition_probes(&mut trace, &log, absent))
        .unwrap_or_default();
    write_trace(request.project_root, request.trace_path, &mut trace)?;
    Ok(probes)
}

/// Ask the registry for the font definitions the log reports missing.
fn add_font_definition_probes(
    trace: &mut InputTrace,
    log: &str,
    absent: &BTreeSet<String>,
) -> Vec<Probe> {
    let traced = trace
        .inputs
        .iter()
        .map(|input| input.requested.clone())
        .collect::<BTreeSet<_>>();
    let mut probes = Vec::new();
    for probe in font_definition_probes(log, absent) {
        if traced.contains(&probe.requested) {
            continue;
        }
        trace.inputs.push(TraceInput {
            requested: probe.requested.clone(),
            resolved: None,
            scope: "package".to_string(),
            kind: Some("tex".to_string()),
        });
        probes.push(probe);
    }
    probes
}

fn write_trace(
    project_root: &Path,
    trace_path: &Path,
    trace: &mut InputTrace,
) -> Result<(), TexeError> {
    trace.inputs.sort_by(|left, right| {
        (&left.scope, &left.requested, &left.resolved).cmp(&(
            &right.scope,
            &right.requested,
            &right.resolved,
        ))
    });
    trace.inputs.dedup();
    let mut bytes = serde_json::to_vec_pretty(&trace).map_err(|source| TexeError::Json {
        path: trace_path.to_path_buf(),
        source,
    })?;
    bytes.push(b'\n');
    super::generated::write(project_root, trace_path, &bytes)
}

/// Font definition files LaTeX looked for and did not find, as it names them
/// (`OT1ptm.fd`). Selecting a family without its package (`\fontfamily{ptm}`,
/// a class that sets `\rmdefault`) only logs this and substitutes a font.
pub(super) fn missing_font_definitions(log: &str) -> BTreeSet<String> {
    logical_log_lines(log)
        .iter()
        .filter_map(|line| missing_nfss_definition(line))
        .collect()
}

/// The registry questions for a log's missing font definitions. LaTeX reads
/// the lowercase name first and the name as written second, so ask in that
/// order and never for a name the registry snapshot is known not to have.
fn font_definition_probes(log: &str, absent: &BTreeSet<String>) -> Vec<Probe> {
    let mut probes = Vec::new();
    for name in missing_font_definitions(log) {
        let folded = name.to_ascii_lowercase();
        let as_written = (name != folded && !absent.contains(&name)).then_some(name);
        let probe = if absent.contains(&folded) {
            let Some(requested) = as_written else {
                continue;
            };
            Probe {
                requested,
                fallback: None,
            }
        } else {
            Probe {
                requested: folded,
                fallback: as_written,
            }
        };
        if !probes.contains(&probe) {
            probes.push(probe);
        }
    }
    probes
}

/// Remove the probes convergence could not answer from a trace, recording
/// them as absent and asking for their fallback spelling instead. Returns
/// false, leaving the trace alone, when anything else is unresolved too: a
/// real missing input still fails the build.
pub(super) fn drop_unanswered_probes(
    project_root: &Path,
    trace_path: &Path,
    unresolved: &[String],
    probes: &mut Vec<Probe>,
    absent: &mut BTreeSet<String>,
) -> Result<bool, TexeError> {
    if unresolved.is_empty()
        || !unresolved
            .iter()
            .all(|requested| probes.iter().any(|probe| probe.requested == *requested))
    {
        return Ok(false);
    }
    let mut trace = read_trace(trace_path)?;
    for requested in unresolved {
        let Some(position) = probes
            .iter()
            .position(|probe| probe.requested == *requested)
        else {
            continue;
        };
        let probe = probes.remove(position);
        trace
            .inputs
            .retain(|input| input.resolved.is_some() || input.requested != probe.requested);
        absent.insert(probe.requested);
        if let Some(fallback) = probe.fallback
            && !trace.inputs.iter().any(|input| input.requested == fallback)
        {
            trace.inputs.push(TraceInput {
                requested: fallback.clone(),
                resolved: None,
                scope: "package".to_string(),
                kind: Some("tex".to_string()),
            });
            probes.push(Probe {
                requested: fallback,
                fallback: None,
            });
        }
    }
    write_trace(project_root, trace_path, &mut trace)?;
    Ok(true)
}

/// The native engine has packages of its own, which are a part of the engine. It reports
/// them like those of the lock, but no provider has to have them: some are made
/// for the native engine, and TeX Live does not know their names.
pub(super) fn accept_bundled_files(
    project_root: &Path,
    trace_path: &Path,
    texmf: &Path,
) -> Result<(), TexeError> {
    let mut trace = read_trace(trace_path)?;
    let mut changed = false;
    for input in &mut trace.inputs {
        let file = input.resolved.as_ref().filter(|_| input.scope == "package");
        if file.is_some_and(|file| !texmf.join(file).is_file()) {
            input.resolved = None;
            input.scope = "engine".to_string();
            changed = true;
        }
    }
    if changed {
        write_trace(project_root, trace_path, &mut trace)?;
    }
    Ok(())
}

struct ClassificationRoot {
    flag: &'static str,
    #[cfg(windows)]
    canonical: PathBuf,
    aliases: Vec<PathBuf>,
}

impl ClassificationRoot {
    fn new(flag: &'static str, root: &Path) -> Result<Self, TexeError> {
        let canonical = canonical_root(root)?;
        let mut aliases = if flag == "--project-root" {
            vec![canonical.clone()]
        } else {
            vec![root.to_path_buf()]
        };
        if canonical != root && flag != "--project-root" {
            aliases.push(canonical.clone());
        }
        Ok(Self {
            flag,
            #[cfg(windows)]
            canonical,
            aliases,
        })
    }
}

fn push_classification_roots(arguments: &mut Vec<OsString>, roots: &[ClassificationRoot]) {
    for root in roots {
        for alias in &root.aliases {
            arguments.push(OsString::from(root.flag));
            arguments.push(alias.as_os_str().to_os_string());
        }
    }
}

#[cfg(not(windows))]
fn add_recorder_root_aliases(
    _roots: &mut [ClassificationRoot],
    _recorder_path: &Path,
    _working_directory: &Path,
) {
}

/// TeX Live on Windows can write an 8.3 spelling such as `RUNNER~1` to its
/// recorder even when it opened the file through the corresponding long path.
/// pqty-fls deliberately classifies paths lexically, so teach it only aliases
/// whose filesystem identity we can prove.
#[cfg(windows)]
fn add_recorder_root_aliases(
    roots: &mut [ClassificationRoot],
    recorder_path: &Path,
    working_directory: &Path,
) {
    let Ok(contents) = super::generated::text_local(recorder_path, super::generated::MAX_METADATA)
    else {
        return;
    };
    let mut working_directory = absolute_lexical(working_directory, working_directory);
    let mut seen = BTreeSet::new();

    propagate_root_aliases(roots);
    for line in contents.lines() {
        if let Some(path) = line.strip_prefix("PWD ") {
            if !path.is_empty() {
                working_directory = absolute_lexical(Path::new(path), &working_directory);
                add_working_directory_aliases(roots, &working_directory);
            }
            continue;
        }
        let Some(path) = line.strip_prefix("INPUT ") else {
            continue;
        };
        let recorded = absolute_lexical(Path::new(path), &working_directory);
        if !seen.insert(recorded.clone())
            || roots
                .iter()
                .any(|root| root.aliases.iter().any(|alias| recorded.starts_with(alias)))
        {
            continue;
        }
        let Ok(canonical_recorded) = fs::canonicalize(&recorded) else {
            continue;
        };
        for root in roots.iter_mut() {
            let Some(alias) =
                equivalent_root_alias(&recorded, &canonical_recorded, &root.canonical)
            else {
                continue;
            };
            if !root.aliases.contains(&alias)
                && fs::canonicalize(&alias).is_ok_and(|path| path == root.canonical)
            {
                root.aliases.push(alias);
            }
        }
        propagate_root_aliases(roots);
    }
}

#[cfg(windows)]
fn add_working_directory_aliases(roots: &mut [ClassificationRoot], recorded: &Path) {
    let Some(project) = roots.first() else {
        return;
    };
    if !recorder_spelling_matches(recorded, &project.canonical) {
        return;
    }
    let project = project.canonical.clone();
    for (index, root) in roots.iter_mut().enumerate() {
        let Ok(relative) = root.canonical.strip_prefix(&project) else {
            continue;
        };
        let alias = recorded.join(relative);
        if index == 0 {
            root.aliases.clear();
            root.aliases.push(alias);
        } else if !root.aliases.contains(&alias) {
            root.aliases.push(alias);
        }
    }
}

/// The Windows recorder can replace a non-ASCII character that is absent from
/// the active code page with `?`. Accept that spelling only for the exact
/// working directory texe supplied to the child process.
#[cfg(windows)]
fn recorder_spelling_matches(recorded: &Path, expected: &Path) -> bool {
    let Some(recorded) = portable_windows_path(recorded) else {
        return false;
    };
    let Some(expected) = portable_windows_path(expected) else {
        return false;
    };
    let mut expected = expected.chars();
    recorded.chars().all(|observed| {
        expected.next().is_some_and(|actual| {
            (observed == '?' && !actual.is_ascii())
                || observed == actual
                || (observed.is_ascii()
                    && actual.is_ascii()
                    && observed.eq_ignore_ascii_case(&actual))
        })
    }) && expected.next().is_none()
}

#[cfg(windows)]
fn portable_windows_path(path: &Path) -> Option<String> {
    let path = path.to_str()?;
    let path = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_string()
    };
    Some(path.replace('\\', "/"))
}

#[cfg(windows)]
fn propagate_root_aliases(roots: &mut [ClassificationRoot]) {
    let mut candidates = Vec::new();
    for parent in roots.iter() {
        for (index, child) in roots.iter().enumerate() {
            let Ok(relative) = child.canonical.strip_prefix(&parent.canonical) else {
                continue;
            };
            if relative.as_os_str().is_empty() {
                continue;
            }
            candidates.extend(
                parent
                    .aliases
                    .iter()
                    .map(|alias| (index, alias.join(relative))),
            );
        }
    }
    for (index, alias) in candidates {
        let root = &mut roots[index];
        if !root.aliases.contains(&alias)
            && fs::canonicalize(&alias).is_ok_and(|path| path == root.canonical)
        {
            root.aliases.push(alias);
        }
    }
}

#[cfg(windows)]
fn equivalent_root_alias(
    recorded: &Path,
    canonical_recorded: &Path,
    canonical_root: &Path,
) -> Option<PathBuf> {
    let relative = canonical_recorded.strip_prefix(canonical_root).ok()?;
    let mut alias = recorded.to_path_buf();
    for _ in relative.components() {
        alias.pop().then_some(())?;
    }
    Some(alias)
}

#[cfg(windows)]
fn absolute_lexical(path: &Path, relative_to: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        relative_to.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

fn canonical_root(root: &Path) -> Result<PathBuf, TexeError> {
    fs::canonicalize(root).map_err(|source| TexeError::Io {
        path: root.to_path_buf(),
        source,
    })
}

pub(super) fn runtime_provider_requirements(log_path: &Path) -> Vec<String> {
    let log = super::generated::log_local(log_path).unwrap_or_default();
    let mut providers = BTreeSet::new();
    for line in logical_log_lines(&log) {
        if let Some(provider) = missing_pdftex_type1_provider(line.as_ref()) {
            insert_font_provider_requirements(&mut providers, provider);
        }
    }
    let missfont = log_path.with_file_name("missfont.log");
    for line in super::generated::log_local(&missfont)
        .unwrap_or_default()
        .lines()
    {
        if let Some(provider) = missing_mktexpk_provider(line) {
            insert_font_provider_requirements(&mut providers, provider);
        }
    }
    providers.into_iter().map(ToString::to_string).collect()
}

fn insert_font_provider_requirements(
    providers: &mut BTreeSet<&'static str>,
    provider: &'static str,
) {
    providers.insert(provider);
    if provider == "cm-super" {
        // cm-super carries the scalable Type 1 outlines and maps; TeX Live's
        // separate ec provider carries the TFM metrics those outlines use.
        providers.insert("ec");
    }
}

fn read_trace(path: &Path) -> Result<InputTrace, TexeError> {
    let text = super::generated::read_local(path, super::generated::MAX_METADATA)?;
    let trace: InputTrace = serde_json::from_slice(&text).map_err(|source| TexeError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    if trace.schema != TRACE_SCHEMA {
        return Err(TexeError::Build(format!(
            "trace adapter emitted schema {}; expected {TRACE_SCHEMA}",
            trace.schema
        )));
    }
    Ok(trace)
}

fn read_environment(path: &Path) -> Result<TraceEnvironment, TexeError> {
    let text = super::generated::read_local(path, super::generated::MAX_METADATA)?;
    serde_json::from_slice(&text).map_err(|source| TexeError::Json {
        path: path.to_path_buf(),
        source,
    })
}

fn missing_package_inputs(log: &str, texmf: &Path) -> Vec<(String, String)> {
    let mut missing = BTreeSet::new();
    for line in logical_log_lines(log) {
        let line = diagnostic_message(line.as_ref());
        if let Some((requested, kind)) = missing_file_input(line) {
            missing.insert((requested, kind));
        }
        if let Some((requested, kind)) = missing_tex_input(line) {
            missing.insert((requested, kind));
        }
        if let Some(language) = missing_babel_language(line) {
            let requested = babel_language_definition(texmf, &language)
                .unwrap_or_else(|| format!("{language}.ldf"));
            missing.insert((requested, "tex".to_string()));
        }
        if let Some(requested) = missing_tikz_library(line) {
            missing.insert((requested, "tex".to_string()));
        }
        if let Some(requested) = missing_biblatex_style(line) {
            missing.insert((requested, "bibliography".to_string()));
        }
        if let Some(requested) = missing_font_metric(line) {
            missing.insert((requested, "font-metric".to_string()));
        }
        if let Some(requested) = missing_luatex_font_metric(line) {
            missing.insert((requested, "font-metric".to_string()));
        }
        if let Some((requested, kind)) = missing_fontspec_file(line) {
            missing.insert((requested, kind));
        }
        if let Some(requested) = missing_pdftex_type1_file(line) {
            missing.insert((requested, "type1-font".to_string()));
        }
        if let Some(requested) = missing_pdftex_encoding_file(line) {
            missing.insert((requested, "encoding".to_string()));
        }
        if let Some(requested) = missing_lua_module(line) {
            missing.insert((requested, "data".to_string()));
        }
    }
    missing.into_iter().collect()
}

fn logical_log_lines(log: &str) -> Vec<Cow<'_, str>> {
    let physical = log.lines().collect::<Vec<_>>();
    let Some(width) = crate::diagnostics::log::log_wrap_width(log) else {
        return physical.into_iter().map(Cow::Borrowed).collect();
    };
    let mut logical = Vec::with_capacity(physical.len());
    let mut start = 0;
    while start < physical.len() {
        let mut end = start;
        while end + 1 < physical.len() && physical[end].len() == width {
            end += 1;
        }
        if end == start {
            logical.push(Cow::Borrowed(physical[start]));
        } else {
            logical.push(Cow::Owned(physical[start..=end].concat()));
        }
        start = end + 1;
    }
    logical
}

// TeX emits either `! message` or `path:line: message`. Strip only
// a numeric file/line prefix, including Windows drive letters, before matching
// diagnostic-specific text. Ordinary source/log lines remain unchanged.
fn diagnostic_message(line: &str) -> &str {
    if line.starts_with("! ") {
        return line;
    }
    for (offset, _) in line.match_indices(": ") {
        if let Some((_, number)) = line[..offset].rsplit_once(':')
            && !number.is_empty()
            && number.bytes().all(|byte| byte.is_ascii_digit())
        {
            return &line[offset + 2..];
        }
    }
    line
}

fn missing_file_input(line: &str) -> Option<(String, String)> {
    let marker = ["File `", "file `"]
        .into_iter()
        .find(|marker| line.contains(marker))?;
    let start = line.find(marker)? + marker.len();
    let tail = &line[start..];
    let end = tail.find('\'')?;
    if !tail[end..].contains("not found") {
        return None;
    }
    let requested = tail[..end].trim();
    if !is_safe_registry_file_request(requested) {
        return None;
    }
    let extension = Path::new(requested)
        .extension()
        .and_then(OsStr::to_str)?
        .to_ascii_lowercase();
    let kind = match extension.as_str() {
        "sty" | "cls" | "def" | "fd" | "cfg" | "clo" | "ldf" => "tex",
        "tex" => "data",
        "bst" => "bibliography",
        _ => return None,
    };
    Some((requested.to_string(), kind.to_string()))
}

fn is_safe_registry_file_request(requested: &str) -> bool {
    !requested.is_empty()
        && !requested.starts_with('/')
        && !requested.contains('\\')
        && requested
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

fn missing_tex_input(line: &str) -> Option<(String, String)> {
    let requested = line
        .strip_prefix("! ")
        .unwrap_or(line)
        .strip_prefix("I can't find file `")?
        .strip_suffix("'.")?
        .trim();
    if requested.contains(['/', '\\', '#', '{', '}', ' '])
        || !requested
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return None;
    }
    let extension = Path::new(requested)
        .extension()
        .and_then(OsStr::to_str)?
        .to_ascii_lowercase();
    let kind = match extension.as_str() {
        "sty" | "cls" | "def" | "fd" | "cfg" | "clo" | "ldf" => "tex",
        "bst" => "bibliography",
        _ => return None,
    };
    Some((requested.to_string(), kind.to_string()))
}

fn missing_fontspec_file(line: &str) -> Option<(String, String)> {
    let start = line.find("The font \"")? + "The font \"".len();
    let tail = &line[start..];
    let end = tail.find('"')?;
    if !tail[end..].contains("cannot be found") {
        return None;
    }
    let font = tail[..end].trim();
    if font.is_empty()
        || font.contains(['/', '\\', '#', '{', '}'])
        || !font
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b' '))
    {
        return None;
    }
    let extension = Path::new(font)
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("otf") => Some((font.to_string(), "open-type-font".to_string())),
        Some("ttf") => Some((font.to_string(), "true-type-font".to_string())),
        Some(_) => None,
        None => Some((fontspec_regular_stem(font), "font-family".to_string())),
    }
}

fn fontspec_regular_stem(font: &str) -> String {
    let compact = font.replace(' ', "");
    if compact.contains('-') {
        return compact;
    }
    for suffix in ["BoldItalic", "Regular", "Italic", "Bold"] {
        if compact
            .to_ascii_lowercase()
            .ends_with(&suffix.to_ascii_lowercase())
        {
            let stem = &compact[..compact.len() - suffix.len()];
            return format!("{stem}-{suffix}");
        }
    }
    format!("{compact}-Regular")
}

fn missing_pdftex_type1_file(line: &str) -> Option<String> {
    let marker = "(file ";
    let start = line.find(marker)? + marker.len();
    let tail = &line[start..];
    let end = tail.find(')')?;
    // pdfTeX wraps this diagnostic after "Type" in ordinary 79-column logs.
    if !tail[end..].contains("cannot open Type") {
        return None;
    }
    let requested = tail[..end].trim();
    let extension = Path::new(requested)
        .extension()
        .and_then(OsStr::to_str)?
        .to_ascii_lowercase();
    (matches!(extension.as_str(), "pfb" | "pfa") && is_safe_registry_file_request(requested))
        .then(|| requested.to_string())
}

fn missing_pdftex_encoding_file(line: &str) -> Option<String> {
    let (_, tail) = line.split_once("(file ")?;
    let (requested, message) = tail.split_once(')')?;
    let requested = requested.trim();
    (message.contains("cannot open encoding file for reading")
        && Path::new(requested)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("enc"))
        && is_safe_registry_file_request(requested))
    .then(|| requested.to_string())
}

/// `OT1ptm.fd` from `LaTeX Font Info:    No file OT1ptm.fd. on input line 3.`
/// (or the bare `No file OT1ptm.fd.` older kernels wrote).
fn missing_nfss_definition(line: &str) -> Option<String> {
    let tail = &line[line.find("No file ")? + "No file ".len()..];
    let requested = tail.split_whitespace().next()?;
    let requested = requested.strip_suffix('.').unwrap_or(requested);
    if !requested.to_ascii_lowercase().ends_with(".fd")
        || requested.len() <= ".fd".len()
        || !requested
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'))
    {
        return None;
    }
    Some(requested.to_string())
}

fn missing_babel_language(line: &str) -> Option<String> {
    // TeX's `-file-line-error` mode prefixes package diagnostics with the
    // originating path and line number, while older/non-file-line logs begin
    // the same message with `!`. Match the stable Babel text in either form.
    let marker = "Package babel Error: Unknown option '";
    let tail = &line[line.find(marker)? + marker.len()..];
    let end = tail.find('\'')?;
    let language = tail[..end].trim();
    if language.is_empty()
        || language.contains(['/', '\\', '.', '#', '{', '}'])
        || !language
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return None;
    }
    Some(language.to_string())
}

/// Babel's user-facing language name is not always its definition filename:
/// for example `russian` is implemented by `russianb.ldf`. The already locked
/// Babel locale descriptor records that mapping, so use it instead of asking
/// pqty for a filename that TeX Live does not publish.
fn babel_language_definition(texmf: &Path, language: &str) -> Option<String> {
    let filename = format!("babel-{language}.tex");
    let mut pending = vec![texmf.join("tex/generic/babel/locale")];
    let mut candidates = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).ok()?.flatten() {
            let path = entry.path();
            let file_type = entry.file_type().ok()?;
            if file_type.is_dir() {
                pending.push(path);
            } else if entry.file_name() == OsStr::new(&filename) && file_type.is_file() {
                candidates.push(path);
            }
        }
    }
    candidates.sort();
    let [descriptor] = candidates.as_slice() else {
        return None;
    };
    let descriptor = fs::read_to_string(descriptor).ok()?;
    let marker = "\\BabelDefinitionFile{0}{";
    let tail = &descriptor[descriptor.find(marker)? + marker.len()..];
    let end = tail.find('}')?;
    let module = tail[..end].trim();
    if module.is_empty()
        || !module
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(format!("{module}.ldf"))
}

fn missing_tikz_library(line: &str) -> Option<String> {
    let tail = line
        .strip_prefix("! ")
        .unwrap_or(line)
        .strip_prefix("Package tikz Error: I did not find the tikz library '")?;
    let end = tail.find('\'')?;
    let library = tail[..end].trim();
    if library.is_empty()
        || library.contains(['/', '\\', '.', '#', '{', '}', ' '])
        || !library
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(format!("tikzlibrary{library}.code.tex"))
}

fn missing_biblatex_style(line: &str) -> Option<String> {
    let tail = line
        .strip_prefix("! ")
        .unwrap_or(line)
        .strip_prefix("Package biblatex Error: Style '")?;
    let end = tail.find('\'')?;
    let style = tail[..end].trim();
    if !tail[end..].contains("not found")
        || style.is_empty()
        || style.contains(['/', '\\', '.', '#', '{', '}', ' '])
        || !style
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(format!("{style}.bbx"))
}

fn missing_font_metric(line: &str) -> Option<String> {
    let line = line
        .strip_prefix("! ")
        .unwrap_or(line)
        .strip_prefix("Font ")?;
    let (_, tail) = line.split_once('=')?;
    let metric = tail.split_whitespace().next()?.trim();
    if metric.eq_ignore_ascii_case("nullfont")
        || metric.eq_ignore_ascii_case("nullfont.tfm")
        || metric.is_empty()
        || metric.contains(['/', '\\', '#', '{', '}'])
        || !metric
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        || !line.contains("not loadable: Metric (TFM) file")
    {
        return None;
    }
    if metric.to_ascii_lowercase().ends_with(".tfm") {
        Some(metric.to_string())
    } else {
        Some(format!("{metric}.tfm"))
    }
}

fn missing_luatex_font_metric(line: &str) -> Option<String> {
    let tail = line
        .strip_prefix("! ")
        .unwrap_or(line)
        .strip_prefix("Font ")?;
    let (_, metric_description) = tail.rsplit_once('=')?;
    let metric = metric_description.split_whitespace().next()?.trim();
    if metric.eq_ignore_ascii_case("nullfont")
        || metric.eq_ignore_ascii_case("nullfont.tfm")
        || !tail.contains("not loadable: metric data")
        || metric.is_empty()
        || !metric
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return None;
    }
    if metric.to_ascii_lowercase().ends_with(".tfm") {
        Some(metric.to_string())
    } else {
        Some(format!("{metric}.tfm"))
    }
}

fn missing_pdftex_type1_provider(line: &str) -> Option<&'static str> {
    let pdftex = line.find("pdftex (file ")?;
    let line = &line[pdftex..];
    let start = line.find("(file ")? + "(file ".len();
    let tail = &line[start..];
    let end = tail.find(')')?;
    if !tail[end..].contains(": Font ") {
        return None;
    }
    let font = tail[..end].trim().to_ascii_lowercase();
    if font.starts_with("ec") || font.starts_with("tc") {
        // The managed runtime deliberately has no Metafont/mktexpk process.
        // cm-super supplies the Type 1 replacements and map fragments for the
        // EC/TC T1 and TS1 families; the caller pairs it with `ec` metrics.
        Some("cm-super")
    } else {
        None
    }
}

/// The provider a failed font request in `missfont.log` needs. `mktextfm`
/// asks only for metrics, which `ec` ships; `cm-super`'s 62 MiB of Type 1
/// outlines are needed only when glyphs are drawn, which is when pdfTeX asks
/// `mktexpk` for a bitmap instead.
fn missing_mktexpk_provider(line: &str) -> Option<&'static str> {
    let (provider, command) = if let Some(command) = line.strip_prefix("mktexpk ") {
        ("cm-super", command)
    } else {
        ("ec", line.strip_prefix("mktextfm ")?)
    };
    let font = command.split_whitespace().next_back()?.to_ascii_lowercase();
    (font.starts_with("ec") || font.starts_with("tc")).then_some(provider)
}

fn missing_lua_module(line: &str) -> Option<String> {
    let start = line.find("module '")? + "module '".len();
    let tail = &line[start..];
    let end = tail.find('\'')?;
    if !tail[end..].contains("not found") {
        return None;
    }
    let leaf = tail[..end].rsplit('.').next()?.trim();
    if leaf.is_empty() || leaf.contains(['/', '\\']) {
        return None;
    }
    Some(format!("{leaf}.lua"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    #[cfg(unix)]
    use crate::build::trace::canonical_root;
    use crate::build::trace::{
        InputTrace, Probe, TRACE_SCHEMA, TraceInput, accept_bundled_files, drop_unanswered_probes,
        font_definition_probes, missing_babel_language, missing_font_definitions,
        missing_font_metric, missing_fontspec_file, missing_package_inputs,
        missing_pdftex_type1_provider, read_trace, runtime_provider_requirements, write_trace,
    };
    #[cfg(windows)]
    use crate::build::trace::{equivalent_root_alias, recorder_spelling_matches};

    /// The line the LaTeX kernel writes when a family has no definition file:
    /// the build carries on in Computer Modern.
    const SUBSTITUTED_FAMILIES: &str = "\
LaTeX Font Info:    No file OT1ptm.fd. on input line 3.
LaTeX Font Warning: Font shape `OT1/ptm/m/n' undefined
(Font)              using `OT1/cmr/m/n' instead on input line 3.
LaTeX Font Info:    No file OMSptm.fd. on input line 5.
LaTeX Font Info:    No file t1custom.fd. on input line 7.
No file LGRcmr.fd.
LaTeX Info: No file main.aux.
No file ../escape.fd.
";

    fn names(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(ToString::to_string).collect()
    }

    fn probe(requested: &str, fallback: Option<&str>) -> Probe {
        Probe {
            requested: requested.to_string(),
            fallback: fallback.map(str::to_string),
        }
    }

    #[test]
    fn substituted_font_families_are_read_from_the_kernel_log_line() {
        assert_eq!(
            missing_font_definitions(SUBSTITUTED_FAMILIES),
            names(&["LGRcmr.fd", "OMSptm.fd", "OT1ptm.fd", "t1custom.fd"])
        );
        // A missing font definition is a question, never a hard requirement.
        assert_eq!(
            missing_package_inputs(SUBSTITUTED_FAMILIES, Path::new("/missing-texmf")),
            []
        );
    }

    #[test]
    fn only_files_outside_the_locked_tree_belong_to_native_engine() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let (texmf, trace) = (root.join(".texe/texmf"), root.join(".texe/trace.json"));
        fs::create_dir_all(texmf.join("tex")).unwrap();
        fs::write(texmf.join("tex/locked.sty"), "").unwrap();
        let input = |name: &str, resolved: bool| TraceInput {
            requested: name.to_string(),
            resolved: resolved.then(|| format!("tex/{name}")),
            scope: "package".to_string(),
            kind: None,
        };
        let inputs = [
            ("locked.sty", true),
            ("bundled.sty", true),
            ("absent.sty", false),
        ];
        let mut written = InputTrace {
            schema: TRACE_SCHEMA.to_string(),
            producer: None,
            environment_fingerprint: None,
            inputs: inputs.map(|(name, found)| input(name, found)).to_vec(),
        };
        write_trace(root, &trace, &mut written).unwrap();
        accept_bundled_files(root, &trace, &texmf).unwrap();
        let inputs = read_trace(&trace).unwrap().inputs;
        let scope = |name: &str| {
            let found = inputs.iter().find(|one| one.requested == name);
            found.map(|one| (one.scope.as_str(), one.resolved.is_some()))
        };
        assert_eq!(scope("locked.sty"), Some(("package", true)));
        assert_eq!(scope("bundled.sty"), Some(("engine", false)));
        assert_eq!(scope("absent.sty"), Some(("package", false)));
    }

    #[test]
    fn font_definitions_are_asked_for_as_latex_reads_them() {
        assert_eq!(
            font_definition_probes(SUBSTITUTED_FAMILIES, &BTreeSet::new()),
            [
                probe("lgrcmr.fd", Some("LGRcmr.fd")),
                probe("omsptm.fd", Some("OMSptm.fd")),
                probe("ot1ptm.fd", Some("OT1ptm.fd")),
                probe("t1custom.fd", None),
            ]
        );
        // What the registry is known not to have is not asked again.
        assert_eq!(
            font_definition_probes(
                SUBSTITUTED_FAMILIES,
                &names(&["lgrcmr.fd", "omsptm.fd", "OMSptm.fd", "t1custom.fd"])
            ),
            [
                probe("LGRcmr.fd", None),
                probe("ot1ptm.fd", Some("OT1ptm.fd"))
            ]
        );
    }

    #[test]
    fn unanswered_font_probes_leave_the_trace_and_are_remembered() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let trace_path = directory.path().join("trace.json");
        let input = |requested: &str, resolved: Option<&str>| TraceInput {
            requested: requested.to_string(),
            resolved: resolved.map(str::to_string),
            scope: "package".to_string(),
            kind: Some("tex".to_string()),
        };
        let trace = InputTrace {
            schema: TRACE_SCHEMA.to_string(),
            producer: None,
            environment_fingerprint: None,
            inputs: vec![
                input("article.cls", Some("tex/latex/base/article.cls")),
                input("omsxyz.fd", None),
                input("ot1ptm.fd", None),
            ],
        };
        fs::write(&trace_path, serde_json::to_vec(&trace).unwrap()).expect("trace");
        let mut probes = vec![
            probe("omsxyz.fd", Some("OMSxyz.fd")),
            probe("ot1ptm.fd", None),
        ];
        let mut absent = BTreeSet::new();

        // Something that is not a probe is unresolved too: a real failure.
        assert!(
            !drop_unanswered_probes(
                directory.path(),
                &trace_path,
                &["omsxyz.fd".to_string(), "mystyle.sty".to_string()],
                &mut probes,
                &mut absent,
            )
            .unwrap()
        );
        assert!(absent.is_empty());

        assert!(
            drop_unanswered_probes(
                directory.path(),
                &trace_path,
                &["omsxyz.fd".to_string()],
                &mut probes,
                &mut absent,
            )
            .unwrap()
        );
        assert_eq!(absent, names(&["omsxyz.fd"]));
        assert_eq!(probes, [probe("ot1ptm.fd", None), probe("OMSxyz.fd", None)]);
        let requested = read_trace(&trace_path)
            .unwrap()
            .inputs
            .into_iter()
            .map(|input| input.requested)
            .collect::<Vec<_>>();
        assert_eq!(requested, ["OMSxyz.fd", "article.cls", "ot1ptm.fd"]);

        // The spelling as written has no provider either: nothing is left to ask.
        assert!(
            drop_unanswered_probes(
                directory.path(),
                &trace_path,
                &["OMSxyz.fd".to_string()],
                &mut probes,
                &mut absent,
            )
            .unwrap()
        );
        assert_eq!(absent, names(&["OMSxyz.fd", "omsxyz.fd"]));
        assert_eq!(probes, [probe("ot1ptm.fd", None)]);
    }

    #[cfg(unix)]
    #[test]
    fn classification_roots_include_supplied_and_canonical_aliases() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let physical = directory.path().join("physical");
        let alias = directory.path().join("alias");
        fs::create_dir(&physical).expect("physical directory");
        std::os::unix::fs::symlink(&physical, &alias).expect("directory alias");

        let mut arguments = Vec::new();
        let roots =
            [super::ClassificationRoot::new("--engine-root", &alias)
                .expect("classification roots")];
        super::push_classification_roots(&mut arguments, &roots);
        let canonical = physical.canonicalize().expect("physical root");
        assert_eq!(canonical_root(&alias).expect("canonical root"), canonical);
        assert_eq!(
            arguments,
            [
                std::ffi::OsString::from("--engine-root"),
                alias.into_os_string(),
                std::ffi::OsString::from("--engine-root"),
                canonical.clone().into_os_string(),
            ]
        );

        let project =
            [super::ClassificationRoot::new("--project-root", &physical).expect("project root")];
        let mut arguments = Vec::new();
        super::push_classification_roots(&mut arguments, &project);
        assert_eq!(
            arguments,
            [
                std::ffi::OsString::from("--project-root"),
                canonical.into_os_string(),
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn recorder_alias_preserves_the_windows_spelling_of_a_proven_root() {
        let recorded =
            Path::new(r"c:\Users\RUNNER~1\AppData\Local\texe\runtime\texmf-dist\web2c\texmf.cnf");
        let canonical_recorded = Path::new(
            r"\\?\C:\Users\runneradmin\AppData\Local\texe\runtime\texmf-dist\web2c\texmf.cnf",
        );
        let canonical_root = Path::new(r"\\?\C:\Users\runneradmin\AppData\Local\texe\runtime");
        assert_eq!(
            equivalent_root_alias(recorded, canonical_recorded, canonical_root),
            Some(Path::new(r"c:\Users\RUNNER~1\AppData\Local\texe\runtime").to_path_buf())
        );
    }

    #[cfg(windows)]
    #[test]
    fn recorder_working_directory_allows_only_non_ascii_substitution() {
        let expected = Path::new(r"\\?\C:\Users\Ada\Research Δ Results");
        assert!(recorder_spelling_matches(
            Path::new(r"c:\Users\Ada\Research ? Results"),
            expected
        ));
        assert!(!recorder_spelling_matches(
            Path::new(r"c:\Users\Ada\Research X Results"),
            expected
        ));
        assert!(!recorder_spelling_matches(
            Path::new(r"c:\Users\?da\Research Δ Results"),
            expected
        ));
    }

    #[test]
    fn parses_only_package_shaped_missing_files() {
        let log = r#"
! LaTeX Error: File `xcolor.sty' not found.
! LaTeX Error: File `article.cls' not found.
! LaTeX Error: File `ushyphex.tex' not found.
! LaTeX Error: File `../untrusted.tex' not found.
! Package fontenc Error: Encoding file `lgrenc.def' not found.
! Package babel Error: Unknown option 'english'.
! Package tikz Error: I did not find the tikz library 'tikzmark'. I looked for
! Package biblatex Error: Style 'ieee' not found.
! I can't find file `RoyalIn.fd'.
! Font TS1/cmr/m/n/10.95=tcrm1095 at 10.95pt not loadable: Metric (TFM) file no
! Font \=txsyc at 10.95pt not loadable: metric data not found or bad.
! Font \U/MnSymbolC/m/n/10.95=MnSymbolC10 at 10.95pt not loadable: metric data n
ot found or bad.
! Font \SOUL@tt=ectt1000 not loadable: metric data not found or bad.
! Font \T1/pbk/l/n/10=nullfont not loadable: Metric (TFM) file not found.
(fontspec)                The font "texgyretermes-regular" cannot be found;
(fontspec)                The font "Inconsolatazi4" cannot be found;
!pdfTeX error: pdftex (file putb8a.pfb): cannot open Type
 1 font file for reading
[\directlua]:1: module 'luaotfload-main' not found:
No file LGRcmr.fd.
"#;
        assert_eq!(
            missing_package_inputs(log, Path::new("/missing-texmf")),
            vec![
                (
                    "Inconsolatazi4-Regular".to_string(),
                    "font-family".to_string()
                ),
                ("MnSymbolC10.tfm".to_string(), "font-metric".to_string()),
                ("RoyalIn.fd".to_string(), "tex".to_string()),
                ("article.cls".to_string(), "tex".to_string()),
                ("ectt1000.tfm".to_string(), "font-metric".to_string()),
                ("english.ldf".to_string(), "tex".to_string()),
                ("ieee.bbx".to_string(), "bibliography".to_string()),
                ("lgrenc.def".to_string(), "tex".to_string()),
                ("luaotfload-main.lua".to_string(), "data".to_string()),
                ("putb8a.pfb".to_string(), "type1-font".to_string()),
                ("tcrm1095.tfm".to_string(), "font-metric".to_string()),
                (
                    "texgyretermes-regular".to_string(),
                    "font-family".to_string()
                ),
                (
                    "tikzlibrarytikzmark.code.tex".to_string(),
                    "tex".to_string()
                ),
                ("txsyc.tfm".to_string(), "font-metric".to_string()),
                ("ushyphex.tex".to_string(), "data".to_string()),
                ("xcolor.sty".to_string(), "tex".to_string())
            ]
        );
    }

    #[test]
    fn file_line_diagnostics_discover_metrics_tikz_and_encodings() {
        let log = r"C:\paper\main.tex:4: Font OT1/pplx/m/n/10=pplr9t at 10pt not loadable: Metric (TFM) file not found.
/project/main.tex:5: Package tikz Error: I did not find the tikz library 'quantikz'.
/project/main.tex:6: Font \SOUL@tt=ectt1000 not loadable: metric data not found or bad.
!pdfTeX error: pdftex (file texnansi.enc): cannot open encoding file for reading
!pdfTeX error: pdftex (file ../secret.enc): cannot open encoding file for reading
/project/main.tex:7: I can't find file `RoyalIn.fd'.
/project/main.tex:8: Font T1/cmr/m/n/10=nullfont not loadable: Metric (TFM) file not found.";
        assert_eq!(
            missing_package_inputs(log, Path::new("/missing-texmf")),
            vec![
                ("RoyalIn.fd".into(), "tex".into()),
                ("ectt1000.tfm".into(), "font-metric".into()),
                ("pplr9t.tfm".into(), "font-metric".into()),
                ("texnansi.enc".into(), "encoding".into()),
                ("tikzlibraryquantikz.code.tex".into(), "tex".into()),
            ]
        );
        assert_eq!(
            super::diagnostic_message("chapter: Font text"),
            "chapter: Font text"
        );
    }

    #[test]
    fn rejects_unsafe_babel_option_text() {
        assert_eq!(
            missing_babel_language("! Package babel Error: Unknown option '../english'."),
            None
        );
        assert_eq!(
            missing_babel_language("! Package babel Error: Unknown option 'english.ini'."),
            None
        );
        assert_eq!(
            missing_font_metric(
                "! Font T1/cmr/m/n/10=../../secret at 10pt not loadable: Metric (TFM) file"
            ),
            None
        );
        assert_eq!(
            missing_pdftex_type1_provider(
                "ux-runtime/bin/pdftex (file tcrm1000): Font tcrm1000 at 6"
            ),
            Some("cm-super")
        );
        assert_eq!(
            missing_pdftex_type1_provider(
                "!pdfTeX error: /runtime/pdftex (file cmr10): Font cmr10 at 600"
            ),
            None
        );
        assert_eq!(
            missing_fontspec_file("(fontspec) The font \"../../secret\" cannot be found;"),
            None
        );
    }

    #[test]
    fn detects_babel_language_in_file_line_error_output() {
        assert_eq!(
            missing_babel_language(
                "/project/.texe/texmf/tex/generic/babel/babel.sty:4330: \
                 Package babel Error: Unknown option 'english'."
            ),
            Some("english".to_string())
        );
    }

    #[test]
    fn detects_babel_language_when_tex_wraps_the_diagnostic_marker() {
        let log = format!(
            "{}Package b\nabel Error: Unknown option 'english'.",
            "x".repeat(70)
        );
        assert_eq!(
            missing_package_inputs(&log, Path::new("/missing-texmf")),
            vec![("english.ldf".to_string(), "tex".to_string())]
        );
    }

    #[test]
    fn babel_language_diagnostics_follow_the_locked_locale_mapping() {
        let directory = tempfile::tempdir().expect("temporary TEXMF");
        let locale = directory
            .path()
            .join("tex/generic/babel/locale/ru/babel-russian.tex");
        fs::create_dir_all(locale.parent().expect("locale parent")).expect("locale directory");
        fs::write(&locale, b"\\BabelDefinitionFile{0}{russianb}{}%\n").expect("locale descriptor");

        assert_eq!(
            missing_package_inputs(
                "! Package babel Error: Unknown option 'russian'.",
                directory.path(),
            ),
            vec![("russianb.ldf".to_string(), "tex".to_string())]
        );
    }

    #[test]
    fn detects_wrapped_pdftex_ec_font_failures() {
        assert_eq!(
            missing_pdftex_type1_provider(
                "ux-runtime/bin/pdftex (file ecrm3583): Font ecrm3583 at 600 not found"
            ),
            Some("cm-super")
        );
    }

    #[test]
    fn detects_ec_fonts_from_missfont_artifact() {
        let directory = tempfile::tempdir().expect("temporary engine output");
        let log = directory.path().join("document.log");
        fs::write(&log, b"ordinary TeX log\n").expect("engine log");
        fs::write(
            directory.path().join("missfont.log"),
            b"mktexpk --mfmode / --bdpi 600 --mag 1+0/600 --dpi 600 ecrm3583\n\
              mktextfm ecti1000\n",
        )
        .expect("missfont log");

        assert_eq!(
            runtime_provider_requirements(&log),
            vec!["cm-super".to_string(), "ec".to_string()]
        );
    }

    #[test]
    fn a_byte_that_is_not_utf8_does_not_hide_missing_fonts() {
        let directory = tempfile::tempdir().expect("temporary engine output");
        let log = directory.path().join("document.log");
        let missfont = directory.path().join("missfont.log");
        let expected = ["cm-super", "ec"];
        fs::write(
            &log,
            b"[]\\T1/cmr/m/n/10 f\xfcr\n\
              pdftex (file ecrm3583): Font ecrm3583 at 600 not found\n",
        )
        .expect("engine log");
        assert_eq!(runtime_provider_requirements(&log), expected);

        fs::write(&log, b"ordinary TeX log\n").expect("engine log");
        fs::write(&missfont, b"mktextfm f\xfcr\nmktexpk --dpi 600 ecrm3583\n")
            .expect("missfont log");
        assert_eq!(runtime_provider_requirements(&log), expected);
    }

    #[test]
    fn a_missing_lualatex_metric_is_found_in_a_log_wrapped_at_80_bytes() {
        // LuaTeX wraps at 80 bytes where pdfTeX wraps at 79.
        let log = "luaotfload | db : Reload initiated (formats: otf,ttf,ttc); reason: Font \"cmex7\" \n\
                   not found.\n\
                   /tmp/claude-1000/-home-stef-personal-code-backmatter/56a3d0f2-67b4-4c1c-bf1f-43a\n\
                   58bd2c1bc/scratchpad/luamath/main.tex:4: Font \\OMX/cmex/m/n/7=cmex7 at 7pt not l\n\
                   oadable: metric data not found or bad.\n";
        assert_eq!(
            missing_package_inputs(log, Path::new("/missing-texmf")),
            vec![("cmex7.tfm".to_string(), "font-metric".to_string())]
        );
    }

    #[test]
    fn an_unwrapped_log_keeps_lines_that_happen_to_fill_79_bytes() {
        let full = format!(
            "{}\n! LaTeX Error: File `missing.sty' not found.\n",
            "x".repeat(79)
        );
        let log = format!("{}\n{full}", "y".repeat(120));
        assert_eq!(
            missing_package_inputs(&log, Path::new("/missing-texmf")),
            vec![("missing.sty".to_string(), "tex".to_string())]
        );
    }

    #[test]
    fn a_metric_only_ec_request_needs_ec_and_not_the_type1_outlines() {
        // `\usepackage[T1]{fontenc}` before `\usepackage{lmodern}` loads the
        // ecrm1000 metrics once and never typesets with them.
        let directory = tempfile::tempdir().expect("temporary engine output");
        let log = directory.path().join("document.log");
        fs::write(&log, b"ordinary TeX log\n").expect("engine log");
        fs::write(
            directory.path().join("missfont.log"),
            b"mktextfm ecrm1000\nmktextfm tcrm1000\n",
        )
        .expect("missfont log");

        assert_eq!(runtime_provider_requirements(&log), vec!["ec".to_string()]);
    }
}
