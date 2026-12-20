use super::worker::{
    MAX_PROCESSING_ATTEMPTS, MAX_SESSION_RESETS, PROCESSING_DEADLINE_MS, ProbeResumeOutcome,
    ProcessingOutcome, complete_upload, decide_probe_resume, initialize_processing_budget,
    processing_budget_exhausted, processing_outcome,
};
use super::{UploadJob, YouTubeUploadJobView, YouTubeUploadPreferences, parse_upload_job};
use crate::StationStore;
use crate::publishing_executor::youtube_upload_runtime::{
    ProcessingState, UploadError, UploadProgress,
};
use crate::{
    SQLITE_DONE, SQLITE_ROW, bind_i64, bind_text, c_string, column_text, expect_done, sqlite3_step,
};

const ASSET_ID: &str = "asset-fixture";
const CHANNEL_A: &str = "UCAAAAAAAAAAAAAAAAAAAAAA";
const CHANNEL_B: &str = "UCBBBBBBBBBBBBBBBBBBBBBB";
const CHANNEL_OTHER: &str = "UCZZZZZZZZZZZZZZZZZZZZZZ";
const VIDEO_ID: &str = "abcdefghijk";

fn fixture_job(state: &str, channel_id: &str, channel_title: &str) -> UploadJob {
    UploadJob {
        view: YouTubeUploadJobView {
            job_id: "job-fixture".into(),
            state: state.into(),
            uploaded_bytes: 0,
            total_bytes: 100,
            visibility: "private".into(),
            watch_url: None,
            failure: None,
            channel_id: channel_id.into(),
            channel_title: Some(channel_title.into()),
        },
        prefs: YouTubeUploadPreferences {
            asset_id: ASSET_ID.into(),
            title: "Council meeting".into(),
            description: String::new(),
            visibility: "private".into(),
            made_for_kids: false,
            expected_channel_id: channel_id.into(),
        },
        channel_id: channel_id.into(),
        channel_title: Some(channel_title.into()),
        media_hash: None,
        session: None,
        final_started: false,
        video_id: None,
        next_attempt_ms: 0,
        failures: 0,
        processing_started_at_ms: None,
        processing_deadline_ms: None,
        processing_attempts: 0,
    }
}

fn insert_job(store: &StationStore, job: &UploadJob) {
    let document = serde_json::to_string(job).unwrap();
    let active = if matches!(
        job.view.state.as_str(),
        "pending" | "uploading" | "processing"
    ) {
        1_i64
    } else {
        0_i64
    };
    let statement = store
        .prepare(
            "INSERT INTO youtube_upload_jobs(job_id, channel_id, asset_id, next_attempt_ms, active, document) \
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .unwrap();
    let raw = statement.raw;
    bind_text(
        store.database,
        raw,
        1,
        &c_string(&job.view.job_id, "job_id").unwrap(),
    )
    .unwrap();
    bind_text(
        store.database,
        raw,
        2,
        &c_string(&job.channel_id, "channel_id").unwrap(),
    )
    .unwrap();
    bind_text(
        store.database,
        raw,
        3,
        &c_string(&job.prefs.asset_id, "asset_id").unwrap(),
    )
    .unwrap();
    bind_i64(store.database, raw, 4, job.next_attempt_ms).unwrap();
    bind_i64(store.database, raw, 5, active).unwrap();
    bind_text(
        store.database,
        raw,
        6,
        &c_string(&document, "document").unwrap(),
    )
    .unwrap();
    expect_done(store.database, raw).unwrap();
}

fn set_fixture_connection(store: &StationStore, channel_id: &str, channel_title: &str) {
    let statement = store
        .prepare(
            "INSERT INTO youtube_upload_connection(id, channel_id, channel_title, credential) \
             VALUES(1, ?1, ?2, 'fixture') \
             ON CONFLICT(id) DO UPDATE SET channel_id = excluded.channel_id, \
             channel_title = excluded.channel_title",
        )
        .unwrap();
    let raw = statement.raw;
    bind_text(
        store.database,
        raw,
        1,
        &c_string(channel_id, "channel_id").unwrap(),
    )
    .unwrap();
    bind_text(
        store.database,
        raw,
        2,
        &c_string(channel_title, "channel_title").unwrap(),
    )
    .unwrap();
    expect_done(store.database, raw).unwrap();
}

fn load_job(store: &StationStore, job_id: &str) -> UploadJob {
    let statement = store
        .prepare("SELECT document FROM youtube_upload_jobs WHERE job_id = ?")
        .unwrap();
    let raw = statement.raw;
    bind_text(store.database, raw, 1, &c_string(job_id, "job_id").unwrap()).unwrap();
    match unsafe { sqlite3_step(raw) } {
        SQLITE_ROW => parse_upload_job(&column_text(raw, 0).unwrap()).unwrap(),
        SQLITE_DONE => panic!("fixture job was not stored"),
        _ => panic!("fixture job lookup failed"),
    }
}

#[test]
fn legacy_job_json_hydrates_channel_identity_and_processing_defaults() {
    let legacy = serde_json::json!({
        "view": {
            "job_id": "legacy-job",
            "state": "processing",
            "uploaded_bytes": 100,
            "total_bytes": 100,
            "visibility": "private",
            "watch_url": null,
            "failure": null
        },
        "prefs": {
            "asset_id": ASSET_ID,
            "title": "Council meeting",
            "description": "",
            "visibility": "private",
            "made_for_kids": false,
            "expected_channel_id": CHANNEL_A
        },
        "channel_id": CHANNEL_A,
        "media_hash": null,
        "session": null,
        "final_started": false,
        "video_id": VIDEO_ID,
        "next_attempt_ms": 0,
        "failures": 0
    });

    let job = parse_upload_job(&legacy.to_string()).unwrap();
    assert_eq!(job.channel_id, CHANNEL_A);
    assert_eq!(job.view.channel_id, CHANNEL_A);
    assert_eq!(job.view.channel_title, None);
    assert_eq!(job.processing_started_at_ms, None);
    assert_eq!(job.processing_deadline_ms, None);
    assert_eq!(job.processing_attempts, 0);

    let encoded = serde_json::to_string(&job).unwrap();
    assert!(encoded.contains("\"channel_id\""));
    let round_trip = parse_upload_job(&encoded).unwrap();
    assert_eq!(round_trip.view.channel_id, CHANNEL_A);
    assert_eq!(round_trip.video_id.as_deref(), Some(VIDEO_ID));
}

#[test]
fn processing_budget_and_video_identity_survive_store_restart() {
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("station.db");
    let store = StationStore::open(&database).unwrap();
    let mut job = fixture_job("processing", CHANNEL_A, "Channel A");
    job.video_id = Some(VIDEO_ID.into());
    job.view.watch_url = Some(format!("https://www.youtube.com/watch?v={VIDEO_ID}"));
    assert!(initialize_processing_budget(&mut job, 10_000));
    let deadline = job.processing_deadline_ms.unwrap();
    assert_eq!(job.processing_started_at_ms, Some(10_000));
    assert_eq!(deadline, 10_000 + PROCESSING_DEADLINE_MS);
    job.processing_attempts = 6;
    insert_job(&store, &job);
    drop(store);

    let store = StationStore::open(&database).unwrap();
    let mut reloaded = store.next_youtube_upload(0).unwrap().unwrap();
    assert_eq!(reloaded.video_id.as_deref(), Some(VIDEO_ID));
    assert_eq!(reloaded.processing_attempts, 6);
    assert_eq!(reloaded.processing_started_at_ms, Some(10_000));
    assert_eq!(reloaded.processing_deadline_ms, Some(deadline));

    // Reinitializing after restart must not move the deadline or clear attempts.
    assert!(!initialize_processing_budget(&mut reloaded, 20_000));
    reloaded.processing_attempts += 1;
    store.checkpoint_youtube_upload(&reloaded).unwrap();
    drop(store);

    let store = StationStore::open(&database).unwrap();
    let reloaded = store.next_youtube_upload(0).unwrap().unwrap();
    assert_eq!(reloaded.video_id.as_deref(), Some(VIDEO_ID));
    assert_eq!(
        reloaded.view.watch_url.as_deref(),
        Some("https://www.youtube.com/watch?v=abcdefghijk")
    );
    assert_eq!(reloaded.processing_attempts, 7);
    assert_eq!(reloaded.processing_started_at_ms, Some(10_000));
    assert_eq!(reloaded.processing_deadline_ms, Some(deadline));
}

#[test]
fn complete_upload_records_processing_budget_and_preserves_video_identity() {
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("station.db");
    let store = StationStore::open(&database).unwrap();
    let mut job = fixture_job("uploading", CHANNEL_A, "Channel A");
    job.final_started = true;
    job.session = Some("opaque-session-fixture".into());
    insert_job(&store, &job);

    complete_upload(&store, &mut job, VIDEO_ID.into(), 50_000).unwrap();
    assert_eq!(job.video_id.as_deref(), Some(VIDEO_ID));
    assert_eq!(job.view.state, "processing");
    assert_eq!(
        job.view.watch_url.as_deref(),
        Some("https://www.youtube.com/watch?v=abcdefghijk")
    );
    assert!(!job.final_started);
    assert!(job.session.is_none());
    assert_eq!(job.processing_started_at_ms, Some(50_000));
    assert_eq!(
        job.processing_deadline_ms,
        Some(50_000 + PROCESSING_DEADLINE_MS)
    );
    assert_eq!(job.processing_attempts, 0);

    let reloaded = store.next_youtube_upload(50_000 + 15_000).unwrap().unwrap();
    assert_eq!(reloaded.video_id.as_deref(), Some(VIDEO_ID));
    assert_eq!(reloaded.view.state, "processing");
    assert_eq!(
        reloaded.view.watch_url.as_deref(),
        Some("https://www.youtube.com/watch?v=abcdefghijk")
    );
    assert_eq!(reloaded.processing_started_at_ms, Some(50_000));
    assert_eq!(
        reloaded.processing_deadline_ms,
        Some(50_000 + PROCESSING_DEADLINE_MS)
    );
}

#[test]
fn unresolved_processing_is_bounded_by_attempts_or_deadline_without_clearing_video() {
    let mut job = fixture_job("processing", CHANNEL_A, "Channel A");
    job.video_id = Some(VIDEO_ID.into());
    job.processing_deadline_ms = Some(1_000);
    job.processing_attempts = MAX_PROCESSING_ATTEMPTS;

    assert_eq!(
        processing_budget_exhausted(&job, 999),
        Some("processing_retry_limit")
    );
    assert_eq!(
        processing_outcome(&job, Ok(ProcessingState::Processing), 999),
        ProcessingOutcome::NeedsReview("processing_retry_limit")
    );
    assert_eq!(
        processing_outcome(&job, Ok(ProcessingState::Missing), 999),
        ProcessingOutcome::NeedsReview("processing_retry_limit")
    );
    assert_eq!(
        processing_outcome(&job, Err(UploadError::InvalidResponse), 999),
        ProcessingOutcome::NeedsReview("processing_retry_limit")
    );
    assert_eq!(
        processing_outcome(&job, Err(UploadError::Auth), 999),
        ProcessingOutcome::NeedsReview("processing_retry_limit")
    );
    assert_eq!(
        processing_outcome(&job, Ok(ProcessingState::Ready), 999),
        ProcessingOutcome::Ready
    );
    assert_eq!(
        processing_outcome(&job, Ok(ProcessingState::Rejected), 999),
        ProcessingOutcome::Rejected
    );
    assert_eq!(
        processing_outcome(&job, Err(UploadError::Rejected), 999),
        ProcessingOutcome::Rejected
    );

    job.processing_attempts = 0;
    assert_eq!(
        processing_budget_exhausted(&job, 1_000),
        Some("processing_deadline")
    );
    assert_eq!(
        processing_outcome(&job, Err(UploadError::Retry), 1_000),
        ProcessingOutcome::NeedsReview("processing_deadline")
    );

    let running = fixture_job("processing", CHANNEL_A, "Channel A");
    assert_eq!(
        processing_outcome(&running, Ok(ProcessingState::Processing), 500),
        ProcessingOutcome::Reschedule
    );
    assert_eq!(
        processing_outcome(&running, Ok(ProcessingState::Missing), 500),
        ProcessingOutcome::Reschedule
    );
    assert_eq!(
        processing_outcome(&running, Err(UploadError::InvalidResponse), 500),
        ProcessingOutcome::Reschedule
    );
    assert_eq!(
        processing_outcome(&running, Err(UploadError::Retry), 500),
        ProcessingOutcome::Reschedule
    );
    assert_eq!(
        processing_outcome(&running, Err(UploadError::Auth), 500),
        ProcessingOutcome::Reconnect
    );
}

#[test]
fn final_started_resume_only_reconciles_complete_evidence_and_never_resends() {
    let mut job = fixture_job("uploading", CHANNEL_A, "Channel A");
    job.final_started = true;
    job.view.total_bytes = 100;

    assert_eq!(
        decide_probe_resume(
            &job,
            Ok(UploadProgress::Complete {
                video_id: VIDEO_ID.into()
            })
        ),
        ProbeResumeOutcome::Complete(VIDEO_ID.into())
    );
    assert_eq!(
        decide_probe_resume(&job, Ok(UploadProgress::Incomplete { next_offset: 64 })),
        ProbeResumeOutcome::NeedsReview("final_status_incomplete")
    );
    assert_eq!(
        decide_probe_resume(&job, Ok(UploadProgress::Incomplete { next_offset: 100 })),
        ProbeResumeOutcome::NeedsReview("final_status_incomplete")
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::Ambiguous)),
        ProbeResumeOutcome::NeedsReview("ambiguous_after_final")
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::Retry)),
        ProbeResumeOutcome::NeedsReview("final_status_uncertain")
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::InvalidResponse)),
        ProbeResumeOutcome::NeedsReview("final_status_uncertain")
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::Expired)),
        ProbeResumeOutcome::NeedsReview("session_expired_after_final")
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::Rejected)),
        ProbeResumeOutcome::NeedsReview("rejected_after_final")
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::Auth)),
        ProbeResumeOutcome::Reconnect
    );
}

#[test]
fn pre_final_resume_uses_known_offset_and_bounds_session_resets() {
    let mut job = fixture_job("uploading", CHANNEL_A, "Channel A");
    job.view.total_bytes = 100;

    assert_eq!(
        decide_probe_resume(&job, Ok(UploadProgress::Incomplete { next_offset: 32 })),
        ProbeResumeOutcome::Continue(32)
    );
    assert_eq!(
        decide_probe_resume(&job, Ok(UploadProgress::Incomplete { next_offset: 100 })),
        ProbeResumeOutcome::NeedsReview("probe_offset_complete_without_video")
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::Expired)),
        ProbeResumeOutcome::ResetSession
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::Ambiguous)),
        ProbeResumeOutcome::Transient
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::Retry)),
        ProbeResumeOutcome::Transient
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::InvalidResponse)),
        ProbeResumeOutcome::Transient
    );
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::Rejected)),
        ProbeResumeOutcome::Failed("probe_rejected")
    );

    job.failures = MAX_SESSION_RESETS;
    assert_eq!(
        decide_probe_resume(&job, Err(UploadError::Expired)),
        ProbeResumeOutcome::Failed("session_reset_budget")
    );
}

#[test]
fn same_asset_jobs_remain_distinct_per_channel_and_report_original_channel() {
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("station.db");
    let store = StationStore::open(&database).unwrap();

    let mut first = fixture_job("ready", CHANNEL_A, "Channel A");
    first.view.job_id = "job-a".into();
    first.view.uploaded_bytes = 100;
    first.view.watch_url = Some(format!("https://www.youtube.com/watch?v={VIDEO_ID}"));
    insert_job(&store, &first);

    let mut second = fixture_job("pending", CHANNEL_B, "Channel B");
    second.view.job_id = "job-b".into();
    insert_job(&store, &second);

    let latest = store.list_youtube_uploads(Some(ASSET_ID)).unwrap();
    assert_eq!(latest.len(), 2);
    assert_eq!(latest[0].job_id, "job-b");
    assert_eq!(latest[0].channel_id, CHANNEL_B);
    assert_eq!(latest[0].channel_title.as_deref(), Some("Channel B"));

    let destination_a = store
        .get_youtube_upload_for_channel(ASSET_ID, CHANNEL_A)
        .unwrap()
        .unwrap();
    assert_eq!(destination_a.job_id, "job-a");
    assert_eq!(destination_a.channel_id, CHANNEL_A);
    assert_eq!(destination_a.channel_title.as_deref(), Some("Channel A"));

    let destination_b = store
        .get_youtube_upload_for_channel(ASSET_ID, CHANNEL_B)
        .unwrap()
        .unwrap();
    assert_eq!(destination_b.job_id, "job-b");
    assert_eq!(destination_b.channel_id, CHANNEL_B);

    let prior_to_b = store
        .get_latest_youtube_upload_excluding_channel(ASSET_ID, CHANNEL_B)
        .unwrap()
        .unwrap();
    assert_eq!(prior_to_b.job_id, "job-a");
    assert_eq!(prior_to_b.channel_id, CHANNEL_A);
    let prior_to_other = store
        .get_latest_youtube_upload_excluding_channel(ASSET_ID, CHANNEL_OTHER)
        .unwrap()
        .unwrap();
    assert_eq!(prior_to_other.job_id, "job-b");

    assert!(
        store
            .get_youtube_upload_for_channel(ASSET_ID, CHANNEL_OTHER)
            .unwrap()
            .is_none()
    );
}

#[test]
fn operator_recheck_queues_one_bounded_processing_pass_and_is_idempotent() {
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("station.db");
    let store = StationStore::open(&database).unwrap();
    set_fixture_connection(&store, CHANNEL_A, "Channel A");

    let mut job = fixture_job("needs_review", CHANNEL_A, "Channel A");
    job.view.job_id = "job-review".into();
    job.view.visibility = "unlisted".into();
    job.view.uploaded_bytes = job.view.total_bytes;
    job.view.watch_url = Some(format!("https://www.youtube.com/watch?v={VIDEO_ID}"));
    job.view.failure = Some("youtube_upload_processing_deadline".into());
    job.prefs.visibility = "unlisted".into();
    job.session = Some("sealed-session".into());
    job.final_started = true;
    job.video_id = Some(VIDEO_ID.into());
    job.processing_started_at_ms = Some(100);
    job.processing_deadline_ms = Some(200);
    job.processing_attempts = MAX_PROCESSING_ATTEMPTS;
    insert_job(&store, &job);
    let initial_rows = store.list_youtube_uploads(Some(ASSET_ID)).unwrap().len();
    assert_eq!(initial_rows, 1);

    let view = store.recheck_youtube_upload("job-review").unwrap();
    assert_eq!(view.state, "processing");
    assert_eq!(view.failure, None);
    let queued = load_job(&store, "job-review");
    let started = queued.processing_started_at_ms.unwrap();
    assert_eq!(queued.next_attempt_ms, started);
    assert_eq!(
        queued.processing_deadline_ms,
        Some(started.saturating_add(PROCESSING_DEADLINE_MS))
    );
    assert_eq!(queued.processing_attempts, 0);
    assert_eq!(queued.video_id.as_deref(), Some(VIDEO_ID));
    assert_eq!(
        queued.view.watch_url.as_deref(),
        Some("https://www.youtube.com/watch?v=abcdefghijk")
    );
    assert_eq!(queued.channel_id, CHANNEL_A);
    assert_eq!(queued.view.channel_id, CHANNEL_A);
    assert_eq!(queued.channel_title.as_deref(), Some("Channel A"));
    assert_eq!(queued.view.channel_title.as_deref(), Some("Channel A"));
    assert_eq!(queued.view.visibility, "unlisted");
    assert_eq!(queued.prefs.visibility, "unlisted");
    assert_eq!(queued.prefs.asset_id, ASSET_ID);
    assert!(queued.final_started);
    assert_eq!(queued.session.as_deref(), Some("sealed-session"));
    assert_eq!(
        store.list_youtube_uploads(Some(ASSET_ID)).unwrap().len(),
        initial_rows
    );

    let mut in_progress = queued;
    in_progress.processing_attempts = 7;
    in_progress.next_attempt_ms = 123_456;
    let queued_deadline = in_progress.processing_deadline_ms;
    store.checkpoint_youtube_upload(&in_progress).unwrap();
    let repeated = store.recheck_youtube_upload("job-review").unwrap();
    assert_eq!(repeated.state, "processing");
    let after_repeat = load_job(&store, "job-review");
    assert_eq!(after_repeat.processing_attempts, 7);
    assert_eq!(after_repeat.next_attempt_ms, 123_456);
    assert_eq!(after_repeat.processing_deadline_ms, queued_deadline);
    assert_eq!(after_repeat.processing_started_at_ms, Some(started));
    assert_eq!(after_repeat.video_id.as_deref(), Some(VIDEO_ID));
    assert_eq!(
        store.list_youtube_uploads(Some(ASSET_ID)).unwrap().len(),
        initial_rows
    );

    let mut ready = after_repeat;
    ready.view.state = "ready".into();
    ready.next_attempt_ms = 0;
    store.checkpoint_youtube_upload(&ready).unwrap();
    let ready_view = store.recheck_youtube_upload("job-review").unwrap();
    assert_eq!(ready_view.state, "ready");
    let after_ready = load_job(&store, "job-review");
    assert_eq!(after_ready.processing_attempts, 7);
    assert_eq!(after_ready.processing_deadline_ms, queued_deadline);
    assert_eq!(after_ready.next_attempt_ms, 0);
    assert_eq!(after_ready.video_id.as_deref(), Some(VIDEO_ID));
    assert_eq!(
        store.list_youtube_uploads(Some(ASSET_ID)).unwrap().len(),
        initial_rows
    );
}

#[test]
fn operator_recheck_requires_connected_destination_and_known_video() {
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("station.db");
    let store = StationStore::open(&database).unwrap();
    let mut job = fixture_job("needs_review", CHANNEL_A, "Channel A");
    job.view.job_id = "job-review".into();
    job.view.uploaded_bytes = job.view.total_bytes;
    job.view.watch_url = Some(format!("https://www.youtube.com/watch?v={VIDEO_ID}"));
    job.view.failure = Some("youtube_upload_processing_deadline".into());
    job.video_id = Some(VIDEO_ID.into());
    job.processing_started_at_ms = Some(100);
    job.processing_deadline_ms = Some(200);
    job.processing_attempts = MAX_PROCESSING_ATTEMPTS;
    insert_job(&store, &job);

    assert_eq!(
        store.recheck_youtube_upload("job-review").unwrap_err(),
        "youtube_not_connected"
    );
    let unchanged = load_job(&store, "job-review");
    assert_eq!(unchanged.view.state, "needs_review");
    assert_eq!(unchanged.processing_attempts, MAX_PROCESSING_ATTEMPTS);
    assert_eq!(unchanged.processing_deadline_ms, Some(200));

    set_fixture_connection(&store, CHANNEL_B, "Channel B");
    assert_eq!(
        store.recheck_youtube_upload("job-review").unwrap_err(),
        "connection_changed"
    );
    let unchanged = load_job(&store, "job-review");
    assert_eq!(unchanged.view.state, "needs_review");
    assert_eq!(unchanged.processing_attempts, MAX_PROCESSING_ATTEMPTS);
    assert_eq!(unchanged.processing_deadline_ms, Some(200));

    set_fixture_connection(&store, CHANNEL_A, "Channel A");
    assert_eq!(
        store.recheck_youtube_upload("missing-job").unwrap_err(),
        "upload_not_found"
    );

    let mut candidate = job;
    candidate.video_id = None;
    store.checkpoint_youtube_upload(&candidate).unwrap();
    assert_eq!(
        store.recheck_youtube_upload("job-review").unwrap_err(),
        "processing_recheck_unavailable"
    );
    let unchanged = load_job(&store, "job-review");
    assert_eq!(unchanged.view.state, "needs_review");
    assert!(unchanged.video_id.is_none());
    assert_eq!(unchanged.processing_attempts, MAX_PROCESSING_ATTEMPTS);

    candidate.video_id = Some("short".into());
    store.checkpoint_youtube_upload(&candidate).unwrap();
    assert_eq!(
        store.recheck_youtube_upload("job-review").unwrap_err(),
        "processing_recheck_unavailable"
    );
    let unchanged = load_job(&store, "job-review");
    assert_eq!(unchanged.view.state, "needs_review");
    assert_eq!(unchanged.video_id.as_deref(), Some("short"));

    for state in ["pending", "uploading", "failed"] {
        let mut ineligible = fixture_job(state, CHANNEL_A, "Channel A");
        ineligible.view.job_id = "job-review".into();
        ineligible.video_id = Some(VIDEO_ID.into());
        ineligible.processing_deadline_ms = Some(300);
        ineligible.processing_attempts = 5;
        store.checkpoint_youtube_upload(&ineligible).unwrap();
        assert_eq!(
            store.recheck_youtube_upload("job-review").unwrap_err(),
            "processing_recheck_unavailable"
        );
        let unchanged = load_job(&store, "job-review");
        assert_eq!(unchanged.view.state, state);
        assert_eq!(unchanged.processing_attempts, 5);
        assert_eq!(unchanged.processing_deadline_ms, Some(300));
        assert_eq!(unchanged.video_id.as_deref(), Some(VIDEO_ID));
    }
    assert_eq!(store.list_youtube_uploads(Some(ASSET_ID)).unwrap().len(), 1);
}
