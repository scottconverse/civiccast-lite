use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use station_media_assets::{
    AssetError, derive_indexed_resume, derive_review_thumbnail, ingest_media, is_canonical_ts_path,
    measure_loudness, transcode_playout_asset,
};
use station_media_lifecycle::{
    AssetLoudnessAnalysis, AssetThumbnail, IngestSourceKind, LoudnessGateStatus, MediaIngestJob,
    TranscodeFormat, TranscodeJob, TranscodeJobStatus, WatchFolderConfig,
};
use station_schedule::{AssetReadiness, MediaAsset};
use station_storage::{IndexedResumeRecord, StationStore};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestOutcome {
    AwaitingTranscode {
        job_id: String,
        transcode_job_id: String,
        source_asset_id: String,
    },
    RetryScheduled {
        job_id: String,
        next_attempt_at_unix_ms: i64,
        detail: String,
    },
    Failed {
        job_id: String,
        detail: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscodeOutcome {
    Completed {
        job_id: String,
        ingest_job_id: String,
        asset_id: String,
    },
    RetryScheduled {
        job_id: String,
        next_attempt_at_unix_ms: i64,
        detail: String,
    },
    Failed {
        job_id: String,
        ingest_job_id: String,
        detail: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestWorkerError {
    Storage(String),
    Clock(String),
}

pub struct IngestWorker {
    database_path: PathBuf,
    source_library: PathBuf,
}

pub struct TranscodeWorker {
    database_path: PathBuf,
    media_library: PathBuf,
}

pub struct WatchFolderMonitor {
    database_path: PathBuf,
}

/// A single-process, bounded evidence worker. It selects only ready assets
/// without a durable thumbnail record, derives a PNG from an exact-byte pinned
/// source snapshot, and commits immutable evidence after the file is sealed.
pub struct ThumbnailWorker {
    database_path: PathBuf,
    thumbnail_root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThumbnailOutcome {
    Generated {
        asset_id: String,
        thumbnail_sha256: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchScanOutcome {
    pub scanned_files: usize,
    pub queued_job_ids: Vec<String>,
}

const INDEXED_RESUME_BATCH_SIZE: usize = 8;

pub struct IndexedResumeWorker {
    database_path: PathBuf,
    resume_root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexedResumeOutcome {
    Ready { asset_id: String },
    Failed { asset_id: String, detail: String },
}

impl IngestWorker {
    pub fn new(database_path: impl Into<PathBuf>, media_library: impl Into<PathBuf>) -> Self {
        let media_library = media_library.into();
        let source_library = media_library
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("sources");
        Self {
            database_path: database_path.into(),
            source_library,
        }
    }

    pub fn recover_interrupted(&self) -> Result<u64, IngestWorkerError> {
        StationStore::open(&self.database_path)
            .and_then(|store| store.recover_interrupted_ingest_jobs())
            .map_err(IngestWorkerError::Storage)
    }

    pub fn run_once(&self) -> Result<Option<IngestOutcome>, IngestWorkerError> {
        let started_at = system_time_millis()?;
        let store = StationStore::open(&self.database_path).map_err(IngestWorkerError::Storage)?;
        let Some(job) = store
            .claim_next_ingest_job(started_at)
            .map_err(IngestWorkerError::Storage)?
        else {
            return Ok(None);
        };
        drop(store);
        let result = ingest_media(&job.source_path, &self.source_library);
        let completed_at = system_time_millis()?;
        match result {
            Ok(ingested) => {
                let transcode_job_id = deterministic_transcode_job_id(
                    &job.job_id,
                    &ingested.asset_id,
                    &ingested.stored_path,
                );
                let transcode_job = TranscodeJob {
                    job_id: transcode_job_id.clone(),
                    ingest_job_id: job.job_id.clone(),
                    source_asset_id: ingested.asset_id.clone(),
                    source_path: ingested.stored_path.to_string_lossy().into_owned(),
                    output_format: TranscodeFormat::H264_720p4mbpsAac192kTs,
                    status: TranscodeJobStatus::Pending,
                    progress_percent: 0,
                    created_at_unix_ms: completed_at,
                    started_at_unix_ms: None,
                    completed_at_unix_ms: None,
                    output_asset_id: None,
                    error_detail: None,
                    attempts: 0,
                    next_attempt_at_unix_ms: None,
                };
                StationStore::open(&self.database_path)
                    .and_then(|store| store.handoff_ingest_to_transcode(&transcode_job))
                    .map_err(IngestWorkerError::Storage)?;
                Ok(Some(IngestOutcome::AwaitingTranscode {
                    job_id: job.job_id,
                    transcode_job_id,
                    source_asset_id: ingested.asset_id,
                }))
            }
            Err(error) => {
                let detail = operator_error(&error);
                if job.source_kind == IngestSourceKind::WatchFolder
                    && transient_watch_error(&error)
                    && job.attempts < 5
                {
                    let next_attempt_at_unix_ms =
                        completed_at.saturating_add(retry_delay(job.attempts));
                    StationStore::open(&self.database_path)
                        .and_then(|store| {
                            store.retry_ingest_job(&job.job_id, next_attempt_at_unix_ms, &detail)
                        })
                        .map_err(IngestWorkerError::Storage)?;
                    return Ok(Some(IngestOutcome::RetryScheduled {
                        job_id: job.job_id,
                        next_attempt_at_unix_ms,
                        detail,
                    }));
                }
                StationStore::open(&self.database_path)
                    .and_then(|store| store.fail_ingest_job(&job.job_id, completed_at, &detail))
                    .map_err(IngestWorkerError::Storage)?;
                Ok(Some(IngestOutcome::Failed {
                    job_id: job.job_id,
                    detail,
                }))
            }
        }
    }
}

impl ThumbnailWorker {
    pub fn new(database_path: impl Into<PathBuf>) -> Self {
        let database_path = database_path.into();
        let thumbnail_root = database_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("media-review");
        Self {
            database_path,
            thumbnail_root,
        }
    }

    pub fn run_once(&self) -> Result<Option<ThumbnailOutcome>, IngestWorkerError> {
        let store = StationStore::open(&self.database_path).map_err(IngestWorkerError::Storage)?;
        let candidate = store
            .list_media_assets()
            .map_err(IngestWorkerError::Storage)?
            .into_iter()
            .filter(|asset| asset.readiness == AssetReadiness::Ready)
            .find(|asset| {
                store
                    .read_asset_thumbnail(&asset.asset_id)
                    .ok()
                    .flatten()
                    .is_none()
            });
        let Some(asset) = candidate else {
            return Ok(None);
        };
        drop(store);
        let artifact =
            derive_review_thumbnail(&asset.media_path, &self.thumbnail_root, &asset.asset_id)
                .map_err(|error| IngestWorkerError::Storage(operator_error(&error)))?;
        let generated_at_unix_ms = system_time_millis()?;
        let thumbnail = AssetThumbnail {
            asset_id: asset.asset_id.clone(),
            thumbnail_sha256: artifact.thumbnail_sha256.clone(),
            source_asset_sha256: asset.asset_id.clone(),
            generated_at_unix_ms,
            byte_count: artifact.size_bytes,
        };
        StationStore::open(&self.database_path)
            .and_then(|store| store.record_asset_thumbnail(&thumbnail))
            .map_err(IngestWorkerError::Storage)?;
        Ok(Some(ThumbnailOutcome::Generated {
            asset_id: asset.asset_id,
            thumbnail_sha256: artifact.thumbnail_sha256,
        }))
    }
}

impl IndexedResumeWorker {
    pub fn new(database_path: impl Into<PathBuf>) -> Self {
        let database_path = database_path.into();
        let resume_root = database_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("media-indexed-resume");
        Self {
            database_path,
            resume_root,
        }
    }

    pub fn run_once(&self) -> Result<Vec<IndexedResumeOutcome>, IngestWorkerError> {
        let started_at_unix_ms = system_time_millis()?;
        let store = StationStore::open(&self.database_path).map_err(IngestWorkerError::Storage)?;
        let repairs = store
            .list_indexed_resume_repairs(1, started_at_unix_ms)
            .map_err(IngestWorkerError::Storage)?;
        let candidates = store
            .list_indexed_resume_backfill_candidates(INDEXED_RESUME_BATCH_SIZE, started_at_unix_ms)
            .map_err(IngestWorkerError::Storage)?;
        drop(store);
        if candidates.is_empty() && repairs.is_empty() {
            return Ok(Vec::new());
        }
        let root = self.prepare_root();
        let mut outcomes = Vec::with_capacity(candidates.len() + repairs.len());
        for old in repairs {
            let result = match &root {
                Ok(root) => self.repair_candidate(root, &old),
                Err(error) => Err(error.clone()),
            };
            let retry_at = if result.is_err() {
                Some(system_time_millis()?.saturating_add(60_000))
            } else {
                None
            };
            StationStore::open(&self.database_path)
                .and_then(|store| store.finish_indexed_resume_repair(&old, retry_at))
                .map_err(IngestWorkerError::Storage)?;
            outcomes.push(match result {
                Ok(()) => IndexedResumeOutcome::Ready {
                    asset_id: old.asset_id,
                },
                Err(detail) => IndexedResumeOutcome::Failed {
                    asset_id: old.asset_id,
                    detail: bounded_indexed_resume_detail(&detail),
                },
            });
        }
        for asset in candidates {
            let error = match &root {
                Ok(root) => self.backfill_candidate(root, &asset, None).err(),
                Err(error) => Some(error.clone()),
            };
            match error {
                Some(detail) => {
                    let detail = bounded_indexed_resume_detail(&detail);
                    let failed_at_unix_ms = system_time_millis()?;
                    let _ = self.record_failure(&asset.asset_id, &detail, failed_at_unix_ms);
                    outcomes.push(IndexedResumeOutcome::Failed {
                        asset_id: asset.asset_id,
                        detail,
                    });
                }
                None => outcomes.push(IndexedResumeOutcome::Ready {
                    asset_id: asset.asset_id,
                }),
            }
        }
        Ok(outcomes)
    }

    fn prepare_root(&self) -> Result<PathBuf, String> {
        let database_parent = self.database_path.parent().unwrap_or(Path::new("."));
        let database_root = if database_parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            database_parent
        };
        let database_root = fs::canonicalize(database_root)
            .map_err(|error| format!("canonicalize indexed resume data root: {error}"))?;
        let expected_root = database_root.join("media-indexed-resume");
        fs::create_dir_all(&self.resume_root)
            .map_err(|error| format!("create indexed resume root: {error}"))?;
        let root = fs::canonicalize(&self.resume_root)
            .map_err(|error| format!("canonicalize indexed resume root: {error}"))?;
        if root != expected_root {
            return Err("indexed resume root is not the deterministic permitted root".into());
        }
        if !root.is_dir() {
            return Err("indexed resume root is not a directory".into());
        }
        Ok(root)
    }

    fn repair_candidate(&self, root: &Path, old: &IndexedResumeRecord) -> Result<(), String> {
        if verify_indexed_resume_artifact(root, old).is_ok() {
            return Ok(());
        }
        let asset = StationStore::open(&self.database_path)?
            .read_media_asset(&old.asset_id)?
            .ok_or_else(|| "indexed resume source asset disappeared".to_string())?;
        if asset.readiness != AssetReadiness::Ready {
            return Err("indexed resume source asset is not ready".into());
        }
        self.backfill_candidate(root, &asset, Some(old))
    }

    fn backfill_candidate(
        &self,
        root: &Path,
        asset: &MediaAsset,
        old: Option<&IndexedResumeRecord>,
    ) -> Result<(), String> {
        if !is_canonical_ts_path(Path::new(&asset.media_path)) {
            return Err(
                "ready asset is not a canonical TS source; indexed resume was not derived".into(),
            );
        }
        let artifact = derive_indexed_resume(&asset.media_path, root, &asset.asset_id)
            .map_err(|error| operator_error(&error))?;
        let media_path = artifact
            .media_path
            .to_str()
            .ok_or_else(|| "indexed resume artifact path is not valid Unicode".to_string())?
            .to_string();
        let record = IndexedResumeRecord {
            asset_id: asset.asset_id.clone(),
            media_path,
            sha256: artifact.sha256,
            size_bytes: artifact.size_bytes,
        };
        verify_indexed_resume_artifact(root, &record)?;
        let store = StationStore::open(self.database_path.as_path())?;
        let current = store
            .read_media_asset(&asset.asset_id)?
            .ok_or_else(|| "indexed resume source asset disappeared".to_string())?;
        if current.readiness != AssetReadiness::Ready || current.media_path != asset.media_path {
            return Err(
                "indexed resume source asset is no longer ready at the selected path".into(),
            );
        }
        let verified_at_unix_ms = system_time_millis().map_err(|error| format!("{error:?}"))?;
        if let Some(old) = old {
            store.replace_unavailable_indexed_resume(old, &record, verified_at_unix_ms)
        } else {
            store.record_indexed_resume_ready(&record, verified_at_unix_ms)
        }
    }

    fn record_failure(&self, asset_id: &str, detail: &str, now_unix_ms: i64) -> Result<(), String> {
        StationStore::open(&self.database_path)
            .and_then(|store| store.record_indexed_resume_failure(asset_id, detail, now_unix_ms))
    }
}

impl TranscodeWorker {
    pub fn new(database_path: impl Into<PathBuf>, media_library: impl Into<PathBuf>) -> Self {
        Self {
            database_path: database_path.into(),
            media_library: media_library.into(),
        }
    }

    pub fn recover_interrupted(&self) -> Result<u64, IngestWorkerError> {
        StationStore::open(&self.database_path)
            .and_then(|store| store.recover_interrupted_transcode_jobs())
            .map_err(IngestWorkerError::Storage)
    }

    pub fn run_once(&self) -> Result<Option<TranscodeOutcome>, IngestWorkerError> {
        let started_at = system_time_millis()?;
        let store = StationStore::open(&self.database_path).map_err(IngestWorkerError::Storage)?;
        let Some(job) = store
            .claim_next_transcode_job(started_at)
            .map_err(IngestWorkerError::Storage)?
        else {
            return Ok(None);
        };
        drop(store);
        let result = transcode_playout_asset(&job.source_path, &self.media_library);
        let completed_at = system_time_millis()?;
        match result {
            Ok(transcoded) => {
                let asset = MediaAsset {
                    asset_id: transcoded.asset_id.clone(),
                    media_path: transcoded.stored_path.to_string_lossy().into_owned(),
                    duration_ms: (transcoded.metadata.duration_ns / 1_000_000).max(1),
                    readiness: AssetReadiness::Ready,
                };
                let loudness = analyze_loudness(&asset);
                if loudness.status != LoudnessGateStatus::Ok {
                    let detail = loudness.detail.clone().unwrap_or_else(|| {
                        "Canonical output did not pass loudness verification.".into()
                    });
                    return self.record_failure(job, completed_at, detail);
                }
                StationStore::open(&self.database_path)
                    .and_then(|store| {
                        store.complete_transcode_and_ingest(
                            &job.job_id,
                            &asset,
                            &loudness,
                            completed_at,
                        )
                    })
                    .map_err(IngestWorkerError::Storage)?;
                Ok(Some(TranscodeOutcome::Completed {
                    job_id: job.job_id,
                    ingest_job_id: job.ingest_job_id,
                    asset_id: transcoded.asset_id,
                }))
            }
            Err(error) => self.record_failure(job, completed_at, operator_error(&error)),
        }
    }

    fn record_failure(
        &self,
        job: TranscodeJob,
        completed_at_unix_ms: i64,
        detail: String,
    ) -> Result<Option<TranscodeOutcome>, IngestWorkerError> {
        if job.attempts < 3 {
            let next_attempt_at_unix_ms =
                completed_at_unix_ms.saturating_add(retry_delay(job.attempts));
            StationStore::open(&self.database_path)
                .and_then(|store| {
                    store.retry_transcode_job(
                        &job.job_id,
                        next_attempt_at_unix_ms,
                        &bounded_detail(&detail),
                    )
                })
                .map_err(IngestWorkerError::Storage)?;
            return Ok(Some(TranscodeOutcome::RetryScheduled {
                job_id: job.job_id,
                next_attempt_at_unix_ms,
                detail,
            }));
        }
        StationStore::open(&self.database_path)
            .and_then(|store| {
                store.fail_transcode_and_ingest(
                    &job.job_id,
                    completed_at_unix_ms,
                    &bounded_detail(&detail),
                )
            })
            .map_err(IngestWorkerError::Storage)?;
        Ok(Some(TranscodeOutcome::Failed {
            job_id: job.job_id,
            ingest_job_id: job.ingest_job_id,
            detail,
        }))
    }
}

impl WatchFolderMonitor {
    pub fn new(database_path: impl Into<PathBuf>) -> Self {
        Self {
            database_path: database_path.into(),
        }
    }

    pub fn scan_once_at(&self, observed_at_unix_ms: i64) -> Result<WatchScanOutcome, String> {
        if observed_at_unix_ms < 0 {
            return Err("watch-folder scan time must be nonnegative".into());
        }
        let configs = StationStore::open(&self.database_path)?.list_watch_folders()?;
        let mut outcome = WatchScanOutcome {
            scanned_files: 0,
            queued_job_ids: Vec::new(),
        };
        for config in configs.into_iter().filter(|config| config.enabled) {
            match self.scan_configuration(&config, observed_at_unix_ms) {
                Ok(config_outcome) => {
                    outcome.scanned_files += config_outcome.scanned_files;
                    outcome.queued_job_ids.extend(config_outcome.queued_job_ids);
                    StationStore::open(&self.database_path)?.record_watch_folder_scan(
                        &config.config_id,
                        observed_at_unix_ms,
                        None,
                    )?;
                }
                Err(error) => {
                    let detail = bounded_detail(&error);
                    StationStore::open(&self.database_path)?.record_watch_folder_scan(
                        &config.config_id,
                        observed_at_unix_ms,
                        Some(&detail),
                    )?;
                }
            }
        }
        Ok(outcome)
    }

    fn scan_configuration(
        &self,
        config: &WatchFolderConfig,
        observed_at_unix_ms: i64,
    ) -> Result<WatchScanOutcome, String> {
        let directory = fs::read_dir(&config.monitor_path).map_err(|error| {
            format!(
                "Watch folder '{}' is unavailable: {error}",
                config.display_name
            )
        })?;
        let store = StationStore::open(&self.database_path)?;
        let mut outcome = WatchScanOutcome {
            scanned_files: 0,
            queued_job_ids: Vec::new(),
        };
        for entry in directory {
            let entry =
                entry.map_err(|error| format!("Could not list a watch-folder entry: {error}"))?;
            let file_type = entry
                .file_type()
                .map_err(|error| format!("Could not inspect a watch-folder entry: {error}"))?;
            if !file_type.is_file() || !matches_extension(&entry.path(), &config.extensions) {
                continue;
            }
            let metadata = entry
                .metadata()
                .map_err(|error| format!("Could not read watch-file metadata: {error}"))?;
            if metadata.len() == 0 {
                continue;
            }
            let modified_at_unix_ms =
                system_time_to_millis(metadata.modified().map_err(|error| {
                    format!("Could not read watch-file modification time: {error}")
                })?)?;
            let source_path = entry.path().to_string_lossy().into_owned();
            let observation = store.observe_watch_file(
                &config.config_id,
                &source_path,
                metadata.len(),
                modified_at_unix_ms,
                observed_at_unix_ms,
            )?;
            outcome.scanned_files += 1;
            let settled_for =
                observed_at_unix_ms.saturating_sub(observation.unchanged_since_unix_ms);
            if observation.observation_count < 2
                || settled_for < i64::from(config.settle_seconds) * 1_000
                || observation.queued_job_id.is_some()
            {
                continue;
            }
            let job_id = deterministic_watch_job_id(
                &config.config_id,
                &source_path,
                metadata.len(),
                modified_at_unix_ms,
            );
            let job = pending_job_with_source(
                job_id.clone(),
                source_path.clone(),
                observed_at_unix_ms,
                IngestSourceKind::WatchFolder,
            );
            let _ = store.create_ingest_job(&job)?;
            store.mark_watch_file_queued(&config.config_id, &source_path, &job_id)?;
            outcome.queued_job_ids.push(job_id);
        }
        Ok(outcome)
    }
}

pub fn run_until(
    database_path: &Path,
    media_library: &Path,
    stop: Arc<AtomicBool>,
) -> Result<(), IngestWorkerError> {
    let worker = IngestWorker::new(database_path, media_library);
    let transcode_worker = TranscodeWorker::new(database_path, media_library);
    let thumbnail_worker = ThumbnailWorker::new(database_path);
    let indexed_resume_worker = IndexedResumeWorker::new(database_path);
    let watch_folders = WatchFolderMonitor::new(database_path);
    worker.recover_interrupted()?;
    transcode_worker.recover_interrupted()?;
    let mut next_watch_scan = Instant::now();
    let mut next_thumbnail_scan = Instant::now();
    let mut next_indexed_resume_scan = Instant::now();
    while !stop.load(Ordering::Acquire) {
        if Instant::now() >= next_watch_scan {
            watch_folders
                .scan_once_at(system_time_millis()?)
                .map_err(IngestWorkerError::Storage)?;
            next_watch_scan = Instant::now() + Duration::from_secs(5);
        }
        let ingest_idle = worker.run_once()?.is_none();
        let transcode_idle = transcode_worker.run_once()?.is_none();
        if Instant::now() >= next_thumbnail_scan {
            // A failed decode has no authority effect and remains retryable;
            // do not take ingest/transcode down merely because review evidence
            // cannot yet be derived on this machine.
            let _ = thumbnail_worker.run_once();
            next_thumbnail_scan = Instant::now() + Duration::from_secs(5);
        }
        if Instant::now() >= next_indexed_resume_scan {
            // Derivative remux remains in the existing off-air ingest owner.
            // Per-item errors are recorded with bounded retry state and never
            // change canonical media readiness or stop healthy ingest/transcode.
            let _ = indexed_resume_worker.run_once();
            next_indexed_resume_scan = Instant::now() + Duration::from_secs(5);
        }
        if ingest_idle && transcode_idle {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Ok(())
}

fn verify_indexed_resume_artifact(root: &Path, record: &IndexedResumeRecord) -> Result<(), String> {
    let root = fs::canonicalize(root)
        .map_err(|error| format!("canonicalize indexed resume root: {error}"))?;
    let path = Path::new(&record.media_path);
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("inspect indexed resume artifact: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("indexed resume artifact must be a regular non-link file".into());
    }
    let canonical = fs::canonicalize(path)
        .map_err(|error| format!("canonicalize indexed resume artifact: {error}"))?;
    if !canonical.starts_with(&root) {
        return Err("indexed resume artifact escapes the permitted derivative root".into());
    }
    let metadata = fs::metadata(&canonical)
        .map_err(|error| format!("inspect indexed resume artifact: {error}"))?;
    if metadata.len() != record.size_bytes {
        return Err("indexed resume artifact size does not match derived identity".into());
    }
    let digest = sha256_file(&canonical)?;
    if digest != record.sha256 {
        return Err("indexed resume artifact digest does not match derived identity".into());
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|error| format!("open indexed resume artifact: {error}"))?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("read indexed resume artifact: {error}"))?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn bounded_indexed_resume_detail(detail: &str) -> String {
    let detail = detail.trim();
    let mut bounded: String = detail.chars().take(512).collect();
    if bounded.is_empty() {
        bounded = "indexed-resume derivative backfill failed".into();
    }
    bounded
}

fn operator_error(error: &AssetError) -> String {
    let raw = match error {
        AssetError::InvalidSource(message) => format!("Invalid media source: {message}"),
        AssetError::UnsupportedMedia(message) => format!("Unsupported media: {message}"),
        AssetError::Io(message) => format!("Media file operation failed: {message}"),
        AssetError::Discovery(message) => format!("Media analysis failed: {message}"),
    };
    raw.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(4_000)
        .collect()
}

fn transient_watch_error(error: &AssetError) -> bool {
    matches!(error, AssetError::InvalidSource(_) | AssetError::Io(_))
}

fn analyze_loudness(asset: &MediaAsset) -> AssetLoudnessAnalysis {
    const TARGET_MILLI: i32 = -24_000;
    const TOLERANCE_MILLI: i32 = 2_000;
    match measure_loudness(&asset.media_path) {
        Ok(measurement) => {
            let measured = (measurement.integrated_lufs * 1_000.0).round();
            if !measured.is_finite()
                || measured < f64::from(i32::MIN)
                || measured > f64::from(i32::MAX)
            {
                return AssetLoudnessAnalysis {
                    asset_id: asset.asset_id.clone(),
                    status: LoudnessGateStatus::NotChecked,
                    measured_lufs_milli: None,
                    target_lufs_milli: TARGET_MILLI,
                    detail: Some("Loudness analysis returned an invalid measurement.".into()),
                };
            }
            let measured = measured as i32;
            let passed = measured.abs_diff(TARGET_MILLI) <= TOLERANCE_MILLI as u32;
            AssetLoudnessAnalysis {
                asset_id: asset.asset_id.clone(),
                status: if passed {
                    LoudnessGateStatus::Ok
                } else {
                    LoudnessGateStatus::Failed
                },
                measured_lufs_milli: Some(measured),
                target_lufs_milli: TARGET_MILLI,
                detail: (!passed).then(|| {
                    format!(
                        "Measured {:.2} LUFS; ingest target is -24.00 LUFS ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â±2.00 LU. Normalize before air.",
                        f64::from(measured) / 1_000.0
                    )
                }),
            }
        }
        Err(error) => AssetLoudnessAnalysis {
            asset_id: asset.asset_id.clone(),
            status: LoudnessGateStatus::NotChecked,
            measured_lufs_milli: None,
            target_lufs_milli: TARGET_MILLI,
            detail: Some(bounded_detail(&format!(
                "Loudness could not be measured: {}",
                operator_error(&error)
            ))),
        },
    }
}

fn retry_delay(attempts: u32) -> i64 {
    match attempts {
        0 | 1 => 1_000,
        2 => 5_000,
        3 => 15_000,
        _ => 60_000,
    }
}

fn system_time_millis() -> Result<i64, IngestWorkerError> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| IngestWorkerError::Clock(error.to_string()))?
        .as_millis();
    i64::try_from(millis).map_err(|_| IngestWorkerError::Clock("system time exceeds i64".into()))
}

pub fn pending_job(job_id: String, source_path: String, created_at_unix_ms: i64) -> MediaIngestJob {
    pending_job_with_source(
        job_id,
        source_path,
        created_at_unix_ms,
        IngestSourceKind::OperatorPath,
    )
}

pub fn pending_job_with_source(
    job_id: String,
    source_path: String,
    created_at_unix_ms: i64,
    source_kind: IngestSourceKind,
) -> MediaIngestJob {
    MediaIngestJob {
        job_id,
        source_kind,
        source_path,
        status: station_media_lifecycle::IngestJobStatus::Pending,
        progress_percent: 0,
        created_at_unix_ms,
        started_at_unix_ms: None,
        completed_at_unix_ms: None,
        error_detail: None,
        asset_id: None,
        attempts: 0,
        next_attempt_at_unix_ms: None,
    }
}

fn matches_extension(path: &Path, extensions: &[String]) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    let extension = format!(".{}", extension.to_ascii_lowercase());
    extensions.iter().any(|allowed| allowed == &extension)
}

fn deterministic_watch_job_id(
    config_id: &str,
    source_path: &str,
    size_bytes: u64,
    modified_at_unix_ms: i64,
) -> String {
    let mut digest = Sha256::new();
    for value in [
        config_id.as_bytes(),
        source_path.as_bytes(),
        &size_bytes.to_le_bytes(),
        &modified_at_unix_ms.to_le_bytes(),
    ] {
        digest.update((value.len() as u64).to_le_bytes());
        digest.update(value);
    }
    let mut bytes: [u8; 16] = digest.finalize()[..16]
        .try_into()
        .expect("a SHA-256 digest contains sixteen bytes");
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

fn deterministic_transcode_job_id(
    ingest_job_id: &str,
    source_asset_id: &str,
    source_path: &Path,
) -> String {
    let mut digest = Sha256::new();
    let source_path = source_path.to_string_lossy();
    for value in [
        ingest_job_id.as_bytes(),
        source_asset_id.as_bytes(),
        source_path.as_bytes(),
    ] {
        digest.update((value.len() as u64).to_le_bytes());
        digest.update(value);
    }
    let mut bytes: [u8; 16] = digest.finalize()[..16]
        .try_into()
        .expect("a SHA-256 digest contains sixteen bytes");
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

fn system_time_to_millis(value: SystemTime) -> Result<i64, String> {
    let millis = value
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("watch-file modification time precedes the Unix epoch: {error}"))?
        .as_millis();
    i64::try_from(millis).map_err(|_| "watch-file modification time exceeds i64".into())
}

fn bounded_detail(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(4_000)
        .collect()
}
