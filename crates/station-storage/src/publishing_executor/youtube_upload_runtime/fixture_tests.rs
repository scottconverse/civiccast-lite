use super::*;

const VIDEO_ID: &str = "abcdefghijk";
const CHANNEL_ID: &str = "UCAAAAAAAAAAAAAAAAAAAAAA";

fn body(upload_status: &str, processing_status: &str, channel_id: &str, privacy: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "items": [{
            "id": VIDEO_ID,
            "snippet": { "channelId": channel_id },
            "status": {
                "privacyStatus": privacy,
                "uploadStatus": upload_status
            },
            "processingDetails": {
                "processingStatus": processing_status
            }
        }]
    }))
    .unwrap()
}

#[test]
fn empty_processing_items_are_explicitly_missing() {
    let state = parse_processing(br#"{"items":[]}"#, VIDEO_ID, CHANNEL_ID, "private").unwrap();
    assert_eq!(state, ProcessingState::Missing);
}

#[test]
fn explicit_deletion_failure_and_rejection_remain_rejected() {
    for upload_status in ["deleted", "failed", "rejected"] {
        let body = body(upload_status, "processing", CHANNEL_ID, "private");
        assert_eq!(
            parse_processing(&body, VIDEO_ID, CHANNEL_ID, "private").unwrap(),
            ProcessingState::Rejected,
            "uploadStatus {upload_status}"
        );
    }
    for processing_status in ["failed", "rejected"] {
        let body = body("uploaded", processing_status, CHANNEL_ID, "private");
        assert_eq!(
            parse_processing(&body, VIDEO_ID, CHANNEL_ID, "private").unwrap(),
            ProcessingState::Rejected,
            "processingStatus {processing_status}"
        );
    }
}

#[test]
fn ready_processing_completion_is_accepted() {
    let processed = body("processed", "processing", CHANNEL_ID, "private");
    assert_eq!(
        parse_processing(&processed, VIDEO_ID, CHANNEL_ID, "private").unwrap(),
        ProcessingState::Ready
    );
    let succeeded = body("uploaded", "succeeded", CHANNEL_ID, "private");
    assert_eq!(
        parse_processing(&succeeded, VIDEO_ID, CHANNEL_ID, "private").unwrap(),
        ProcessingState::Ready
    );
}

#[test]
fn channel_identity_privacy_and_item_shape_mismatches_are_invalid_responses() {
    let wrong_channel = body(
        "processed",
        "succeeded",
        "UCBBBBBBBBBBBBBBBBBBBBBB",
        "private",
    );
    assert_eq!(
        parse_processing(&wrong_channel, VIDEO_ID, CHANNEL_ID, "private"),
        Err(UploadError::InvalidResponse)
    );
    let wrong_privacy = body("processed", "succeeded", CHANNEL_ID, "public");
    assert_eq!(
        parse_processing(&wrong_privacy, VIDEO_ID, CHANNEL_ID, "private"),
        Err(UploadError::InvalidResponse)
    );
    let wrong_id = body("processed", "succeeded", CHANNEL_ID, "private");
    assert_eq!(
        parse_processing(&wrong_id, "zzzzzzzzzzz", CHANNEL_ID, "private"),
        Err(UploadError::InvalidResponse)
    );
    let two_items = serde_json::to_vec(&serde_json::json!({
        "items": [{}, {}]
    }))
    .unwrap();
    assert_eq!(
        parse_processing(&two_items, VIDEO_ID, CHANNEL_ID, "private"),
        Err(UploadError::InvalidResponse)
    );
}

#[test]
fn not_found_and_gone_map_to_expired_only_for_session_probes() {
    for status in [404, 410] {
        assert_eq!(
            map_api_error(status, None, true, false, false),
            UploadError::Expired
        );
        assert_eq!(
            map_api_error(status, None, false, false, false),
            UploadError::InvalidResponse
        );
    }
}
