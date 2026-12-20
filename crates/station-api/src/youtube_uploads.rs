use super::{
    Api, ApiResponse, HttpRequest, error_response, is_publishing_reader, json_response, parse_body,
    parse_http_request, publishing_reader_required, security_headers, static_response,
    system_time_millis, write_response,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use station_auth::{
    OperatorAccount, OperatorRole, SecretDigest, SecretToken, digest_secret, generate_secret_token,
};
use station_storage::{
    OperatorSessionAuthority, StationStore, YouTubeUploadPreferences,
    authorize_youtube_upload_connection,
};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use url::form_urlencoded;
use zeroize::Zeroizing;

const CONNECTION_PATH: &str = "/api/v1/youtube-uploads/connection";
const JOBS_PATH: &str = "/api/v1/youtube-uploads/jobs";
const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const CALLBACK_POLL: Duration = Duration::from_millis(50);
const CALLBACK_READ_DEADLINE: Duration = Duration::from_secs(2);
const CALLBACK_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

static YOUTUBE_OPERATION_ACTIVE: AtomicBool = AtomicBool::new(false);

struct ActiveGuard;

impl ActiveGuard {
    fn acquire() -> Option<Self> {
        YOUTUBE_OPERATION_ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        YOUTUBE_OPERATION_ACTIVE.store(false, Ordering::Release);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartBody {
    client_id: String,
    client_secret: String,
    expected_channel_id: String,
}

enum CallbackAction {
    Continue,
    Denied,
    Exchange(Zeroizing<String>),
}

pub(super) fn is_route(path: &str) -> bool {
    let (clean, _) = split_path_query(path);
    clean == CONNECTION_PATH
        || clean == JOBS_PATH
        || clean
            .strip_prefix(JOBS_PATH)
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some()
}

pub(super) fn route(
    api: &Api,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    actor: Option<&OperatorAccount>,
) -> ApiResponse {
    let (clean_path, query) = split_path_query(path);

    if clean_path == CONNECTION_PATH {
        return match method {
            "GET" => {
                if !is_publishing_reader(actor) {
                    return publishing_reader_required();
                }
                match api.storage.get_youtube_upload_connection() {
                    Ok(connection) => serialized_response(200, &connection),
                    Err(err) => storage_error(err),
                }
            }
            "DELETE" => {
                if !actor.is_some_and(is_admin) {
                    return error_response(403, "admin_required", "Administrator required");
                }
                let _guard = match ActiveGuard::acquire() {
                    Some(guard) => guard,
                    None => {
                        return error_response(
                            409,
                            "operation_in_progress",
                            "Another YouTube operation is in progress",
                        );
                    }
                };
                match api.storage.clear_youtube_upload_connection() {
                    Ok(()) => static_response(204, "application/json", &[]),
                    Err(err) => storage_error(err),
                }
            }
            _ => method_not_allowed(),
        };
    }

    if clean_path == JOBS_PATH {
        return match method {
            "GET" => {
                if !is_publishing_reader(actor) {
                    return publishing_reader_required();
                }
                let asset_id = match query_single(query, "asset_id") {
                    Ok(value) => value,
                    Err(()) => return error_response(400, "invalid_request", "Invalid request"),
                };
                let channel_id = match query_single(query, "channel_id") {
                    Ok(value) => value,
                    Err(()) => return error_response(400, "invalid_request", "Invalid request"),
                };
                let exclude_channel_id = match query_single(query, "exclude_channel_id") {
                    Ok(value) => value,
                    Err(()) => return error_response(400, "invalid_request", "Invalid request"),
                };
                if asset_id.as_deref().is_some_and(|id| !valid_id(id))
                    || channel_id.as_deref().is_some_and(|id| !valid_id(id))
                    || exclude_channel_id
                        .as_deref()
                        .is_some_and(|id| !valid_id(id))
                    || (channel_id.is_some() && asset_id.is_none())
                    || (exclude_channel_id.is_some() && asset_id.is_none())
                    || (channel_id.is_some() && exclude_channel_id.is_some())
                {
                    return error_response(400, "invalid_request", "Invalid request");
                }
                let result = match (
                    asset_id.as_deref(),
                    channel_id.as_deref(),
                    exclude_channel_id.as_deref(),
                ) {
                    (Some(asset), Some(channel), None) => {
                        api.storage.get_youtube_upload_for_channel(asset, channel)
                    }
                    (Some(asset), None, Some(excluded)) => api
                        .storage
                        .get_latest_youtube_upload_excluding_channel(asset, excluded),
                    (asset, None, None) => api
                        .storage
                        .list_youtube_uploads(asset)
                        .map(|jobs| jobs.into_iter().next()),
                    _ => {
                        return error_response(400, "invalid_request", "Invalid request");
                    }
                };
                match result {
                    Ok(job) => serialized_response(200, &job),
                    Err(err) => storage_error(err),
                }
            }
            "POST" => {
                if !is_publishing_reader(actor) {
                    return publishing_reader_required();
                }
                let request: YouTubeUploadPreferences =
                    match parse_body::<YouTubeUploadPreferences>(body) {
                        Some(request) => request,
                        None => {
                            return error_response(
                                400,
                                "invalid_json",
                                "The YouTube upload request is invalid.",
                            );
                        }
                    };
                if !valid_id(&request.asset_id) {
                    return error_response(400, "invalid_request", "Invalid request");
                }
                match api.storage.enqueue_youtube_upload(&request) {
                    Ok(job) => serialized_response(202, &job),
                    Err(err) => storage_error(err),
                }
            }
            _ => method_not_allowed(),
        };
    }

    if let Some(rest) = clean_path
        .strip_prefix(JOBS_PATH)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        if let Some((id, action)) = rest.split_once('/') {
            if action != "recheck" {
                return error_response(404, "not_found", "Not found");
            }
            if method != "POST" {
                return method_not_allowed();
            }
            if !is_publishing_reader(actor) {
                return publishing_reader_required();
            }
            if !valid_id(id) {
                return error_response(400, "invalid_request", "Invalid request");
            }
            return match api.storage.recheck_youtube_upload(id) {
                Ok(job) => serialized_response(200, &job),
                Err(err) => storage_error(err),
            };
        }
        if method != "GET" {
            return method_not_allowed();
        }
        if !is_publishing_reader(actor) {
            return publishing_reader_required();
        }
        if !valid_id(rest) {
            return error_response(400, "invalid_request", "Invalid request");
        }
        return match api.storage.get_youtube_upload(rest) {
            Ok(Some(job)) => serialized_response(200, &job),
            Ok(None) => error_response(404, "not_found", "Not found"),
            Err(err) => storage_error(err),
        };
    }

    error_response(404, "not_found", "Not found")
}

pub(super) fn start(
    api: &Api,
    body: Option<&[u8]>,
    authority: &OperatorSessionAuthority,
) -> ApiResponse {
    if !is_admin(&authority.account) {
        return error_response(403, "admin_required", "Administrator required");
    }

    let guard = match ActiveGuard::acquire() {
        Some(guard) => guard,
        None => {
            return error_response(
                409,
                "operation_in_progress",
                "Another YouTube operation is in progress",
            );
        }
    };

    let Some(StartBody {
        client_id,
        client_secret,
        expected_channel_id,
    }) = parse_body(body)
    else {
        return error_response(
            400,
            "invalid_json",
            "The YouTube upload request is invalid.",
        );
    };
    let client_secret = Zeroizing::new(client_secret);

    if !valid_client_id(&client_id)
        || !valid_client_secret(&client_secret)
        || !valid_channel_id(&expected_channel_id)
    {
        return error_response(400, "invalid_request", "Invalid request");
    }

    let session_digest = authority.session.session_digest();
    let csrf_digest = authority.session.csrf_digest();
    let boot_id = authority.session.boot_id();

    if !revalidate_admin_storage(&api.storage, &session_digest, &csrf_digest, &boot_id) {
        return error_response(401, "session_expired", "Session expired");
    }

    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(listener) => listener,
        Err(_) => return error_response(500, "internal_error", "Internal server error"),
    };
    if listener.set_nonblocking(true).is_err() {
        return error_response(500, "internal_error", "Internal server error");
    }
    let port = match listener.local_addr() {
        Ok(address) => address.port(),
        Err(_) => return error_response(500, "internal_error", "Internal server error"),
    };
    let redirect_uri = format!("http://127.0.0.1:{port}/");

    let (Ok(state), Ok(verifier)) = (generate_secret_token(), generate_secret_token()) else {
        return error_response(
            500,
            "internal_error",
            "The station could not start secure authorization.",
        );
    };
    let expected_state_digest = digest_secret(&state);
    let verifier = Zeroizing::new(verifier.expose_secret().to_owned());

    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));

    let mut serializer = form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("client_id", &client_id);
    serializer.append_pair("redirect_uri", &redirect_uri);
    serializer.append_pair("response_type", "code");
    serializer.append_pair(
        "scope",
        "https://www.googleapis.com/auth/youtube.upload https://www.googleapis.com/auth/youtube.readonly",
    );
    serializer.append_pair("access_type", "offline");
    serializer.append_pair("prompt", "consent select_account");
    serializer.append_pair("code_challenge", &challenge);
    serializer.append_pair("code_challenge_method", "S256");
    serializer.append_pair("state", state.expose_secret());
    let authorization_url = format!("{}?{}", GOOGLE_AUTH_URL, serializer.finish());

    let database_path = api.database_path.clone();

    let spawn = thread::Builder::new()
        .name("youtube-upload-start".to_string())
        .spawn(move || {
            let _guard = guard;
            let deadline = Instant::now() + CALLBACK_TIMEOUT;

            loop {
                if Instant::now() >= deadline {
                    return;
                }

                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let raw = match read_callback_request(&mut stream) {
                            Some(raw) => raw,
                            None => {
                                respond_html(
                                    &mut stream,
                                    400,
                                    "Invalid callback request. Return to the console.",
                                );
                                continue;
                            }
                        };
                        let request = match parse_http_request(raw.as_slice()) {
                            Ok(request) => request,
                            Err(_) => {
                                respond_html(
                                    &mut stream,
                                    400,
                                    "Invalid callback request. Return to the console.",
                                );
                                continue;
                            }
                        };

                        match callback_action(&request, port, &expected_state_digest) {
                            CallbackAction::Continue => {
                                respond_html(
                                    &mut stream,
                                    400,
                                    "Invalid callback request. Return to the console.",
                                );
                            }
                            CallbackAction::Denied => {
                                respond_html(
                                    &mut stream,
                                    403,
                                    "Authorization was denied. Return to the console to try again.",
                                );
                                return;
                            }
                            CallbackAction::Exchange(code) => {
                                drop(listener);
                                let Ok(storage) = StationStore::open(&database_path) else {
                                    respond_html(&mut stream, 503, "The station database is unavailable. Return to the console and try again.");
                                    return;
                                };
                                exchange_and_respond(
                                    &storage,
                                    &client_id,
                                    &client_secret,
                                    &code,
                                    &redirect_uri,
                                    &verifier,
                                    &expected_channel_id,
                                    &session_digest,
                                    &csrf_digest,
                                    &boot_id,
                                    stream,
                                );
                                return;
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(CALLBACK_POLL);
                    }
                    Err(_) => return,
                }
            }
        });

    if spawn.is_err() {
        return error_response(500, "internal_error", "Internal server error");
    }

    serialized_response(
        200,
        &serde_json::json!({ "authorization_url": authorization_url }),
    )
}

fn serialized_response(status: u16, value: &impl serde::Serialize) -> ApiResponse {
    match serde_json::to_vec(value) {
        Ok(body) => json_response(status, body),
        Err(_) => error_response(
            500,
            "internal_error",
            "The station could not encode the YouTube upload response.",
        ),
    }
}

fn callback_action(
    request: &HttpRequest<'_>,
    port: u16,
    expected_state_digest: &SecretDigest,
) -> CallbackAction {
    if request.method != "GET" || !request.body.is_empty() {
        return CallbackAction::Continue;
    }

    let Some(query) = request.path.strip_prefix("/?") else {
        return CallbackAction::Continue;
    };

    let expected_host = format!("127.0.0.1:{port}");
    if !matches!(request.unique_header("host"), Ok(Some(host)) if host == expected_host) {
        return CallbackAction::Continue;
    }

    if query.contains('#') {
        return CallbackAction::Continue;
    }

    let mut states = Vec::new();
    let mut codes = Vec::new();
    let mut errors = Vec::new();

    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "state" => states.push(value.into_owned()),
            "code" => codes.push(Zeroizing::new(value.into_owned())),
            "error" => errors.push(value.into_owned()),
            _ => {}
        }
    }

    if states.len() != 1 || codes.len() > 1 || errors.len() > 1 {
        return CallbackAction::Continue;
    }
    if !codes.is_empty() && !errors.is_empty() {
        return CallbackAction::Continue;
    }

    let received_token = match SecretToken::try_from(states[0].as_str()) {
        Ok(token) => token,
        Err(_) => return CallbackAction::Continue,
    };
    let received_digest = digest_secret(&received_token);
    if received_digest != *expected_state_digest {
        return CallbackAction::Continue;
    }

    if errors.len() == 1 {
        return CallbackAction::Denied;
    }

    if codes.len() == 1 {
        let code = codes.remove(0);
        if code.is_empty() || code.len() > 4096 || !code.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return CallbackAction::Continue;
        }
        return CallbackAction::Exchange(code);
    }

    CallbackAction::Continue
}

fn exchange_and_respond(
    storage: &StationStore,
    client_id: &str,
    client_secret: &Zeroizing<String>,
    code: &Zeroizing<String>,
    redirect_uri: &str,
    verifier: &Zeroizing<String>,
    expected_channel_id: &str,
    session_digest: &SecretDigest,
    csrf_digest: &SecretDigest,
    boot_id: &SecretDigest,
    mut stream: TcpStream,
) {
    if !revalidate_admin_storage(storage, session_digest, csrf_digest, boot_id) {
        respond_html(
            &mut stream,
            401,
            "Your session expired. Return to the console and sign in again.",
        );
        return;
    }

    let result = authorize_youtube_upload_connection(
        client_id,
        client_secret.as_str(),
        code.as_str(),
        redirect_uri,
        verifier.as_str(),
    );

    let (connection, credential) = match result {
        Ok(value) => value,
        Err(_) => {
            respond_html(
                &mut stream,
                503,
                "Could not connect YouTube upload. Return to the console and try again.",
            );
            return;
        }
    };

    if !revalidate_admin_storage(storage, session_digest, csrf_digest, boot_id) {
        respond_html(
            &mut stream,
            401,
            "Your session expired. Return to the console and sign in again.",
        );
        return;
    }

    if connection.channel_id.as_str() != expected_channel_id {
        respond_html(
            &mut stream,
            409,
            "The authorized channel did not match the expected channel. Return to the console.",
        );
        return;
    }

    if storage
        .save_youtube_upload_connection(&connection, &credential)
        .is_err()
    {
        respond_html(
            &mut stream,
            503,
            "Could not connect YouTube upload. Return to the console and try again.",
        );
        return;
    }

    respond_html(
        &mut stream,
        200,
        "YouTube upload connected. You may return to the CivicCast Lite console.",
    );
}

fn revalidate_admin_storage(
    storage: &StationStore,
    session_digest: &SecretDigest,
    csrf_digest: &SecretDigest,
    boot_id: &SecretDigest,
) -> bool {
    let now = match system_time_millis() {
        Ok(now) => now,
        Err(_) => return false,
    };
    match storage.validate_operator_session(session_digest, csrf_digest, now, boot_id) {
        Ok(Some(authority)) => is_admin(&authority.account),
        _ => false,
    }
}

fn read_callback_request(stream: &mut TcpStream) -> Option<Zeroizing<Vec<u8>>> {
    // Windows can inherit the listener's nonblocking mode on accepted sockets.
    stream.set_nonblocking(false).ok()?;
    let deadline = Instant::now() + CALLBACK_READ_DEADLINE;
    let mut buffer = Zeroizing::new(Vec::new());
    let mut chunk = Zeroizing::new([0u8; 1024]);

    loop {
        if buffer.len() >= 8192 {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let timeout = remaining.min(CALLBACK_READ_DEADLINE);
        stream.set_read_timeout(Some(timeout)).ok()?;

        let read_len = chunk.len().min(8192 - buffer.len());
        match stream.read(&mut chunk[..read_len]) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                break;
            }
            Err(_) => return None,
        }
    }

    if buffer.len() > 8192 {
        return None;
    }
    Some(buffer)
}

fn respond_html(stream: &mut TcpStream, status: u16, message: &str) {
    let _ = stream.set_write_timeout(Some(CALLBACK_WRITE_TIMEOUT));
    let body = html_page(message);
    let response = security_headers(static_response(
        status,
        "text/html; charset=utf-8",
        body.as_bytes(),
    ));
    let _ = write_response(stream, response);
    let _ = stream.flush();
}

fn html_page(message: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>CivicCast Lite YouTube Upload</title></head><body><main><h1>CivicCast Lite YouTube Upload</h1><p>{message}</p></main></body></html>"
    )
}

fn storage_error(err: String) -> ApiResponse {
    match err.as_str() {
        "youtube_not_connected" => error_response(
            409,
            "youtube_not_connected",
            "YouTube upload is not connected",
        ),
        "invalid_upload" => error_response(422, "invalid_upload", "Invalid upload"),
        "asset_unavailable" => error_response(422, "asset_unavailable", "Asset unavailable"),
        "connection_changed" => error_response(409, "connection_changed", "Connection changed"),
        "upload_not_found" => error_response(404, "not_found", "Not found"),
        "processing_recheck_unavailable" => error_response(
            409,
            "processing_recheck_unavailable",
            "Only a review-state upload with a known video for the connected destination can be checked again.",
        ),
        _ => error_response(500, "internal_error", "Internal server error"),
    }
}

fn method_not_allowed() -> ApiResponse {
    error_response(405, "method_not_allowed", "Method not allowed")
}

fn is_admin(account: &OperatorAccount) -> bool {
    account.enabled() && account.roles().contains(&OperatorRole::SetupAdmin)
}

fn split_path_query(path: &str) -> (&str, Option<&str>) {
    match path.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (path, None),
    }
}

fn query_single(query: Option<&str>, key: &str) -> Result<Option<String>, ()> {
    let Some(query) = query else {
        return Ok(None);
    };
    let mut values = Vec::new();
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        if name == key {
            values.push(value.into_owned());
        }
    }
    if values.len() > 1 {
        return Err(());
    }
    Ok(values.pop())
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

fn valid_client_id(value: &str) -> bool {
    if value.len() > 256 || !value.is_ascii() {
        return false;
    }
    let Some(prefix) = value.strip_suffix(".apps.googleusercontent.com") else {
        return false;
    };
    !prefix.is_empty()
        && prefix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn valid_client_secret(value: &str) -> bool {
    !value.is_empty() && value.len() <= 512 && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn valid_channel_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 24
        && bytes.starts_with(b"UC")
        && bytes[2..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(test)]
mod fixture_tests;

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    fn action(host: &str, query: &str) -> CallbackAction {
        let raw = format!("GET /?{query} HTTP/1.1\r\nHost: {host}\r\n\r\n");
        let request = parse_http_request(raw.as_bytes()).expect("callback request parses");
        let token = SecretToken::try_from(STATE).expect("test token is canonical");
        callback_action(&request, 12345, &digest_secret(&token))
    }

    #[test]
    fn accepts_only_the_expected_loopback_host_and_state() {
        let valid = format!("state={STATE}&code=test-code");
        assert!(matches!(
            action("127.0.0.1:12345", &valid),
            CallbackAction::Exchange(code) if code.as_str() == "test-code"
        ));
        assert!(matches!(
            action("localhost:12345", &valid),
            CallbackAction::Continue
        ));
        assert!(matches!(
            action("127.0.0.1:12345", "state=wrong&code=test-code"),
            CallbackAction::Continue
        ));
        assert!(matches!(
            action("127.0.0.1:12345", &format!("{valid}&state={STATE}")),
            CallbackAction::Continue
        ));
        assert!(matches!(
            action("127.0.0.1:12345", &format!("{valid}&code=test-code")),
            CallbackAction::Continue
        ));
    }
}
