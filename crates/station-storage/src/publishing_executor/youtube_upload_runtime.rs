use serde::Deserialize;
use serde_json::Value;
use std::io::Read;
use std::time::Duration;
use ureq::Agent;
use zeroize::Zeroizing;

const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const CHANNELS_URL: &str =
    "https://www.googleapis.com/youtube/v3/channels?part=id,snippet&mine=true";
const INITIATE_URL: &str =
    "https://www.googleapis.com/upload/youtube/v3/videos?uploadType=resumable&part=snippet,status";
const VIDEOS_URL_PREFIX: &str =
    "https://www.googleapis.com/youtube/v3/videos?part=snippet,status,processingDetails&id=";
const SESSION_PREFIX: &str = "https://www.googleapis.com/upload/youtube/v3/videos?";
const MAX_RESPONSE_BYTES: usize = 128 * 1024;
const CHUNK_ALIGN_BYTES: usize = 256 * 1024;

pub(crate) const UPLOAD_CHUNK_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadError {
    Auth,
    Retry,
    Expired,
    Ambiguous,
    Rejected,
    InvalidResponse,
}

impl std::fmt::Display for UploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            UploadError::Auth => "authentication failed",
            UploadError::Retry => "retryable upload failure",
            UploadError::Expired => "upload session expired",
            UploadError::Ambiguous => "upload result is ambiguous",
            UploadError::Rejected => "upload request rejected",
            UploadError::InvalidResponse => "invalid provider response",
        })
    }
}

impl std::error::Error for UploadError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UploadProgress {
    Incomplete { next_offset: u64 },
    Complete { video_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessingState {
    Processing,
    Missing,
    Ready,
    Rejected,
}

#[derive(Deserialize)]
struct TokenResponse<'a> {
    #[serde(borrow, default)]
    access_token: Option<&'a str>,
    #[serde(borrow, default)]
    refresh_token: Option<&'a str>,
}

pub(crate) struct UploadClient {
    agent: Agent,
    access_token: Zeroizing<String>,
}

impl UploadClient {
    pub(crate) fn refresh(
        client_id: &str,
        client_secret: &str,
        refresh_token: &str,
    ) -> Result<Self, UploadError> {
        let access_token = oauth_refresh(client_id, client_secret, refresh_token)?;
        Ok(Self {
            agent: make_agent(),
            access_token,
        })
    }

    pub(crate) fn channel_identity(&self) -> Result<(String, String), UploadError> {
        let bearer = bearer(self.access_token.as_str());
        let mut resp = self
            .agent
            .get(CHANNELS_URL)
            .header("Authorization", bearer.as_str())
            .call()
            .map_err(|_| UploadError::Retry)?;

        let code = resp.status().as_u16();
        if code == 200 {
            let body = read_body(&mut resp)?;
            parse_channel_identity(body.as_slice())
        } else {
            Err(api_error(code, &mut resp, false, false, false))
        }
    }

    pub(crate) fn initiate(
        &self,
        title: &str,
        description: &str,
        privacy_status: &str,
        made_for_kids: bool,
        total_bytes: u64,
    ) -> Result<Zeroizing<String>, UploadError> {
        if title.is_empty() || !valid_privacy(privacy_status) || total_bytes == 0 {
            return Err(UploadError::Rejected);
        }

        let json = serde_json::json!({
            "snippet": {
                "title": title,
                "description": description,
                "categoryId": "22"
            },
            "status": {
                "privacyStatus": privacy_status,
                "selfDeclaredMadeForKids": made_for_kids
            }
        });
        let body = serde_json::to_vec(&json).map_err(|_| UploadError::InvalidResponse)?;

        let bearer = bearer(self.access_token.as_str());
        let total_len = total_bytes.to_string();
        let mut resp = self
            .agent
            .post(INITIATE_URL)
            .header("Authorization", bearer.as_str())
            .header("Content-Type", "application/json")
            .header("X-Upload-Content-Length", total_len.as_str())
            .header("X-Upload-Content-Type", "application/octet-stream")
            .send(body.as_slice())
            .map_err(|_| UploadError::Retry)?;

        let code = resp.status().as_u16();
        match code {
            200 | 201 => {
                let value = resp
                    .headers()
                    .get("location")
                    .ok_or(UploadError::InvalidResponse)?;
                let value = value.to_str().map_err(|_| UploadError::InvalidResponse)?;
                if value.is_empty() {
                    return Err(UploadError::InvalidResponse);
                }
                let location = Zeroizing::new(value.to_owned());
                validate_session_url(location.as_str())?;
                Ok(location)
            }
            _ => Err(api_error(code, &mut resp, false, true, false)),
        }
    }

    pub(crate) fn probe(
        &self,
        session_url: &str,
        total_bytes: u64,
    ) -> Result<UploadProgress, UploadError> {
        if total_bytes == 0 {
            return Err(UploadError::InvalidResponse);
        }
        validate_session_url(session_url)?;

        let bearer = bearer(self.access_token.as_str());
        let content_range = format!("bytes */{}", total_bytes);
        let empty: &[u8] = &[];
        let mut resp = self
            .agent
            .put(session_url)
            .header("Authorization", bearer.as_str())
            .header("Content-Length", "0")
            .header("Content-Range", content_range.as_str())
            .send(empty)
            .map_err(|_| UploadError::Retry)?;

        let code = resp.status().as_u16();
        match code {
            308 => {
                let next_offset = resume_offset(&resp, total_bytes)?;
                Ok(UploadProgress::Incomplete { next_offset })
            }
            200 | 201 => {
                let body = read_body(&mut resp).map_err(|_| UploadError::Ambiguous)?;
                let video_id = parse_video_id(body.as_slice()).ok_or(UploadError::Ambiguous)?;
                Ok(UploadProgress::Complete { video_id })
            }
            _ => Err(api_error(code, &mut resp, true, false, false)),
        }
    }

    pub(crate) fn send_chunk(
        &self,
        session_url: &str,
        offset: u64,
        total_bytes: u64,
        data: &[u8],
    ) -> Result<UploadProgress, UploadError> {
        if total_bytes == 0 {
            return Err(UploadError::InvalidResponse);
        }
        validate_session_url(session_url)?;

        if data.is_empty() || data.len() > UPLOAD_CHUNK_BYTES {
            return Err(UploadError::InvalidResponse);
        }

        let len = data.len() as u64;
        let end_exclusive = offset
            .checked_add(len)
            .ok_or(UploadError::InvalidResponse)?;
        if end_exclusive > total_bytes {
            return Err(UploadError::InvalidResponse);
        }

        let is_final = end_exclusive == total_bytes;
        if !is_final && data.len() % CHUNK_ALIGN_BYTES != 0 {
            return Err(UploadError::InvalidResponse);
        }

        let end_inclusive = end_exclusive - 1;
        let content_range = format!("bytes {}-{}/{}", offset, end_inclusive, total_bytes);
        let content_length = data.len().to_string();
        let bearer = bearer(self.access_token.as_str());

        let mut resp = self
            .agent
            .put(session_url)
            .config()
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .header("Authorization", bearer.as_str())
            .header("Content-Length", content_length.as_str())
            .header("Content-Range", content_range.as_str())
            .header("Content-Type", "application/octet-stream")
            .send(data)
            .map_err(|_| {
                if is_final {
                    UploadError::Ambiguous
                } else {
                    UploadError::Retry
                }
            })?;

        let code = resp.status().as_u16();
        match code {
            308 => {
                if is_final {
                    return Err(UploadError::Ambiguous);
                }
                let acknowledged = resume_offset(&resp, total_bytes)?;
                if acknowledged < offset || acknowledged > end_exclusive {
                    return Err(UploadError::InvalidResponse);
                }
                Ok(UploadProgress::Incomplete {
                    next_offset: acknowledged,
                })
            }
            200 | 201 => {
                if !is_final {
                    return Err(UploadError::Ambiguous);
                }
                let body = read_body(&mut resp).map_err(|_| UploadError::Ambiguous)?;
                let video_id = parse_video_id(body.as_slice()).ok_or(UploadError::Ambiguous)?;
                Ok(UploadProgress::Complete { video_id })
            }
            _ => Err(api_error(code, &mut resp, true, false, is_final)),
        }
    }

    pub(crate) fn processing(
        &self,
        video_id: &str,
        expected_channel_id: &str,
        expected_privacy: &str,
    ) -> Result<ProcessingState, UploadError> {
        if !valid_video_id(video_id)
            || !valid_channel_id(expected_channel_id)
            || !valid_privacy(expected_privacy)
        {
            return Err(UploadError::InvalidResponse);
        }

        let url = format!("{}{}", VIDEOS_URL_PREFIX, video_id);
        let bearer = bearer(self.access_token.as_str());
        let mut resp = self
            .agent
            .get(url.as_str())
            .header("Authorization", bearer.as_str())
            .call()
            .map_err(|_| UploadError::Retry)?;

        let code = resp.status().as_u16();
        if code == 200 {
            let body = read_body(&mut resp)?;
            parse_processing(
                body.as_slice(),
                video_id,
                expected_channel_id,
                expected_privacy,
            )
        } else {
            Err(api_error(code, &mut resp, false, false, false))
        }
    }
}

pub(crate) fn exchange_code(
    client_id: &str,
    client_secret: &str,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<Zeroizing<String>, UploadError> {
    let mut fields = vec![
        ("client_id", client_id),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", code_verifier),
        ("grant_type", "authorization_code"),
    ];
    if !client_secret.is_empty() {
        fields.push(("client_secret", client_secret));
    }
    let body = oauth_post(&fields)?;

    let token: TokenResponse<'_> =
        serde_json::from_slice(body.as_slice()).map_err(|_| UploadError::InvalidResponse)?;
    let refresh_token = token
        .refresh_token
        .filter(|v| valid_oauth_token(v))
        .ok_or(UploadError::InvalidResponse)?;

    Ok(Zeroizing::new(refresh_token.to_owned()))
}

fn oauth_refresh(
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
) -> Result<Zeroizing<String>, UploadError> {
    let mut fields = vec![
        ("client_id", client_id),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
    ];
    if !client_secret.is_empty() {
        fields.push(("client_secret", client_secret));
    }
    let body = oauth_post(&fields)?;

    let token: TokenResponse<'_> =
        serde_json::from_slice(body.as_slice()).map_err(|_| UploadError::InvalidResponse)?;
    let access_token = token
        .access_token
        .filter(|v| valid_oauth_token(v))
        .ok_or(UploadError::InvalidResponse)?;

    Ok(Zeroizing::new(access_token.to_owned()))
}

fn oauth_post(fields: &[(&str, &str)]) -> Result<Zeroizing<Vec<u8>>, UploadError> {
    let agent = make_agent();
    let form = form_encode(fields);
    let mut resp = agent
        .post(TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .send(form.as_bytes())
        .map_err(|_| UploadError::Retry)?;

    match resp.status().as_u16() {
        200 => read_body(&mut resp),
        400 | 401 | 403 => {
            let _ = read_body(&mut resp);
            Err(UploadError::Auth)
        }
        429 => Err(UploadError::Retry),
        500..=599 => Err(UploadError::Retry),
        _ => Err(UploadError::InvalidResponse),
    }
}

fn make_agent() -> Agent {
    Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(45)))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build()
        .into()
}

fn bearer(token: &str) -> Zeroizing<String> {
    Zeroizing::new(format!("Bearer {}", token))
}

fn read_body(
    resp: &mut ureq::http::Response<ureq::Body>,
) -> Result<Zeroizing<Vec<u8>>, UploadError> {
    let mut buf = Zeroizing::new(Vec::new());
    let mut reader = resp
        .body_mut()
        .as_reader()
        .take((MAX_RESPONSE_BYTES as u64) + 1);

    reader
        .read_to_end(&mut *buf)
        .map_err(|_| UploadError::InvalidResponse)?;

    if buf.len() > MAX_RESPONSE_BYTES {
        return Err(UploadError::InvalidResponse);
    }

    Ok(buf)
}

fn api_error(
    status: u16,
    resp: &mut ureq::http::Response<ureq::Body>,
    expired: bool,
    rejected_400: bool,
    final_chunk: bool,
) -> UploadError {
    let body = if status == 403 {
        read_body(resp).ok()
    } else {
        None
    };
    let body = body.as_ref().map(|b| b.as_slice());
    map_api_error(status, body, expired, rejected_400, final_chunk)
}

fn map_api_error(
    status: u16,
    body: Option<&[u8]>,
    expired: bool,
    rejected_400: bool,
    final_chunk: bool,
) -> UploadError {
    match status {
        400 if rejected_400 => UploadError::Rejected,
        401 => UploadError::Auth,
        403 => google_403(body),
        404 | 410 if expired => UploadError::Expired,
        429 => UploadError::Retry,
        500..=599 => {
            if final_chunk {
                UploadError::Ambiguous
            } else {
                UploadError::Retry
            }
        }
        _ => UploadError::InvalidResponse,
    }
}

fn google_403(body: Option<&[u8]>) -> UploadError {
    let Some(body) = body else {
        return UploadError::Auth;
    };
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return UploadError::Auth;
    };
    let reason = value
        .get("error")
        .and_then(|e| e.get("errors"))
        .and_then(|e| e.as_array())
        .and_then(|a| a.first())
        .and_then(|e| e.get("reason"))
        .and_then(|r| r.as_str());
    match reason {
        Some("quotaExceeded" | "rateLimitExceeded" | "userRateLimitExceeded") => UploadError::Retry,
        Some("uploadLimitExceeded") => UploadError::Rejected,
        _ => UploadError::Auth,
    }
}

fn parse_channel_identity(body: &[u8]) -> Result<(String, String), UploadError> {
    #[derive(Deserialize)]
    struct Root {
        items: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        id: String,
        snippet: Snippet,
    }
    #[derive(Deserialize)]
    struct Snippet {
        title: String,
    }

    let root: Root = serde_json::from_slice(body).map_err(|_| UploadError::InvalidResponse)?;
    if root.items.len() != 1 {
        return Err(UploadError::InvalidResponse);
    }
    let item = root
        .items
        .into_iter()
        .next()
        .ok_or(UploadError::InvalidResponse)?;
    if !valid_channel_id(&item.id) || item.snippet.title.is_empty() {
        return Err(UploadError::InvalidResponse);
    }
    Ok((item.id, item.snippet.title))
}

fn parse_video_id(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let id = value.get("id")?.as_str()?;
    if valid_video_id(id) {
        Some(id.to_owned())
    } else {
        None
    }
}

fn parse_processing(
    body: &[u8],
    video_id: &str,
    expected_channel_id: &str,
    expected_privacy: &str,
) -> Result<ProcessingState, UploadError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| UploadError::InvalidResponse)?;
    let items = value
        .get("items")
        .and_then(|v| v.as_array())
        .ok_or(UploadError::InvalidResponse)?;

    if items.is_empty() {
        return Ok(ProcessingState::Missing);
    }
    if items.len() != 1 {
        return Err(UploadError::InvalidResponse);
    }

    let item = &items[0];
    let id = item
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or(UploadError::InvalidResponse)?;
    if id != video_id {
        return Err(UploadError::InvalidResponse);
    }

    let snippet = item
        .get("snippet")
        .and_then(|v| v.as_object())
        .ok_or(UploadError::InvalidResponse)?;
    let channel_id = snippet
        .get("channelId")
        .and_then(|v| v.as_str())
        .ok_or(UploadError::InvalidResponse)?;
    if channel_id != expected_channel_id {
        return Err(UploadError::InvalidResponse);
    }

    let status = item
        .get("status")
        .and_then(|v| v.as_object())
        .ok_or(UploadError::InvalidResponse)?;
    let privacy_status = status
        .get("privacyStatus")
        .and_then(|v| v.as_str())
        .ok_or(UploadError::InvalidResponse)?;
    if privacy_status != expected_privacy {
        return Err(UploadError::InvalidResponse);
    }

    let upload_status = status.get("uploadStatus").and_then(|v| v.as_str());
    let processing_status = item
        .get("processingDetails")
        .and_then(|v| v.as_object())
        .and_then(|v| v.get("processingStatus"))
        .and_then(|v| v.as_str());

    if upload_status == Some("processed") {
        return Ok(ProcessingState::Ready);
    }

    if matches!(upload_status, Some("failed" | "rejected" | "deleted"))
        || matches!(processing_status, Some("failed" | "rejected"))
    {
        return Ok(ProcessingState::Rejected);
    }

    if processing_status == Some("succeeded") {
        return Ok(ProcessingState::Ready);
    }

    Ok(ProcessingState::Processing)
}

fn resume_offset(
    resp: &ureq::http::Response<ureq::Body>,
    total_bytes: u64,
) -> Result<u64, UploadError> {
    let mut ranges = resp.headers().get_all("range").iter();
    let first = ranges.next();
    if ranges.next().is_some() {
        return Err(UploadError::InvalidResponse);
    }

    match first {
        None => Ok(0),
        Some(value) => {
            let value = value.to_str().map_err(|_| UploadError::InvalidResponse)?;
            parse_resume_range(Some(value), total_bytes)
        }
    }
}

fn parse_resume_range(range: Option<&str>, total_bytes: u64) -> Result<u64, UploadError> {
    if total_bytes == 0 {
        return Err(UploadError::InvalidResponse);
    }

    let Some(range) = range else {
        return Ok(0);
    };

    let range = range.trim();
    let spec = range
        .strip_prefix("bytes=")
        .ok_or(UploadError::InvalidResponse)?;
    let (start, end) = spec.split_once('-').ok_or(UploadError::InvalidResponse)?;

    if start.is_empty() || end.is_empty() {
        return Err(UploadError::InvalidResponse);
    }

    let start = parse_u64_decimal(start)?;
    let end = parse_u64_decimal(end)?;

    if start != 0 || end >= total_bytes {
        return Err(UploadError::InvalidResponse);
    }

    Ok(end + 1)
}

fn parse_u64_decimal(s: &str) -> Result<u64, UploadError> {
    if s.is_empty() || !s.as_bytes().iter().all(|b| b.is_ascii_digit()) {
        return Err(UploadError::InvalidResponse);
    }

    s.parse::<u64>().map_err(|_| UploadError::InvalidResponse)
}

fn validate_session_url(session_url: &str) -> Result<(), UploadError> {
    if session_url.len() > 8192
        || !session_url.is_ascii()
        || session_url.contains('\r')
        || session_url.contains('\n')
    {
        return Err(UploadError::InvalidResponse);
    }

    let rest = session_url
        .strip_prefix(SESSION_PREFIX)
        .ok_or(UploadError::InvalidResponse)?;

    if rest.is_empty()
        || rest.contains('#')
        || rest.contains('/')
        || rest.contains('?')
        || rest.contains('@')
        || rest.contains(':')
    {
        return Err(UploadError::InvalidResponse);
    }

    let mut upload_id_seen = false;
    let mut upload_type_seen = false;
    let mut part_seen = false;
    let mut upload_protocol_seen = false;

    for pair in rest.split('&') {
        if pair.is_empty() {
            return Err(UploadError::InvalidResponse);
        }

        let (key, value) = pair.split_once('=').ok_or(UploadError::InvalidResponse)?;

        match key {
            "upload_id" => {
                if upload_id_seen || !valid_opaque_upload_id(value) {
                    return Err(UploadError::InvalidResponse);
                }
                upload_id_seen = true;
            }
            "uploadType" => {
                if upload_type_seen || value != "resumable" {
                    return Err(UploadError::InvalidResponse);
                }
                upload_type_seen = true;
            }
            "part" => {
                if part_seen || !valid_part_value(value) {
                    return Err(UploadError::InvalidResponse);
                }
                part_seen = true;
            }
            "upload_protocol" => {
                if upload_protocol_seen || value != "resumable" {
                    return Err(UploadError::InvalidResponse);
                }
                upload_protocol_seen = true;
            }
            _ => return Err(UploadError::InvalidResponse),
        }
    }

    if !upload_id_seen {
        return Err(UploadError::InvalidResponse);
    }

    Ok(())
}

fn valid_opaque_upload_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 4096 {
        return false;
    }

    let bytes = value.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'=' | b'+') {
            i += 1;
            continue;
        }
        if b == b'%' {
            if i + 2 < bytes.len() && is_hex(bytes[i + 1]) && is_hex(bytes[i + 2]) {
                i += 3;
                continue;
            }
            return false;
        }
        return false;
    }
    true
}

fn valid_part_value(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }

    let bytes = value.as_bytes();
    let mut i = 0usize;
    let mut has_alpha = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphabetic() {
            has_alpha = true;
            i += 1;
            continue;
        }
        if b == b',' {
            i += 1;
            continue;
        }
        if b == b'%' {
            if i + 2 < bytes.len() && bytes[i + 1] == b'2' && matches!(bytes[i + 2], b'C' | b'c') {
                i += 3;
                continue;
            }
            return false;
        }
        return false;
    }
    has_alpha
}

fn valid_oauth_token(value: &str) -> bool {
    !value.is_empty()
        && value.as_bytes().iter().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=')
        })
}

fn is_hex(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

fn valid_channel_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    value.is_ascii()
        && bytes.len() == 24
        && bytes[0] == b'U'
        && bytes[1] == b'C'
        && bytes[2..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

fn valid_video_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    value.is_ascii()
        && bytes.len() == 11
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

fn valid_privacy(value: &str) -> bool {
    matches!(value, "public" | "private" | "unlisted")
}

fn form_encode(pairs: &[(&str, &str)]) -> Zeroizing<String> {
    let mut out = String::new();
    for (index, (key, value)) in pairs.iter().enumerate() {
        if index > 0 {
            out.push('&');
        }
        percent_encode_into(key, &mut out);
        out.push('=');
        percent_encode_into(value, &mut out);
    }
    Zeroizing::new(out)
}

fn percent_encode_into(value: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    for &b in value.as_bytes() {
        if is_unreserved(b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

#[cfg(test)]
mod fixture_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_url_security() {
        let base = "https://www.googleapis.com/upload/youtube/v3/videos?";
        let official = format!(
            "{}uploadType=resumable&upload_id=abc_123-XYZ&part=snippet,status,contentDetails",
            base
        );
        assert!(validate_session_url(&official).is_ok());

        let minimal = format!("{}upload_id=abc_123-XYZ", base);
        assert!(validate_session_url(&minimal).is_ok());

        let protocol_only = format!("{}upload_id=abc&upload_protocol=resumable", base);
        assert!(validate_session_url(&protocol_only).is_ok());

        let protocol = format!(
            "{}upload_id=abc&uploadType=resumable&part=snippet,status&upload_protocol=resumable",
            base
        );
        assert!(validate_session_url(&protocol).is_ok());

        assert!(validate_session_url(&format!(
            "https://evil.googleapis.com/upload/youtube/v3/videos?upload_id=abc&uploadType=resumable&part=snippet"
        ))
        .is_err());
        assert!(validate_session_url(&format!(
            "http://www.googleapis.com/upload/youtube/v3/videos?upload_id=abc&uploadType=resumable&part=snippet"
        ))
        .is_err());
        assert!(validate_session_url(&format!(
            "https://www.googleapis.com/upload/youtube/v3/video?upload_id=abc&uploadType=resumable&part=snippet"
        ))
        .is_err());
        assert!(
            validate_session_url(&format!(
                "{}upload_id=abc&uploadType=resumable&part=snippet&evil=1",
                base
            ))
            .is_err()
        );
        assert!(
            validate_session_url(&format!(
                "{}upload_id=abc&upload_id=def&uploadType=resumable&part=snippet",
                base
            ))
            .is_err()
        );
        assert!(
            validate_session_url(&format!(
                "{}upload_id=abc&uploadType=resumable&uploadType=resumable&part=snippet",
                base
            ))
            .is_err()
        );
        assert!(
            validate_session_url(&format!(
                "{}upload_id=abc&uploadType=resumable&part=snippet&upload_protocol=multipart",
                base
            ))
            .is_err()
        );
        assert!(validate_session_url(&format!(
            "{}upload_id=abc&uploadType=resumable&part=snippet&upload_protocol=resumable&upload_protocol=resumable",
            base
        ))
        .is_err());
    }

    #[test]
    fn range_progression() {
        assert_eq!(parse_resume_range(None, 1000).unwrap(), 0);
        assert_eq!(parse_resume_range(Some("bytes=0-999"), 1000).unwrap(), 1000);
        assert!(parse_resume_range(Some("bytes=0-1000"), 1000).is_err());
        assert!(parse_resume_range(Some("bytes=1-999"), 1000).is_err());
        assert!(parse_resume_range(Some("bytes=0-18446744073709551615"), u64::MAX).is_err());
        assert!(parse_resume_range(None, 0).is_err());
    }
}
