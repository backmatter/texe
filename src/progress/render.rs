use std::time::{Duration, Instant};

use crate::progress::PhaseKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveStage {
    Toolchain,
    Packages,
    Requirements,
    Pdf,
}

impl LiveStage {
    pub(super) const fn from_phase(kind: PhaseKind, current: Option<Self>) -> Self {
        match kind {
            PhaseKind::Toolchain => Self::Toolchain,
            PhaseKind::Package | PhaseKind::Format => match current {
                Some(Self::Requirements) => Self::Requirements,
                Some(Self::Pdf) => Self::Pdf,
                _ => Self::Packages,
            },
            PhaseKind::EngineDiscovery => Self::Requirements,
            PhaseKind::EngineFinal | PhaseKind::Bibliography | PhaseKind::Index => Self::Pdf,
        }
    }

    pub(super) const fn completed(self) -> &'static str {
        match self {
            Self::Toolchain => "Prepared LaTeX environment",
            Self::Packages => "Prepared required packages",
            Self::Requirements => "Checked document requirements",
            Self::Pdf => "Built PDF",
        }
    }

    const fn step(self) -> usize {
        match self {
            Self::Toolchain => 1,
            Self::Packages => 2,
            Self::Requirements => 3,
            Self::Pdf => 4,
        }
    }
}

pub(super) struct LiveProgress {
    stage: Option<LiveStage>,
    kind: Option<PhaseKind>,
    detail: String,
    /// Shown in place of the stage while a download runs.
    download: Option<String>,
    total_status: String,
    pub(super) bar: Option<cliclack::ProgressBar>,
    embedded: bool,
}

impl LiveProgress {
    pub(super) const fn new(embedded: bool) -> Self {
        Self {
            stage: None,
            kind: None,
            detail: String::new(),
            download: None,
            total_status: String::new(),
            bar: None,
            embedded,
        }
    }

    pub(super) fn update(&mut self, kind: PhaseKind, detail: &str, total_status: &str) {
        let stage = LiveStage::from_phase(kind, self.stage);
        self.stage = Some(stage);
        self.kind = Some(kind);
        self.detail = detail.to_string();
        self.download = None;
        self.total_status = total_status.to_string();
        let message = self.current_message();
        if let Some(bar) = &self.bar {
            bar.set_message(message);
        } else {
            // Keep one spinner for the complete build. Its elapsed clock is
            // therefore build-wide instead of restarting for every stage.
            let bar = cliclack::spinner().with_template("{msg} · total elapsed {elapsed_precise}");
            bar.start(message);
            self.bar = Some(bar);
        }
    }

    /// Show a download message, and keep it when more of the batch follows.
    pub(super) fn show_download(&mut self, message: Option<String>, downloading: bool) {
        if message.is_some() {
            self.download = message;
            self.refresh();
        }
        if !downloading {
            self.download = None;
        }
    }

    pub(super) fn update_total_status(&mut self, total_status: &str) {
        self.total_status = total_status.to_string();
        self.refresh();
    }

    fn refresh(&self) {
        if let Some(bar) = &self.bar {
            bar.set_message(self.current_message());
        }
    }

    pub(super) fn complete(&mut self, message: &str) {
        if let Some(bar) = self.bar.take() {
            bar.clear();
        }
        if self.embedded {
            let _ = cliclack::log::step(message);
        } else {
            let _ = cliclack::outro(message);
        }
        self.stage = None;
        self.kind = None;
    }

    pub(super) fn fail(&mut self, message: &str) {
        if let Some(bar) = self.bar.take() {
            bar.clear();
        }
        if self.embedded {
            let _ = cliclack::log::error(message);
        } else {
            let _ = cliclack::outro_cancel(message);
        }
        self.stage = None;
        self.kind = None;
    }

    fn current_message(&self) -> String {
        match (self.stage, self.kind) {
            (Some(stage), Some(kind)) => format!(
                "[{}/4] {} · {}",
                stage.step(),
                self.download
                    .clone()
                    .unwrap_or_else(|| active_stage_message(stage, kind, &self.detail)),
                self.total_status
            ),
            _ => self.total_status.clone(),
        }
    }
}

/// How long redirected output may stay silent while the build works.
const PLAIN_QUIET_LIMIT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct PlainProgress {
    stage: Option<LiveStage>,
    /// What the build is doing inside the stage.
    activity: Option<PhaseKind>,
    /// When the last line was written, for the "still working" line.
    last_line: Option<Instant>,
}

impl PlainProgress {
    pub(super) fn update(&mut self, kind: PhaseKind) -> Vec<String> {
        self.update_at(kind, Instant::now())
    }

    fn update_at(&mut self, kind: PhaseKind, now: Instant) -> Vec<String> {
        self.activity = Some(kind);
        self.last_line.get_or_insert(now);
        let stage = LiveStage::from_phase(kind, self.stage);
        if self.stage == Some(stage) {
            return Vec::new();
        }
        let mut messages = self
            .stage
            .take()
            .map(|previous| previous.completed().to_string())
            .into_iter()
            .collect::<Vec<_>>();
        messages.push(active_stage_message(stage, kind, ""));
        self.stage = Some(stage);
        self.last_line = Some(now);
        messages
    }

    /// Another line was written on the build's behalf (download progress).
    pub(super) fn wrote_line(&mut self, now: Instant) {
        self.last_line = Some(now);
    }

    /// A line for a stage that has printed nothing for a while: a log that
    /// stops moving reads as a hung build. `elapsed` is the build's age.
    /// `host` is the package host a download is waiting on, if any.
    pub(super) fn heartbeat(
        &mut self,
        now: Instant,
        elapsed: Duration,
        host: Option<&str>,
    ) -> Option<String> {
        let (Some(_), Some(activity), Some(last_line)) =
            (self.stage, self.activity, self.last_line)
        else {
            return None;
        };
        if now.saturating_duration_since(last_line) < PLAIN_QUIET_LIMIT {
            return None;
        }
        self.last_line = Some(now);
        let stage = self.stage?;
        let doing = host.map_or_else(
            || plain_activity(stage, activity).to_string(),
            |host| format!("waiting for package host {host}"),
        );
        Some(format!(
            "still {doing} · {} so far",
            super::format_duration(elapsed)
        ))
    }

    pub(super) fn complete(&mut self) -> Vec<String> {
        self.activity = None;
        self.stage
            .take()
            .map(|stage| vec![stage.completed().to_string()])
            .unwrap_or_default()
    }

    pub(super) fn fail(&mut self) -> Vec<String> {
        self.stage = None;
        self.activity = None;
        vec!["Build stopped".to_string()]
    }
}

const fn plain_activity(stage: LiveStage, kind: PhaseKind) -> &'static str {
    match kind {
        PhaseKind::Toolchain => "preparing the LaTeX environment",
        // After an engine pass, package work is about what that pass loaded.
        PhaseKind::Package if matches!(stage, LiveStage::Requirements | LiveStage::Pdf) => {
            "matching what the document loaded with its packages"
        }
        PhaseKind::Package => "resolving and installing packages",
        PhaseKind::Format => "generating the LaTeX format for these packages",
        PhaseKind::EngineDiscovery => "running LaTeX to find what the document loads",
        PhaseKind::EngineFinal => "running LaTeX",
        PhaseKind::Bibliography => "building the bibliography",
        PhaseKind::Index => "building the index",
    }
}

pub(super) fn emit_plain(messages: impl IntoIterator<Item = String>) {
    for message in messages {
        eprintln!("texe: {message}");
    }
}

fn active_stage_message(stage: LiveStage, kind: PhaseKind, detail: &str) -> String {
    match (stage, kind) {
        (LiveStage::Toolchain, _) => "Preparing LaTeX environment".to_string(),
        (LiveStage::Packages, _) => "Preparing required packages".to_string(),
        (LiveStage::Requirements, _) => "Checking document requirements".to_string(),
        (LiveStage::Pdf, PhaseKind::EngineFinal) if !detail.is_empty() => {
            format!("Building PDF · {}", detail.trim_start_matches("frozen "))
        }
        (LiveStage::Pdf, PhaseKind::Bibliography) => "Building bibliography".to_string(),
        (LiveStage::Pdf, PhaseKind::Index) => "Building index".to_string(),
        (LiveStage::Pdf, _) => "Building PDF".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{LiveProgress, LiveStage, PlainProgress};
    use crate::progress::{PhaseKind, Progress, ProgressLayout};

    #[test]
    fn a_download_stays_on_screen_until_it_is_complete() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let mut progress = Progress::new(
            directory.path().join("timings.json"),
            "pdflatex",
            false,
            5,
            false,
            false,
            ProgressLayout::Standalone,
        );
        progress.enabled = true;
        progress.interactive = true;
        progress.inner.lock().expect("progress mutex").live = Some(LiveProgress {
            stage: Some(LiveStage::Packages),
            kind: Some(PhaseKind::Package),
            ..LiveProgress::new(false)
        });
        // What the screen shows after the refresh of every second.
        let shown_after = |event: &str| {
            assert!(progress.handle_pqty_line(&format!(
                r#"{{"schema":"pqty.progress/v1","category":"packages",{event}}}"#
            )));
            let mut inner = progress.inner.lock().expect("progress mutex");
            let live = inner.live.as_mut().expect("live progress");
            live.update_total_status("about 9s left");
            live.current_message()
        };
        assert_eq!(
            shown_after(
                r#""event":"download-plan","items_total":2,"items_cached":0,"bytes_total":2048,"bytes_cached":0,"bytes_to_download":2048"#
            ),
            "[2/4] packages: 2 KiB to download across 2 items; 0 B of 2 KiB cached · about 9s left"
        );
        let downloading = shown_after(
            r#""event":"download-progress","item":"latex","bytes_received":512,"bytes_total":1024,"elapsed_millis":1000"#,
        );
        assert!(
            downloading.starts_with("[2/4] downloading packages: 512 B/2 KiB (25%)"),
            "{downloading}"
        );
        // The first of the two is complete; the batch is not.
        assert_eq!(
            shown_after(
                r#""event":"download-complete","item":"latex","bytes_received":1024,"bytes_total":1024,"elapsed_millis":1000"#
            ),
            downloading
        );
        assert_eq!(
            shown_after(
                r#""event":"download-complete","item":"lm","bytes_received":1024,"bytes_total":1024,"elapsed_millis":1000"#
            ),
            "[2/4] Preparing required packages · about 9s left"
        );
    }

    #[test]
    fn a_quiet_stage_reports_that_it_is_still_working() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut progress = PlainProgress::default();
        assert_eq!(
            progress.heartbeat(at(60), Duration::from_mins(1), None),
            None
        );
        progress.update_at(PhaseKind::Package, at(0));
        assert_eq!(
            progress.heartbeat(at(9), Duration::from_secs(9), None),
            None
        );
        // The format is generated inside the package stage without a line.
        assert_eq!(
            progress.update_at(PhaseKind::Format, at(9)),
            Vec::<String>::new()
        );
        assert_eq!(
            progress
                .heartbeat(at(10), Duration::from_secs(10), None)
                .as_deref(),
            Some("still generating the LaTeX format for these packages · 10s so far")
        );
        assert_eq!(
            progress.heartbeat(at(15), Duration::from_secs(15), None),
            None
        );
        // A download line counts as progress.
        progress.wrote_line(at(19));
        assert_eq!(
            progress.heartbeat(at(25), Duration::from_secs(25), None),
            None
        );
        assert!(
            progress
                .heartbeat(at(29), Duration::from_secs(29), None)
                .is_some()
        );
        progress.update_at(PhaseKind::EngineFinal, at(30));
        progress.update_at(PhaseKind::Package, at(31));
        assert_eq!(
            progress
                .heartbeat(at(41), Duration::from_secs(41), None)
                .as_deref(),
            Some("still matching what the document loaded with its packages · 41s so far")
        );
        assert_eq!(
            progress
                .heartbeat(at(52), Duration::from_secs(52), Some("texlive.info"))
                .as_deref(),
            Some("still waiting for package host texlive.info · 52s so far")
        );
        progress.complete();
        assert_eq!(
            progress.heartbeat(at(90), Duration::from_secs(90), None),
            None
        );
    }
}
