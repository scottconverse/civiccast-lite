use super::publishing_executor::youtube_upload_runtime::{UploadClient, exchange_code};
use super::publishing_executor::{open_publish_source_no_follow, unix_time_millis};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use super::{
    SQLITE_DONE, SQLITE_ROW, StationStore, bind_i64, bind_text, c_string, column_text, expect_done,
    sqlite_error, sqlite3_step,
};
use station_secrets::{protect_local_machine, unprotect_local_machine};

pub(crate) mod worker;

pub const YOUTUBE_UPLOAD_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS youtube_upload_connection (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    channel_id TEXT NOT NULL,
    channel_title TEXT NOT NULL,
    credential TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS youtube_upload_jobs (
    job_id TEXT PRIMARY KEY,
    channel_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    next_attempt_ms INTEGER NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    document TEXT NOT NULL,
    UNIQUE (asset_id, channel_id)
);

CREATE INDEX IF NOT EXISTS idx_youtube_upload_jobs_due
    ON youtube_upload_jobs (active, next_attempt_ms);
"#;

fn default_visibility() -> String {
    String::from("private")
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct YouTubeUploadConnection {
    pub channel_id: String,
    pub channel_title: String,
}

#[derive(Serialize, Deserialize)]
pub struct YouTubeUploadCredential {
    pub client_id: String,
    pub client_secret: String,
    pub refresh_token: String,
}

impl Drop for YouTubeUploadCredential {
    fn drop(&mut self) {
        self.client_secret.zeroize();
        self.refresh_token.zeroize();
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct YouTubeUploadPreferences {
    pub asset_id: String,
    pub title: String,
    pub description: String,
    #[serde(default = "default_visibility")]
    pub visibility: String,
    pub made_for_kids: bool,
    pub expected_channel_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct YouTubeUploadJobView {
    pub job_id: String,
    pub state: String,
    pub uploaded_bytes: u64,
    pub total_bytes: u64,
    pub visibility: String,
    pub watch_url: Option<String>,
    pub failure: Option<String>,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub channel_title: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct UploadJob {
    view: YouTubeUploadJobView,
    prefs: YouTubeUploadPreferences,
    channel_id: String,
    #[serde(default)]
    channel_title: Option<String>,
    media_hash: Option<String>,
    session: Option<String>,
    final_started: bool,
    video_id: Option<String>,
    next_attempt_ms: i64,
    failures: u32,
    #[serde(default)]
    processing_started_at_ms: Option<i64>,
    #[serde(default)]
    processing_deadline_ms: Option<i64>,
    #[serde(default)]
    processing_attempts: u32,
}

impl UploadJob {
    fn hydrate_view(&mut self) {
        if self.channel_id.is_empty() && !self.view.channel_id.is_empty() {
            self.channel_id = self.view.channel_id.clone();
        }
        if self.view.channel_id.is_empty() {
            self.view.channel_id = self.channel_id.clone();
        }
        if self.view.channel_title.is_none() {
            self.view.channel_title = self.channel_title.clone();
        }
    }
}

fn parse_upload_job(document: &str) -> Result<UploadJob, serde_json::Error> {
    let mut job: UploadJob = serde_json::from_str(document)?;
    job.hydrate_view();
    Ok(job)
}

fn protected_text(plaintext: &str) -> Result<String, String> {
    let sealed = protect_local_machine(plaintext.as_bytes())?;
    Ok(BASE64.encode(sealed))
}

fn unprotected_text(value: &str) -> Result<Zeroizing<String>, String> {
    let sealed = BASE64
        .decode(value.as_bytes())
        .map_err(|err| format!("youtube upload protected text is not valid base64: {err}"))?;
    let opened = unprotect_local_machine(&sealed)?;
    let text = String::from_utf8(opened)
        .map_err(|err| format!("youtube upload protected text is not utf-8: {err}"))?;
    Ok(Zeroizing::new(text))
}

impl StationStore {
    pub fn get_youtube_upload_connection(&self) -> Result<Option<YouTubeUploadConnection>, String> {
        let statement = self.prepare(
            "SELECT channel_id, channel_title FROM youtube_upload_connection WHERE id = 1",
        )?;
        let raw = statement.raw;
        match unsafe { sqlite3_step(raw) } {
            SQLITE_ROW => Ok(Some(YouTubeUploadConnection {
                channel_id: column_text(raw, 0)?,
                channel_title: column_text(raw, 1)?,
            })),
            SQLITE_DONE => Ok(None),
            _ => Err(sqlite_error(self.database)),
        }
    }

    pub fn save_youtube_upload_connection(
        &self,
        connection: &YouTubeUploadConnection,
        credential: &YouTubeUploadCredential,
    ) -> Result<(), String> {
        let json = Zeroizing::new(serde_json::to_string(credential).map_err(|e| e.to_string())?);
        let protected = protected_text(json.as_str())?;
        let statement = self.prepare(
            "INSERT INTO youtube_upload_connection(id, channel_id, channel_title, credential) \
             VALUES(1, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET \
             channel_id = excluded.channel_id, \
             channel_title = excluded.channel_title, \
             credential = excluded.credential",
        )?;
        let raw = statement.raw;
        bind_text(
            self.database,
            raw,
            1,
            &c_string(&connection.channel_id, "channel_id")?,
        )?;
        bind_text(
            self.database,
            raw,
            2,
            &c_string(&connection.channel_title, "channel_title")?,
        )?;
        bind_text(self.database, raw, 3, &c_string(&protected, "credential")?)?;
        expect_done(self.database, raw)
    }

    pub fn clear_youtube_upload_connection(&self) -> Result<(), String> {
        let statement = self.prepare("DELETE FROM youtube_upload_connection WHERE id = 1")?;
        let raw = statement.raw;
        expect_done(self.database, raw)
    }

    fn read_upload_credential(
        &self,
        channel_id: &str,
    ) -> Result<Option<YouTubeUploadCredential>, String> {
        let statement = self.prepare(
            "SELECT credential FROM youtube_upload_connection WHERE id = 1 AND channel_id = ?",
        )?;
        let raw = statement.raw;
        bind_text(self.database, raw, 1, &c_string(channel_id, "channel_id")?)?;
        match unsafe { sqlite3_step(raw) } {
            SQLITE_ROW => {
                let plain = unprotected_text(&column_text(raw, 0)?)?;
                let credential = serde_json::from_str(plain.as_str()).map_err(|e| e.to_string())?;
                Ok(Some(credential))
            }
            SQLITE_DONE => Ok(None),
            _ => Err(sqlite_error(self.database)),
        }
    }

    pub fn get_youtube_upload(&self, job_id: &str) -> Result<Option<YouTubeUploadJobView>, String> {
        let statement =
            self.prepare("SELECT document FROM youtube_upload_jobs WHERE job_id = ?")?;
        let raw = statement.raw;
        bind_text(self.database, raw, 1, &c_string(job_id, "job_id")?)?;
        match unsafe { sqlite3_step(raw) } {
            SQLITE_ROW => {
                let job = parse_upload_job(&column_text(raw, 0)?).map_err(|e| e.to_string())?;
                Ok(Some(job.view))
            }
            SQLITE_DONE => Ok(None),
            _ => Err(sqlite_error(self.database)),
        }
    }

    pub fn get_youtube_upload_for_channel(
        &self,
        asset_id: &str,
        channel_id: &str,
    ) -> Result<Option<YouTubeUploadJobView>, String> {
        let statement = self.prepare(
            "SELECT document FROM youtube_upload_jobs \
             WHERE asset_id = ? AND channel_id = ? LIMIT 1",
        )?;
        let raw = statement.raw;
        bind_text(self.database, raw, 1, &c_string(asset_id, "asset_id")?)?;
        bind_text(self.database, raw, 2, &c_string(channel_id, "channel_id")?)?;
        match unsafe { sqlite3_step(raw) } {
            SQLITE_ROW => {
                let job = parse_upload_job(&column_text(raw, 0)?).map_err(|e| e.to_string())?;
                Ok(Some(job.view))
            }
            SQLITE_DONE => Ok(None),
            _ => Err(sqlite_error(self.database)),
        }
    }

    pub fn get_latest_youtube_upload_excluding_channel(
        &self,
        asset_id: &str,
        excluded_channel_id: &str,
    ) -> Result<Option<YouTubeUploadJobView>, String> {
        let statement = self.prepare(
            "SELECT document FROM youtube_upload_jobs \
             WHERE asset_id = ? AND channel_id <> ? \
             ORDER BY rowid DESC LIMIT 1",
        )?;
        let raw = statement.raw;
        bind_text(self.database, raw, 1, &c_string(asset_id, "asset_id")?)?;
        bind_text(
            self.database,
            raw,
            2,
            &c_string(excluded_channel_id, "channel_id")?,
        )?;
        match unsafe { sqlite3_step(raw) } {
            SQLITE_ROW => {
                let job = parse_upload_job(&column_text(raw, 0)?).map_err(|e| e.to_string())?;
                Ok(Some(job.view))
            }
            SQLITE_DONE => Ok(None),
            _ => Err(sqlite_error(self.database)),
        }
    }

    pub fn list_youtube_uploads(
        &self,
        asset_id: Option<&str>,
    ) -> Result<Vec<YouTubeUploadJobView>, String> {
        let sql = match asset_id {
            Some(_) => {
                "SELECT document FROM youtube_upload_jobs WHERE asset_id = ? \
                        ORDER BY rowid DESC LIMIT 100"
            }
            None => "SELECT document FROM youtube_upload_jobs ORDER BY rowid DESC LIMIT 100",
        };
        let statement = self.prepare(sql)?;
        let raw = statement.raw;
        if let Some(asset_id) = asset_id {
            bind_text(self.database, raw, 1, &c_string(asset_id, "asset_id")?)?;
        }
        let mut out = Vec::new();
        loop {
            match unsafe { sqlite3_step(raw) } {
                SQLITE_ROW => {
                    let job = parse_upload_job(&column_text(raw, 0)?).map_err(|e| e.to_string())?;
                    out.push(job.view);
                }
                SQLITE_DONE => break,
                _ => return Err(sqlite_error(self.database)),
            }
        }
        Ok(out)
    }

    fn next_youtube_upload(&self, now_ms: i64) -> Result<Option<UploadJob>, String> {
        let statement = self.prepare(
            "SELECT document FROM youtube_upload_jobs \
             WHERE active = 1 AND next_attempt_ms <= ? \
             ORDER BY next_attempt_ms ASC LIMIT 1",
        )?;
        let raw = statement.raw;
        bind_i64(self.database, raw, 1, now_ms)?;
        match unsafe { sqlite3_step(raw) } {
            SQLITE_ROW => Ok(Some(
                parse_upload_job(&column_text(raw, 0)?).map_err(|e| e.to_string())?,
            )),
            SQLITE_DONE => Ok(None),
            _ => Err(sqlite_error(self.database)),
        }
    }

    fn checkpoint_youtube_upload(&self, job: &UploadJob) -> Result<(), String> {
        let doc = serde_json::to_string(job).map_err(|e| e.to_string())?;
        let active = match job.view.state.as_str() {
            "pending" | "uploading" | "processing" => 1_i64,
            _ => 0_i64,
        };
        let statement = self.prepare(
            "UPDATE youtube_upload_jobs \
             SET document = ?, next_attempt_ms = ?, active = ? WHERE job_id = ?",
        )?;
        let raw = statement.raw;
        bind_text(self.database, raw, 1, &c_string(&doc, "document")?)?;
        bind_i64(self.database, raw, 2, job.next_attempt_ms)?;
        bind_i64(self.database, raw, 3, active)?;
        bind_text(
            self.database,
            raw,
            4,
            &c_string(&job.view.job_id, "job_id")?,
        )?;
        expect_done(self.database, raw)
    }
}

impl StationStore {
    pub fn enqueue_youtube_upload(
        &self,
        prefs: &YouTubeUploadPreferences,
    ) -> Result<YouTubeUploadJobView, String> {
        let asset = self
            .read_media_asset(&prefs.asset_id)?
            .ok_or_else(|| "asset_unavailable".to_string())?;
        if asset.readiness != station_schedule::AssetReadiness::Ready {
            return Err("asset_unavailable".to_string());
        }

        let metadata = open_publish_source_no_follow(std::path::Path::new(&asset.media_path))
            .map_err(|_| "asset_unavailable".to_string())?
            .metadata()
            .map_err(|_| "asset_unavailable".to_string())?;
        let total_bytes = metadata.len();
        if total_bytes == 0 || total_bytes > 256_000_000_000 {
            return Err("asset_unavailable".to_string());
        }

        let title = prefs.title.trim();
        if title.is_empty() || title.chars().count() > 100 {
            return Err("invalid_upload".to_string());
        }
        if prefs.title.contains('<') || prefs.title.contains('>') || prefs.title.contains('\0') {
            return Err("invalid_upload".to_string());
        }

        if prefs.description.as_bytes().len() > 5000 {
            return Err("invalid_upload".to_string());
        }
        if prefs.description.contains('<')
            || prefs.description.contains('>')
            || prefs.description.contains('\0')
        {
            return Err("invalid_upload".to_string());
        }

        if !matches!(prefs.visibility.as_str(), "private" | "unlisted" | "public") {
            return Err("invalid_upload".to_string());
        }

        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| "random".to_string())?;
        let job_id = bytes
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect::<String>();
        let now = unix_time_millis()?;

        self.execute("BEGIN IMMEDIATE")?;
        let outcome = (|| {
            let connection = self
                .get_youtube_upload_connection()?
                .ok_or_else(|| "youtube_not_connected".to_string())?;
            if connection.channel_id != prefs.expected_channel_id {
                return Err("connection_changed".to_string());
            }
            let channel_id = connection.channel_id;
            let channel_title = connection.channel_title;

            let job = UploadJob {
                view: YouTubeUploadJobView {
                    job_id,
                    state: "pending".into(),
                    uploaded_bytes: 0,
                    total_bytes,
                    visibility: prefs.visibility.clone(),
                    watch_url: None,
                    failure: None,
                    channel_id: channel_id.clone(),
                    channel_title: Some(channel_title.clone()),
                },
                prefs: prefs.clone(),
                channel_id: channel_id.clone(),
                channel_title: Some(channel_title),
                media_hash: None,
                session: None,
                final_started: false,
                video_id: None,
                next_attempt_ms: now,
                failures: 0,
                processing_started_at_ms: None,
                processing_deadline_ms: None,
                processing_attempts: 0,
            };

            let document =
                serde_json::to_string(&job).map_err(|_| "serialize upload".to_string())?;

            let statement = self.prepare("INSERT INTO youtube_upload_jobs(job_id,channel_id,asset_id,next_attempt_ms,active,document) VALUES(?1,?2,?3,?4,1,?5) ON CONFLICT(asset_id,channel_id) DO NOTHING")?;
            let raw = statement.raw;
            bind_text(
                self.database,
                raw,
                1,
                &c_string(&job.view.job_id, "job_id")?,
            )?;
            bind_text(
                self.database,
                raw,
                2,
                &c_string(&job.channel_id, "channel_id")?,
            )?;
            bind_text(
                self.database,
                raw,
                3,
                &c_string(&prefs.asset_id, "asset_id")?,
            )?;
            bind_i64(self.database, raw, 4, now)?;
            bind_text(self.database, raw, 5, &c_string(&document, "document")?)?;
            expect_done(self.database, raw)?;

            let statement = self.prepare(
                "SELECT document FROM youtube_upload_jobs WHERE asset_id=?1 AND channel_id=?2",
            )?;
            let raw = statement.raw;
            bind_text(
                self.database,
                raw,
                1,
                &c_string(&prefs.asset_id, "asset_id")?,
            )?;
            bind_text(self.database, raw, 2, &c_string(&channel_id, "channel_id")?)?;
            if unsafe { sqlite3_step(raw) } == SQLITE_ROW {
                let stored = parse_upload_job(&column_text(raw, 0)?)
                    .map_err(|_| "invalid stored upload".to_string())?;
                Ok(stored.view)
            } else {
                Err("upload_not_stored".to_string())
            }
        })();
        self.finish_value_transaction(outcome)
    }

    /// Explicit operator recovery for a review-state processing job.
    ///
    /// This queues only bounded read-only provider status checks on the
    /// existing job. It never creates an upload session or sends bytes and
    /// never changes the recorded video, destination, visibility, asset, or
    /// final-intent fields. Repeated calls while already processing or ready
    /// are idempotent and do not extend the current processing budget.
    pub fn recheck_youtube_upload(&self, job_id: &str) -> Result<YouTubeUploadJobView, String> {
        self.execute("BEGIN IMMEDIATE")?;
        let outcome = (|| {
            let connection = self
                .get_youtube_upload_connection()?
                .ok_or_else(|| "youtube_not_connected".to_string())?;
            let mut job = {
                let statement =
                    self.prepare("SELECT document FROM youtube_upload_jobs WHERE job_id = ?")?;
                let raw = statement.raw;
                bind_text(self.database, raw, 1, &c_string(job_id, "job_id")?)?;
                match unsafe { sqlite3_step(raw) } {
                    SQLITE_ROW => {
                        parse_upload_job(&column_text(raw, 0)?).map_err(|e| e.to_string())?
                    }
                    SQLITE_DONE => return Err("upload_not_found".to_string()),
                    _ => return Err(sqlite_error(self.database)),
                }
            };
            if job.channel_id != connection.channel_id {
                return Err("connection_changed".to_string());
            }
            // An already queued or completed check is idempotent. Do not
            // restart its persisted processing budget or touch any field.
            if matches!(job.view.state.as_str(), "processing" | "ready") {
                return Ok(job.view);
            }
            if job.view.state != "needs_review"
                || !job.video_id.as_deref().is_some_and(worker::valid_video_id)
            {
                return Err("processing_recheck_unavailable".to_string());
            }
            let now = unix_time_millis()?;
            job.view.state = "processing".to_string();
            job.view.failure = None;
            job.next_attempt_ms = now;
            job.processing_started_at_ms = Some(now);
            job.processing_deadline_ms = Some(now.saturating_add(worker::PROCESSING_DEADLINE_MS));
            job.processing_attempts = 0;
            self.checkpoint_youtube_upload(&job)?;
            Ok(job.view)
        })();
        self.finish_value_transaction(outcome)
    }
}

pub fn authorize_youtube_upload_connection(
    client_id: &str,
    client_secret: &str,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<(YouTubeUploadConnection, YouTubeUploadCredential), String> {
    let refresh_token = exchange_code(client_id, client_secret, code, redirect_uri, verifier)
        .map_err(|_| "authorization_failed".to_string())?;
    let client = UploadClient::refresh(client_id, client_secret, &refresh_token)
        .map_err(|_| "authorization_failed".to_string())?;
    let (channel_id, channel_title) = client
        .channel_identity()
        .map_err(|_| "authorization_failed".to_string())?;
    Ok((
        YouTubeUploadConnection {
            channel_id,
            channel_title,
        },
        YouTubeUploadCredential {
            client_id: client_id.to_owned(),
            client_secret: client_secret.to_owned(),
            refresh_token: refresh_token.to_string(),
        },
    ))
}

#[cfg(test)]
mod upload_tests;

#[cfg(all(test, windows))]
#[test]
fn youtube_queue_persists_single_private_job_and_final_intent() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("station.db");
    let store = StationStore::open(&db).unwrap();
    let file = temp.path().join("ready.ts");
    std::fs::write(&file, b"ready").unwrap();
    store
        .put_media_asset(&station_schedule::MediaAsset {
            asset_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            media_path: file.to_str().unwrap().to_owned(),
            duration_ms: 1000,
            readiness: station_schedule::AssetReadiness::Ready,
        })
        .unwrap();
    store
        .save_youtube_upload_connection(
            &YouTubeUploadConnection {
                channel_id: "channel-1".into(),
                channel_title: "Channel 1".into(),
            },
            &YouTubeUploadCredential {
                client_id: "client".into(),
                client_secret: "secret".into(),
                refresh_token: "token".into(),
            },
        )
        .unwrap();
    let mut prefs = YouTubeUploadPreferences {
        asset_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        title: "Meeting".into(),
        description: String::new(),
        visibility: "private".into(),
        made_for_kids: false,
        expected_channel_id: "wrong".into(),
    };
    assert_eq!(
        store.enqueue_youtube_upload(&prefs).unwrap_err(),
        "connection_changed"
    );
    prefs.expected_channel_id = "channel-1".into();
    let view = store.enqueue_youtube_upload(&prefs).unwrap();
    assert_eq!(
        store.enqueue_youtube_upload(&prefs).unwrap().job_id,
        view.job_id
    );
    let mut job = store.next_youtube_upload(i64::MAX).unwrap().unwrap();
    job.final_started = true;
    job.session = Some(protected_text("https://example.invalid/opaque-session").unwrap());
    store.checkpoint_youtube_upload(&job).unwrap();
    drop(store);
    let store = StationStore::open(&db).unwrap();
    let job = store.next_youtube_upload(i64::MAX).unwrap().unwrap();
    assert!(job.final_started);
    assert_eq!(
        unprotected_text(job.session.as_deref().unwrap())
            .unwrap()
            .as_str(),
        "https://example.invalid/opaque-session"
    );
    assert!(
        !serde_json::to_string(&store.get_youtube_upload(&view.job_id).unwrap().unwrap())
            .unwrap()
            .contains("opaque-session")
    );
}
