//! The Unix installer and uninstaller, run against a local archive.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The archive name `install.sh` expects on this computer, if it supports it.
/// The published crate carries these tests but not the installer scripts.
fn bundle_name() -> Option<&'static str> {
    if !Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("scripts/install.sh")
        .is_file()
    {
        return None;
    }
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("texe-x86_64-linux"),
        ("macos", "aarch64") => Some("texe-aarch64-macos"),
        ("macos", "x86_64") => Some("texe-x86_64-macos"),
        _ => None,
    }
}

fn login_profile() -> &'static str {
    if cfg!(target_os = "macos") {
        ".zprofile"
    } else {
        ".profile"
    }
}

fn run(command: &mut Command) -> Output {
    let output = command.output().expect("run command");
    assert!(
        output.status.success(),
        "{command:?} failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// A command suite archive with placeholder programs and valid checksums.
fn archive(directory: &Path, bundle: &str) -> PathBuf {
    let bin = directory.join(bundle).join("bin");
    fs::create_dir_all(&bin).expect("bundle");
    for program in ["texe", "pqty", "pqty-fls"] {
        fs::write(bin.join(program), format!("#!/bin/sh\necho {program}\n")).expect("program");
    }
    let checksum = if Command::new("sha256sum").arg("--version").output().is_ok() {
        "sha256sum bin/* > SHA256SUMS"
    } else {
        "shasum -a 256 bin/* > SHA256SUMS"
    };
    run(Command::new("sh")
        .arg("-c")
        .arg(checksum)
        .current_dir(directory.join(bundle)));
    let archive = directory.join(format!("{bundle}.tar.gz"));
    run(Command::new("tar")
        .arg("-C")
        .arg(directory)
        .arg("-czf")
        .arg(&archive)
        .arg(bundle));
    archive
}

fn script(name: &str, home: &Path, shell: &str, arguments: &[&str]) -> Output {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join(name);
    run(Command::new("bash")
        .arg(script)
        .args(arguments)
        .env_clear()
        .env("HOME", home)
        .env("SHELL", shell)
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("TMPDIR", home.join("tmp")))
}

fn blocks(file: &Path) -> usize {
    fs::read_to_string(file)
        .unwrap_or_default()
        .matches("# >>> texe PATH")
        .count()
}

#[test]
fn the_installer_puts_texe_on_the_path_of_the_shell_in_use() {
    let Some(bundle) = bundle_name() else {
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let home = directory.path().join("home");
    fs::create_dir_all(home.join("tmp")).expect("home");
    let archive = archive(&directory.path().join("archive"), bundle);
    let archive = archive.to_str().expect("archive path");
    let profile = home.join(login_profile());
    let zshrc = home.join(".zshrc");
    let bashrc = home.join(".bashrc");
    let fish = home.join(".config/fish/config.fish");
    fs::write(&zshrc, "# my own zsh settings\n").expect("zshrc");

    // fish reads neither ~/.profile nor ~/.zprofile.
    script("install.sh", &home, "/usr/bin/fish", &["--from", archive]);
    assert!(home.join(".local/bin/texe").is_file());
    assert_eq!(blocks(&profile), 1);
    assert_eq!(
        fs::read_to_string(&fish).expect("fish configuration"),
        "\n# >>> texe PATH\nfish_add_path --global \"$HOME/.local/bin\"\n# <<< texe PATH\n"
    );
    assert_eq!(blocks(&zshrc), 0);
    assert!(!bashrc.exists());

    // zsh does not read ~/.profile; installing again adds nothing twice.
    script("install.sh", &home, "/bin/zsh", &["--from", archive]);
    script("install.sh", &home, "/bin/zsh", &["--from", archive]);
    script("install.sh", &home, "/bin/bash", &["--from", archive]);
    for file in [&profile, &zshrc, &bashrc, &fish] {
        assert_eq!(blocks(file), 1, "{}", file.display());
    }
    let zsh = fs::read_to_string(&zshrc).expect("zshrc");
    assert!(zsh.starts_with("# my own zsh settings\n"), "{zsh}");
    assert!(
        zsh.contains("export PATH=\"$HOME/.local/bin:$PATH\""),
        "{zsh}"
    );

    script("uninstall.sh", &home, "/bin/zsh", &[]);
    assert!(!home.join(".local/bin/texe").exists());
    for file in [&profile, &zshrc, &bashrc, &fish] {
        assert_eq!(blocks(file), 0, "{}", file.display());
        assert!(
            !fs::read_to_string(file).unwrap().contains(".local/bin"),
            "{}",
            file.display()
        );
    }
    assert!(
        fs::read_to_string(&zshrc)
            .unwrap()
            .starts_with("# my own zsh settings\n")
    );
}

#[test]
fn the_installer_leaves_startup_files_alone_when_texe_is_already_on_the_path() {
    let Some(bundle) = bundle_name() else {
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let home = directory.path().join("home");
    fs::create_dir_all(home.join("tmp")).expect("home");
    let archive = archive(&directory.path().join("archive"), bundle);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/install.sh");
    let output = run(Command::new("bash")
        .arg(script)
        .args(["--from", archive.to_str().expect("archive path")])
        .env_clear()
        .env("HOME", &home)
        .env("SHELL", "/usr/bin/fish")
        .env(
            "PATH",
            format!("{}/.local/bin:/usr/local/bin:/usr/bin:/bin", home.display()),
        )
        .env("TMPDIR", home.join("tmp")));
    assert!(String::from_utf8_lossy(&output.stdout).contains("run: texe"));
    assert!(!home.join(login_profile()).exists());
    assert!(!home.join(".config").exists());
}
