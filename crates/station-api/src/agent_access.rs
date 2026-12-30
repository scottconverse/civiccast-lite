use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{Api, ApiResponse, error_response, json_response};

pub const DEFAULT_RATE_LIMIT_PER_MINUTE: u32 = 60;
pub const MAX_RATE_LIMIT_PER_MINUTE: u32 = 600;
const MAX_AUDIT_ENTRIES: usize = 250;
const MAX_ACTIVE_TOKENS: usize = 64;
const MAX_RETAINED_INACTIVE_TOKENS: usize = 128;
const INVALID_AUTH_LIMIT_PER_MINUTE: usize = 30;
const TOKEN_PREFIX: &str = "ccl_agent_";
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

pub const VALID_SCOPES: &[&str] = &["read", "schedule_read"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentAccessPolicy {
    pub public_agents_enabled: bool,
    pub ai_training_allowed: bool,
    pub delegated_agents_enabled: bool,
    pub rate_limit_per_minute: u32,
}

impl Default for AgentAccessPolicy {
    fn default() -> Self {
        Self {
            public_agents_enabled: true,
            ai_training_allowed: false,
            delegated_agents_enabled: false,
            rate_limit_per_minute: DEFAULT_RATE_LIMIT_PER_MINUTE,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredAgentToken {
    pub id: String,
    pub name: String,
    pub scopes: Vec<String>,
    pub secret_sha256: String,
    pub created_at_unix_ms: i64,
    pub expires_at_unix_ms: Option<i64>,
    pub revoked_at_unix_ms: Option<i64>,
    pub created_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTokenSummary {
    pub id: String,
    pub name: String,
    pub scopes: Vec<String>,
    pub created_at_unix_ms: i64,
    pub expires_at_unix_ms: Option<i64>,
    pub revoked_at_unix_ms: Option<i64>,
    pub created_by: String,
}

impl From<&StoredAgentToken> for AgentTokenSummary {
    fn from(token: &StoredAgentToken) -> Self {
        Self {
            id: token.id.clone(),
            name: token.name.clone(),
            scopes: token.scopes.clone(),
            created_at_unix_ms: token.created_at_unix_ms,
            expires_at_unix_ms: token.expires_at_unix_ms,
            revoked_at_unix_ms: token.revoked_at_unix_ms,
            created_by: token.created_by.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentAuditEntry {
    pub timestamp_unix_ms: i64,
    pub token_id: Option<String>,
    pub token_name: Option<String>,
    pub method: String,
    pub target: String,
    pub outcome: String,
    pub status_code: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct PersistedAgentState {
    policy: AgentAccessPolicy,
    tokens: Vec<StoredAgentToken>,
    audit: Vec<AgentAuditEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct RejectedCallSummary {
    pub total: u64,
    pub disabled_403: u64,
    pub auth_failed_401: u64,
    pub revoked_401: u64,
    pub expired_401: u64,
    pub rate_limited_429: u64,
    pub last_rejected_unix_ms: Option<i64>,
}

pub struct AgentAccessStore {
    state_path: PathBuf,
    inner: Mutex<PersistedAgentState>,
    rate_windows: Mutex<HashMap<String, VecDeque<i64>>>,
    invalid_auth_window: Mutex<VecDeque<i64>>,
    rejected_summary: Mutex<RejectedCallSummary>,
    ping_count: AtomicU64,
    last_ping_unix_ms: AtomicI64,
    audit_persist_failures: AtomicU64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdatePolicyRequest {
    pub public_agents_enabled: Option<bool>,
    pub ai_training_allowed: Option<bool>,
    pub delegated_agents_enabled: Option<bool>,
    pub rate_limit_per_minute: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTokenRequest {
    pub name: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub ttl_seconds: Option<u64>,
}

#[derive(Debug)]
pub struct VerifiedAgentPrincipal {
    pub token_id: String,
    pub token_name: String,
    pub scopes: BTreeSet<String>,
}

#[derive(Debug)]
pub enum AgentStoreError {
    Validation(String),
    Storage(String),
}

#[derive(Debug)]
pub struct BearerAuthFailure {
    pub status: u16,
    pub code: &'static str,
    pub message: &'static str,
    pub retry_after_secs: Option<u64>,
}

impl AgentAccessStore {
    pub fn open_for_database(database_path: &Path) -> Result<Arc<Self>, String> {
        let base_name = database_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("station");
        let state_path = database_path.with_file_name(format!("{base_name}.agent-access.json"));
        let state = if state_path.exists() {
            match fs::read_to_string(&state_path)
                .map_err(|e| format!("failed to read agent access state: {e}"))
                .and_then(|raw| {
                    serde_json::from_str::<PersistedAgentState>(&raw)
                        .map_err(|e| format!("corrupt agent access state: {e}"))
                }) {
                Ok(mut parsed) => {
                    if !(1..=MAX_RATE_LIMIT_PER_MINUTE)
                        .contains(&parsed.policy.rate_limit_per_minute)
                    {
                        eprintln!(
                            "WARNING: invalid rate_limit_per_minute ({}) in '{}'; resetting to default {}.",
                            parsed.policy.rate_limit_per_minute,
                            state_path.display(),
                            DEFAULT_RATE_LIMIT_PER_MINUTE
                        );
                        parsed.policy.rate_limit_per_minute = DEFAULT_RATE_LIMIT_PER_MINUTE;
                    }
                    parsed
                }
                Err(err) => {
                    // Fail safe for privacy & availability: quarantine corrupt sidecar for forensics,
                    // never block stationd startup, and disable BOTH public and delegated access until
                    // an operator explicitly resets policy.
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let backup_path = state_path.with_file_name(format!(
                        "{}.corrupt.{stamp}",
                        state_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("agent-access.json")
                    ));
                    if let Err(rename_err) = fs::rename(&state_path, &backup_path) {
                        eprintln!(
                            "WARNING: failed to quarantine corrupt agent access sidecar '{}' -> '{}': {rename_err}",
                            state_path.display(),
                            backup_path.display()
                        );
                    } else {
                        eprintln!(
                            "WARNING: quarantined corrupt agent access sidecar to '{}'.",
                            backup_path.display()
                        );
                    }
                    eprintln!(
                        "WARNING: {err} at '{}'; falling back to safe closed defaults (public_agents_enabled=false, delegated_agents_enabled=false).",
                        state_path.display()
                    );
                    let closed = PersistedAgentState {
                        policy: AgentAccessPolicy {
                            public_agents_enabled: false,
                            ai_training_allowed: false,
                            delegated_agents_enabled: false,
                            rate_limit_per_minute: DEFAULT_RATE_LIMIT_PER_MINUTE,
                        },
                        tokens: Vec::new(),
                        audit: Vec::new(),
                    };
                    if let Err(persist_err) = persist_state(&state_path, &closed) {
                        eprintln!(
                            "WARNING: failed to persist closed fallback state to '{}': {persist_err}",
                            state_path.display()
                        );
                    }
                    closed
                }
            }
        } else {
            PersistedAgentState::default()
        };
        Ok(Arc::new(Self {
            state_path,
            inner: Mutex::new(state),
            rate_windows: Mutex::new(HashMap::new()),
            invalid_auth_window: Mutex::new(VecDeque::new()),
            rejected_summary: Mutex::new(RejectedCallSummary::default()),
            ping_count: AtomicU64::new(0),
            last_ping_unix_ms: AtomicI64::new(0),
            audit_persist_failures: AtomicU64::new(0),
        }))
    }

    pub fn policy(&self) -> AgentAccessPolicy {
        self.inner
            .lock()
            .expect("agent access mutex poisoned")
            .policy
            .clone()
    }

    pub fn update_policy(
        &self,
        patch: UpdatePolicyRequest,
    ) -> Result<AgentAccessPolicy, AgentStoreError> {
        let mut guard = self.inner.lock().expect("agent access mutex poisoned");
        let mut next_state = guard.clone();
        if let Some(val) = patch.public_agents_enabled {
            next_state.policy.public_agents_enabled = val;
        }
        if let Some(val) = patch.ai_training_allowed {
            next_state.policy.ai_training_allowed = val;
        }
        if let Some(val) = patch.delegated_agents_enabled {
            next_state.policy.delegated_agents_enabled = val;
        }
        if let Some(limit) = patch.rate_limit_per_minute {
            if !(1..=MAX_RATE_LIMIT_PER_MINUTE).contains(&limit) {
                return Err(AgentStoreError::Validation(format!(
                    "rate_limit_per_minute must be between 1 and {MAX_RATE_LIMIT_PER_MINUTE}."
                )));
            }
            next_state.policy.rate_limit_per_minute = limit;
        }
        persist_state(&self.state_path, &next_state).map_err(AgentStoreError::Storage)?;
        *guard = next_state;
        Ok(guard.policy.clone())
    }

    pub fn list_tokens(&self) -> Vec<AgentTokenSummary> {
        let guard = self.inner.lock().expect("agent access mutex poisoned");
        guard.tokens.iter().map(AgentTokenSummary::from).collect()
    }

    pub fn create_token(
        &self,
        req: CreateTokenRequest,
        created_by: &str,
        now_ms: i64,
    ) -> Result<(AgentTokenSummary, String), AgentStoreError> {
        let name = req.name.trim().to_string();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(AgentStoreError::Validation(
                "Token name must be 1..=80 characters.".into(),
            ));
        }
        let scopes: Vec<String> = if req.scopes.is_empty() {
            vec!["read".into()]
        } else {
            let mut normalized = BTreeSet::new();
            for s in &req.scopes {
                let trimmed = s.trim();
                if !VALID_SCOPES.contains(&trimmed) {
                    return Err(AgentStoreError::Validation(format!(
                        "Unsupported scope '{trimmed}'. Allowed: {}",
                        VALID_SCOPES.join(", ")
                    )));
                }
                normalized.insert(trimmed.to_string());
            }
            normalized.into_iter().collect()
        };

        let expires_at_unix_ms = match req.ttl_seconds {
            Some(0) => {
                return Err(AgentStoreError::Validation(
                    "ttl_seconds must be greater than 0.".into(),
                ));
            }
            Some(secs) => {
                let delta = i64::try_from(secs)
                    .ok()
                    .and_then(|s| s.checked_mul(1_000))
                    .ok_or_else(|| {
                        AgentStoreError::Validation("ttl_seconds is out of range.".to_string())
                    })?;
                Some(now_ms.checked_add(delta).ok_or_else(|| {
                    AgentStoreError::Validation("expiration timestamp overflow".to_string())
                })?)
            }
            None => None,
        };

        let mut id_bytes = [0u8; 8];
        getrandom::fill(&mut id_bytes)
            .map_err(|e| AgentStoreError::Storage(format!("random id failed: {e}")))?;
        let token_id = hex_lower(&id_bytes);

        let mut secret_bytes = [0u8; 24];
        getrandom::fill(&mut secret_bytes)
            .map_err(|e| AgentStoreError::Storage(format!("random secret failed: {e}")))?;
        let secret = URL_SAFE_NO_PAD.encode(secret_bytes);
        let full_token = format!("{TOKEN_PREFIX}{token_id}.{secret}");
        let secret_sha256 = sha256_hex(secret.as_bytes());

        let stored = StoredAgentToken {
            id: token_id,
            name,
            scopes,
            secret_sha256,
            created_at_unix_ms: now_ms,
            expires_at_unix_ms,
            revoked_at_unix_ms: None,
            created_by: created_by.to_string(),
        };

        let mut guard = self.inner.lock().expect("agent access mutex poisoned");
        let active_count = guard
            .tokens
            .iter()
            .filter(|t| {
                t.revoked_at_unix_ms.is_none()
                    && t.expires_at_unix_ms.is_none_or(|exp| now_ms < exp)
            })
            .count();
        if active_count >= MAX_ACTIVE_TOKENS {
            return Err(AgentStoreError::Validation(format!(
                "Maximum of {MAX_ACTIVE_TOKENS} active agent tokens reached."
            )));
        }
        let summary = AgentTokenSummary::from(&stored);
        let mut next_state = guard.clone();
        next_state.tokens.push(stored);
        prune_inactive_tokens(&mut next_state.tokens, now_ms);
        persist_state(&self.state_path, &next_state).map_err(AgentStoreError::Storage)?;
        *guard = next_state;
        Ok((summary, full_token))
    }

    pub fn revoke_token(
        &self,
        token_id: &str,
        now_ms: i64,
    ) -> Result<Option<AgentTokenSummary>, String> {
        let mut guard = self.inner.lock().expect("agent access mutex poisoned");
        let Some(idx) = guard.tokens.iter().position(|t| t.id == token_id) else {
            return Ok(None);
        };
        if guard.tokens[idx].revoked_at_unix_ms.is_none() {
            let mut next_state = guard.clone();
            next_state.tokens[idx].revoked_at_unix_ms = Some(now_ms);
            let summary = AgentTokenSummary::from(&next_state.tokens[idx]);
            prune_inactive_tokens(&mut next_state.tokens, now_ms);
            persist_state(&self.state_path, &next_state)?;
            *guard = next_state;
            return Ok(Some(summary));
        }
        Ok(Some(AgentTokenSummary::from(&guard.tokens[idx])))
    }

    pub fn list_audit(&self) -> Vec<AgentAuditEntry> {
        let guard = self.inner.lock().expect("agent access mutex poisoned");
        guard.audit.iter().rev().cloned().collect()
    }

    pub fn rejected_summary(&self) -> RejectedCallSummary {
        self.rejected_summary
            .lock()
            .expect("rejected summary mutex poisoned")
            .clone()
    }

    pub fn ping_stats(&self) -> (u64, Option<i64>) {
        let count = self.ping_count.load(Ordering::Relaxed);
        let last = self.last_ping_unix_ms.load(Ordering::Relaxed);
        (count, if last > 0 { Some(last) } else { None })
    }

    pub fn audit_persist_failures(&self) -> u64 {
        self.audit_persist_failures.load(Ordering::Relaxed)
    }

    pub fn record_ping(&self, now_ms: i64) {
        self.ping_count.fetch_add(1, Ordering::Relaxed);
        self.last_ping_unix_ms.store(now_ms, Ordering::Relaxed);
    }

    pub fn record_rejected(&self, code: &str, now_ms: i64) {
        let mut s = self
            .rejected_summary
            .lock()
            .expect("rejected summary mutex poisoned");
        s.total = s.total.saturating_add(1);
        match code {
            "delegated_agents_disabled" => s.disabled_403 = s.disabled_403.saturating_add(1),
            "agent_token_revoked" => s.revoked_401 = s.revoked_401.saturating_add(1),
            "agent_token_expired" => s.expired_401 = s.expired_401.saturating_add(1),
            "agent_rate_limited" | "agent_auth_rate_limited" => {
                s.rate_limited_429 = s.rate_limited_429.saturating_add(1)
            }
            _ => s.auth_failed_401 = s.auth_failed_401.saturating_add(1),
        }
        s.last_rejected_unix_ms = Some(now_ms);
    }

    pub fn record_audit(&self, mut entry: AgentAuditEntry) {
        entry.target = truncate_chars(&entry.target, 256);
        entry.outcome = truncate_chars(&entry.outcome, 64);
        // Hold the state mutex across persist_state so an older audit snapshot can never race
        // past and overwrite a newer token revocation or policy change (and zero calls are lost
        // on restart; high-volume pings are excluded from this path).
        let mut guard = self.inner.lock().expect("agent access mutex poisoned");
        let mut next_state = guard.clone();
        next_state.audit.push(entry);
        if next_state.audit.len() > MAX_AUDIT_ENTRIES {
            let drain = next_state.audit.len() - MAX_AUDIT_ENTRIES;
            next_state.audit.drain(0..drain);
        }
        if let Err(err) = persist_state(&self.state_path, &next_state) {
            self.audit_persist_failures.fetch_add(1, Ordering::Relaxed);
            eprintln!(
                "WARNING: failed to persist agent audit log to '{}': {err}",
                self.state_path.display()
            );
        } else {
            *guard = next_state;
        }
    }

    fn record_invalid_auth_and_check_throttle(&self, now_ms: i64) -> Option<u64> {
        let mut q = self
            .invalid_auth_window
            .lock()
            .expect("invalid auth window mutex poisoned");
        let cutoff = now_ms.saturating_sub(60_000);
        while q.front().is_some_and(|&ts| ts <= cutoff) {
            q.pop_front();
        }
        if q.len() >= INVALID_AUTH_LIMIT_PER_MINUTE {
            let oldest = q.front().copied().unwrap_or(now_ms);
            let remaining_ms = oldest.saturating_add(60_000).saturating_sub(now_ms);
            return Some(((remaining_ms + 999) / 1_000).clamp(1, 60) as u64);
        }
        q.push_back(now_ms);
        None
    }

    fn invalid_auth_failure(&self, now_ms: i64, code: &'static str, message: &'static str) -> BearerAuthFailure {
        if let Some(retry_after) = self.record_invalid_auth_and_check_throttle(now_ms) {
            BearerAuthFailure {
                status: 429,
                code: "agent_auth_rate_limited",
                message: "Too many failed agent authentication attempts; retry later.",
                retry_after_secs: Some(retry_after),
            }
        } else {
            BearerAuthFailure {
                status: 401,
                code,
                message,
                retry_after_secs: None,
            }
        }
    }

    pub fn authenticate_bearer(
        &self,
        auth_header: Option<&str>,
        now_ms: i64,
    ) -> Result<VerifiedAgentPrincipal, BearerAuthFailure> {
        let policy = self.policy();
        if !policy.delegated_agents_enabled {
            return Err(BearerAuthFailure {
                status: 403,
                code: "delegated_agents_disabled",
                message: "Delegated agent access is disabled by the station operator.",
                retry_after_secs: None,
            });
        }

        // Missing header does NOT burn the invalid-token throttle, and valid tokens are never
        // locked out by someone else's failed Bearer attempts.
        let Some(raw) = auth_header.map(str::trim) else {
            return Err(BearerAuthFailure {
                status: 401,
                code: "agent_token_required",
                message: "Missing Authorization: Bearer <agent-token> header.",
                retry_after_secs: None,
            });
        };
        let token = if raw
            .as_bytes()
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"bearer "))
        {
            raw[7..].trim()
        } else {
            return Err(self.invalid_auth_failure(
                now_ms,
                "invalid_agent_token",
                "Authorization header must use Bearer <agent-token>.",
            ));
        };
        let Some(rest) = token.strip_prefix(TOKEN_PREFIX) else {
            return Err(self.invalid_auth_failure(
                now_ms,
                "invalid_agent_token",
                "Invalid agent token format.",
            ));
        };
        let Some((token_id, secret)) = rest.split_once('.') else {
            return Err(self.invalid_auth_failure(
                now_ms,
                "invalid_agent_token",
                "Invalid agent token format.",
            ));
        };
        if token_id.is_empty() || secret.is_empty() {
            return Err(self.invalid_auth_failure(
                now_ms,
                "invalid_agent_token",
                "Invalid agent token format.",
            ));
        }

        let candidate_hash = sha256_hex(secret.as_bytes());
        let matched = {
            let guard = self.inner.lock().expect("agent access mutex poisoned");
            guard
                .tokens
                .iter()
                .find(|t| t.id == token_id)
                .cloned()
        };

        let Some(stored) = matched else {
            return Err(self.invalid_auth_failure(
                now_ms,
                "invalid_agent_token",
                "Unknown or invalid agent token.",
            ));
        };
        if !constant_time_eq(stored.secret_sha256.as_bytes(), candidate_hash.as_bytes()) {
            return Err(self.invalid_auth_failure(
                now_ms,
                "invalid_agent_token",
                "Unknown or invalid agent token.",
            ));
        }
        if stored.revoked_at_unix_ms.is_some() {
            return Err(BearerAuthFailure {
                status: 401,
                code: "agent_token_revoked",
                message: "This agent token has been revoked.",
                retry_after_secs: None,
            });
        }
        if stored
            .expires_at_unix_ms
            .is_some_and(|exp| now_ms >= exp)
        {
            return Err(BearerAuthFailure {
                status: 401,
                code: "agent_token_expired",
                message: "This agent token has expired.",
                retry_after_secs: None,
            });
        }

        // Enforce per-token sliding 60-second rate limit and sweep stale windows.
        let limit = policy.rate_limit_per_minute as usize;
        let mut windows = self.rate_windows.lock().expect("rate window mutex poisoned");
        let cutoff = now_ms.saturating_sub(60_000);
        windows.retain(|k, q| {
            while q.front().is_some_and(|&ts| ts <= cutoff) {
                q.pop_front();
            }
            k == &stored.id || !q.is_empty()
        });
        let queue = windows.entry(stored.id.clone()).or_default();
        if queue.len() >= limit {
            let oldest = queue.front().copied().unwrap_or(now_ms);
            let remaining_ms = oldest.saturating_add(60_000).saturating_sub(now_ms);
            let retry_after = ((remaining_ms + 999) / 1_000).clamp(1, 60) as u64;
            return Err(BearerAuthFailure {
                status: 429,
                code: "agent_rate_limited",
                message: "Agent token rate limit exceeded; retry after cooldown.",
                retry_after_secs: Some(retry_after),
            });
        }
        queue.push_back(now_ms);

        Ok(VerifiedAgentPrincipal {
            token_id: stored.id,
            token_name: stored.name,
            scopes: stored.scopes.into_iter().collect(),
        })
    }
}

fn persist_state(path: &Path, state: &PersistedAgentState) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }
    let json = serde_json::to_vec_pretty(state)
        .map_err(|e| format!("serialize agent state failed: {e}"))?;
    let mut nonce = [0u8; 4];
    getrandom::fill(&mut nonce).map_err(|e| format!("random nonce failed: {e}"))?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("agent-access.json");
    let tmp = path.with_file_name(format!(
        "{file_name}.tmp.{}.{}",
        std::process::id(),
        hex_lower(&nonce)
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| format!("create agent state temp failed: {e}"))?;
    if let Err(err) = file.write_all(&json).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(format!("write agent state temp failed: {err}"));
    }
    drop(file);
    if let Err(err) = replace_state_file(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("replace agent state failed: {err}"));
    }
    Ok(())
}

#[cfg(windows)]
fn replace_state_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let source_w: Vec<u16> = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dest_w: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let status = unsafe {
        MoveFileExW(
            source_w.as_ptr(),
            dest_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if status == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_state_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    fs::rename(source, destination)?;
    if let Some(parent) = destination.parent()
        && !parent.as_os_str().is_empty()
    {
        let dir = fs::File::open(parent)?;
        dir.sync_all()?;
    }
    Ok(())
}

fn prune_inactive_tokens(tokens: &mut Vec<StoredAgentToken>, now_ms: i64) {
    let mut inactive: Vec<(usize, i64)> = tokens
        .iter()
        .enumerate()
        .filter_map(|(idx, t)| {
            let is_inactive = t.revoked_at_unix_ms.is_some()
                || t.expires_at_unix_ms.is_some_and(|exp| now_ms >= exp);
            is_inactive.then(|| (idx, t.revoked_at_unix_ms.or(t.expires_at_unix_ms).unwrap_or(0)))
        })
        .collect();
    if inactive.len() <= MAX_RETAINED_INACTIVE_TOKENS {
        return;
    }
    // Evict oldest-inactive tokens first rather than oldest-created.
    inactive.sort_by_key(|&(_, ts)| ts);
    let drop_count = inactive.len() - MAX_RETAINED_INACTIVE_TOKENS;
    let drop_indices: BTreeSet<usize> = inactive
        .into_iter()
        .take(drop_count)
        .map(|(idx, _)| idx)
        .collect();
    let mut idx = 0usize;
    tokens.retain(|_| {
        let keep = !drop_indices.contains(&idx);
        idx += 1;
        keep
    });
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(input: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input);
    hex_lower(&hasher.finalize())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn render_robots_txt(policy: &AgentAccessPolicy) -> String {
    let signal = format!(
        "search={}, ai-input={}, ai-train={}",
        if policy.public_agents_enabled { "yes" } else { "no" },
        if policy.public_agents_enabled { "yes" } else { "no" },
        if policy.ai_training_allowed { "yes" } else { "no" }
    );
    let mut lines = vec![
        "# CivicCast Lite Agent-Ready Access Policy".to_string(),
        "User-agent: *".to_string(),
        format!("Content-Signal: {signal}"),
    ];
    if policy.public_agents_enabled {
        lines.extend([
            "Allow: /health".to_string(),
            "Allow: /llms.txt".to_string(),
            "Allow: /api/v1/public/".to_string(),
            "Allow: /api/v1/ott/catalog".to_string(),
            "Disallow: /api/v1/auth/".to_string(),
            "Disallow: /api/v1/agent/".to_string(),
            "Disallow: /api/v1/scheduling/".to_string(),
            "Disallow: /api/v1/publishing/".to_string(),
        ]);
    } else {
        lines.push("Disallow: /".to_string());
    }
    lines.join("\n") + "\n"
}

pub fn render_llms_txt() -> String {
    [
        "# CivicCast Lite",
        "",
        "> Open-source community broadcast playout daemon (Apache-2.0).",
        "",
        "## Public Read Endpoints",
        "- Health & orchestration readiness: `/health`",
        "- Public OpenAPI schema (operator routes excluded): `/api/v1/public/openapi.json`",
        "- Public OTT catalog: `/api/v1/ott/catalog`",
        "- Agent crawl & training policy: `/robots.txt`",
        "",
        "## Delegated Agent Access (Operator-Controlled)",
        "- MCP JSON-RPC endpoint: `POST /api/v1/agent/mcp` (requires scoped `Authorization: Bearer ccl_agent_...` token and operator opt-in).",
        "- Operator controls: `/api/v1/agent/policy`, `/api/v1/agent/tokens`, `DELETE /api/v1/agent/tokens/{id}`, `/api/v1/agent/audit` (SetupAdmin session; CSRF on writes; operator console screen at `?view=agent`).",
        "",
    ]
    .join("\n")
}

pub fn render_public_openapi() -> Vec<u8> {
    let doc = json!({
        "openapi": "3.1.0",
        "info": {
            "title": "CivicCast Lite Public Commons API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Unauthenticated public discovery and read endpoints for CivicCast Lite. Operator and broadcast mutation routes are excluded."
        },
        "paths": {
            "/health": {
                "get": {
                    "summary": "Station health and orchestration readiness",
                    "responses": {
                        "200": { "description": "JSON health payload" }
                    }
                }
            },
            "/api/v1/ott/catalog": {
                "get": {
                    "summary": "Public OTT broadcast catalog",
                    "responses": {
                        "200": { "description": "Public OTT channels and items" }
                    }
                }
            },
            "/api/v1/public/openapi.json": {
                "get": {
                    "summary": "Public OpenAPI specification",
                    "responses": {
                        "200": { "description": "OpenAPI 3.1 JSON" }
                    }
                }
            },
            "/robots.txt": {
                "get": {
                    "summary": "Operator-configured agent & crawler policy",
                    "responses": {
                        "200": { "description": "text/plain robots policy" }
                    }
                }
            },
            "/llms.txt": {
                "get": {
                    "summary": "Markdown overview for AI agents",
                    "responses": {
                        "200": { "description": "text/plain llms.txt" }
                    }
                }
            }
        }
    });
    serde_json::to_vec_pretty(&doc).expect("serializing public openapi cannot fail")
}

fn required_scope_for_tool(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        "station_health"
        | "station_profile"
        | "public_catalog"
        | "list_channels"
        | "station_box_profile" => Some("read"),
        "list_self_test_schedules" => Some("schedule_read"),
        _ => None,
    }
}

fn summarize_channels(api: &Api) -> ApiResponse {
    match api.storage.list_channels() {
        Ok(channels) => {
            let summaries: Vec<Value> = channels
                .into_iter()
                .map(|ch| {
                    json!({
                        "channel_id": ch.channel_id,
                        "display_name": ch.display_name,
                        "enabled": ch.enabled,
                        "output_profile": ch.output_profile,
                        "sink_count": ch.output_sinks.len(),
                    })
                })
                .collect();
            json_response(
                200,
                serde_json::to_vec(&summaries)
                    .expect("serializing channel summaries cannot fail"),
            )
        }
        Err(message) => error_response(500, "storage_error", &message),
    }
}

fn summarize_box_profile(api: &Api) -> ApiResponse {
    let resp = api.station_box_profile(false);
    if resp.status >= 400 {
        return resp;
    }
    let Ok(full) = serde_json::from_slice::<Value>(&resp.body) else {
        return error_response(500, "serialization_error", "Invalid station box profile JSON.");
    };
    let summary = json!({
        "schema_version": full.get("schema_version").cloned().unwrap_or(Value::Null),
        "generated_at_unix_ms": full.get("generated_at_unix_ms").cloned().unwrap_or(Value::Null),
        "product_version": full.get("product_version").cloned().unwrap_or(Value::Null),
        "station_name": full.get("station_name").cloned().unwrap_or(Value::Null),
        "timezone": full.get("timezone").cloned().unwrap_or(Value::Null),
        "hardware_state": full.pointer("/hardware/state").cloned().unwrap_or(Value::Null),
        "engine_state": full.pointer("/engine/state").cloned().unwrap_or(Value::Null),
        "clock_state": full.pointer("/clock/state").cloned().unwrap_or(Value::Null),
        "network_state": full.pointer("/network/state").cloned().unwrap_or(Value::Null),
        "backup_state": full.pointer("/backup/state").cloned().unwrap_or(Value::Null),
        "release_state": full.pointer("/release/state").cloned().unwrap_or(Value::Null),
        "engine_tier_verdict": full.get("engine_tier_verdict").cloned().unwrap_or(Value::Null),
        "peg_readiness": full.get("peg_readiness").cloned().unwrap_or(Value::Null),
    });
    json_response(
        200,
        serde_json::to_vec(&summary).expect("serializing station box summary cannot fail"),
    )
}

pub fn handle_mcp_request(
    api: &Api,
    auth_header: Option<&str>,
    body: Option<&[u8]>,
    now_ms: i64,
) -> ApiResponse {
    let principal = match api.agent_access.authenticate_bearer(auth_header, now_ms) {
        Ok(p) => p,
        Err(fail) => {
            // Do not persist per-request disk audit writes on rejected probes (prevents disk-churn
            // DoS). Instead, track bounded in-memory counters surfaced via GET /api/v1/agent/audit.
            api.agent_access.record_rejected(fail.code, now_ms);
            let resp = error_response(fail.status, fail.code, fail.message);
            return if fail.status == 429 {
                let retry_after = fail.retry_after_secs.unwrap_or(60).to_string();
                resp.with_header("Retry-After", retry_after)
                    .unwrap_or_else(|_| error_response(429, fail.code, fail.message))
            } else {
                resp
            };
        }
    };

    let Some(raw) = body else {
        let resp = json_rpc_error(Value::Null, -32700, "Empty request body.");
        api.agent_access.record_audit(AgentAuditEntry {
            timestamp_unix_ms: now_ms,
            token_id: Some(principal.token_id),
            token_name: Some(principal.token_name),
            method: "POST".into(),
            target: "mcp:parse_error".into(),
            outcome: "empty_body".into(),
            status_code: resp.status,
        });
        return resp;
    };
    let req: Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(err) => {
            let resp = json_rpc_error(Value::Null, -32700, &format!("Invalid JSON: {err}"));
            api.agent_access.record_audit(AgentAuditEntry {
                timestamp_unix_ms: now_ms,
                token_id: Some(principal.token_id),
                token_name: Some(principal.token_name),
                method: "POST".into(),
                target: "mcp:parse_error".into(),
                outcome: "invalid_json".into(),
                status_code: resp.status,
            });
            return resp;
        }
    };
    let Some(obj) = req.as_object() else {
        let resp = json_rpc_error(Value::Null, -32600, "JSON-RPC request must be an object.");
        api.agent_access.record_audit(AgentAuditEntry {
            timestamp_unix_ms: now_ms,
            token_id: Some(principal.token_id),
            token_name: Some(principal.token_name),
            method: "POST".into(),
            target: "mcp:invalid_request".into(),
            outcome: "non_object".into(),
            status_code: resp.status,
        });
        return resp;
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        let id = obj.get("id").cloned().unwrap_or(Value::Null);
        let resp = json_rpc_error(id, -32600, "jsonrpc must be '2.0'.");
        api.agent_access.record_audit(AgentAuditEntry {
            timestamp_unix_ms: now_ms,
            token_id: Some(principal.token_id),
            token_name: Some(principal.token_name),
            method: "POST".into(),
            target: "mcp:invalid_request".into(),
            outcome: "bad_jsonrpc_version".into(),
            status_code: resp.status,
        });
        return resp;
    }
    let is_notification = !obj.contains_key("id");
    let id = obj.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        let resp = json_rpc_error(id, -32600, "Missing JSON-RPC method.");
        api.agent_access.record_audit(AgentAuditEntry {
            timestamp_unix_ms: now_ms,
            token_id: Some(principal.token_id),
            token_name: Some(principal.token_name),
            method: "POST".into(),
            target: "mcp:invalid_request".into(),
            outcome: "missing_method".into(),
            status_code: resp.status,
        });
        return resp;
    };
    if is_notification {
        api.agent_access.record_audit(AgentAuditEntry {
            timestamp_unix_ms: now_ms,
            token_id: Some(principal.token_id),
            token_name: Some(principal.token_name),
            method: "POST".into(),
            target: format!("mcp:{method}"),
            outcome: "notification_accepted".into(),
            status_code: 202,
        });
        return ApiResponse {
            status: 202,
            content_type: "application/json",
            attachment_name: None,
            headers: Vec::new(),
            body: Vec::new(),
        };
    }

    let params = obj.get("params").and_then(Value::as_object);

    let (response, outcome_target, outcome_label) = match method {
        "initialize" => {
            let result = json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "civiccast-lite",
                    "version": env!("CARGO_PKG_VERSION")
                }
            });
            (json_rpc_ok(id, result), "mcp:initialize".to_string(), "ok")
        }
        "ping" => {
            // Track liveness pings in memory only so 250 pings can never evict tool-read audit logs.
            api.agent_access.record_ping(now_ms);
            return json_rpc_ok(id, json!({}));
        }
        "tools/list" => {
            let tools = json!({
                "tools": [
                    {
                        "name": "station_health",
                        "description": "Read station database and orchestration readiness (requires 'read' scope).",
                        "inputSchema": { "type": "object", "properties": {} }
                    },
                    {
                        "name": "station_profile",
                        "description": "Read configured station profile metadata (requires 'read' scope).",
                        "inputSchema": { "type": "object", "properties": {} }
                    },
                    {
                        "name": "public_catalog",
                        "description": "List public catalog items (requires 'read' scope).",
                        "inputSchema": { "type": "object", "properties": {} }
                    },
                    {
                        "name": "list_channels",
                        "description": "List configured station channel summaries without sink credentials (requires 'read' scope).",
                        "inputSchema": { "type": "object", "properties": {} }
                    },
                    {
                        "name": "station_box_profile",
                        "description": "Read sanitized station readiness summary states without hardware inventory or operator identifiers (requires 'read' scope).",
                        "inputSchema": { "type": "object", "properties": {} }
                    },
                    {
                        "name": "list_self_test_schedules",
                        "description": "Read configured self-test schedules (requires 'schedule_read' scope).",
                        "inputSchema": { "type": "object", "properties": {} }
                    }
                ]
            });
            (json_rpc_ok(id, tools), "mcp:tools/list".to_string(), "ok")
        }
        "tools/call" => {
            let tool_name = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match required_scope_for_tool(tool_name) {
                None => (
                    json_rpc_ok(
                        id,
                        json!({
                            "content": [{ "type": "text", "text": format!("Unknown tool: {tool_name}") }],
                            "isError": true
                        }),
                    ),
                    format!("mcp:tool:{tool_name}"),
                    "unknown_tool",
                ),
                Some(needed_scope) if !principal.scopes.contains(needed_scope) => (
                    json_rpc_ok(
                        id,
                        json!({
                            "content": [{ "type": "text", "text": format!("Insufficient token scope: '{needed_scope}' required.") }],
                            "isError": true
                        }),
                    ),
                    format!("mcp:tool:{tool_name}"),
                    "forbidden_scope",
                ),
                Some(_) => {
                    let api_resp = match tool_name {
                        "station_health" => api.health(),
                        "station_profile" => api.route("GET", "/api/v1/station", None, None),
                        "public_catalog" => api.read_public_catalog("/api/v1/public/catalog", None),
                        "list_channels" => summarize_channels(api),
                        "station_box_profile" => summarize_box_profile(api),
                        "list_self_test_schedules" => api.list_self_test_schedules(),
                        _ => unreachable!(),
                    };
                    let text = String::from_utf8_lossy(&api_resp.body).into_owned();
                    let is_err = api_resp.status >= 400;
                    (
                        json_rpc_ok(
                            id,
                            json!({
                                "content": [{ "type": "text", "text": text }],
                                "isError": is_err
                            }),
                        ),
                        format!("mcp:tool:{tool_name}"),
                        if is_err { "tool_error" } else { "ok" },
                    )
                }
            }
        }
        _ => (
            json_rpc_error(id, -32601, &format!("Method not found: {method}")),
            format!("mcp:{method}"),
            "method_not_found",
        ),
    };

    api.agent_access.record_audit(AgentAuditEntry {
        timestamp_unix_ms: now_ms,
        token_id: Some(principal.token_id),
        token_name: Some(principal.token_name),
        method: "POST".into(),
        target: outcome_target,
        outcome: outcome_label.into(),
        status_code: response.status,
    });
    response
}

fn json_rpc_ok(id: Value, result: Value) -> ApiResponse {
    json_response(
        200,
        serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        }))
        .expect("serializing json-rpc ok cannot fail"),
    )
}

fn json_rpc_error(id: Value, code: i32, message: &str) -> ApiResponse {
    json_response(
        200,
        serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }))
        .expect("serializing json-rpc error cannot fail"),
    )
}
