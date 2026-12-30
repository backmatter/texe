//! `texe serve`: an editor or an app asks for a build whenever it wants one, and
//! what one build has in common with the next stays in memory between them.

use std::io::BufRead as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;

use serde::Deserialize;

use crate::app::build_command::execute_build;
use crate::app::output::print_json_line;
use crate::build::{self, BuildOptions};
use crate::{TexeError, ux};

/// Nobody works on a paper that has not been built for this long. The next build
/// begins with what the last one has left on the disk.
const IDLE: Duration = Duration::from_mins(5);

/// One line of the input.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    /// The answer has the same one.
    id: u64,
    /// The folder of the paper, or its `texe.toml`.
    project: PathBuf,
    /// Do not access the network.
    #[serde(default)]
    offline: bool,
    /// Also make the slides.
    #[serde(default)]
    presentation: bool,
    /// Also say which text each word of the PDF is from.
    #[serde(default)]
    source_map: bool,
}

/// A build that is over soon may still tidy up.
const GRACE: Duration = Duration::from_secs(2);

static STOPPED: AtomicBool = AtomicBool::new(false);

/// End the build that runs, and texe with it. Every file is replaced in one
/// step, so the next build works with what is there.
fn stop() {
    STOPPED.store(true, Ordering::SeqCst);
    crate::shipout::stop();
    crate::compiler_sandbox::cancel_active();
    build::process::stop_running();
    std::thread::sleep(GRACE);
    // It waits for something that nobody can end, such as another build of the
    // same paper or a server that does not answer.
    std::process::exit(0);
}

/// Build what the input asks for, one after the other, until it ends.
pub(super) fn run_serve() -> Result<(), TexeError> {
    let (sender, requests) = channel();
    let wake = sender.clone();
    // Nothing instead of a request says that this is over.
    ctrlc::set_handler(move || {
        let _ = wake.send(Ok(None));
        stop();
    })
    .map_err(|error| TexeError::Build(format!("could not listen for Ctrl-C: {error}")))?;
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            if line.as_ref().is_ok_and(|line| line.trim().is_empty()) {
                continue;
            }
            let request = line
                .map_err(|error| TexeError::Usage(format!("the requests are unreadable: {error}")))
                .and_then(|line| parse(&line));
            let is_over = request.is_err();
            if sender.send(request.map(Some)).is_err() || is_over {
                return;
            }
        }
        // Whoever asked is gone, and with them the reason for this build.
        let _ = sender.send(Ok(None));
        stop();
    });
    loop {
        let next = requests.recv_timeout(IDLE).or_else(|_| {
            build::forget_session();
            requests.recv()
        });
        match next {
            _ if STOPPED.load(Ordering::SeqCst) => return Ok(()),
            Ok(Ok(Some(request))) => {
                let answer = answer(&request);
                // A build that was stopped is no answer to anybody.
                if STOPPED.load(Ordering::SeqCst) {
                    return Ok(());
                }
                print_json_line(&answer)?;
            }
            Ok(Err(error)) => {
                // The output only has events, one on each line.
                ux::present_error(&error, ux::Presentation::default());
                std::process::exit(i32::from(error.category().exit_code()));
            }
            Ok(Ok(None)) | Err(_) => return Ok(()),
        }
    }
}

fn parse(line: &str) -> Result<Request, TexeError> {
    serde_json::from_str(line)
        .map_err(|error| TexeError::Usage(format!("this is no request for a build: {error}")))
}

fn answer(request: &Request) -> serde_json::Value {
    let built = execute_build(
        Some(&request.project),
        BuildOptions {
            // The document can come from anybody.
            protected: true,
            offline: request.offline,
            presentation: request.presentation,
            source_map: request.source_map,
            while_writing: true,
            ..BuildOptions::default()
        },
        false,
        ux::Presentation {
            json: true,
            quiet: false,
            verbose: false,
        },
        true,
        false,
    );
    match built {
        Ok(outcome) => serde_json::json!({
            "schema": "texe.serve-event/v1",
            "event": "build-succeeded",
            "id": request.id,
            "report": outcome.report,
        }),
        Err(error) => serde_json::json!({
            "schema": "texe.serve-event/v1",
            "event": "build-failed",
            "id": request.id,
            "error": ux::ErrorEnvelope::from_error(&error),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn a_request_names_the_paper_and_nothing_unknown() {
        let request = parse(r#"{"id":7,"project":"/paper","offline":true}"#).unwrap();
        assert_eq!((request.id, request.offline), (7, true));
        assert!(!request.presentation);
        for wrong in ["", "{}", r#"{"id":1,"project":"/p","shell_escape":true}"#] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }
}
