use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::TexeError;
use crate::config::ProjectManifest;
use crate::integrations::IntegrationReport;
use crate::ux;

mod language_server;
mod settings;

pub(crate) use settings::{
    preview as preview_vscode, preview_manifest as preview_vscode_manifest, record_editor_error,
    remove as remove_vscode,
};

// Rust only infers .exe on Windows; VS Code ships a code.cmd launcher.
fn code_command() -> Command {
    crate::process::command(if cfg!(windows) { "code.cmd" } else { "code" })
}

fn code_version() -> std::io::Result<std::process::ExitStatus> {
    code_command()
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
}

pub(crate) fn vscode_available() -> bool {
    code_version().is_ok_and(|status| status.success())
}

pub(crate) fn setup_vscode(
    root: &Path,
    open: bool,
    allow_settings_prompt: bool,
) -> Result<IntegrationReport, TexeError> {
    let mut report = IntegrationReport::default();
    let preview = settings::preview(root)?;
    let conflicts = preview["conflicts"].as_array().expect("conflicts");
    let replace_project_settings = !conflicts.is_empty()
        && allow_settings_prompt
        && ux::TerminalCapabilities::detect().can_prompt()
        && ux::prompt(
            cliclack::confirm(format!("Replace these conflicting settings? {conflicts:?}"))
                .initial_value(false)
                .interact(),
        )?;
    let settings_outcome = settings::configure(root, replace_project_settings)?;
    match settings_outcome {
        settings::ProjectSettingsOutcome::Created => report
            .messages
            .push("created .vscode/settings.json with texe's editor defaults".to_string()),
        settings::ProjectSettingsOutcome::Replaced => report.messages.push(
            "merged texe settings into .vscode/settings.json; recorded reversible changes"
                .to_string(),
        ),
        settings::ProjectSettingsOutcome::Preserved => report
            .messages
            .push("texe settings are already current".to_string()),
    }
    if settings_outcome != settings::ProjectSettingsOutcome::Preserved {
        report.messages.push(
            "VS Code will build with texe and show the project-root PDF in an editor tab"
                .to_string(),
        );
    }
    report.messages.push(
        "VS Code will open the project folder directly; texe does not create a separate workspace"
            .to_string(),
    );
    report.messages.push(
        "VS Code may open this new folder in Restricted Mode; choose Trust to enable Citet language tools and builds"
            .to_string(),
    );

    let code_available = match code_version() {
        Ok(status) if status.success() => true,
        Ok(status) => {
            report.warn(format!(
                "the VS Code command returned {status}; setup finished, but VS Code was not opened"
            ));
            false
        }
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            report.warn(
                "the VS Code command is unavailable; setup finished, but VS Code was not opened",
            );
            false
        }
        Err(source) => {
            return Err(TexeError::Spawn {
                tool: PathBuf::from("code"),
                source,
            });
        }
    };
    if code_available {
        ensure_citet(&mut report);
    }
    if open && code_available {
        report.append(open_vscode(root)?);
    }
    Ok(report)
}

/// Citet is distributed from citet.eu, not the VS Code Marketplace; its
/// standalone tex-ls dependency still comes from the Marketplace.
const CITET_VSIX_URL: &str = "https://citet.eu/downloads/citet.vsix";
const TEX_LS_EXTENSION: &str = "backmatter.tex-ls";
/// Bound what a misbehaving server can make texe hold in memory.
const MAX_CITET_VSIX_BYTES: u64 = 64 * 1024 * 1024;

fn ensure_citet(report: &mut IntegrationReport) {
    match install_citet(CITET_VSIX_URL) {
        Ok(()) => report.messages.push(
            "installed the latest Citet extension from citet.eu and tex-ls from the VS Code Marketplace"
                .into(),
        ),
        Err(failure) => report.warn(format!(
            "{failure}; install {CITET_VSIX_URL} with \"Extensions: Install from VSIX...\" or use `texe build` in a terminal"
        )),
    }
}

/// Download Citet, hand it to VS Code with tex-ls, and remove the download.
/// Failures come back as a sentence naming the step that failed.
fn install_citet(url: &str) -> Result<(), String> {
    let vsix = download_citet(url)
        .map_err(|error| format!("could not download the Citet extension from {url} ({error})"))?;
    let result = code_command()
        .args(install_arguments(&vsix))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = std::fs::remove_file(&vsix);
    match result {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!(
            "VS Code could not install the Citet and tex-ls extensions ({status})"
        )),
        Err(error) => Err(format!(
            "could not run VS Code to install the Citet and tex-ls extensions ({error})"
        )),
    }
}

fn install_arguments(vsix: &Path) -> Vec<std::ffi::OsString> {
    vec![
        "--install-extension".into(),
        vsix.into(),
        "--install-extension".into(),
        TEX_LS_EXTENSION.into(),
        "--force".into(),
    ]
}

/// Fetch the VSIX into a new temporary file; VS Code recognizes a local
/// extension by its `.vsix` suffix.
fn download_citet(url: &str) -> Result<PathBuf, String> {
    use std::io::{Read as _, Write as _};

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent(concat!("texe/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(crate::toolchain::CONNECT_TIMEOUT))
        .timeout_per_read(Some(crate::toolchain::READ_TIMEOUT))
        .build()
        .into();
    let response = agent.get(url).call().map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_CITET_VSIX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_CITET_VSIX_BYTES {
        return Err(format!(
            "the download exceeds {} MiB",
            MAX_CITET_VSIX_BYTES / 1024 / 1024
        ));
    }
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err("the download is not a VSIX package".into());
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    let path = std::env::temp_dir().join(format!("texe-citet-{}-{nanos}.vsix", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if let Err(error) = file.write_all(&bytes) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(format!("{}: {error}", path.display()));
    }
    Ok(path)
}

pub(crate) fn open_vscode(root: &Path) -> Result<IntegrationReport, TexeError> {
    open_with(code_command(), root)
}

fn open_with(mut code: Command, root: &Path) -> Result<IntegrationReport, TexeError> {
    let manifest = settings::project_manifest(root)?;
    let targets = open_targets(root, &manifest);
    let source = &targets[0];
    let pdf = targets.get(1);
    let mut report = IntegrationReport::default();
    match code
        .arg(root)
        .args(&targets)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_) => {
            let message = pdf.map_or_else(
                || format!("opened {} in VS Code", source.display()),
                |pdf| {
                    format!(
                        "opened {} and {} in VS Code",
                        source.display(),
                        pdf.display()
                    )
                },
            );
            report.messages.push(message);
            report.opened = true;
        }
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            report.warn("the VS Code command is unavailable; open the paper folder manually");
        }
        Err(source) => {
            return Err(TexeError::Spawn {
                tool: PathBuf::from("code"),
                source,
            });
        }
    }
    Ok(report)
}

fn open_targets(root: &Path, manifest: &ProjectManifest) -> Vec<PathBuf> {
    let source = root.join(&manifest.project.entry);
    let stem = manifest
        .project
        .entry
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("main.tex"));
    let pdf = root.join(stem).with_extension("pdf");
    let mut targets = vec![source];
    if pdf.is_file() {
        // Citet opens the project PDF beside the source after activation.
        targets.push(pdf);
    }
    targets
}

pub(crate) fn configure_vscode(root: &Path, replace: bool) -> Result<IntegrationReport, TexeError> {
    settings::configure(root, replace)?;
    Ok(IntegrationReport {
        messages: vec!["updated texe's VS Code settings".into()],
        ..IntegrationReport::default()
    })
}

pub(crate) fn configure_vscode_owned(root: &Path) -> Result<IntegrationReport, TexeError> {
    settings::configure_owned(root)?;
    Ok(IntegrationReport {
        messages: vec!["updated texe-owned VS Code settings; preserved user overrides".into()],
        ..IntegrationReport::default()
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::config::ProjectManifest;
    use crate::integrations::vscode::open_targets;

    /// Answer one connection with `response` from a loopback listener.
    fn serve_once(response: Vec<u8>) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let task = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("connection");
            let mut request = [0_u8; 4096];
            let _ = socket.read(&mut request).expect("request");
            socket.write_all(&response).expect("response");
        });
        (format!("http://{address}/downloads/citet.vsix"), task)
    }

    #[test]
    fn citet_installs_from_a_downloaded_vsix_and_tex_ls_from_the_marketplace() {
        let package = b"PK\x03\x04citet extension";
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            package.len()
        )
        .into_bytes();
        response.extend_from_slice(package);
        let (url, task) = serve_once(response);
        let vsix = super::download_citet(&url).expect("downloaded VSIX");
        task.join().expect("server");
        assert_eq!(vsix.extension().and_then(|ext| ext.to_str()), Some("vsix"));
        assert_eq!(fs::read(&vsix).expect("VSIX file"), package);
        let arguments = super::install_arguments(&vsix);
        fs::remove_file(&vsix).expect("remove VSIX");
        assert_eq!(
            arguments,
            [
                "--install-extension".into(),
                vsix.into_os_string(),
                "--install-extension".into(),
                "backmatter.tex-ls".into(),
                "--force".into(),
            ]
        );
    }

    #[test]
    fn a_missing_citet_download_names_the_failed_step() {
        let (url, task) = serve_once(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        );
        let failure = super::install_citet(&url).unwrap_err();
        task.join().expect("server");
        assert!(
            failure.starts_with("could not download the Citet extension from"),
            "{failure}"
        );
        assert!(failure.contains("404"), "{failure}");
    }

    /// Put a stand-in for the VS Code launcher into a new directory.
    fn launcher(bin: &std::path::Path) -> std::path::PathBuf {
        fs::create_dir_all(bin).expect("launcher directory");
        let launcher = bin.join(if cfg!(windows) { "code.cmd" } else { "code" });
        fs::write(
            &launcher,
            if cfg!(windows) {
                "@echo off\r\necho native-launcher\r\n"
            } else {
                "#!/bin/sh\necho native-launcher\n"
            },
        )
        .expect("launcher");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755))
                .expect("executable launcher");
        }
        launcher
    }

    #[test]
    fn launches_vscode_from_a_directory_with_spaces() {
        let scratch = tempfile::tempdir().expect("temporary directory");
        let bin = scratch.path().join("VS Code/bin");
        launcher(&bin);
        let output = super::code_command()
            .env("PATH", &bin)
            .arg("--version")
            .output()
            .expect("launch VS Code shim");
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "native-launcher"
        );
    }

    #[test]
    fn opening_reports_whether_vscode_started() {
        let scratch = tempfile::tempdir().expect("temporary directory");
        let paper = scratch.path().join("unavailable paper");
        fs::create_dir(&paper).expect("paper");
        fs::write(
            paper.join("texe.toml"),
            toml::to_string(&manifest()).expect("manifest text"),
        )
        .expect("manifest");
        let open = |code| super::open_with(super::Command::new(code), &paper).expect("open");
        let missing = open(scratch.path().join("no-launcher"));
        assert!(!missing.opened);
        assert_eq!(missing.warnings, missing.messages);
        assert_eq!(missing.warnings.len(), 1);

        let started = open(launcher(&scratch.path().join("bin")));
        assert!(started.opened);
        assert_eq!(started.messages.len(), 1);
        assert!(started.warnings.is_empty(), "{:?}", started.warnings);
    }

    fn manifest() -> ProjectManifest {
        toml::from_str(
            r#"
schema = "texe.project/v1"
[project]
entry = "main.tex"
[toolchain]
engine = "pdflatex"
"#,
        )
        .expect("manifest")
    }

    #[test]
    fn opens_an_existing_pdf_after_the_source() {
        let directory = tempfile::tempdir().expect("temporary directory");
        fs::write(directory.path().join("main.pdf"), b"%PDF").expect("pdf");

        let targets = open_targets(directory.path(), &manifest());

        assert_eq!(
            targets,
            [
                directory.path().join("main.tex"),
                directory.path().join("main.pdf")
            ]
        );
    }

    #[test]
    fn only_opens_the_source_before_the_first_build() {
        let directory = tempfile::tempdir().expect("temporary directory");

        let targets = open_targets(directory.path(), &manifest());

        assert_eq!(targets, [directory.path().join("main.tex")]);
    }
}
