use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::{StationStore, UploadJob, protected_text, unprotected_text};
use crate::publishing_executor::youtube_upload_runtime::{
    ProcessingState, UPLOAD_CHUNK_BYTES, UploadClient, UploadError, UploadProgress,
};
use crate::publishing_executor::{hash_publish_handle, open_publish_source_no_follow};
use station_schedule::AssetReadiness;

const CLIENT_TTL_MS: i64 = 45 * 60 * 1000;
const PROCESSING_POLL_MS: i64 = 15_000;
// Persist both a wall-clock deadline and an active-poll budget so a restart
// cannot reset a processing job back to an unbounded polling loop.
pub(super) const PROCESSING_DEADLINE_MS: i64 = 2 * 60 * 60 * 1000;
pub(super) const MAX_PROCESSING_ATTEMPTS: u32 = 240;
pub(super) const MAX_SESSION_RESETS: u32 = 3;
const MAX_TRANSIENT_FAILURES: u32 = 20;
const BACKOFF_CAP_MS: i64 = 60_000;
const RECONNECT_DELAY_MS: i64 = 60_000;
const RECONNECT_FAILURE: &str = "youtube_upload_reconnect_required";

#[derive(Default)]
pub(crate) struct YoutubeUploadWorker {
    active: Option<ActiveUpload>,
}

struct ActiveUpload {
    job_id: String,
    file: Option<File>,
    client: Option<UploadClient>,
    client_digest: Option<u64>,
    client_created_ms: i64,
}

impl ActiveUpload {
    fn for_job(job_id: String) -> Self {
        Self {
            job_id,
            file: None,
            client: None,
            client_digest: None,
            client_created_ms: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProbeResumeOutcome {
    Complete(String),
    Continue(u64),
    Reconnect,
    ResetSession,
    NeedsReview(&'static str),
    Failed(&'static str),
    Transient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProcessingOutcome {
    Ready,
    Rejected,
    Reconnect,
    Reschedule,
    NeedsReview(&'static str),
}

pub(super) fn initialize_processing_budget(job: &mut UploadJob, now_ms: i64) -> bool {
    let mut changed = false;
    if job.processing_started_at_ms.is_none() {
        job.processing_started_at_ms = Some(now_ms);
        changed = true;
    }
    if job.processing_deadline_ms.is_none() {
        let started = job.processing_started_at_ms.unwrap_or(now_ms);
        job.processing_deadline_ms = Some(started.saturating_add(PROCESSING_DEADLINE_MS));
        changed = true;
    }
    changed
}

pub(super) fn processing_budget_exhausted(job: &UploadJob, now_ms: i64) -> Option<&'static str> {
    if job
        .processing_deadline_ms
        .is_some_and(|deadline| now_ms >= deadline)
    {
        return Some("processing_deadline");
    }
    if job.processing_attempts >= MAX_PROCESSING_ATTEMPTS {
        return Some("processing_retry_limit");
    }
    None
}

pub(super) fn decide_probe_resume(
    job: &UploadJob,
    result: Result<UploadProgress, UploadError>,
) -> ProbeResumeOutcome {
    match result {
        Ok(UploadProgress::Complete { video_id }) => ProbeResumeOutcome::Complete(video_id),
        Ok(UploadProgress::Incomplete { next_offset }) => {
            if job.final_started {
                ProbeResumeOutcome::NeedsReview("final_status_incomplete")
            } else if next_offset >= job.view.total_bytes {
                ProbeResumeOutcome::NeedsReview("probe_offset_complete_without_video")
            } else {
                ProbeResumeOutcome::Continue(next_offset)
            }
        }
        Err(UploadError::Auth) => ProbeResumeOutcome::Reconnect,
        Err(UploadError::Expired) => {
            if job.final_started {
                ProbeResumeOutcome::NeedsReview("session_expired_after_final")
            } else if job.failures >= MAX_SESSION_RESETS {
                ProbeResumeOutcome::Failed("session_reset_budget")
            } else {
                ProbeResumeOutcome::ResetSession
            }
        }
        Err(UploadError::Ambiguous) => {
            if job.final_started {
                ProbeResumeOutcome::NeedsReview("ambiguous_after_final")
            } else {
                ProbeResumeOutcome::Transient
            }
        }
        Err(UploadError::Retry | UploadError::InvalidResponse) => {
            if job.final_started {
                ProbeResumeOutcome::NeedsReview("final_status_uncertain")
            } else {
                ProbeResumeOutcome::Transient
            }
        }
        Err(UploadError::Rejected) => {
            if job.final_started {
                ProbeResumeOutcome::NeedsReview("rejected_after_final")
            } else {
                ProbeResumeOutcome::Failed("probe_rejected")
            }
        }
    }
}

pub(super) fn processing_outcome(
    job: &UploadJob,
    result: Result<ProcessingState, UploadError>,
    now_ms: i64,
) -> ProcessingOutcome {
    match result {
        Ok(ProcessingState::Ready) => ProcessingOutcome::Ready,
        Ok(ProcessingState::Rejected) | Err(UploadError::Rejected) => ProcessingOutcome::Rejected,
        Err(UploadError::Auth) => match processing_budget_exhausted(job, now_ms) {
            Some(reason) => ProcessingOutcome::NeedsReview(reason),
            None => ProcessingOutcome::Reconnect,
        },
        Ok(ProcessingState::Processing | ProcessingState::Missing)
        | Err(
            UploadError::Retry
            | UploadError::Expired
            | UploadError::Ambiguous
            | UploadError::InvalidResponse,
        ) => match processing_budget_exhausted(job, now_ms) {
            Some(reason) => ProcessingOutcome::NeedsReview(reason),
            None => ProcessingOutcome::Reschedule,
        },
    }
}

impl YoutubeUploadWorker {
    pub(crate) fn tick(&mut self, store: &StationStore, now_ms: i64) -> Result<bool, String> {
        let Some(mut job) = store.next_youtube_upload(now_ms)? else {
            return Ok(false);
        };

        let needs_reset = self
            .active
            .as_ref()
            .map(|a| a.job_id != job.view.job_id)
            .unwrap_or(true);
        if needs_reset {
            self.active = Some(ActiveUpload::for_job(job.view.job_id.clone()));
        }

        match job.view.state.as_str() {
            "pending" | "uploading" => self.step_upload(store, &mut job, now_ms)?,
            "processing" => self.step_processing(store, &mut job, now_ms)?,
            "ready" | "failed" | "needs_review" => {
                // Terminal state should not normally be returned; clear cache.
                self.active = None;
            }
            other => {
                self.active = None;
                return Err(format!(
                    "youtube_upload worker: unexpected job state {:?}",
                    other
                ));
            }
        }
        Ok(true)
    }

    fn step_upload(
        &mut self,
        store: &StationStore,
        job: &mut UploadJob,
        now_ms: i64,
    ) -> Result<(), String> {
        // 1. Local asset must be present and ready.
        let asset = match store.read_media_asset(&job.prefs.asset_id)? {
            Some(a) => a,
            None => return self.fail_failed(store, job, "asset_missing"),
        };
        if !matches!(asset.readiness, AssetReadiness::Ready) {
            return self.fail_failed(store, job, "asset_not_ready");
        }

        // 2. Open the original file (no-follow) and hash it once per job/worker run.
        let file_missing = self.active.as_ref().and_then(|a| a.file.as_ref()).is_none();
        if file_missing {
            let mut file = match open_publish_source_no_follow(Path::new(&asset.media_path)) {
                Ok(f) => f,
                Err(_) => return self.fail_failed(store, job, "media_open_failed"),
            };
            let (size, hash) = match hash_publish_handle(&mut file) {
                Ok(v) => v,
                Err(_) => return self.fail_failed(store, job, "media_hash_failed"),
            };
            if let Some(expected) = job.media_hash.as_ref() {
                if expected != &hash || job.view.total_bytes != size {
                    return self.fail_failed(store, job, "media_changed");
                }
            } else {
                // First hash for this job. If total_bytes was already recorded
                // (e.g., by the scheduler), compare exact rather than overwrite.
                if job.view.total_bytes != 0 && job.view.total_bytes != size {
                    return self.fail_failed(store, job, "media_changed");
                }
                job.media_hash = Some(hash);
                job.view.total_bytes = size;
                job.view.uploaded_bytes = job.view.uploaded_bytes.min(size);
                store.checkpoint_youtube_upload(job)?;
            }
            if let Some(active) = self.active.as_mut() {
                active.file = Some(file);
            }
        }

        let total = job.view.total_bytes;
        if total == 0 {
            return self.fail_failed(store, job, "zero_size");
        }

        // 3. Re-read credential from protected storage.
        let cred = match store.read_upload_credential(&job.channel_id) {
            Ok(Some(c)) => c,
            Ok(None) => return self.reconnect_required(store, job, now_ms),
            Err(_) => return self.fail_failed(store, job, "credential_read_failed"),
        };

        // 4. Ensure we have a valid, channel-verified UploadClient.
        let cred_digest_v = cred_digest(&cred.client_id, &cred.client_secret, &cred.refresh_token);
        let need_new = self
            .active
            .as_ref()
            .map(|a| match a.client {
                None => true,
                Some(_) => {
                    a.client_digest != Some(cred_digest_v)
                        || now_ms.saturating_sub(a.client_created_ms) > CLIENT_TTL_MS
                }
            })
            .unwrap_or(true);
        if need_new {
            let client = match UploadClient::refresh(
                &cred.client_id,
                &cred.client_secret,
                &cred.refresh_token,
            ) {
                Ok(c) => c,
                Err(_) => {
                    self.drop_client();
                    return self.reconnect_required(store, job, now_ms);
                }
            };
            match client.channel_identity() {
                Ok((id, _)) => {
                    if id != job.channel_id {
                        self.drop_client();
                        return self.fail_failed(store, job, "channel_mismatch");
                    }
                }
                Err(_) => {
                    self.drop_client();
                    return self.reconnect_required(store, job, now_ms);
                }
            }
            if let Some(active) = self.active.as_mut() {
                active.client = Some(client);
                active.client_digest = Some(cred_digest_v);
                active.client_created_ms = now_ms;
            }
            // Reconnect succeeded — clear any stale reconnect notice.
            job.view.failure = None;
        }

        // 5. Resolve existing session (decrypt) and probe or initiate.
        let session_url = match job.session.as_ref() {
            Some(enc) => match unprotected_text(enc.as_str()) {
                Ok(value) => Some(value),
                Err(_) if job.final_started => {
                    return self.fail_review(store, job, "session_unreadable_after_final");
                }
                Err(_) => return self.fail_failed(store, job, "session_unreadable"),
            },
            None => None,
        };

        let offset: u64;
        if let Some(su) = session_url.as_deref() {
            let probe_result = {
                let client = self
                    .active
                    .as_ref()
                    .and_then(|a| a.client.as_ref())
                    .ok_or_else(|| "youtube_upload: client missing".to_string())?;
                client.probe(su, total)
            };
            match decide_probe_resume(job, probe_result) {
                ProbeResumeOutcome::Complete(video_id) => {
                    if let Some(active) = self.active.as_mut() {
                        active.file = None;
                    }
                    return complete_upload(store, job, video_id, now_ms);
                }
                ProbeResumeOutcome::Continue(next_offset) => {
                    offset = next_offset.min(total);
                    job.view.uploaded_bytes = offset;
                    job.view.failure = None;
                }
                ProbeResumeOutcome::Reconnect => {
                    self.drop_client();
                    return self.reconnect_required(store, job, now_ms);
                }
                ProbeResumeOutcome::ResetSession => {
                    job.session = None;
                    job.view.state = "pending".to_string();
                    job.view.uploaded_bytes = 0;
                    job.failures = job.failures.saturating_add(1);
                    job.view.failure = None;
                    store.checkpoint_youtube_upload(job)?;
                    return Ok(());
                }
                ProbeResumeOutcome::NeedsReview(code) => {
                    self.drop_client();
                    return self.fail_review(store, job, code);
                }
                ProbeResumeOutcome::Failed(code) => return self.fail_failed(store, job, code),
                ProbeResumeOutcome::Transient => {
                    self.drop_client();
                    return self.transient(store, job, now_ms);
                }
            }
        } else {
            if job.final_started {
                return self.fail_review(store, job, "final_without_session");
            }
            let initiated = {
                let client = self
                    .active
                    .as_ref()
                    .and_then(|a| a.client.as_ref())
                    .ok_or_else(|| "youtube_upload: client missing".to_string())?;
                client.initiate(
                    &job.prefs.title,
                    &job.prefs.description,
                    &job.prefs.visibility,
                    job.prefs.made_for_kids,
                    total,
                )
            };
            let session = match initiated {
                Ok(s) => s,
                Err(UploadError::Auth) => {
                    self.drop_client();
                    return self.reconnect_required(store, job, now_ms);
                }
                Err(UploadError::Rejected) => {
                    return self.fail_failed(store, job, "initiate_rejected");
                }
                Err(_) => {
                    self.drop_client();
                    return self.reconnect_required(store, job, now_ms);
                }
            };
            let encrypted = protected_text(session.as_str())
                .map_err(|e| format!("youtube_upload: session encrypt failed: {e}"))?;
            job.session = Some(encrypted);
            job.view.state = "uploading".to_string();
            job.view.uploaded_bytes = 0;
            job.view.failure = None;
            store.checkpoint_youtube_upload(job)?;
            offset = 0;
        }

        // 6. Send one bounded chunk from confirmed offset. Never resubmit after
        // durable final-start intent; only a complete provider response may
        // advance that job.
        if job.final_started {
            return self.fail_review(store, job, "final_started_without_reconciliation");
        }
        if offset >= total {
            return self.fail_review(store, job, "offset_complete_without_video");
        }
        let remaining = total - offset;
        let chunk_len = std::cmp::min(remaining, UPLOAD_CHUNK_BYTES as u64) as usize;
        if chunk_len == 0 {
            return self.fail_failed(store, job, "chunk_zero");
        }
        let is_final_chunk = offset.saturating_add(chunk_len as u64) == total;

        let mut buf = vec![0u8; chunk_len];
        let seek_res: std::io::Result<()> = match self.active.as_mut().and_then(|a| a.file.as_mut())
        {
            Some(f) => f.seek(SeekFrom::Start(offset)).map(|_| ()),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "file missing",
            )),
        };
        if let Err(e) = seek_res {
            return self.fail_failed(store, job, &format!("seek_failed: {e}"));
        }
        let read_res: std::io::Result<()> = match self.active.as_mut().and_then(|a| a.file.as_mut())
        {
            Some(f) => f.read_exact(&mut buf),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "file missing",
            )),
        };
        if let Err(e) = read_res {
            return self.fail_failed(store, job, &format!("read_failed: {e}"));
        }

        // Durably record the final-start intent BEFORE the final HTTP send.
        if is_final_chunk && !job.final_started {
            job.final_started = true;
            store.checkpoint_youtube_upload(job)?;
        }

        let session_now = match job.session.as_ref() {
            Some(enc) => match unprotected_text(enc.as_str()) {
                Ok(value) => value,
                Err(_) if job.final_started => {
                    return self.fail_review(store, job, "session_unreadable_at_send");
                }
                Err(_) => return self.fail_failed(store, job, "session_unreadable_at_send"),
            },
            None => return self.fail_failed(store, job, "session_missing_at_send"),
        };

        let send_result = {
            let client = self
                .active
                .as_ref()
                .and_then(|a| a.client.as_ref())
                .ok_or_else(|| "youtube_upload: client missing".to_string())?;
            client.send_chunk(&session_now, offset, total, &buf)
        };
        drop(buf);

        match send_result {
            Ok(UploadProgress::Incomplete { next_offset }) => {
                if job.final_started {
                    return self.fail_review(store, job, "final_upload_incomplete");
                }
                if next_offset <= offset {
                    return self.transient(store, job, now_ms);
                }
                job.view.uploaded_bytes = next_offset.min(total);
                job.view.state = "uploading".to_string();
                job.failures = 0;
                job.next_attempt_ms = 0;
                job.view.failure = None;
                store.checkpoint_youtube_upload(job)?;
                Ok(())
            }
            Ok(UploadProgress::Complete { video_id }) => {
                if let Some(active) = self.active.as_mut() {
                    active.file = None;
                }
                complete_upload(store, job, video_id, now_ms)
            }
            Err(UploadError::Auth) => {
                self.drop_client();
                self.reconnect_required(store, job, now_ms)
            }
            Err(UploadError::Expired) => {
                if job.final_started {
                    self.fail_review(store, job, "session_expired_after_final")
                } else if job.failures >= MAX_SESSION_RESETS {
                    self.fail_failed(store, job, "session_reset_budget")
                } else {
                    job.session = None;
                    job.view.state = "pending".to_string();
                    job.view.uploaded_bytes = 0;
                    job.failures = job.failures.saturating_add(1);
                    job.view.failure = None;
                    store.checkpoint_youtube_upload(job)?;
                    Ok(())
                }
            }
            Err(UploadError::Rejected) => {
                if job.final_started {
                    self.fail_review(store, job, "rejected_after_final")
                } else {
                    self.fail_failed(store, job, "rejected")
                }
            }
            Err(UploadError::Ambiguous)
            | Err(UploadError::Retry)
            | Err(UploadError::InvalidResponse) => {
                self.drop_client();
                if job.final_started {
                    self.fail_review(store, job, "final_upload_uncertain")
                } else {
                    self.transient(store, job, now_ms)
                }
            }
        }
    }

    fn step_processing(
        &mut self,
        store: &StationStore,
        job: &mut UploadJob,
        now_ms: i64,
    ) -> Result<(), String> {
        let video_id = match job.video_id.as_ref() {
            Some(v) => v.clone(),
            None => return self.fail_review(store, job, "processing_without_video_id"),
        };

        if initialize_processing_budget(job, now_ms) {
            store.checkpoint_youtube_upload(job)?;
        }
        if let Some(reason) = processing_budget_exhausted(job, now_ms) {
            return self.fail_review(store, job, reason);
        }
        // Persist each status attempt before making the provider call so a
        // crash or restart cannot reset the retry count.
        job.processing_attempts = job.processing_attempts.saturating_add(1);
        store.checkpoint_youtube_upload(job)?;

        let cred = match store.read_upload_credential(&job.channel_id) {
            Ok(Some(c)) => c,
            Ok(None) => return self.reconnect_required(store, job, now_ms),
            Err(_) => return self.fail_failed(store, job, "credential_read_failed"),
        };

        let cred_digest_v = cred_digest(&cred.client_id, &cred.client_secret, &cred.refresh_token);
        let need_new = self
            .active
            .as_ref()
            .map(|a| match a.client {
                None => true,
                Some(_) => {
                    a.client_digest != Some(cred_digest_v)
                        || now_ms.saturating_sub(a.client_created_ms) > CLIENT_TTL_MS
                }
            })
            .unwrap_or(true);
        if need_new {
            let client = match UploadClient::refresh(
                &cred.client_id,
                &cred.client_secret,
                &cred.refresh_token,
            ) {
                Ok(c) => c,
                Err(_) => {
                    self.drop_client();
                    return self.reconnect_required(store, job, now_ms);
                }
            };
            match client.channel_identity() {
                Ok((id, _)) => {
                    if id != job.channel_id {
                        self.drop_client();
                        return self.fail_failed(store, job, "channel_mismatch");
                    }
                }
                Err(_) => {
                    self.drop_client();
                    return self.reconnect_required(store, job, now_ms);
                }
            }
            if let Some(active) = self.active.as_mut() {
                active.client = Some(client);
                active.client_digest = Some(cred_digest_v);
                active.client_created_ms = now_ms;
            }
            job.view.failure = None;
        }

        let processing_result = {
            let client = self
                .active
                .as_ref()
                .and_then(|a| a.client.as_ref())
                .ok_or_else(|| "youtube_upload: client missing".to_string())?;
            client.processing(&video_id, &job.channel_id, &job.prefs.visibility)
        };

        match processing_outcome(job, processing_result, now_ms) {
            ProcessingOutcome::Ready => {
                if !valid_video_id(&video_id) {
                    return self.fail_review(store, job, "invalid_video_id_on_ready");
                }
                job.view.state = "ready".to_string();
                job.view.watch_url = Some(format!("https://www.youtube.com/watch?v={}", video_id));
                job.view.failure = None;
                job.next_attempt_ms = 0;
                job.session = None;
                job.final_started = false;
                store.checkpoint_youtube_upload(job)?;
                Ok(())
            }
            ProcessingOutcome::Rejected => self.fail_failed(store, job, "processing_rejected"),
            ProcessingOutcome::Reconnect => {
                self.drop_client();
                self.reconnect_required(store, job, now_ms)
            }
            ProcessingOutcome::Reschedule => {
                job.view.failure = None;
                job.next_attempt_ms = now_ms.saturating_add(PROCESSING_POLL_MS);
                store.checkpoint_youtube_upload(job)?;
                Ok(())
            }
            ProcessingOutcome::NeedsReview(reason) => {
                self.drop_client();
                self.fail_review(store, job, reason)
            }
        }
    }

    fn drop_client(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.client = None;
            active.client_digest = None;
        }
    }

    fn reconnect_required(
        &mut self,
        store: &StationStore,
        job: &mut UploadJob,
        now_ms: i64,
    ) -> Result<(), String> {
        self.drop_client();
        job.view.failure = Some(RECONNECT_FAILURE.to_string());
        job.next_attempt_ms = now_ms + RECONNECT_DELAY_MS;
        store.checkpoint_youtube_upload(job)?;
        Ok(())
    }

    fn fail_review(
        &mut self,
        store: &StationStore,
        job: &mut UploadJob,
        code: &str,
    ) -> Result<(), String> {
        job.view.state = "needs_review".to_string();
        job.view.failure = Some(format!("youtube_upload_{}", code));
        job.next_attempt_ms = 0;
        store.checkpoint_youtube_upload(job)?;
        self.active = None;
        Ok(())
    }

    fn fail_failed(
        &mut self,
        store: &StationStore,
        job: &mut UploadJob,
        code: &str,
    ) -> Result<(), String> {
        job.view.state = "failed".to_string();
        job.view.failure = Some(format!("youtube_upload_{}", code));
        job.next_attempt_ms = 0;
        store.checkpoint_youtube_upload(job)?;
        self.active = None;
        Ok(())
    }

    fn transient(
        &mut self,
        store: &StationStore,
        job: &mut UploadJob,
        now_ms: i64,
    ) -> Result<(), String> {
        job.failures = job.failures.saturating_add(1);
        if job.failures > MAX_TRANSIENT_FAILURES {
            if job.final_started {
                return self.fail_review(store, job, "exceeded_retries");
            }
            return self.fail_failed(store, job, "exceeded_retries");
        }
        job.next_attempt_ms = now_ms + backoff_ms(job.failures);
        store.checkpoint_youtube_upload(job)?;
        Ok(())
    }
}

pub(super) fn complete_upload(
    store: &StationStore,
    job: &mut UploadJob,
    video_id: String,
    now_ms: i64,
) -> Result<(), String> {
    if !valid_video_id(&video_id) {
        job.view.state = "needs_review".to_string();
        job.view.failure = Some("youtube_upload_invalid_video_id".to_string());
        job.next_attempt_ms = 0;
        return store.checkpoint_youtube_upload(job).map(|_| ());
    }
    let watch_url = format!("https://www.youtube.com/watch?v={}", video_id);
    job.video_id = Some(video_id);
    job.session = None;
    job.final_started = false;
    job.processing_started_at_ms = Some(now_ms);
    job.processing_deadline_ms = Some(now_ms.saturating_add(PROCESSING_DEADLINE_MS));
    job.processing_attempts = 0;
    job.view.state = "processing".to_string();
    job.view.uploaded_bytes = job.view.total_bytes;
    job.view.watch_url = Some(watch_url);
    job.view.failure = None;
    job.next_attempt_ms = now_ms.saturating_add(PROCESSING_POLL_MS);
    store.checkpoint_youtube_upload(job)?;
    Ok(())
}

fn backoff_ms(failures: u32) -> i64 {
    let shift = failures.saturating_sub(1).min(10);
    let base = 1_000i64.saturating_mul(1i64 << shift);
    base.min(BACKOFF_CAP_MS)
}

pub(super) fn valid_video_id(v: &str) -> bool {
    v.len() == 11
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn cred_digest(client_id: &str, client_secret: &str, refresh_token: &str) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    client_id.hash(&mut h);
    client_secret.hash(&mut h);
    refresh_token.hash(&mut h);
    h.finish()
}
