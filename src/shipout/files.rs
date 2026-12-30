//! The files of Shipout, under the SHA-256 of their contents.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use crate::TexeError;
use crate::toolchain::{CONNECT_TIMEOUT, DOWNLOAD_ATTEMPTS, READ_TIMEOUT, RETRY_BACKOFF};

/// Names a directory of an app that brings files of Shipout along, so that its
/// first builds need no network. Each is compressed, as `<SHA-256>.br`.
const BUNDLE: &str = "TEXE_SHIPOUT_FILES";

/// Nothing that a release has is larger than this.
const LARGEST: u64 = 64 * 1024 * 1024;

pub(crate) struct Files {
    directory: PathBuf,
    bundle: Option<PathBuf>,
    source: String,
    agent: ureq::Agent,
}

fn is_sound(bytes: &[u8], sha256: &str) -> bool {
    hex::encode(Sha256::digest(bytes)) == sha256
}

/// Whether another attempt could go better.
fn is_transient(error: &ureq::Error) -> bool {
    matches!(
        error,
        ureq::Error::Timeout(_)
            | ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::Io(_)
            | ureq::Error::StatusCode(408 | 429 | 500 | 502 | 503 | 504)
    )
}

impl Files {
    pub(super) fn new(directory: &Path, source: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .user_agent(concat!("texe/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_per_read(Some(READ_TIMEOUT))
            .build();
        Self {
            directory: directory.join("files"),
            bundle: std::env::var_os(BUNDLE).map(PathBuf::from),
            source: source.to_owned(),
            agent: agent.into(),
        }
    }

    fn path(&self, sha256: &str) -> PathBuf {
        self.directory.join(sha256)
    }

    pub(super) fn has(&self, sha256: &str) -> bool {
        self.path(sha256).is_file() || self.bundled(sha256).is_some_and(|path| path.is_file())
    }

    fn bundled(&self, sha256: &str) -> Option<PathBuf> {
        let bundle = self.bundle.as_ref()?;
        Some(bundle.join(format!("{sha256}.br")))
    }

    /// What the app that runs texe has brought along. If that is damaged, there
    /// still is the network.
    fn unpack(&self, sha256: &str) -> Option<Vec<u8>> {
        let compressed = std::fs::File::open(self.bundled(sha256)?).ok()?;
        let mut bytes = Vec::new();
        brotli_decompressor::Decompressor::new(compressed, 64 * 1024)
            .take(LARGEST)
            .read_to_end(&mut bytes)
            .ok()?;
        is_sound(&bytes, sha256).then_some(bytes)
    }

    /// The contents of a file, from this computer if it is there. They are what
    /// the name says, or there is an error.
    pub(crate) fn get(&self, sha256: &str, offline: bool) -> Result<Vec<u8>, TexeError> {
        let path = self.path(sha256);
        let state = match std::fs::read(&path) {
            Ok(bytes) if is_sound(&bytes, sha256) => return Ok(bytes),
            // Only a download can repair it.
            Ok(_) => "is damaged",
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                "has not been downloaded yet"
            }
            Err(source) => return Err(TexeError::Io { path, source }),
        };
        if let Some(bytes) = self.unpack(sha256) {
            crate::atomic::write_checked(&path, &bytes)?;
            return Ok(bytes);
        }
        if offline {
            return Err(TexeError::Packages {
                message: format!(
                    "this build is offline (`--offline`), and it needs a file of Shipout that \
                     {state}"
                ),
                action: "build once without `--offline` while connected; after that the same \
                         paper builds without a network"
                    .into(),
                network: false,
                forbidden: true,
            });
        }
        let bytes = self.download(sha256)?;
        crate::atomic::write_checked(&path, &bytes)?;
        Ok(bytes)
    }

    fn download(&self, sha256: &str) -> Result<Vec<u8>, TexeError> {
        let url = format!("{}/{sha256}", self.source);
        let _waiting = crate::progress::waiting_for_host(&url);
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.fetch(&url) {
                Ok(bytes) if is_sound(&bytes, sha256) => return Ok(bytes),
                Ok(_) => {
                    return Err(TexeError::Toolchain(format!(
                        "{url} does not have the contents that this version of texe expects"
                    )));
                }
                Err(error) if attempt < DOWNLOAD_ATTEMPTS && is_transient(&error) => {
                    std::thread::sleep(RETRY_BACKOFF * 2u32.pow(attempt - 1));
                }
                // A connection that works better does not help here.
                Err(ureq::Error::StatusCode(status @ (404 | 410))) => {
                    return Err(TexeError::Toolchain(format!(
                        "there is no Shipout {} at {url} any more (HTTP {status}); update texe",
                        crate::shipout::RELEASE.version
                    )));
                }
                Err(source) => {
                    return Err(TexeError::Network {
                        message: format!(
                            "could not download Shipout {}\n  {url}: {source}",
                            crate::shipout::RELEASE.version
                        ),
                        source: Box::new(source),
                    });
                }
            }
        }
    }

    fn fetch(&self, url: &str) -> Result<Vec<u8>, ureq::Error> {
        let response = self.agent.get(url).call()?;
        let mut bytes = Vec::new();
        let body = response.into_body().into_reader();
        body.take(LARGEST).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sound_files_are_used() {
        let directory = tempfile::tempdir().unwrap();
        let files = Files::new(directory.path(), "http://127.0.0.1:9");
        let name = hex::encode(Sha256::digest(b"contents"));
        assert!(matches!(
            files.get(&name, true),
            Err(TexeError::Packages {
                forbidden: true,
                ..
            })
        ));
        crate::atomic::write(&files.path(&name), b"contents").unwrap();
        assert_eq!(files.get(&name, true).unwrap(), b"contents");
        crate::atomic::write(&files.path(&name), b"damaged!").unwrap();
        let error = files.get(&name, true).unwrap_err().to_string();
        assert!(error.contains("is damaged"), "{error}");
    }

    #[test]
    fn an_app_can_bring_files_along() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("bundle");
        std::fs::create_dir(&bundle).unwrap();
        let mut files = Files::new(directory.path(), "http://127.0.0.1:9");
        files.bundle = Some(bundle.clone());
        // "contents" as a Brotli stream that only stores it.
        let stored = b"\x8b\x03\x80contents\x03";
        let name = hex::encode(Sha256::digest(b"contents"));
        let place = bundle.join(format!("{name}.br"));
        assert!(!files.has(&name));
        std::fs::write(&place, b"damaged").unwrap();
        assert!(files.get(&name, true).is_err());
        std::fs::write(&place, stored).unwrap();
        assert!(files.has(&name));
        assert_eq!(files.get(&name, true).unwrap(), b"contents");
        // It is as good as a download from then on.
        std::fs::remove_file(&place).unwrap();
        assert_eq!(files.get(&name, true).unwrap(), b"contents");
    }
}
