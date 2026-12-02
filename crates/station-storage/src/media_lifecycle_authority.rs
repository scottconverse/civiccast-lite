use super::*;
use station_media_lifecycle::{
    AssetRecoveryAudit, AssetReplacementLink, AssetRetentionPolicy, AssetThumbnail,
    RetentionDisposition, RetentionScanAction,
};

const MAX_MEDIA_LIFECYCLE_HISTORY: usize = 256;
const MAX_RETENTION_SCAN_BATCH: usize = 128;
const MAX_INDEXED_RESUME_BACKFILL_BATCH: usize = 16;
const MAX_INDEXED_RESUME_FAILURE_DETAIL: usize = 512;
const INDEXED_RESUME_RETRY_BASE_MS: i64 = 5 * 60 * 1000;
const INDEXED_RESUME_RETRY_MAX_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRetentionHistoryEntry {
    pub policy: AssetRetentionPolicy,
    pub changed_by: String,
    pub occurred_at_unix_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedResumeRecord {
    pub asset_id: String,
    pub media_path: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedResumeFailure {
    pub asset_id: String,
    pub detail: String,
    pub attempts: u32,
    pub next_retry_after_unix_ms: i64,
}

enum IndexedResumeStoredState {
    Ready(IndexedResumeRecord),
    Failed(IndexedResumeFailure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaLifecycleScanResult {
    pub review_required_asset_ids: Vec<String>,
    pub held_asset_ids: Vec<String>,
}

impl StationStore {
    pub(crate) fn initialize_media_lifecycle_schema(&self) -> Result<(), String> {
        self.execute(concat!(
            "CREATE TABLE IF NOT EXISTS asset_retention_policies (\
               asset_id TEXT PRIMARY KEY CHECK (length(asset_id) = 64),\
               revision INTEGER NOT NULL CHECK (revision >= 1),\
               permanent INTEGER NOT NULL CHECK (permanent IN (0,1)),\
               review_after_unix_ms INTEGER NOT NULL DEFAULT -1 CHECK (review_after_unix_ms >= -1),\
               legal_hold INTEGER NOT NULL CHECK (legal_hold IN (0,1)),\
               disposition TEXT NOT NULL CHECK (disposition IN ('retained','review_required','legal_hold')),\
               record_json TEXT NOT NULL,\
               FOREIGN KEY(asset_id) REFERENCES media_assets(asset_id)\
             );\
             CREATE TABLE IF NOT EXISTS asset_retention_policy_history (\
               asset_id TEXT NOT NULL CHECK (length(asset_id) = 64),\
               revision INTEGER NOT NULL CHECK (revision >= 1),\
               record_json TEXT NOT NULL,\
               changed_by TEXT NOT NULL CHECK (length(changed_by) BETWEEN 1 AND 200),\
               occurred_at_unix_ms INTEGER NOT NULL CHECK (occurred_at_unix_ms >= 0),\
               PRIMARY KEY(asset_id, revision),\
               FOREIGN KEY(asset_id) REFERENCES media_assets(asset_id)\
             );\
             CREATE TABLE IF NOT EXISTS asset_replacement_links (\
               predecessor_asset_id TEXT PRIMARY KEY CHECK (length(predecessor_asset_id) = 64),\
               successor_asset_id TEXT NOT NULL UNIQUE CHECK (length(successor_asset_id) = 64),\
               revision INTEGER NOT NULL CHECK (revision = 1),\
               record_json TEXT NOT NULL,\
               FOREIGN KEY(predecessor_asset_id) REFERENCES media_assets(asset_id),\
               FOREIGN KEY(successor_asset_id) REFERENCES media_assets(asset_id),\
               CHECK (predecessor_asset_id <> successor_asset_id)\
             );\
             CREATE TABLE IF NOT EXISTS asset_thumbnails (\
               asset_id TEXT PRIMARY KEY CHECK (length(asset_id) = 64),\
               thumbnail_sha256 TEXT NOT NULL CHECK (length(thumbnail_sha256) = 64),\
               record_json TEXT NOT NULL,\
               FOREIGN KEY(asset_id) REFERENCES media_assets(asset_id)\
             );\
             CREATE TABLE IF NOT EXISTS asset_indexed_resume (\
 asset_id TEXT PRIMARY KEY CHECK (length(asset_id) = 64),\
 status TEXT NOT NULL CHECK (status IN ('ready','failed')),\
 media_path TEXT NOT NULL DEFAULT '',\
 sha256 TEXT NOT NULL DEFAULT '',\
 size_bytes INTEGER NOT NULL DEFAULT 0 CHECK (size_bytes >= 0),\
 detail TEXT NOT NULL DEFAULT '',\
 attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),\
 attempted_at_unix_ms INTEGER NOT NULL CHECK (attempted_at_unix_ms >= 0),\
 next_retry_after_unix_ms INTEGER NOT NULL DEFAULT -1 CHECK (next_retry_after_unix_ms >= -1),\
 FOREIGN KEY(asset_id) REFERENCES media_assets(asset_id) ON DELETE CASCADE,\
 CHECK ((status = 'ready' AND length(media_path) > 0 AND length(sha256) = 64 AND size_bytes > 0 AND detail = '' AND next_retry_after_unix_ms = -1) OR (status = 'failed' AND media_path = '' AND sha256 = '' AND size_bytes = 0 AND length(detail) BETWEEN 1 AND 512 AND next_retry_after_unix_ms >= 0))\
 );\
 CREATE INDEX IF NOT EXISTS asset_indexed_resume_scan ON asset_indexed_resume(status, next_retry_after_unix_ms, attempted_at_unix_ms, asset_id);\
 CREATE TABLE IF NOT EXISTS asset_indexed_resume_repair (\
 asset_id TEXT PRIMARY KEY REFERENCES asset_indexed_resume(asset_id) ON DELETE CASCADE,\
 sha256 TEXT NOT NULL CHECK(length(sha256)=64),\
 next_attempt_at_unix_ms INTEGER NOT NULL CHECK(next_attempt_at_unix_ms>=0)\
 );\
 CREATE INDEX IF NOT EXISTS asset_indexed_resume_repair_due ON asset_indexed_resume_repair(next_attempt_at_unix_ms, asset_id);\
 CREATE TABLE IF NOT EXISTS asset_recovery_history (\
               asset_id TEXT NOT NULL CHECK (length(asset_id) = 64),\
               revision INTEGER NOT NULL CHECK (revision >= 1),\
               record_json TEXT NOT NULL,\
               PRIMARY KEY(asset_id, revision),\
               FOREIGN KEY(asset_id) REFERENCES media_assets(asset_id)\
             );\
             CREATE INDEX IF NOT EXISTS asset_retention_scan ON asset_retention_policies(legal_hold, permanent, review_after_unix_ms, asset_id);\
             CREATE TRIGGER IF NOT EXISTS asset_retention_history_no_update BEFORE UPDATE ON asset_retention_policy_history BEGIN SELECT RAISE(ABORT, 'asset retention history is append-only'); END;\
             CREATE TRIGGER IF NOT EXISTS asset_retention_history_no_delete BEFORE DELETE ON asset_retention_policy_history BEGIN SELECT RAISE(ABORT, 'asset retention history is append-only'); END;\
             CREATE TRIGGER IF NOT EXISTS asset_replacement_links_no_update BEFORE UPDATE ON asset_replacement_links BEGIN SELECT RAISE(ABORT, 'asset replacement links are append-only'); END;\
             CREATE TRIGGER IF NOT EXISTS asset_replacement_links_no_delete BEFORE DELETE ON asset_replacement_links BEGIN SELECT RAISE(ABORT, 'asset replacement links are append-only'); END;\
             CREATE TRIGGER IF NOT EXISTS asset_thumbnails_no_update BEFORE UPDATE ON asset_thumbnails BEGIN SELECT RAISE(ABORT, 'asset thumbnails are immutable'); END;\
             CREATE TRIGGER IF NOT EXISTS asset_thumbnails_no_delete BEFORE DELETE ON asset_thumbnails BEGIN SELECT RAISE(ABORT, 'asset thumbnails are immutable'); END;\
 CREATE TRIGGER IF NOT EXISTS asset_indexed_resume_ready_immutable BEFORE UPDATE ON asset_indexed_resume BEGIN SELECT RAISE(ABORT, 'indexed resume authority is immutable') WHERE OLD.status = 'ready'; END;",
            "CREATE TRIGGER IF NOT EXISTS asset_recovery_history_no_update BEFORE UPDATE ON asset_recovery_history BEGIN SELECT RAISE(ABORT, 'asset recovery history is append-only'); END;\
             CREATE TRIGGER IF NOT EXISTS asset_recovery_history_no_delete BEFORE DELETE ON asset_recovery_history BEGIN SELECT RAISE(ABORT, 'asset recovery history is append-only'); END;",
        ))
    }

    pub fn list_asset_recovery_history(
        &self,
        asset_id: &str,
        limit: usize,
    ) -> Result<Vec<AssetRecoveryAudit>, String> {
        if !is_sha256_identity(asset_id) || !(1..=MAX_MEDIA_LIFECYCLE_HISTORY).contains(&limit) {
            return Err("asset recovery history query is invalid or unbounded".into());
        }
        let statement = self.prepare(
            "SELECT record_json FROM asset_recovery_history WHERE asset_id=?1 ORDER BY revision DESC LIMIT ?2",
        )?;
        let asset = c_string(asset_id, "recovery asset identity")?;
        bind_text(self.database, statement.raw, 1, &asset)?;
        bind_i64(self.database, statement.raw, 2, limit as i64)?;
        let mut entries = Vec::new();
        loop {
            match unsafe { sqlite3_step(statement.raw) } {
                SQLITE_ROW => entries.push(read_recovery_json(column_text(statement.raw, 0)?)?),
                SQLITE_DONE => {
                    entries.reverse();
                    return Ok(entries);
                }
                _ => return Err(sqlite_error(self.database)),
            }
        }
    }

    pub fn read_asset_retention_policy(
        &self,
        asset_id: &str,
    ) -> Result<Option<AssetRetentionPolicy>, String> {
        if !is_sha256_identity(asset_id) {
            return Err("retention asset identity is invalid".into());
        }
        let statement =
            self.prepare("SELECT record_json FROM asset_retention_policies WHERE asset_id=?1")?;
        let asset_id = c_string(asset_id, "retention asset identity")?;
        bind_text(self.database, statement.raw, 1, &asset_id)?;
        match unsafe { sqlite3_step(statement.raw) } {
            SQLITE_ROW => Ok(Some(read_lifecycle_json(column_text(statement.raw, 0)?)?)),
            SQLITE_DONE => Ok(None),
            _ => Err(sqlite_error(self.database)),
        }
    }

    pub fn write_asset_retention_policy(
        &self,
        policy: &AssetRetentionPolicy,
        expected_revision: u64,
        changed_by: &str,
        occurred_at_unix_ms: i64,
    ) -> Result<AssetRetentionPolicy, String> {
        policy.validate().map_err(|error| format!("{error:?}"))?;
        if !secret_field(changed_by, 200) || occurred_at_unix_ms < 0 {
            return Err("retention policy attribution is invalid".into());
        }
        self.execute("BEGIN IMMEDIATE")?;
        let outcome = (|| {
            if self.read_media_asset(&policy.asset_id)?.is_none() {
                return Err("retention asset does not exist".into());
            }
            let current = self.read_asset_retention_policy(&policy.asset_id)?;
            let actual_revision = current.as_ref().map_or(0, |value| value.revision);
            if actual_revision != expected_revision {
                return Err(format!(
                    "retention revision conflict: current is {actual_revision}"
                ));
            }
            if policy.revision != expected_revision.saturating_add(1) {
                return Err("retention policy revision must advance exactly once".into());
            }
            let json = serde_json::to_string(policy)
                .map_err(|error| format!("serialize retention policy: {error}"))?;
            self.upsert_retention_policy(policy, &json)?;
            self.insert_retention_history(policy, &json, changed_by, occurred_at_unix_ms)?;
            Ok(policy.clone())
        })();
        self.finish_value_transaction(outcome)
    }

    pub fn list_asset_retention_history(
        &self,
        asset_id: &str,
        limit: usize,
    ) -> Result<Vec<AssetRetentionHistoryEntry>, String> {
        if !is_sha256_identity(asset_id) || !(1..=MAX_MEDIA_LIFECYCLE_HISTORY).contains(&limit) {
            return Err("retention history query is invalid or unbounded".into());
        }
        let statement = self.prepare(
            "SELECT record_json, changed_by, occurred_at_unix_ms FROM asset_retention_policy_history WHERE asset_id=?1 ORDER BY revision LIMIT ?2",
        )?;
        let asset_id = c_string(asset_id, "retention asset identity")?;
        bind_text(self.database, statement.raw, 1, &asset_id)?;
        bind_i64(self.database, statement.raw, 2, limit as i64)?;
        let mut values = Vec::new();
        loop {
            match unsafe { sqlite3_step(statement.raw) } {
                SQLITE_ROW => {
                    let policy = read_lifecycle_json(column_text(statement.raw, 0)?)?;
                    let changed_by = column_text(statement.raw, 1)?;
                    let occurred_at_unix_ms = unsafe { sqlite3_column_int64(statement.raw, 2) };
                    if !secret_field(&changed_by, 200) || occurred_at_unix_ms < 0 {
                        return Err("retention history attribution is invalid".into());
                    }
                    values.push(AssetRetentionHistoryEntry {
                        policy,
                        changed_by,
                        occurred_at_unix_ms,
                    });
                }
                SQLITE_DONE => return Ok(values),
                _ => return Err(sqlite_error(self.database)),
            }
        }
    }

    /// The scanner only turns a due retention intent into a durable review task.
    /// It has no deletion capability and does not touch media paths or schedules.
    pub fn scan_retention_due(
        &self,
        now_unix_ms: i64,
        scanner_actor: &str,
    ) -> Result<MediaLifecycleScanResult, String> {
        if now_unix_ms < 0 || !secret_field(scanner_actor, 200) {
            return Err("retention scanner input is invalid".into());
        }
        self.execute("BEGIN IMMEDIATE")?;
        let outcome = (|| {
            let statement = self.prepare(
                "SELECT record_json FROM asset_retention_policies \
                 WHERE legal_hold=0 AND permanent=0 AND disposition='retained' \
                   AND review_after_unix_ms>=0 AND review_after_unix_ms<=?1 \
                 ORDER BY review_after_unix_ms, asset_id LIMIT ?2",
            )?;
            bind_i64(self.database, statement.raw, 1, now_unix_ms)?;
            bind_i64(
                self.database,
                statement.raw,
                2,
                MAX_RETENTION_SCAN_BATCH as i64,
            )?;
            let mut policies = Vec::new();
            loop {
                match unsafe { sqlite3_step(statement.raw) } {
                    SQLITE_ROW => {
                        policies.push(read_lifecycle_json(column_text(statement.raw, 0)?)?)
                    }
                    SQLITE_DONE => break,
                    _ => return Err(sqlite_error(self.database)),
                }
            }
            let mut result = MediaLifecycleScanResult {
                review_required_asset_ids: Vec::new(),
                held_asset_ids: Vec::new(),
            };
            let held = self.prepare(
                "SELECT asset_id FROM asset_retention_policies WHERE legal_hold=1 ORDER BY asset_id LIMIT ?1",
            )?;
            bind_i64(self.database, held.raw, 1, MAX_RETENTION_SCAN_BATCH as i64)?;
            loop {
                match unsafe { sqlite3_step(held.raw) } {
                    SQLITE_ROW => {
                        let asset_id = column_text(held.raw, 0)?;
                        if !is_sha256_identity(&asset_id) {
                            return Err("stored legal-hold asset identity is invalid".into());
                        }
                        result.held_asset_ids.push(asset_id);
                    }
                    SQLITE_DONE => break,
                    _ => return Err(sqlite_error(self.database)),
                }
            }
            for mut policy in policies {
                match policy
                    .scan_action_at(now_unix_ms)
                    .map_err(|error| format!("{error:?}"))?
                {
                    RetentionScanAction::NoAction => {}
                    RetentionScanAction::Held => result.held_asset_ids.push(policy.asset_id),
                    RetentionScanAction::FlagForReview => {
                        if policy.disposition == RetentionDisposition::Retained {
                            policy.revision = policy
                                .revision
                                .checked_add(1)
                                .ok_or("retention revision overflow")?;
                            policy.disposition = RetentionDisposition::ReviewRequired;
                            let json = serde_json::to_string(&policy).map_err(|error| {
                                format!("serialize retention scan policy: {error}")
                            })?;
                            self.upsert_retention_policy(&policy, &json)?;
                            self.insert_retention_history(
                                &policy,
                                &json,
                                scanner_actor,
                                now_unix_ms,
                            )?;
                        }
                        result.review_required_asset_ids.push(policy.asset_id);
                    }
                }
            }
            Ok(result)
        })();
        self.finish_value_transaction(outcome)
    }

    pub fn create_asset_replacement_link(
        &self,
        link: &AssetReplacementLink,
        expected_predecessor_revision: u64,
    ) -> Result<(), String> {
        link.validate().map_err(|error| format!("{error:?}"))?;
        if expected_predecessor_revision != 0 || link.revision != 1 {
            return Err(
                "a replacement link can be created only once at predecessor revision zero".into(),
            );
        }
        self.execute("BEGIN IMMEDIATE")?;
        let outcome = (|| {
            let predecessor = self
                .read_media_asset(&link.predecessor_asset_id)?
                .ok_or("replacement predecessor asset does not exist")?;
            let successor = self
                .read_media_asset(&link.successor_asset_id)?
                .ok_or("replacement successor asset does not exist")?;
            if predecessor.readiness != AssetReadiness::Ready
                || successor.readiness != AssetReadiness::Ready
            {
                return Err("replacement requires both immutable assets to be ready".into());
            }
            if self
                .read_asset_replacement_link(&link.predecessor_asset_id)?
                .is_some()
            {
                return Err(
                    "replacement predecessor already has immutable successor authority".into(),
                );
            }
            let json = serde_json::to_string(link)
                .map_err(|error| format!("serialize replacement link: {error}"))?;
            let statement = self.prepare(
                "INSERT INTO asset_replacement_links(predecessor_asset_id, successor_asset_id, revision, record_json) VALUES(?1, ?2, 1, ?3)",
            )?;
            let predecessor = c_string(&link.predecessor_asset_id, "replacement predecessor")?;
            let successor = c_string(&link.successor_asset_id, "replacement successor")?;
            let json = c_string(&json, "replacement link")?;
            bind_text(self.database, statement.raw, 1, &predecessor)?;
            bind_text(self.database, statement.raw, 2, &successor)?;
            bind_text(self.database, statement.raw, 3, &json)?;
            expect_done(self.database, statement.raw)
        })();
        self.finish_value_transaction(outcome)
    }

    pub fn read_asset_replacement_link(
        &self,
        predecessor_asset_id: &str,
    ) -> Result<Option<AssetReplacementLink>, String> {
        if !is_sha256_identity(predecessor_asset_id) {
            return Err("replacement predecessor identity is invalid".into());
        }
        let statement = self.prepare(
            "SELECT record_json FROM asset_replacement_links WHERE predecessor_asset_id=?1",
        )?;
        let predecessor = c_string(predecessor_asset_id, "replacement predecessor")?;
        bind_text(self.database, statement.raw, 1, &predecessor)?;
        match unsafe { sqlite3_step(statement.raw) } {
            SQLITE_ROW => Ok(Some(read_replacement_json(column_text(statement.raw, 0)?)?)),
            SQLITE_DONE => Ok(None),
            _ => Err(sqlite_error(self.database)),
        }
    }

    pub fn record_asset_thumbnail(&self, thumbnail: &AssetThumbnail) -> Result<(), String> {
        thumbnail.validate().map_err(|error| format!("{error:?}"))?;
        self.execute("BEGIN IMMEDIATE")?;
        let outcome = (|| {
            if self.read_media_asset(&thumbnail.asset_id)?.is_none() {
                return Err("thumbnail source asset does not exist".into());
            }
            let existing = self.read_asset_thumbnail(&thumbnail.asset_id)?;
            if let Some(existing) = existing {
                if existing == *thumbnail {
                    return Ok(());
                }
                return Err("thumbnail authority is immutable; a new thumbnail cannot replace existing evidence".into());
            }
            let json = serde_json::to_string(thumbnail)
                .map_err(|error| format!("serialize thumbnail: {error}"))?;
            let statement = self.prepare("INSERT INTO asset_thumbnails(asset_id, thumbnail_sha256, record_json) VALUES(?1, ?2, ?3)")?;
            let asset = c_string(&thumbnail.asset_id, "thumbnail asset identity")?;
            let digest = c_string(&thumbnail.thumbnail_sha256, "thumbnail digest")?;
            let json = c_string(&json, "thumbnail record")?;
            bind_text(self.database, statement.raw, 1, &asset)?;
            bind_text(self.database, statement.raw, 2, &digest)?;
            bind_text(self.database, statement.raw, 3, &json)?;
            expect_done(self.database, statement.raw)
        })();
        self.finish_value_transaction(outcome)
    }

    pub fn read_asset_thumbnail(&self, asset_id: &str) -> Result<Option<AssetThumbnail>, String> {
        if !is_sha256_identity(asset_id) {
            return Err("thumbnail asset identity is invalid".into());
        }
        let statement =
            self.prepare("SELECT record_json FROM asset_thumbnails WHERE asset_id=?1")?;
        let asset_id = c_string(asset_id, "thumbnail asset identity")?;
        bind_text(self.database, statement.raw, 1, &asset_id)?;
        match unsafe { sqlite3_step(statement.raw) } {
            SQLITE_ROW => Ok(Some(read_thumbnail_json(column_text(statement.raw, 0)?)?)),
            SQLITE_DONE => Ok(None),
            _ => Err(sqlite_error(self.database)),
        }
    }

    pub fn list_indexed_resume_backfill_candidates(
        &self,
        limit: usize,
        now_unix_ms: i64,
    ) -> Result<Vec<MediaAsset>, String> {
        if !(1..=MAX_INDEXED_RESUME_BACKFILL_BATCH).contains(&limit) || now_unix_ms < 0 {
            return Err("indexed resume backfill query is invalid or unbounded".into());
        }
        let statement = self.prepare(
            "SELECT ma.asset_id, ma.media_path, ma.duration_ms, ma.readiness FROM media_assets ma \
 LEFT JOIN asset_indexed_resume air ON air.asset_id = ma.asset_id \
 WHERE ma.readiness='ready' AND lower(substr(ma.media_path,-3)) = '.ts' AND (air.asset_id IS NULL OR \
 (air.status='failed' AND air.next_retry_after_unix_ms <= ?2)) \
 AND EXISTS (SELECT 1 FROM commit_reports r JOIN schedule_items s ON r.schedule_item_id=s.item_id \
 WHERE r.asset_id=ma.asset_id AND s.asset_id=r.asset_id AND s.channel_id=r.channel_id \
 AND s.revision=r.schedule_item_revision AND s.state='committed' \
 AND r.dispatch_status IN ('pending','queued','acknowledged') \
 AND s.starts_at_unix_ms + s.duration_ms > ?2) \
 ORDER BY CASE WHEN air.asset_id IS NULL THEN 0 ELSE 1 END, \
 COALESCE(air.attempted_at_unix_ms, 0), ma.asset_id LIMIT ?1",
        )?;
        bind_i64(self.database, statement.raw, 1, limit as i64)?;
        bind_i64(self.database, statement.raw, 2, now_unix_ms)?;
        let mut assets = Vec::new();
        loop {
            match unsafe { sqlite3_step(statement.raw) } {
                SQLITE_ROW => assets.push(read_media_asset_row(statement.raw)?),
                SQLITE_DONE => return Ok(assets),
                _ => return Err(sqlite_error(self.database)),
            }
        }
    }

    pub fn read_indexed_resume(
        &self,
        asset_id: &str,
    ) -> Result<Option<IndexedResumeRecord>, String> {
        if !is_sha256_identity(asset_id) {
            return Err("indexed resume asset identity is invalid".into());
        }
        match self.read_indexed_resume_state(asset_id)? {
            Some(IndexedResumeStoredState::Ready(record)) => {
                match self.read_media_asset(asset_id)? {
                    Some(asset) if asset.readiness == AssetReadiness::Ready => {
                        if asset.media_path == record.media_path {
                            return Ok(None);
                        }
                    }
                    _ => return Ok(None),
                }
                self.validate_indexed_resume_file_path(&record)?;
                Ok(Some(record))
            }
            _ => Ok(None),
        }
    }

    pub fn read_indexed_resume_failure(
        &self,
        asset_id: &str,
    ) -> Result<Option<IndexedResumeFailure>, String> {
        if !is_sha256_identity(asset_id) {
            return Err("indexed resume asset identity is invalid".into());
        }
        match self.read_indexed_resume_state(asset_id)? {
            Some(IndexedResumeStoredState::Failed(failure)) => Ok(Some(failure)),
            _ => Ok(None),
        }
    }

    pub fn record_indexed_resume_ready(
        &self,
        record: &IndexedResumeRecord,
        verified_at_unix_ms: i64,
    ) -> Result<(), String> {
        self.publish_indexed_resume(record, None, verified_at_unix_ms)
    }

    pub fn replace_unavailable_indexed_resume(
        &self,
        old: &IndexedResumeRecord,
        record: &IndexedResumeRecord,
        verified_at_unix_ms: i64,
    ) -> Result<(), String> {
        if old.asset_id != record.asset_id || self.verify_indexed_resume_file(old).is_ok() {
            return Err(
                "indexed resume repair does not replace an unavailable matching authority".into(),
            );
        }
        self.publish_indexed_resume(record, Some(old), verified_at_unix_ms)
    }

    fn publish_indexed_resume(
        &self,
        record: &IndexedResumeRecord,
        replace: Option<&IndexedResumeRecord>,
        verified_at_unix_ms: i64,
    ) -> Result<(), String> {
        validate_indexed_resume_record(record)?;
        if verified_at_unix_ms < 0 {
            return Err("indexed resume verification time is invalid".into());
        }
        self.verify_indexed_resume_file(record)?;
        self.execute("BEGIN IMMEDIATE")?;
        let outcome = (|| {
            let asset = self
                .read_media_asset(&record.asset_id)?
                .ok_or_else(|| "indexed resume source asset does not exist".to_string())?;
            if asset.readiness != AssetReadiness::Ready {
                return Err("indexed resume source asset is not ready".into());
            }
            if asset.media_path == record.media_path {
                return Err("indexed resume artifact must not be the canonical source".into());
            }
            let attempts = match self.read_indexed_resume_state(&record.asset_id)? {
                Some(IndexedResumeStoredState::Ready(existing)) => {
                    if existing == *record {
                        return Ok(());
                    }
                    if replace != Some(&existing) {
                        return Err(
                            "indexed resume authority changed or was not eligible for replacement"
                                .into(),
                        );
                    }
                    let delete = self.prepare(
                        "DELETE FROM asset_indexed_resume WHERE asset_id=?1 AND status='ready'",
                    )?;
                    let id = c_string(&existing.asset_id, "indexed resume asset identity")?;
                    bind_text(self.database, delete.raw, 1, &id)?;
                    expect_done(self.database, delete.raw)?;
                    1
                }
                _ if replace.is_some() => {
                    return Err("indexed resume authority disappeared during repair".into());
                }
                Some(IndexedResumeStoredState::Failed(failure)) => {
                    failure.attempts.saturating_add(1)
                }
                None => 1,
            };
            let statement = self.prepare(
 "INSERT INTO asset_indexed_resume(asset_id,status,media_path,sha256,size_bytes,detail,attempts,attempted_at_unix_ms,next_retry_after_unix_ms) \
 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,-1) \
 ON CONFLICT(asset_id) DO UPDATE SET status=excluded.status, media_path=excluded.media_path, sha256=excluded.sha256, size_bytes=excluded.size_bytes, detail=excluded.detail, attempts=excluded.attempts, attempted_at_unix_ms=excluded.attempted_at_unix_ms, next_retry_after_unix_ms=-1",
 )?;
            let asset_id = c_string(&record.asset_id, "indexed resume asset identity")?;
            let status = c_string("ready", "indexed resume status")?;
            let media_path = c_string(&record.media_path, "indexed resume derivative path")?;
            let sha256 = c_string(&record.sha256, "indexed resume derivative digest")?;
            let detail = c_string("", "indexed resume ready detail")?;
            bind_text(self.database, statement.raw, 1, &asset_id)?;
            bind_text(self.database, statement.raw, 2, &status)?;
            bind_text(self.database, statement.raw, 3, &media_path)?;
            bind_text(self.database, statement.raw, 4, &sha256)?;
            bind_i64(self.database, statement.raw, 5, record.size_bytes as i64)?;
            bind_text(self.database, statement.raw, 6, &detail)?;
            bind_i64(self.database, statement.raw, 7, i64::from(attempts))?;
            bind_i64(self.database, statement.raw, 8, verified_at_unix_ms)?;
            expect_done(self.database, statement.raw)
        })();
        self.finish_value_transaction(outcome)
    }

    pub fn request_indexed_resume_repair(
        &self,
        asset_id: &str,
        expected_sha256: &str,
    ) -> Result<(), String> {
        let statement = self.prepare(
            "INSERT OR IGNORE INTO asset_indexed_resume_repair (asset_id,sha256,next_attempt_at_unix_ms) \
             SELECT asset_id,sha256,0 FROM asset_indexed_resume \
             WHERE asset_id=?1 AND status='ready' AND (?2='' OR sha256=?2)",
        )?;
        let asset_id = c_string(asset_id, "indexed resume asset identity")?;
        let digest = c_string(expected_sha256, "indexed resume derivative digest")?;
        bind_text(self.database, statement.raw, 1, &asset_id)?;
        bind_text(self.database, statement.raw, 2, &digest)?;
        expect_done(self.database, statement.raw)
    }

    pub fn list_indexed_resume_repairs(
        &self,
        limit: usize,
        now_unix_ms: i64,
    ) -> Result<Vec<IndexedResumeRecord>, String> {
        if !(1..=MAX_INDEXED_RESUME_BACKFILL_BATCH).contains(&limit) || now_unix_ms < 0 {
            return Err("indexed resume repair query is invalid or unbounded".into());
        }
        let statement = self.prepare(
            "SELECT a.asset_id,a.media_path,a.sha256,a.size_bytes FROM asset_indexed_resume_repair q \
             JOIN asset_indexed_resume a ON a.asset_id=q.asset_id AND a.sha256=q.sha256 \
             JOIN media_assets m ON m.asset_id=a.asset_id AND m.readiness='ready' \
             WHERE q.next_attempt_at_unix_ms<=?2 ORDER BY q.next_attempt_at_unix_ms,q.asset_id LIMIT ?1",
        )?;
        bind_i64(self.database, statement.raw, 1, limit as i64)?;
        bind_i64(self.database, statement.raw, 2, now_unix_ms)?;
        let mut records = Vec::new();
        loop {
            match unsafe { sqlite3_step(statement.raw) } {
                SQLITE_ROW => records.push(IndexedResumeRecord {
                    asset_id: column_text(statement.raw, 0)?,
                    media_path: column_text(statement.raw, 1)?,
                    sha256: column_text(statement.raw, 2)?,
                    size_bytes: column_u64(statement.raw, 3, "indexed resume derivative size")?,
                }),
                SQLITE_DONE => return Ok(records),
                _ => return Err(sqlite_error(self.database)),
            }
        }
    }

    pub fn finish_indexed_resume_repair(
        &self,
        old: &IndexedResumeRecord,
        retry_at_unix_ms: Option<i64>,
    ) -> Result<(), String> {
        let statement = if retry_at_unix_ms.is_some() {
            self.prepare("UPDATE asset_indexed_resume_repair SET next_attempt_at_unix_ms=?3 WHERE asset_id=?1 AND sha256=?2")?
        } else {
            self.prepare("DELETE FROM asset_indexed_resume_repair WHERE asset_id=?1 AND sha256=?2")?
        };
        let id = c_string(&old.asset_id, "indexed resume asset identity")?;
        let digest = c_string(&old.sha256, "indexed resume derivative digest")?;
        bind_text(self.database, statement.raw, 1, &id)?;
        bind_text(self.database, statement.raw, 2, &digest)?;
        if let Some(retry_at) = retry_at_unix_ms {
            bind_i64(self.database, statement.raw, 3, retry_at)?;
        }
        expect_done(self.database, statement.raw)
    }

    pub fn record_indexed_resume_failure(
        &self,
        asset_id: &str,
        detail: &str,
        now_unix_ms: i64,
    ) -> Result<(), String> {
        if !is_sha256_identity(asset_id) || now_unix_ms < 0 {
            return Err("indexed resume failure facts are invalid".into());
        }
        let detail = bounded_indexed_resume_detail(detail);
        self.execute("BEGIN IMMEDIATE")?;
        let outcome = (|| {
            if self.read_media_asset(asset_id)?.is_none() {
                return Err("indexed resume source asset does not exist".into());
            }
            let attempts = match self.read_indexed_resume_state(asset_id)? {
                Some(IndexedResumeStoredState::Ready(_)) => return Ok(()),
                Some(IndexedResumeStoredState::Failed(failure)) => {
                    failure.attempts.saturating_add(1)
                }
                None => 1,
            };
            let next_retry_after_unix_ms =
                indexed_resume_retry_after_unix_ms(now_unix_ms, attempts);
            let statement = self.prepare(
 "INSERT INTO asset_indexed_resume(asset_id,status,media_path,sha256,size_bytes,detail,attempts,attempted_at_unix_ms,next_retry_after_unix_ms) \
 VALUES(?1,?2,?3,?4,0,?5,?6,?7,?8) \
 ON CONFLICT(asset_id) DO UPDATE SET status=excluded.status, media_path=excluded.media_path, sha256=excluded.sha256, size_bytes=excluded.size_bytes, detail=excluded.detail, attempts=excluded.attempts, attempted_at_unix_ms=excluded.attempted_at_unix_ms, next_retry_after_unix_ms=excluded.next_retry_after_unix_ms",
 )?;
            let asset_id = c_string(asset_id, "indexed resume asset identity")?;
            let status = c_string("failed", "indexed resume failure status")?;
            let media_path = c_string("", "indexed resume failure path")?;
            let sha256 = c_string("", "indexed resume failure digest")?;
            let detail = c_string(&detail, "indexed resume failure detail")?;
            bind_text(self.database, statement.raw, 1, &asset_id)?;
            bind_text(self.database, statement.raw, 2, &status)?;
            bind_text(self.database, statement.raw, 3, &media_path)?;
            bind_text(self.database, statement.raw, 4, &sha256)?;
            bind_text(self.database, statement.raw, 5, &detail)?;
            bind_i64(self.database, statement.raw, 6, i64::from(attempts))?;
            bind_i64(self.database, statement.raw, 7, now_unix_ms)?;
            bind_i64(self.database, statement.raw, 8, next_retry_after_unix_ms)?;
            expect_done(self.database, statement.raw)
        })();
        self.finish_value_transaction(outcome)
    }

    /// This internal operation is intentionally not a general asset update:
    /// it can only restore an asset currently marked missing, with its existing
    /// SHA-256 identity, after an admission worker has produced `managed_path`.
    pub fn relink_missing_media_asset(
        &self,
        audit: &AssetRecoveryAudit,
    ) -> Result<MediaAsset, String> {
        audit.validate().map_err(|error| format!("{error:?}"))?;
        self.execute("BEGIN IMMEDIATE")?;
        let outcome = (|| {
            let current = self
                .read_media_asset(&audit.asset_id)?
                .ok_or_else(|| "missing asset does not exist".to_string())?;
            if current.readiness != AssetReadiness::Missing {
                return Err("only a missing asset may be relinked".to_string());
            }
            let history =
                self.list_asset_recovery_history(&audit.asset_id, MAX_MEDIA_LIFECYCLE_HISTORY)?;
            let expected_revision = history
                .last()
                .map_or(1, |entry| entry.revision.saturating_add(1));
            if audit.revision != expected_revision {
                return Err(format!(
                    "asset recovery revision conflict: expected {expected_revision}"
                ));
            }
            let statement = self.prepare(
                "UPDATE media_assets SET media_path=?1, duration_ms=?2, readiness='ready' WHERE asset_id=?3 AND readiness='missing'",
            )?;
            let path = c_string(&audit.managed_path, "managed media relink path")?;
            let id = c_string(&audit.asset_id, "media relink identity")?;
            bind_text(self.database, statement.raw, 1, &path)?;
            bind_i64(
                self.database,
                statement.raw,
                2,
                checked_i64(audit.duration_ms, "media relink duration")?,
            )?;
            bind_text(self.database, statement.raw, 3, &id)?;
            expect_done(self.database, statement.raw)?;
            if self.changes() != 1 {
                return Err("media relink raced with a newer asset state".to_string());
            }
            let record_json = serde_json::to_string(audit)
                .map_err(|error| format!("serialize asset recovery audit: {error}"))?;
            let insert = self.prepare(
                "INSERT INTO asset_recovery_history(asset_id, revision, record_json) VALUES(?1, ?2, ?3)",
            )?;
            let json = c_string(&record_json, "asset recovery audit")?;
            bind_text(self.database, insert.raw, 1, &id)?;
            bind_i64(
                self.database,
                insert.raw,
                2,
                checked_i64(audit.revision, "asset recovery revision")?,
            )?;
            bind_text(self.database, insert.raw, 3, &json)?;
            expect_done(self.database, insert.raw)?;
            self.read_media_asset(&audit.asset_id)?
                .ok_or_else(|| "media relink did not persist".to_string())
        })();
        self.finish_value_transaction(outcome)
    }

    fn read_indexed_resume_state(
        &self,
        asset_id: &str,
    ) -> Result<Option<IndexedResumeStoredState>, String> {
        if !is_sha256_identity(asset_id) {
            return Err("indexed resume asset identity is invalid".into());
        }
        let statement = self.prepare(
 "SELECT status, media_path, sha256, size_bytes, detail, attempts, next_retry_after_unix_ms FROM asset_indexed_resume WHERE asset_id=?1",
 )?;
        let asset_id_bind = c_string(asset_id, "indexed resume asset identity")?;
        bind_text(self.database, statement.raw, 1, &asset_id_bind)?;
        match unsafe { sqlite3_step(statement.raw) } {
            SQLITE_ROW => {
                let status = column_text(statement.raw, 0)?;
                let media_path = column_text(statement.raw, 1)?;
                let sha256 = column_text(statement.raw, 2)?;
                let size_bytes = unsafe { sqlite3_column_int64(statement.raw, 3) };
                let detail = column_text(statement.raw, 4)?;
                let attempts = unsafe { sqlite3_column_int64(statement.raw, 5) };
                let next_retry_after_unix_ms = unsafe { sqlite3_column_int64(statement.raw, 6) };
                match status.as_str() {
                    "ready" => {
                        if size_bytes <= 0
                            || attempts < 1
                            || !detail.is_empty()
                            || next_retry_after_unix_ms != -1
                        {
                            return Err(
                                "stored indexed resume authority has inconsistent fields".into()
                            );
                        }
                        let record = IndexedResumeRecord {
                            asset_id: asset_id.to_string(),
                            media_path,
                            sha256,
                            size_bytes: size_bytes as u64,
                        };
                        validate_indexed_resume_record(&record)?;
                        Ok(Some(IndexedResumeStoredState::Ready(record)))
                    }
                    "failed" => {
                        if !media_path.is_empty()
                            || !sha256.is_empty()
                            || size_bytes != 0
                            || attempts < 1
                            || next_retry_after_unix_ms < 0
                        {
                            return Err(
                                "stored indexed resume failure has inconsistent fields".into()
                            );
                        }
                        if detail.is_empty()
                            || detail.chars().count() > MAX_INDEXED_RESUME_FAILURE_DETAIL
                        {
                            return Err(
                                "stored indexed resume failure detail is invalid or unbounded"
                                    .into(),
                            );
                        }
                        let attempts = u32::try_from(attempts).map_err(|_| {
                            "stored indexed resume failure attempts are invalid".to_string()
                        })?;
                        Ok(Some(IndexedResumeStoredState::Failed(
                            IndexedResumeFailure {
                                asset_id: asset_id.to_string(),
                                detail,
                                attempts,
                                next_retry_after_unix_ms,
                            },
                        )))
                    }
                    _ => Err("stored indexed resume state is invalid".into()),
                }
            }
            SQLITE_DONE => Ok(None),
            _ => Err(sqlite_error(self.database)),
        }
    }

    fn validate_indexed_resume_file_path(
        &self,
        record: &IndexedResumeRecord,
    ) -> Result<std::path::PathBuf, String> {
        let root = self._data_root.join("media-indexed-resume");
        let expected_root = root.clone();
        let root = std::fs::canonicalize(&root)
            .map_err(|error| format!("indexed resume root is unavailable: {error}"))?;
        if root != expected_root {
            return Err("indexed resume root is not the deterministic permitted root".into());
        }
        let path = std::path::Path::new(&record.media_path);
        let metadata = std::fs::symlink_metadata(path)
            .map_err(|error| format!("indexed resume artifact is unavailable: {error}"))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err("indexed resume artifact must be a regular non-link file".into());
        }
        let canonical = std::fs::canonicalize(path)
            .map_err(|error| format!("canonicalize indexed resume artifact: {error}"))?;
        if !canonical.starts_with(&root) {
            return Err("indexed resume artifact escapes the permitted derivative root".into());
        }
        let metadata = std::fs::metadata(&canonical)
            .map_err(|error| format!("inspect indexed resume artifact: {error}"))?;
        if metadata.len() != record.size_bytes {
            return Err("indexed resume artifact size does not match authority".into());
        }
        Ok(canonical)
    }

    fn verify_indexed_resume_file(&self, record: &IndexedResumeRecord) -> Result<(), String> {
        let canonical = self.validate_indexed_resume_file_path(record)?;
        let mut file = std::fs::File::open(&canonical)
            .map_err(|error| format!("open indexed resume artifact: {error}"))?;
        let mut digest = sha2::Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = std::io::Read::read(&mut file, &mut buffer)
                .map_err(|error| format!("read indexed resume artifact: {error}"))?;
            if read == 0 {
                break;
            }
            sha2::Digest::update(&mut digest, &buffer[..read]);
        }
        let digest = format!("{:x}", sha2::Digest::finalize(digest));
        if digest != record.sha256 {
            return Err("indexed resume artifact digest does not match authority".into());
        }
        Ok(())
    }

    fn upsert_retention_policy(
        &self,
        policy: &AssetRetentionPolicy,
        json: &str,
    ) -> Result<(), String> {
        let statement = self.prepare(
            "INSERT INTO asset_retention_policies(asset_id, revision, permanent, review_after_unix_ms, legal_hold, disposition, record_json) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7) \
             ON CONFLICT(asset_id) DO UPDATE SET revision=excluded.revision, permanent=excluded.permanent, review_after_unix_ms=excluded.review_after_unix_ms, legal_hold=excluded.legal_hold, disposition=excluded.disposition, record_json=excluded.record_json",
        )?;
        let asset = c_string(&policy.asset_id, "retention asset identity")?;
        let disposition = c_string(
            retention_disposition_name(policy.disposition),
            "retention disposition",
        )?;
        let json = c_string(json, "retention policy")?;
        bind_text(self.database, statement.raw, 1, &asset)?;
        bind_i64(
            self.database,
            statement.raw,
            2,
            checked_i64(policy.revision, "retention revision")?,
        )?;
        bind_i64(self.database, statement.raw, 3, i64::from(policy.permanent))?;
        bind_i64(
            self.database,
            statement.raw,
            4,
            policy.review_after_unix_ms.unwrap_or(-1),
        )?;
        bind_i64(
            self.database,
            statement.raw,
            5,
            i64::from(policy.legal_hold),
        )?;
        bind_text(self.database, statement.raw, 6, &disposition)?;
        bind_text(self.database, statement.raw, 7, &json)?;
        expect_done(self.database, statement.raw)
    }

    fn insert_retention_history(
        &self,
        policy: &AssetRetentionPolicy,
        json: &str,
        changed_by: &str,
        occurred_at_unix_ms: i64,
    ) -> Result<(), String> {
        let statement = self.prepare(
            "INSERT INTO asset_retention_policy_history(asset_id, revision, record_json, changed_by, occurred_at_unix_ms) VALUES(?1, ?2, ?3, ?4, ?5)",
        )?;
        let asset = c_string(&policy.asset_id, "retention asset identity")?;
        let json = c_string(json, "retention policy")?;
        let actor = c_string(changed_by, "retention actor")?;
        bind_text(self.database, statement.raw, 1, &asset)?;
        bind_i64(
            self.database,
            statement.raw,
            2,
            checked_i64(policy.revision, "retention revision")?,
        )?;
        bind_text(self.database, statement.raw, 3, &json)?;
        bind_text(self.database, statement.raw, 4, &actor)?;
        bind_i64(self.database, statement.raw, 5, occurred_at_unix_ms)?;
        expect_done(self.database, statement.raw)
    }
}

fn retention_disposition_name(value: RetentionDisposition) -> &'static str {
    match value {
        RetentionDisposition::Retained => "retained",
        RetentionDisposition::ReviewRequired => "review_required",
        RetentionDisposition::LegalHold => "legal_hold",
    }
}

fn read_lifecycle_json(value: String) -> Result<AssetRetentionPolicy, String> {
    let policy = serde_json::from_str::<AssetRetentionPolicy>(&value)
        .map_err(|error| format!("stored retention policy JSON is invalid: {error}"))?;
    policy
        .validate()
        .map_err(|error| format!("stored retention policy is invalid: {error:?}"))?;
    Ok(policy)
}

fn read_replacement_json(value: String) -> Result<AssetReplacementLink, String> {
    let link = serde_json::from_str::<AssetReplacementLink>(&value)
        .map_err(|error| format!("stored replacement link JSON is invalid: {error}"))?;
    link.validate()
        .map_err(|error| format!("stored replacement link is invalid: {error:?}"))?;
    Ok(link)
}

fn read_thumbnail_json(value: String) -> Result<AssetThumbnail, String> {
    let thumbnail = serde_json::from_str::<AssetThumbnail>(&value)
        .map_err(|error| format!("stored thumbnail JSON is invalid: {error}"))?;
    thumbnail
        .validate()
        .map_err(|error| format!("stored thumbnail is invalid: {error:?}"))?;
    Ok(thumbnail)
}

fn validate_indexed_resume_record(record: &IndexedResumeRecord) -> Result<(), String> {
    if !is_sha256_identity(&record.asset_id)
        || !is_sha256_identity(&record.sha256)
        || record.media_path.is_empty()
        || record.media_path.len() > 32_768
        || !std::path::Path::new(&record.media_path).is_absolute()
        || record.size_bytes == 0
        || record.size_bytes > i64::MAX as u64
    {
        return Err("indexed resume record facts are invalid or unbounded".into());
    }
    Ok(())
}

fn bounded_indexed_resume_detail(detail: &str) -> String {
    let detail = detail.trim();
    let mut bounded: String = detail
        .chars()
        .take(MAX_INDEXED_RESUME_FAILURE_DETAIL)
        .collect();
    if bounded.is_empty() {
        bounded = "indexed-resume derivative backfill failed".into();
    }
    bounded
}

fn indexed_resume_retry_after_unix_ms(now_unix_ms: i64, attempts: u32) -> i64 {
    let shift = attempts.saturating_sub(1).min(8);
    let delay = INDEXED_RESUME_RETRY_BASE_MS
        .saturating_mul(1i64 << shift)
        .min(INDEXED_RESUME_RETRY_MAX_MS);
    now_unix_ms.saturating_add(delay)
}

fn read_recovery_json(value: String) -> Result<AssetRecoveryAudit, String> {
    let audit = serde_json::from_str::<AssetRecoveryAudit>(&value)
        .map_err(|error| format!("stored recovery audit JSON is invalid: {error}"))?;
    audit
        .validate()
        .map_err(|error| format!("stored recovery audit is invalid: {error:?}"))?;
    Ok(audit)
}

#[cfg(test)]
mod indexed_resume_authority_tests {
    use super::*;
    use std::fs;

    fn digest(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(bytes))
    }

    #[test]
    fn indexed_resume_authority_is_verified_bounded_and_retryable() {
        let directory = tempfile::tempdir().unwrap();
        let database_path = directory.path().join("station.db");
        let store = StationStore::open(&database_path).unwrap();
        let now = 1_700_000_000_000i64;
        let asset_a = "a".repeat(64);
        let source_a = directory.path().join(format!("{asset_a}.ts"));
        fs::write(&source_a, b"source-a").unwrap();
        let asset = MediaAsset {
            asset_id: asset_a.clone(),
            media_path: source_a.to_string_lossy().into_owned(),
            duration_ms: 1_000,
            readiness: AssetReadiness::Ready,
        };
        store.put_media_asset(&asset).unwrap();

        let artifact_bytes = b"verified indexed resume";
        let artifact_sha = digest(artifact_bytes);
        let root = directory.path().join("media-indexed-resume");
        fs::create_dir_all(&root).unwrap();
        let artifact_path = root.join(format!("{asset_a}.{artifact_sha}.mkv"));
        fs::write(&artifact_path, artifact_bytes).unwrap();
        let record = IndexedResumeRecord {
            asset_id: asset_a.clone(),
            media_path: artifact_path.to_string_lossy().into_owned(),
            sha256: artifact_sha,
            size_bytes: artifact_bytes.len() as u64,
        };
        store.record_indexed_resume_ready(&record, now).unwrap();
        assert!(
            store
                .execute(&format!(
                    "UPDATE asset_indexed_resume SET attempts=2 WHERE asset_id='{asset_a}'"
                ))
                .is_err()
        );
        assert_eq!(
            store.read_media_asset(&asset_a).unwrap(),
            Some(asset.clone())
        );
        assert_eq!(
            store.read_indexed_resume(&asset_a).unwrap(),
            Some(record.clone())
        );

        store
            .record_indexed_resume_failure(&asset_a, "must not replace ready authority", now)
            .unwrap();
        assert!(
            store
                .read_indexed_resume_failure(&asset_a)
                .unwrap()
                .is_none()
        );

        let mut missing = asset.clone();
        missing.readiness = AssetReadiness::Missing;
        store.put_media_asset(&missing).unwrap();
        assert!(store.read_indexed_resume(&asset_a).unwrap().is_none());
        store.put_media_asset(&asset).unwrap();
        assert_eq!(
            store.read_indexed_resume(&asset_a).unwrap(),
            Some(record.clone())
        );

        fs::write(&artifact_path, b"tampered").unwrap();
        assert!(store.read_indexed_resume(&asset_a).is_err());

        let asset_b = "b".repeat(64);
        let source_b = directory.path().join(format!("{asset_b}.ts"));
        fs::write(&source_b, b"source-b").unwrap();
        let asset_b_row = MediaAsset {
            asset_id: asset_b.clone(),
            media_path: source_b.to_string_lossy().into_owned(),
            duration_ms: 1_000,
            readiness: AssetReadiness::Ready,
        };
        store.put_media_asset(&asset_b_row).unwrap();
        store
            .record_indexed_resume_failure(&asset_b, &"failure detail ".repeat(80), now)
            .unwrap();
        let failure = store
            .read_indexed_resume_failure(&asset_b)
            .unwrap()
            .unwrap();
        assert_eq!(failure.attempts, 1);
        assert_eq!(
            failure.detail.chars().count(),
            MAX_INDEXED_RESUME_FAILURE_DETAIL
        );
        assert_eq!(
            failure.next_retry_after_unix_ms,
            now + INDEXED_RESUME_RETRY_BASE_MS
        );
        assert_eq!(store.read_media_asset(&asset_b).unwrap(), Some(asset_b_row));
        assert!(
            store
                .list_indexed_resume_backfill_candidates(16, now + INDEXED_RESUME_RETRY_BASE_MS)
                .unwrap()
                .is_empty()
        );
        store.execute(&format!(
            "INSERT INTO schedule_items VALUES('item',1,'channel','{asset_b}','test',{now},86400000,'committed');\
             INSERT INTO commit_reports VALUES('report','plan','channel','item',1,'{asset_b}','operator',{now},'queued','');"
        )).unwrap();
        assert!(
            store
                .list_indexed_resume_backfill_candidates(16, now + INDEXED_RESUME_RETRY_BASE_MS - 1)
                .unwrap()
                .is_empty()
        );
        let candidates = store
            .list_indexed_resume_backfill_candidates(16, now + INDEXED_RESUME_RETRY_BASE_MS)
            .unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].asset_id, asset_b);
    }
}
