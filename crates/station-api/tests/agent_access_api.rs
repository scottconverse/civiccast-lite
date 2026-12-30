use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use station_api::serve_until;
use station_storage::StationStore;

fn temp_db(name: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("civiccast-lite-{name}-{nonce}.db"))
}

fn send_http(address: SocketAddr, raw_request: &[u8]) -> (u16, String, String) {
    let mut client = TcpStream::connect(address).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(45)))
        .unwrap();
    client.write_all(raw_request).unwrap();
    let mut buf = Vec::new();
    client.read_to_end(&mut buf).unwrap_or_else(|e| {
        panic!(
            "read_to_end failed for '{}': {e}",
            String::from_utf8_lossy(raw_request).lines().next().unwrap_or("")
        )
    });
    let text = String::from_utf8(buf).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status_line = head.lines().next().unwrap();
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (code, head.to_string(), body.to_string())
}

fn start_server_and_bootstrap(name: &str) -> (PathBuf, SocketAddr, Arc<AtomicBool>, String, String) {
    let db = temp_db(name);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let capability = station_auth::generate_secret_token().unwrap();
    let bootstrap = station_auth::BootstrapCredential::new(
        station_auth::digest_secret(&capability),
        now.saturating_sub(1_000),
        now.saturating_add(5 * 60 * 1_000),
        None,
    )
    .unwrap();
    assert!(
        StationStore::open(&db)
            .unwrap()
            .provision_operator_bootstrap(&bootstrap)
            .unwrap()
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop);
    let server_db = db.clone();
    thread::spawn(move || {
        let _ = serve_until(listener, server_db, server_stop);
    });

    let body = serde_json::to_vec(&json!({
        "capability": capability.expose_secret(),
        "username": "setup.admin",
        "display_name": "Setup Administrator",
        "password": "A-strong-bootstrap-password-47!"
    }))
    .unwrap();
    let mut req = format!(
        "POST /api/v1/auth/bootstrap HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    req.extend_from_slice(&body);
    let (code, head, _) = send_http(address, &req);
    assert_eq!(code, 201, "bootstrap failed: {head}");
    let cookies: Vec<&str> = head
        .lines()
        .filter_map(|line| line.strip_prefix("Set-Cookie: "))
        .filter_map(|line| line.split(';').next())
        .collect();
    let session = cookies
        .iter()
        .find(|c| c.starts_with("townlight_session_v1="))
        .unwrap()
        .to_string();
    let csrf = cookies
        .iter()
        .find(|c| c.starts_with("townlight_csrf_v1="))
        .unwrap()
        .to_string();
    (db, address, stop, session, csrf)
}

#[test]
fn public_discovery_scoped_mcp_kill_switch_revocation_and_rate_limit() {
    let (db, address, stop, session, csrf) = start_server_and_bootstrap("agent-access");
    let csrf_val = csrf.strip_prefix("townlight_csrf_v1=").unwrap();

    // 1. Public discovery works unauthenticated and never exposes operator routes.
    let (r_code, _, r_body) = send_http(
        address,
        format!("GET /robots.txt HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    assert_eq!(r_code, 200);
    assert!(r_body.contains("Content-Signal: search=yes, ai-input=yes, ai-train=no"));
    assert!(r_body.contains("Allow: /api/v1/public/"));
    assert!(r_body.contains("Disallow: /api/v1/agent/"));

    let (l_code, _, l_body) = send_http(
        address,
        format!("GET /llms.txt HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    assert_eq!(l_code, 200);
    assert!(l_body.contains("/api/v1/public/openapi.json"));

    let (o_code, _, o_body) = send_http(
        address,
        format!("GET /api/v1/public/openapi.json HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    assert_eq!(o_code, 200);
    let openapi: Value = serde_json::from_str(&o_body).unwrap();
    let paths = openapi["paths"].as_object().unwrap();
    assert!(paths.contains_key("/health"));
    assert!(!paths.keys().any(|k| k.starts_with("/api/v1/scheduling/") || k.starts_with("/api/v1/agent/tokens")));

    // 2. Default policy has delegated_agents_enabled=false; MCP rejects before even checking token,
    // and GET /api/v1/agent/mcp returns 405 Method Not Allowed.
    let (mcp_get_code, mcp_get_head, _) = send_http(
        address,
        format!("GET /api/v1/agent/mcp HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    assert_eq!(mcp_get_code, 405);
    assert!(mcp_get_head.starts_with("HTTP/1.1 405 Method Not Allowed"));
    assert!(mcp_get_head.contains("Allow: POST"));

    let mcp_ping = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"})).unwrap();
    let mcp_unauth = format!(
        "POST /api/v1/agent/mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        mcp_ping.len()
    );
    let mut mcp_req = mcp_unauth.into_bytes();
    mcp_req.extend_from_slice(&mcp_ping);
    let (disabled_code, _, disabled_body) = send_http(address, &mcp_req);
    assert_eq!(disabled_code, 403, "{disabled_body}");

    // Failed invalid policy update (rate_limit_per_minute=0) must NOT partially enable delegated_agents_enabled.
    let bad_policy = serde_json::to_vec(&json!({
        "delegated_agents_enabled": true,
        "rate_limit_per_minute": 0
    }))
    .unwrap();
    let mut bad_patch_req = format!(
        "PUT /api/v1/agent/policy HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nSec-Fetch-Site: same-origin\r\nX-TownLight-CSRF: {csrf_val}\r\nCookie: {session}; {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bad_policy.len()
    )
    .into_bytes();
    bad_patch_req.extend_from_slice(&bad_policy);
    let (bad_p_code, _, _) = send_http(address, &bad_patch_req);
    assert_eq!(bad_p_code, 422);
    let (_, _, pol_check_body) = send_http(
        address,
        format!("GET /api/v1/agent/policy HTTP/1.1\r\nHost: {address}\r\nCookie: {session}; {csrf}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    let pol_after_bad: Value = serde_json::from_str(&pol_check_body).unwrap();
    assert_eq!(pol_after_bad["delegated_agents_enabled"], false);

    // 3. Operator enables delegated agents (with rate_limit_per_minute=6) and flips ai_training_allowed=true.
    let policy_patch = serde_json::to_vec(&json!({
        "ai_training_allowed": true,
        "delegated_agents_enabled": true,
        "rate_limit_per_minute": 6
    }))
    .unwrap();
    let mut patch_req = format!(
        "PUT /api/v1/agent/policy HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nSec-Fetch-Site: same-origin\r\nX-TownLight-CSRF: {csrf_val}\r\nCookie: {session}; {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        policy_patch.len()
    )
    .into_bytes();
    patch_req.extend_from_slice(&policy_patch);
    let (p_code, _, p_body) = send_http(address, &patch_req);
    assert_eq!(p_code, 200, "{p_body}");
    let updated_policy: Value = serde_json::from_str(&p_body).unwrap();
    assert_eq!(updated_policy["delegated_agents_enabled"], true);
    assert_eq!(updated_policy["ai_training_allowed"], true);

    let (_, _, r_body_after) = send_http(
        address,
        format!("GET /robots.txt HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    assert!(r_body_after.contains("ai-train=yes"));

    // Unauthenticated MCP & multi-byte UTF-8 Authorization header return 401 cleanly (no panic) and must NOT pollute audit log.
    let (unauth_code, _, _) = send_http(address, &mcp_req);
    assert_eq!(unauth_code, 401);
    let mut utf8_req = format!(
        "POST /api/v1/agent/mcp HTTP/1.1\r\nHost: {address}\r\nAuthorization: éééé\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        mcp_ping.len()
    )
    .into_bytes();
    utf8_req.extend_from_slice(&mcp_ping);
    let (utf8_code, _, _) = send_http(address, &utf8_req);
    assert_eq!(utf8_code, 401);
    let (_, _, audit_pre_body) = send_http(
        address,
        format!("GET /api/v1/agent/audit HTTP/1.1\r\nHost: {address}\r\nCookie: {session}; {csrf}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    let audit_pre: Value = serde_json::from_str(&audit_pre_body).unwrap();
    assert!(audit_pre["entries"].as_array().unwrap().is_empty());

    // 4. Operator mints a scoped 'read' Bearer token AND a 'schedule_read'-only token.
    let create_tok = serde_json::to_vec(&json!({"name": "ci-reader", "scopes": ["read"]})).unwrap();
    let mut tok_req = format!(
        "POST /api/v1/agent/tokens HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nSec-Fetch-Site: same-origin\r\nX-TownLight-CSRF: {csrf_val}\r\nCookie: {session}; {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        create_tok.len()
    )
    .into_bytes();
    tok_req.extend_from_slice(&create_tok);
    let (t_code, _, t_body) = send_http(address, &tok_req);
    assert_eq!(t_code, 201, "{t_body}");
    let tok_json: Value = serde_json::from_str(&t_body).unwrap();
    let token_id = tok_json["token"]["id"].as_str().unwrap().to_string();
    let bearer = tok_json["bearer_token"].as_str().unwrap().to_string();

    let create_sched_tok = serde_json::to_vec(&json!({"name": "sched-only", "scopes": ["schedule_read"]})).unwrap();
    let mut sched_req = format!(
        "POST /api/v1/agent/tokens HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nSec-Fetch-Site: same-origin\r\nX-TownLight-CSRF: {csrf_val}\r\nCookie: {session}; {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        create_sched_tok.len()
    )
    .into_bytes();
    sched_req.extend_from_slice(&create_sched_tok);
    let (st_code, _, st_body) = send_http(address, &sched_req);
    assert_eq!(st_code, 201, "{st_body}");
    let sched_bearer = serde_json::from_str::<Value>(&st_body).unwrap()["bearer_token"]
        .as_str()
        .unwrap()
        .to_string();

    // 5. Agent Bearer token cannot call operator admin endpoints (must stay 401).
    let (priv_code, _, _) = send_http(
        address,
        format!("GET /api/v1/agent/tokens HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {bearer}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    assert_eq!(priv_code, 401);

    let call_with = |tok: &str, payload: Value| -> (u16, String) {
        let bytes = serde_json::to_vec(&payload).unwrap();
        let mut req = format!(
            "POST /api/v1/agent/mcp HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {tok}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        )
        .into_bytes();
        req.extend_from_slice(&bytes);
        let (code, _, body) = send_http(address, &req);
        (code, body)
    };

    // Scope isolation: schedule_read token is denied station_profile, allowed list_self_test_schedules.
    let (sc_deny_code, sc_deny_body) = call_with(
        &sched_bearer,
        json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "station_profile", "arguments": {}}}),
    );
    assert_eq!(sc_deny_code, 200);
    assert_eq!(serde_json::from_str::<Value>(&sc_deny_body).unwrap()["result"]["isError"], true);

    let (sc_ok_code, sc_ok_body) = call_with(
        &sched_bearer,
        json!({"jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": {"name": "list_self_test_schedules", "arguments": {}}}),
    );
    assert_eq!(sc_ok_code, 200);
    assert_eq!(serde_json::from_str::<Value>(&sc_ok_body).unwrap()["result"]["isError"], false);

    // 6. Agent calls MCP initialize, notifications/initialized (202), tools/list, and station_health -> hits rate limit on 6th call!
    let (c1, b1) = call_with(&bearer, json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}));
    assert_eq!(c1, 200, "{b1}");
    let (c_notif, b_notif) = call_with(&bearer, json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    assert_eq!(c_notif, 202, "{b_notif}");
    assert!(b_notif.is_empty());

    let (c2, b2) = call_with(&bearer, json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    assert_eq!(c2, 200, "{b2}");
    let tools_v: Value = serde_json::from_str(&b2).unwrap();
    assert_eq!(tools_v["result"]["tools"].as_array().unwrap().len(), 6);

    let (c3, b3) = call_with(&bearer, json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "station_health", "arguments": {}}}));
    assert_eq!(c3, 200, "{b3}");
    let call_v: Value = serde_json::from_str(&b3).unwrap();
    assert_eq!(call_v["result"]["isError"], false);

    let (c_box, b_box) = call_with(&bearer, json!({"jsonrpc": "2.0", "id": 31, "method": "tools/call", "params": {"name": "station_box_profile", "arguments": {}}}));
    assert_eq!(c_box, 200, "{b_box}");
    let box_v: Value = serde_json::from_str(&b_box).unwrap();
    assert_eq!(box_v["result"]["isError"], false);
    let box_text = box_v["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!box_text.contains("machine_inventory"));
    assert!(!box_text.contains("hostname"));

    let (c_bad_ver, b_bad_ver) = call_with(&bearer, json!({"jsonrpc": "1.0", "id": 99, "method": "ping"}));
    assert_eq!(c_bad_ver, 200);
    assert_eq!(serde_json::from_str::<Value>(&b_bad_ver).unwrap()["error"]["code"], -32600);

    // 7th call within 60s hits rate_limit_per_minute=6 -> 429
    let (c7, _) = call_with(&bearer, json!({"jsonrpc": "2.0", "id": 4, "method": "ping"}));
    assert_eq!(c7, 429);

    let (_, _, audit_before_rev_body) = send_http(
        address,
        format!("GET /api/v1/agent/audit HTTP/1.1\r\nHost: {address}\r\nCookie: {session}; {csrf}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    let audit_before_rev_len = serde_json::from_str::<Value>(&audit_before_rev_body).unwrap()["entries"]
        .as_array()
        .unwrap()
        .len();

    // 7. Revoke token -> subsequent MCP call immediately returns 401 and does NOT thrash audit log.
    let del_req = format!(
        "DELETE /api/v1/agent/tokens/{token_id} HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nSec-Fetch-Site: same-origin\r\nX-TownLight-CSRF: {csrf_val}\r\nCookie: {session}; {csrf}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let (d_code, _, _) = send_http(address, del_req.as_bytes());
    assert_eq!(d_code, 200);

    let (rev_code, rev_body) = call_with(&bearer, json!({"jsonrpc": "2.0", "id": 5, "method": "ping"}));
    assert_eq!(rev_code, 401, "{rev_body}");

    // 8. Operator audit log captured calls, and rejected rate-limit/revoked attempts did not append entries
    // while incrementing rejected_summary counters in memory.
    let (a_code, _, a_body) = send_http(
        address,
        format!("GET /api/v1/agent/audit HTTP/1.1\r\nHost: {address}\r\nCookie: {session}; {csrf}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    assert_eq!(a_code, 200);
    let audit_v: Value = serde_json::from_str(&a_body).unwrap();
    let entries = audit_v["entries"].as_array().unwrap();
    assert!(!entries.is_empty());
    assert_eq!(entries.len(), audit_before_rev_len);
    assert!(audit_v["rejected_summary"]["total"].as_u64().unwrap() >= 2);
    assert!(audit_v["rejected_summary"]["revoked_401"].as_u64().unwrap() >= 1);
    assert!(audit_v["rejected_summary"]["rate_limited_429"].as_u64().unwrap() >= 1);

    stop.store(true, Ordering::Release);
    let _ = std::fs::remove_file(&db);
    let _ = std::fs::remove_file(format!("{}.agent-access.json", db.display()));
}

#[test]
fn corrupt_and_missing_field_sidecar_fails_safe_and_boots() {
    for payload in ["{not valid json", r#"{"policy":{"public_agents_enabled":false}}"#] {
        let db = temp_db("corrupt-sidecar");
        let sidecar = db.with_file_name(format!(
            "{}.agent-access.json",
            db.file_name().unwrap().to_str().unwrap()
        ));
        std::fs::write(&sidecar, payload).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server_db = db.clone();
        let handle = thread::spawn(move || {
            let _ = serve_until(listener, server_db, server_stop);
        });

        let (h_code, _, _) = send_http(
            address,
            format!("GET /health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        );
        assert!(h_code == 200 || h_code == 503, "server failed to respond: {h_code}");

        let body = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .unwrap();
        let mut req = format!(
            "POST /api/v1/agent/mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        req.extend_from_slice(&body);
        let (m_code, _, m_body) = send_http(address, &req);
        assert_eq!(m_code, 403, "expected delegated MCP disabled after bad sidecar: {m_body}");

        // Verify corrupt JSON quarantined to .corrupt.* and public_agents_enabled failed closed to false.
        let dir = sidecar.parent().unwrap();
        let prefix = format!("{}.corrupt.", sidecar.file_name().unwrap().to_str().unwrap());
        if payload == "{not valid json" {
            let has_backup = std::fs::read_dir(dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().starts_with(&prefix));
            assert!(has_backup, "expected corrupt sidecar quarantine backup");
        }
        let (rc, _, rb) = send_http(
            address,
            format!("GET /robots.txt HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        );
        assert_eq!(rc, 200);
        assert!(rb.contains("search=no, ai-input=no"), "expected fail-closed robots.txt: {rb}");

        stop.store(true, Ordering::Release);
        let _ = handle.join();

        // Second restart must keep the closed policy persisted until an operator explicitly updates it.
        if payload == "{not valid json" {
            let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
            let address2 = listener2.local_addr().unwrap();
            let stop2 = Arc::new(AtomicBool::new(false));
            let server_stop2 = Arc::clone(&stop2);
            let server_db2 = db.clone();
            let handle2 = thread::spawn(move || {
                let _ = serve_until(listener2, server_db2, server_stop2);
            });

            let (rc2, _, rb2) = send_http(
                address2,
                format!("GET /robots.txt HTTP/1.1\r\nHost: {address2}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            );
            assert_eq!(rc2, 200);
            assert!(rb2.contains("search=no, ai-input=no"), "expected fail-closed robots.txt on 2nd boot: {rb2}");
            assert!(rb2.contains("Disallow: /"), "expected Disallow: / on 2nd boot: {rb2}");

            let mut req2 = format!(
                "POST /api/v1/agent/mcp HTTP/1.1\r\nHost: {address2}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            req2.extend_from_slice(&body);
            let (m_code2, _, m_body2) = send_http(address2, &req2);
            assert_eq!(m_code2, 403, "expected delegated MCP disabled on 2nd boot: {m_body2}");

            stop2.store(true, Ordering::Release);
            let _ = handle2.join();
        }

        let _ = std::fs::remove_file(&db);
        let _ = std::fs::remove_file(&sidecar);
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                if entry.file_name().to_string_lossy().starts_with(&prefix) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }
}

#[test]
fn ping_flood_never_evicts_audit_entries_and_invalid_auth_throttles() {
    let (db, address, stop, session, csrf) = start_server_and_bootstrap("ping-audit");
    let csrf_val = csrf.split_once('=').unwrap().1.to_string();

    let enable_body = serde_json::to_vec(&json!({
        "delegated_agents_enabled": true,
        "public_agents_enabled": false,
        "rate_limit_per_minute": 600
    }))
    .unwrap();
    let mut enable_req = format!(
        "PUT /api/v1/agent/policy HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nSec-Fetch-Site: same-origin\r\nX-TownLight-CSRF: {csrf_val}\r\nCookie: {session}; {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        enable_body.len()
    )
    .into_bytes();
    enable_req.extend_from_slice(&enable_body);
    let (ec, _, _) = send_http(address, &enable_req);
    assert_eq!(ec, 200);

    // public_agents_enabled=false flips /robots.txt to Disallow: / and search=no, ai-input=no.
    let (rc, _, rb) = send_http(
        address,
        format!("GET /robots.txt HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    assert_eq!(rc, 200);
    assert!(rb.contains("search=no, ai-input=no, ai-train=no"), "{rb}");
    assert!(rb.contains("Disallow: /"), "{rb}");

    // Mint token with read scope.
    let tok_body = serde_json::to_vec(&json!({
        "name": "ping-flood",
        "scopes": ["read"],
        "ttl_seconds": 3600
    }))
    .unwrap();
    let mut tok_req = format!(
        "POST /api/v1/agent/tokens HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nSec-Fetch-Site: same-origin\r\nX-TownLight-CSRF: {csrf_val}\r\nCookie: {session}; {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        tok_body.len()
    )
    .into_bytes();
    tok_req.extend_from_slice(&tok_body);
    let (tc, _, tb) = send_http(address, &tok_req);
    assert_eq!(tc, 201, "{tb}");
    let bearer = serde_json::from_str::<Value>(&tb).unwrap()["bearer_token"]
        .as_str()
        .unwrap()
        .to_string();

    let call_with = |tok: &str, payload: Value| -> (u16, String, String) {
        let bytes = serde_json::to_vec(&payload).unwrap();
        let mut req = format!(
            "POST /api/v1/agent/mcp HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {tok}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        )
        .into_bytes();
        req.extend_from_slice(&bytes);
        send_http(address, &req)
    };

    // Call real read tools (list_channels, station_profile, public_catalog) and unknown method.
    for tool in ["list_channels", "station_profile", "public_catalog"] {
        let (code, _, body) = call_with(
            &bearer,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": {}}}),
        );
        assert_eq!(code, 200, "{tool}: {body}");
    }
    let (m_code, _, m_body) = call_with(&bearer, json!({"jsonrpc": "2.0", "id": 2, "method": "nope"}));
    assert_eq!(m_code, 200);
    assert_eq!(serde_json::from_str::<Value>(&m_body).unwrap()["error"]["code"], -32601);

    // Send 260 pings — must NOT evict list_channels/station_profile/public_catalog from audit entries.
    for i in 0..260 {
        let (pc, _, pb) = call_with(&bearer, json!({"jsonrpc": "2.0", "id": i, "method": "ping"}));
        assert_eq!(pc, 200, "ping {i}: {pb}");
    }

    let (_, _, ab) = send_http(
        address,
        format!("GET /api/v1/agent/audit HTTP/1.1\r\nHost: {address}\r\nCookie: {session}; {csrf}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    let av: Value = serde_json::from_str(&ab).unwrap();
    let targets: Vec<&str> = av["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["target"].as_str())
        .collect();
    assert!(targets.contains(&"mcp:tool:list_channels"), "{targets:?}");
    assert!(targets.contains(&"mcp:tool:station_profile"), "{targets:?}");
    assert!(targets.contains(&"mcp:tool:public_catalog"), "{targets:?}");
    assert_eq!(av["ping_count"].as_u64(), Some(260));

    // Invalid Bearer token flood triggers 429 + Retry-After header after 30 failures.
    let mut got_429 = false;
    let mut has_retry_after = false;
    for _ in 0..35 {
        let (fc, fhead, _) = call_with(
            "ccl_agent_deadbeef.invalid",
            json!({"jsonrpc": "2.0", "id": 9, "method": "ping"}),
        );
        if fc == 429 {
            got_429 = true;
            has_retry_after = fhead.to_ascii_lowercase().contains("retry-after:");
            break;
        }
    }
    assert!(got_429, "expected invalid Bearer throttle to return 429");
    assert!(has_retry_after, "expected Retry-After header on 429");

    // Valid Bearer token must STILL succeed (never locked out by someone else's failed tries).
    let (good_code, _, good_body) = call_with(&bearer, json!({"jsonrpc": "2.0", "id": 10, "method": "ping"}));
    assert_eq!(good_code, 200, "valid token was locked out by invalid-auth throttle: {good_body}");

    // Missing CSRF header on PUT /api/v1/agent/policy must return 403.
    let mut no_csrf = format!(
        "PUT /api/v1/agent/policy HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nSec-Fetch-Site: same-origin\r\nCookie: {session}; {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        enable_body.len()
    )
    .into_bytes();
    no_csrf.extend_from_slice(&enable_body);
    let (nc_code, _, _) = send_http(address, &no_csrf);
    assert_eq!(nc_code, 403);

    // Restart server against same db/sidecar and verify all 3 tool-read audit entries persisted immediately!
    stop.store(true, Ordering::Release);
    std::thread::sleep(Duration::from_millis(150));
    let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
    let address2 = listener2.local_addr().unwrap();
    let stop2 = Arc::new(AtomicBool::new(false));
    let stop2_srv = Arc::clone(&stop2);
    let db2 = db.clone();
    thread::spawn(move || {
        let _ = serve_until(listener2, db2, stop2_srv);
    });
    // Check persisted JSON sidecar directly for all 3 tool entries (zero loss on restart).
    let sidecar_text = std::fs::read_to_string(format!("{}.agent-access.json", db.display())).unwrap();
    assert!(sidecar_text.contains("mcp:tool:list_channels"));
    assert!(sidecar_text.contains("mcp:tool:station_profile"));
    assert!(sidecar_text.contains("mcp:tool:public_catalog"));
    stop2.store(true, Ordering::Release);
    let _ = address2;

    let _ = std::fs::remove_file(&db);
    let _ = std::fs::remove_file(format!("{}.agent-access.json", db.display()));
}
