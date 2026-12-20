use std::collections::BTreeSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use station_auth::{
    AccountId, CredentialVersion, OperatorAccount, OperatorDisplayName, OperatorRole,
    OperatorUsername, PasswordPhc,
};
use station_storage::{YouTubeUploadConnection, YouTubeUploadCredential, YouTubeUploadPreferences};

use super::route;
use crate::{Api, ApiResponse};

const ASSET_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TEST_PASSWORD_PHC: &str = "$argon2id$v=19$m=65536,t=3,p=1$c2FsdHNhbHRzYWx0c2FsdA$QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE";

#[cfg(unix)]
struct CredentialDirectoryGuard {
    previous: Option<std::ffi::OsString>,
}

#[cfg(unix)]
impl Drop for CredentialDirectoryGuard {
    fn drop(&mut self) {
        unsafe {
            match self.previous.as_ref() {
                Some(value) => std::env::set_var("CIVICCAST_CREDENTIAL_DIRECTORY", value),
                None => std::env::remove_var("CIVICCAST_CREDENTIAL_DIRECTORY"),
            }
        }
    }
}

#[cfg(not(unix))]
struct CredentialDirectoryGuard;

#[cfg(unix)]
fn configure_credential_directory(root: &Path) -> CredentialDirectoryGuard {
    use std::os::unix::fs::PermissionsExt;

    let directory = root.join("credentials");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    let key = directory.join("station-master.key");
    std::fs::write(&key, [7u8; 32]).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let previous = std::env::var_os("CIVICCAST_CREDENTIAL_DIRECTORY");
    unsafe {
        std::env::set_var("CIVICCAST_CREDENTIAL_DIRECTORY", &directory);
    }
    CredentialDirectoryGuard { previous }
}

#[cfg(not(unix))]
fn configure_credential_directory(_root: &Path) -> CredentialDirectoryGuard {
    CredentialDirectoryGuard
}

fn fixture_actor_with_roles(roles: BTreeSet<OperatorRole>) -> OperatorAccount {
    OperatorAccount::new(
        AccountId::try_from("11111111-2222-4333-8444-555555555555").unwrap(),
        OperatorUsername::try_from("youtube.fixture").unwrap(),
        OperatorDisplayName::try_from("YouTube Fixture").unwrap(),
        PasswordPhc::try_from(TEST_PASSWORD_PHC).unwrap(),
        roles,
        CredentialVersion::new(1).unwrap(),
        true,
        1,
        1,
    )
    .unwrap()
}

fn fixture_actor() -> OperatorAccount {
    fixture_actor_with_roles(BTreeSet::from([OperatorRole::SetupAdmin]))
}

fn save_connection(api: &Api, channel_id: &str, channel_title: &str) {
    api.storage
        .save_youtube_upload_connection(
            &YouTubeUploadConnection {
                channel_id: channel_id.into(),
                channel_title: channel_title.into(),
            },
            &YouTubeUploadCredential {
                client_id: "fixture-client".into(),
                client_secret: "fixture-secret".into(),
                refresh_token: "fixture-refresh".into(),
            },
        )
        .unwrap();
}

fn preferences(expected_channel_id: &str) -> YouTubeUploadPreferences {
    YouTubeUploadPreferences {
        asset_id: ASSET_ID.into(),
        title: "Council meeting".into(),
        description: "Fixture recording".into(),
        visibility: "private".into(),
        made_for_kids: false,
        expected_channel_id: expected_channel_id.into(),
    }
}

fn post_job(api: &Api, actor: &OperatorAccount, prefs: &YouTubeUploadPreferences) -> ApiResponse {
    let body = serde_json::to_vec(prefs).unwrap();
    route(
        api,
        "POST",
        "/api/v1/youtube-uploads/jobs",
        Some(&body),
        Some(actor),
    )
}

fn get_jobs(api: &Api, actor: &OperatorAccount, query: &str) -> ApiResponse {
    route(
        api,
        "GET",
        &format!("/api/v1/youtube-uploads/jobs?{query}"),
        None,
        Some(actor),
    )
}

fn response_json(response: &ApiResponse) -> serde_json::Value {
    serde_json::from_slice(&response.body).unwrap()
}

#[test]
fn job_lists_keep_original_channel_and_definite_connection_rejections() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("civiccast-lite-youtube-api-{nonce}"));
    std::fs::create_dir_all(&root).unwrap();
    let credential_guard = configure_credential_directory(&root);
    let database = root.join("station.db");
    let media = root.join("meeting.mp4");
    std::fs::write(&media, b"fixture-media").unwrap();

    let api = Api::open(&database).unwrap();
    let actor = fixture_actor();
    api.storage
        .put_media_asset(&station_schedule::MediaAsset {
            asset_id: ASSET_ID.into(),
            media_path: media.to_string_lossy().into_owned(),
            duration_ms: 60_000,
            readiness: station_schedule::AssetReadiness::Ready,
        })
        .unwrap();

    save_connection(&api, "channel-a", "Channel A");
    let first = post_job(&api, &actor, &preferences("channel-a"));
    assert_eq!(
        first.status,
        202,
        "{}",
        String::from_utf8_lossy(&first.body)
    );
    let first = response_json(&first);
    let first_id = first["job_id"].as_str().unwrap().to_owned();
    assert_eq!(first["channel_id"], "channel-a");
    assert_eq!(first["channel_title"], "Channel A");

    let meeting_operator =
        fixture_actor_with_roles(BTreeSet::from([OperatorRole::MeetingOperator]));
    let records_clerk = fixture_actor_with_roles(BTreeSet::from([OperatorRole::RecordsClerk]));
    let recheck_path = format!("/api/v1/youtube-uploads/jobs/{first_id}/recheck");
    for recheck_actor in [&actor, &meeting_operator] {
        let response = route(&api, "POST", &recheck_path, None, Some(recheck_actor));
        assert_eq!(response.status, 409);
        assert_eq!(
            response_json(&response)["error"]["code"],
            "processing_recheck_unavailable"
        );
    }
    let denied = route(&api, "POST", &recheck_path, None, Some(&records_clerk));
    assert_eq!(denied.status, 403);
    assert_eq!(response_json(&denied)["error"]["code"], "operator_required");
    let anonymous = route(&api, "POST", &recheck_path, None, None);
    assert_eq!(anonymous.status, 403);
    let wrong_method = route(&api, "GET", &recheck_path, None, Some(&actor));
    assert_eq!(wrong_method.status, 405);
    let invalid_id = route(
        &api,
        "POST",
        "/api/v1/youtube-uploads/jobs/bad-id!/recheck",
        None,
        Some(&actor),
    );
    assert_eq!(invalid_id.status, 400);
    let missing = route(
        &api,
        "POST",
        "/api/v1/youtube-uploads/jobs/missing-job/recheck",
        None,
        Some(&actor),
    );
    assert_eq!(missing.status, 404);
    assert_eq!(response_json(&missing)["error"]["code"], "not_found");
    let unknown_action = route(
        &api,
        "POST",
        &format!("/api/v1/youtube-uploads/jobs/{first_id}/status"),
        None,
        Some(&actor),
    );
    assert_eq!(unknown_action.status, 404);
    let still_pending = route(
        &api,
        "GET",
        &format!("/api/v1/youtube-uploads/jobs/{first_id}"),
        None,
        Some(&actor),
    );
    assert_eq!(still_pending.status, 200);
    assert_eq!(response_json(&still_pending)["state"], "pending");

    save_connection(&api, "channel-b", "Channel B");
    let second = post_job(&api, &actor, &preferences("channel-b"));
    assert_eq!(
        second.status,
        202,
        "{}",
        String::from_utf8_lossy(&second.body)
    );
    let second = response_json(&second);
    let second_id = second["job_id"].as_str().unwrap().to_owned();
    assert_eq!(second["channel_id"], "channel-b");
    assert_ne!(first_id, second_id);

    let latest = get_jobs(&api, &actor, &format!("asset_id={ASSET_ID}"));
    assert_eq!(latest.status, 200);
    let latest = response_json(&latest);
    assert_eq!(latest["job_id"], second_id);
    assert_eq!(latest["channel_id"], "channel-b");

    let prior = get_jobs(
        &api,
        &actor,
        &format!("asset_id={ASSET_ID}&exclude_channel_id=channel-b"),
    );
    assert_eq!(prior.status, 200);
    let prior = response_json(&prior);
    assert_eq!(prior["job_id"], first_id);
    assert_eq!(prior["channel_id"], "channel-a");

    let original = get_jobs(
        &api,
        &actor,
        &format!("asset_id={ASSET_ID}&channel_id=channel-a"),
    );
    assert_eq!(original.status, 200);
    let original = response_json(&original);
    assert_eq!(original["job_id"], first_id);
    assert_eq!(original["channel_id"], "channel-a");
    assert_eq!(original["channel_title"], "Channel A");

    let absent = get_jobs(
        &api,
        &actor,
        &format!("asset_id={ASSET_ID}&channel_id=channel-c"),
    );
    assert_eq!(absent.status, 200);
    assert_eq!(response_json(&absent), serde_json::Value::Null);

    let invalid = get_jobs(&api, &actor, "channel_id=channel-a");
    assert_eq!(invalid.status, 400);
    let conflicting = get_jobs(
        &api,
        &actor,
        &format!("asset_id={ASSET_ID}&channel_id=channel-a&exclude_channel_id=channel-b"),
    );
    assert_eq!(conflicting.status, 400);

    save_connection(&api, "channel-c", "Channel C");
    let changed = post_job(&api, &actor, &preferences("channel-b"));
    assert_eq!(changed.status, 409);
    assert_eq!(
        response_json(&changed)["error"]["code"],
        "connection_changed"
    );

    api.storage.clear_youtube_upload_connection().unwrap();
    let missing = post_job(&api, &actor, &preferences("channel-c"));
    assert_eq!(missing.status, 409);
    assert_eq!(
        response_json(&missing)["error"]["code"],
        "youtube_not_connected"
    );

    let after_rejections = get_jobs(&api, &actor, &format!("asset_id={ASSET_ID}"));
    assert_eq!(response_json(&after_rejections)["job_id"], second_id);

    drop(api);
    drop(credential_guard);
    let _ = std::fs::remove_dir_all(root);
}
