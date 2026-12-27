use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::progress::history::{PackagePlanSample, format_duration, millis};
use crate::{human_bytes, human_count};

pub(super) const PQTY_PROGRESS_SCHEMA: &str = "pqty.progress/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum DownloadCategory {
    Registry,
    Packages,
}

impl DownloadCategory {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Registry => "registry snapshot",
            Self::Packages => "packages",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "event")]
pub(super) enum PqtyProgressEvent {
    #[serde(rename = "download-plan")]
    Plan(DownloadPlan),
    #[serde(rename = "download-start")]
    Start(DownloadStart),
    #[serde(rename = "download-progress")]
    Progress(DownloadedItem),
    #[serde(rename = "download-complete")]
    Complete(DownloadedItem),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DownloadPlan {
    schema: String,
    pub(super) category: DownloadCategory,
    items_total: usize,
    items_cached: usize,
    #[serde(default)]
    bytes_total: Option<u64>,
    #[serde(default)]
    bytes_cached: Option<u64>,
    #[serde(default)]
    bytes_to_download: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DownloadStart {
    schema: String,
    category: DownloadCategory,
    item: String,
    pub(super) url: String,
    attempt: usize,
    #[serde(default)]
    bytes_total: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DownloadedItem {
    schema: String,
    category: DownloadCategory,
    item: String,
    bytes_received: u64,
    #[serde(default)]
    bytes_total: Option<u64>,
    elapsed_millis: u64,
}

impl PqtyProgressEvent {
    pub(super) fn schema(&self) -> &str {
        match self {
            Self::Plan(event) => &event.schema,
            Self::Start(event) => &event.schema,
            Self::Progress(event) | Self::Complete(event) => &event.schema,
        }
    }

    pub(super) const fn category(&self) -> DownloadCategory {
        match self {
            Self::Plan(event) => event.category,
            Self::Start(event) => event.category,
            Self::Progress(event) | Self::Complete(event) => event.category,
        }
    }
}

#[derive(Debug, Default)]
struct DownloadPlanObservation {
    plans: usize,
    items_total: usize,
    items_cached: usize,
    bytes_total: Option<u64>,
    bytes_cached: Option<u64>,
    bytes_to_download: Option<u64>,
}

impl DownloadPlanObservation {
    fn observe(&mut self, plan: &DownloadPlan) {
        let first = self.plans == 0;
        self.plans = self.plans.saturating_add(1);
        self.items_total = self.items_total.saturating_add(plan.items_total);
        self.items_cached = self.items_cached.saturating_add(plan.items_cached);
        self.bytes_total = add_known(self.bytes_total, plan.bytes_total, first);
        self.bytes_cached = add_known(self.bytes_cached, plan.bytes_cached, first);
        self.bytes_to_download = add_known(self.bytes_to_download, plan.bytes_to_download, first);
    }

    fn sample(&self) -> Option<PackagePlanSample> {
        (self.plans > 0).then_some(PackagePlanSample {
            items_total: self.items_total,
            items_cached: self.items_cached,
            bytes_total: self.bytes_total?,
            bytes_cached: self.bytes_cached?,
            bytes_to_download: self.bytes_to_download?,
        })
    }
}

const fn add_known(previous: Option<u64>, additional: Option<u64>, first: bool) -> Option<u64> {
    match (previous, additional, first) {
        (_, value, true) => value,
        (Some(previous), Some(additional), false) => Some(previous.saturating_add(additional)),
        _ => None,
    }
}

#[derive(Debug, Default)]
pub(super) struct DownloadMetrics {
    pub(super) planned_bytes: Option<u64>,
    pub(super) completed_bytes: u64,
    active_bytes: u64,
    active_item: Option<String>,
    started: Option<Instant>,
    last_rendered: Option<Instant>,
    observation: DownloadPlanObservation,
}

impl DownloadMetrics {
    pub(super) fn package_plan(&self) -> Option<PackagePlanSample> {
        self.observation.sample()
    }

    /// Whether bytes of the current batch are still to come.
    pub(super) fn is_downloading(&self) -> bool {
        self.active_bytes > 0
            || self
                .planned_bytes
                .is_some_and(|planned| self.completed_bytes < planned)
    }

    fn reset_batch(&mut self) {
        self.planned_bytes = None;
        self.completed_bytes = 0;
        self.active_bytes = 0;
        self.active_item = None;
        self.started = None;
        self.last_rendered = None;
    }
}

pub(super) fn handle_download_event(
    metrics: &mut DownloadMetrics,
    event: &PqtyProgressEvent,
    interactive: bool,
) -> Option<String> {
    match event {
        PqtyProgressEvent::Plan(event) => Some(handle_plan(metrics, event)),
        PqtyProgressEvent::Start(event) => handle_start(metrics, event),
        PqtyProgressEvent::Progress(event) => handle_progress(metrics, event, interactive),
        PqtyProgressEvent::Complete(event) => handle_complete(metrics, event, interactive),
    }
}

fn handle_plan(metrics: &mut DownloadMetrics, event: &DownloadPlan) -> String {
    if metrics
        .planned_bytes
        .is_some_and(|planned| metrics.completed_bytes >= planned)
        && metrics.active_item.is_none()
    {
        metrics.reset_batch();
    }
    metrics.observation.observe(event);
    metrics.planned_bytes = match (metrics.planned_bytes, event.bytes_to_download) {
        (Some(previous), Some(additional)) => Some(previous.saturating_add(additional)),
        (None, Some(download)) if metrics.completed_bytes == 0 => Some(download),
        _ => None,
    };
    download_plan_message(
        event.category,
        event.items_total,
        event.items_cached,
        event.bytes_total,
        event.bytes_cached,
        event.bytes_to_download,
    )
}

fn handle_start(metrics: &mut DownloadMetrics, event: &DownloadStart) -> Option<String> {
    metrics.started.get_or_insert_with(Instant::now);
    metrics.active_bytes = 0;
    metrics.active_item = Some(event.item.clone());
    let host = super::host_of(&event.url);
    if event.attempt > 1 {
        Some(format!(
            "retrying {} download for {}: waiting for package host {host} (attempt {})",
            event.category.label(),
            event.item,
            event.attempt
        ))
    } else if metrics.planned_bytes.is_none() {
        Some(format!(
            "waiting for package host {host} to send {} {}{}",
            event.category.label(),
            event.item,
            event.bytes_total.map_or_else(String::new, |bytes| {
                format!(" ({})", human_bytes(bytes))
            })
        ))
    } else {
        None
    }
}

fn handle_progress(
    metrics: &mut DownloadMetrics,
    event: &DownloadedItem,
    interactive: bool,
) -> Option<String> {
    metrics.active_bytes = event.bytes_received;
    metrics.active_item = Some(event.item.clone());
    let interval = download_render_interval(interactive);
    if metrics
        .last_rendered
        .is_some_and(|last| last.elapsed() < interval)
    {
        return None;
    }
    metrics.last_rendered = Some(Instant::now());
    Some(download_progress_message(
        "downloading",
        event.category,
        &event.item,
        metrics,
        event.bytes_total,
        event.elapsed_millis,
    ))
}

fn handle_complete(
    metrics: &mut DownloadMetrics,
    event: &DownloadedItem,
    interactive: bool,
) -> Option<String> {
    metrics.completed_bytes = metrics
        .completed_bytes
        .saturating_add(event.bytes_total.unwrap_or(event.bytes_received));
    metrics.active_bytes = 0;
    metrics.active_item = None;
    let all_complete = metrics
        .planned_bytes
        .is_some_and(|planned| metrics.completed_bytes >= planned);
    if all_complete {
        let elapsed = metrics
            .started
            .map_or(Duration::ZERO, |start| start.elapsed());
        let rate = metrics.completed_bytes.saturating_mul(1_000) / millis(elapsed).max(1);
        Some(format!(
            "{} downloaded: {} in {} · {}/s · installing",
            event.category.label(),
            human_bytes(metrics.completed_bytes),
            format_duration(elapsed),
            human_bytes(rate)
        ))
    } else if metrics.planned_bytes.is_some()
        && metrics
            .last_rendered
            .is_none_or(|last| last.elapsed() >= download_render_interval(interactive))
    {
        metrics.last_rendered = Some(Instant::now());
        Some(download_progress_message(
            &format!("downloaded {};", event.item),
            event.category,
            &event.item,
            metrics,
            None,
            event.elapsed_millis,
        ))
    } else if event.elapsed_millis >= 2_000 {
        Some(format!(
            "downloaded {}: {} in {}",
            event.item,
            human_bytes(event.bytes_received),
            format_duration(Duration::from_millis(event.elapsed_millis))
        ))
    } else {
        None
    }
}

pub(super) fn download_plan_message(
    category: DownloadCategory,
    items_total: usize,
    items_cached: usize,
    bytes_total: Option<u64>,
    bytes_cached: Option<u64>,
    bytes_to_download: Option<u64>,
) -> String {
    match (bytes_total, bytes_cached, bytes_to_download) {
        (Some(total), Some(_), Some(0)) => format!(
            "{}: {} ({}) cached",
            category.label(),
            human_count(items_total, "item", "items"),
            human_bytes(total)
        ),
        (Some(total), Some(cached), Some(download)) => format!(
            "{}: {} to download across {}; {} of {} cached",
            category.label(),
            human_bytes(download),
            human_count(items_total.saturating_sub(items_cached), "item", "items"),
            human_bytes(cached),
            human_bytes(total)
        ),
        _ => format!("{}: download size unknown", category.label()),
    }
}

fn download_progress_message(
    lead: &str,
    category: DownloadCategory,
    item: &str,
    metrics: &DownloadMetrics,
    item_total: Option<u64>,
    item_elapsed_millis: u64,
) -> String {
    let transferred = metrics.completed_bytes.saturating_add(metrics.active_bytes);
    let (rate, remaining) = metrics.started.map_or((0, None), |started| {
        let elapsed = started.elapsed();
        let rate = transferred.saturating_mul(1_000) / millis(elapsed).max(1);
        let remaining = metrics.planned_bytes.and_then(|total| {
            let minimum_sample = total.div_ceil(10).min(1024 * 1024);
            (rate > 0 && elapsed >= Duration::from_secs(3) && transferred >= minimum_sample)
                .then(|| Duration::from_secs(total.saturating_sub(transferred) / rate))
        });
        (rate, remaining)
    });
    let aggregate = metrics.planned_bytes.map_or_else(
        || human_bytes(transferred),
        |total| {
            let percent = transferred.saturating_mul(100) / total.max(1);
            format!(
                "{}/{} ({percent}%)",
                human_bytes(transferred),
                human_bytes(total)
            )
        },
    );
    let item_progress = item_total.map_or_else(String::new, |total| {
        format!(
            " · {item} {}/{}",
            human_bytes(metrics.active_bytes),
            human_bytes(total)
        )
    });
    let remaining = remaining.map_or_else(String::new, |remaining| {
        format!(
            " · about {} of downloads remaining",
            format_duration(remaining)
        )
    });
    let current_rate = if rate == 0 {
        metrics.active_bytes.saturating_mul(1_000) / item_elapsed_millis.max(1)
    } else {
        rate
    };
    format!(
        "{lead} {}: {aggregate}{item_progress} · {}/s{remaining}",
        category.label(),
        human_bytes(current_rate)
    )
}

pub(super) const fn download_render_interval(interactive: bool) -> Duration {
    if interactive {
        Duration::from_secs(2)
    } else {
        Duration::from_secs(10)
    }
}
