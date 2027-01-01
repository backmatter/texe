use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::Command;

use flate2::Compression;
use flate2::GzBuilder;
use zip::write::SimpleFileOptions;

use crate::command::{copy_file, executable_name, hash_file, repo_root, require, run, walk};
use crate::verify::SuiteBinaries;
use crate::{Result, message};

const BINARIES: &[&str] = &["texe", "pqty", "pqty-fls"];

pub(crate) fn suite(suite_bin: Option<&Path>, selected_output: Option<&Path>) -> Result<()> {
    let repo = repo_root()?;
    let (target, kind) = release_target()?;
    let default_output = repo
        .join("dist")
        .join(format!("texe-{target}.{}", kind.extension()));
    let output = selected_output.unwrap_or(&default_output);
    let suite = match suite_bin {
        Some(directory) => SuiteBinaries::from_directory(directory)?,
        None => SuiteBinaries::build("release")?,
    };

    let scratch = crate::command::ScratchDir::new("package")?;
    let bundle = scratch.path().join(format!("texe-{target}"));
    let bin = bundle.join("bin");
    fs::create_dir_all(&bin)?;
    suite.install(&bin)?;
    copy_documents(&repo, &bundle)?;
    let sums = BINARIES
        .iter()
        .map(|binary| {
            let name = executable_name(binary);
            let path = bin.join(&name);
            Ok(format!(
                "{}  bin/{}\n",
                hash_file(&path)?,
                name.to_string_lossy()
            ))
        })
        .collect::<Result<String>>()?;
    fs::write(bundle.join("SHA256SUMS"), sums)?;

    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = output.with_extension(format!("{}.tmp", kind.extension()));
    match kind {
        ArchiveKind::TarGz => write_tar_gz(&bundle, &temporary)?,
        ArchiveKind::Zip => write_zip(&bundle, &temporary)?,
    }
    fs::rename(&temporary, output)?;
    println!("wrote {}", output.display());
    Ok(())
}

/// The code comes from the texe that is going to run it, so both have the same
/// Wasmtime with the same settings.
pub(crate) fn engine(suite_bin: &Path, output: &Path) -> Result<()> {
    let scratch = crate::command::ScratchDir::new("engine")?;
    let (home, paper) = (scratch.path().join("home"), scratch.path().join("paper"));
    fs::create_dir_all(&paper)?;
    fs::write(
        paper.join("texe.toml"),
        "schema = \"texe.project/v1\"\n[project]\nentry = \"main.tex\"\n[toolchain]\n\
         engine = \"shipout\"\n",
    )?;
    fs::write(
        paper.join("main.tex"),
        "\\documentclass{article}\n\\begin{document}\nText\n\\end{document}\n",
    )?;
    let texe = fs::canonicalize(suite_bin.join(executable_name("texe")))?;
    run(Command::new(texe)
        .args(["build", "--yes"])
        .current_dir(&paper)
        .env("TEXE_HOME", &home))?;
    fs::create_dir_all(output)?;
    for entry in fs::read_dir(home.join("shipout/compiled"))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        // What comes behind says that the file may not be on the disk yet.
        let name = name.split('.').next().unwrap_or_default();
        let mut encoder =
            xz2::write::XzEncoder::new(File::create(output.join(format!("{name}.xz")))?, 6);
        std::io::copy(&mut File::open(entry.path())?, &mut encoder)?;
        println!(
            "wrote {name}.xz, {} bytes",
            encoder.finish()?.metadata()?.len()
        );
    }
    Ok(())
}

pub(crate) fn deb(suite_bin: &Path, output: &Path, version: &str) -> Result<()> {
    require(suite_bin.is_dir(), "--suite-bin must be a directory")?;
    for binary in BINARIES {
        require(
            suite_bin.join(executable_name(binary)).is_file(),
            format!("suite is missing {binary}"),
        )?;
    }

    require(
        (std::env::consts::OS, std::env::consts::ARCH) == ("linux", "x86_64"),
        format!(
            "Debian packages support Linux x86-64, not {} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    )?;

    let repo = repo_root()?;
    let scratch = crate::command::ScratchDir::new("deb")?;
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)?;
    }
    let root = scratch.path().join("root");
    let control = root.join("DEBIAN/control");
    let bin = root.join("usr/bin");
    let doc = root.join("usr/share/doc/texe");
    fs::create_dir_all(&bin)?;
    fs::create_dir_all(&doc)?;
    for binary in BINARIES {
        copy_executable(&suite_bin.join(binary), &bin.join(binary))?;
    }
    copy_documents(&repo, &doc)?;
    let mut size = 0;
    for entry in walk(&root.join("usr"))? {
        let metadata = entry.metadata()?;
        if metadata.is_file() {
            size += metadata.len();
        }
    }
    let template = fs::read_to_string(repo.join("packaging/linux/control.in"))?;
    fs::create_dir_all(control.parent().expect("control parent"))?;
    fs::write(
        &control,
        template
            .replace("@VERSION@", version)
            .replace("@INSTALLED_SIZE@", &size.div_ceil(1024).to_string()),
    )?;
    run(Command::new("dpkg-deb").args([
        "--root-owner-group",
        "--build",
        root.to_str()
            .ok_or_else(|| message("non-UTF-8 package root"))?,
        output
            .to_str()
            .ok_or_else(|| message("non-UTF-8 package output"))?,
    ]))?;
    println!("wrote {}", output.display());
    Ok(())
}

fn copy_documents(repo: &Path, destination: &Path) -> Result<()> {
    copy_file(&repo.join("README.md"), &destination.join("README.md"))?;
    copy_file(&repo.join("LICENSE"), &destination.join("LICENSE"))?;
    copy_file(
        &repo.join("assets/pdfjs/LICENSE"),
        &destination.join("PDFJS-LICENSE"),
    )
}

fn copy_executable(source: &Path, destination: &Path) -> Result<()> {
    copy_file(source, destination)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(destination, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

fn write_tar_gz(bundle: &Path, output: &Path) -> Result<()> {
    let file = File::create(output)?;
    let encoder = GzBuilder::new().mtime(0).write(file, Compression::best());
    let mut archive = tar::Builder::new(encoder);
    append_tar_tree(
        &mut archive,
        bundle,
        bundle.parent().expect("bundle parent"),
    )?;
    archive.into_inner()?.finish()?;
    Ok(())
}

fn append_tar_tree<W: Write>(
    archive: &mut tar::Builder<W>,
    path: &Path,
    base: &Path,
) -> Result<()> {
    let mut entries = fs::read_dir(path)?.collect::<std::result::Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let source = entry.path();
        let relative = source.strip_prefix(base)?;
        if entry.file_type()?.is_dir() {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Directory);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mode(0o755);
            header.set_size(0);
            header.set_mtime(0);
            header.set_cksum();
            archive.append_data(&mut header, relative, std::io::empty())?;
            append_tar_tree(archive, &source, base)?;
        } else {
            let mut file = File::open(&source)?;
            let mut header = tar::Header::new_gnu();
            header.set_metadata_in_mode(&fs::metadata(&source)?, tar::HeaderMode::Deterministic);
            header.set_uid(0);
            header.set_gid(0);
            let executable = relative
                .components()
                .nth(1)
                .is_some_and(|component| component.as_os_str() == "bin");
            header.set_mode(if executable { 0o755 } else { 0o644 });
            header.set_mtime(0);
            header.set_cksum();
            archive.append_data(&mut header, relative, &mut file)?;
        }
    }
    Ok(())
}

fn write_zip(bundle: &Path, output: &Path) -> Result<()> {
    let file = File::create(output)?;
    let mut archive = zip::ZipWriter::new(file);
    let base = bundle.parent().expect("bundle parent");
    append_zip_tree(&mut archive, bundle, base)?;
    archive.finish()?;
    Ok(())
}

fn append_zip_tree<W: Write + std::io::Seek>(
    archive: &mut zip::ZipWriter<W>,
    path: &Path,
    base: &Path,
) -> Result<()> {
    let mut entries = fs::read_dir(path)?.collect::<std::result::Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let source = entry.path();
        let relative = source
            .strip_prefix(base)?
            .to_string_lossy()
            .replace('\\', "/");
        if entry.file_type()?.is_dir() {
            archive.add_directory(
                format!("{relative}/"),
                SimpleFileOptions::default().unix_permissions(0o755),
            )?;
            append_zip_tree(archive, &source, base)?;
        } else {
            let executable = relative.contains("/bin/");
            archive.start_file(
                relative,
                SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .unix_permissions(if executable { 0o755 } else { 0o644 }),
            )?;
            let mut file = File::open(source)?;
            std::io::copy(&mut file, archive)?;
        }
    }
    Ok(())
}

fn release_target() -> Result<(&'static str, ArchiveKind)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok(("x86_64-linux", ArchiveKind::TarGz)),
        ("macos", "aarch64") => Ok(("aarch64-macos", ArchiveKind::TarGz)),
        ("macos", "x86_64") => Ok(("x86_64-macos", ArchiveKind::TarGz)),
        ("windows", "x86_64") => Ok(("x86_64-windows", ArchiveKind::Zip)),
        (os, arch) => Err(message(format!("unsupported release host {os} {arch}"))),
    }
}

#[derive(Clone, Copy)]
enum ArchiveKind {
    TarGz,
    Zip,
}

impl ArchiveKind {
    const fn extension(self) -> &'static str {
        match self {
            Self::TarGz => "tar.gz",
            Self::Zip => "zip",
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::append_tar_tree;

    #[test]
    fn tar_headers_exclude_host_ownership_and_timestamps() {
        let scratch = tempfile::tempdir().expect("temporary directory");
        let bundle = scratch.path().join("texe-test");
        let bin = bundle.join("bin");
        fs::create_dir_all(&bin).expect("bundle directories");
        fs::write(bin.join("texe"), b"binary").expect("bundle file");

        let mut builder = tar::Builder::new(Vec::new());
        append_tar_tree(&mut builder, &bundle, scratch.path()).expect("append bundle");
        let bytes = builder.into_inner().expect("finish archive");
        let mut archive = tar::Archive::new(bytes.as_slice());
        let headers = archive
            .entries()
            .expect("archive entries")
            .map(|entry| entry.expect("archive entry").header().clone())
            .collect::<Vec<_>>();

        assert!(!headers.is_empty());
        for header in headers {
            assert_eq!(header.uid().expect("uid"), 0);
            assert_eq!(header.gid().expect("gid"), 0);
            assert_eq!(header.mtime().expect("mtime"), 0);
        }
    }
}
