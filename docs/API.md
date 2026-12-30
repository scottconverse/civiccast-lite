# CivicCast Lite loopback API

This reference describes the internal HTTP API consumed by the bundled operator console and local station tooling at tag `v0.1.0.17` (`bf36fa8`), plus the post-`v0.1.0.17` `main` Agent-Ready discovery and scoped MCP endpoints documented below.

The listener is loopback-only, and this is not a public internet API. `/api/v1` is a route namespace, not a published compatibility guarantee: route shapes, role checks, validation, and limits can change with the source revision. Use the behavior and tests at the checked-out revision as the final authority.

## Base URLs and transport

- Windows: `http://127.0.0.1:4070`
- macOS and Ubuntu: `http://127.0.0.1:8787`

The server accepts only HTTP/1.1 and origin-form request targets. Every request must have exactly one `Host` header matching the listener address and port. On a default Windows install that is `Host: 127.0.0.1:4070`; `localhost` does not match. Duplicate or malformed security-sensitive headers are rejected.

The request reader applies these bounds before dispatch:

| Request or part | Limit |
| --- | --- |
| Request headers | 64 KiB total, at most 128 header lines |
| Default request body | 65,536 bytes (`MAX_SMALL_REQUEST_BODY`) |
| `POST /api/v1/cg/images` | 8 MiB raw PNG or JPEG body |
| `PUT /api/v1/assets/{asset_id}/caption-tracks/{track_id}` | 8 MiB JSON body |
| `POST /api/v1/agendas/{agenda_id}/import-text` and `PUT /api/v1/agendas/{agenda_id}` | Route-specific bounded JSON envelopes (`MAX_AGENDA_IMPORT_BODY` and `MAX_AGENDA_PUT_BODY`) |

`Expect: 100-continue` is supported. Requests over a route's limit return `413` with code `request_too_large`. The server uses a five-second socket read timeout while receiving a request.

Responses returned from the HTTP dispatcher carry `Cache-Control: no-store`, `Pragma: no-cache`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, and a restrictive `Content-Security-Policy`.

Most errors use this JSON envelope:

```json
{
  "error": {
    "code": "revision_conflict",
    "message": "The station profile changed; expected revision 0, current revision 1."
  }
}
```

Common statuses include `400` for malformed requests, paths, queries, or JSON; `401` for a missing or invalid session; `403` for role, CSRF, Origin, or Fetch Metadata rejection; `404` for an unknown route or resource; `405` for a wrong method; `409` for a revision or workflow conflict; `413` for an oversized body; `422` for validation or policy rejection; `428` with `operator_bootstrap_required` before first-account setup; `429` for login, OTT, or MCP agent token / invalid-Bearer throttling (with `Retry-After`); and `503` for storage, worker, authentication-busy, or health failures. Some domain gates return a plan or report document with `409` or `422` instead of the error envelope, so callers should inspect both the status and body shape.

## Authentication, sessions, and CSRF

The authentication contract is defined in `crates/station-api/src/auth.rs` and the HTTP dispatcher in `crates/station-api/src/lib.rs`.

| Item | Value |
| --- | --- |
| Session cookie | `townlight_session_v1` (`HttpOnly`, `SameSite=Strict`, `Path=/api/v1/`) |
| CSRF cookie | `townlight_csrf_v1` (`SameSite=Strict`, `Path=/`, readable by the console) |
| CSRF request header | `X-TownLight-CSRF` |
| Session lifetime | 30-minute idle timeout, 12-hour absolute limit |
| Session boot binding | A station restart changes the boot identity and invalidates prior sessions |

`POST /api/v1/auth/login` and `POST /api/v1/auth/bootstrap` issue both cookies on success. `POST /api/v1/auth/recover`, `POST /api/v1/auth/logout`, and `POST /api/v1/auth/change-password` clear them. Login failures are throttled after repeated attempts and return `429` with a `Retry-After` header; at most two password verifications run concurrently before `503` `auth_busy` is returned. First-account bootstrap creates the initial `setup_admin` account and returns one-time recovery codes.

### Routes available before an operator session

Only these routes bypass operator-session lookup:

- `GET /`, `GET /operator.js`, `GET /operator.css`, and `GET /health`
- `GET /robots.txt`, `GET /llms.txt`, and `GET /api/v1/public/openapi.json` (post-`v0.1.0.17` `main` public discovery)
- `POST /api/v1/agent/mcp` (post-`v0.1.0.17` `main`; requires `delegated_agents_enabled = true` and a valid scoped `Authorization: Bearer ccl_agent_...` token instead of a session cookie; safe non-`POST` methods and same-origin unsafe non-`POST` requests return `405 Method Not Allowed` with `Allow: POST`, while unsafe non-`POST` requests without matching `Origin` / `Sec-Fetch-Site: same-origin` return `403` first)
- `GET /api/v1/auth/status`, `POST /api/v1/auth/bootstrap`, `POST /api/v1/auth/login`, and `POST /api/v1/auth/recover`
- `GET /api/v1/ott/catalog`, `POST /api/v1/ott/sessions`, and `POST /api/v1/ott/beacons`

Every other `/api/v1` route requires an authenticated operator session in the current dispatcher. That includes `GET /api/v1/public/catalog` and `GET /api/v1/public/agendas/{agenda_id}`: those routes return public projections, but they are still authenticated at the admin loopback listener. The static viewer site does not use this admin listener.

### Origin, Fetch Metadata, and CSRF

For unsafe methods (`POST`, `PUT`, `DELETE`, and other methods outside `GET`, `HEAD`, and `OPTIONS`), non-OTT requests require:

- `Origin` exactly matching the listener, for example `Origin: http://127.0.0.1:4070`
- `Sec-Fetch-Site: same-origin`

This applies to login, bootstrap, and recovery as well as authenticated writes. The three OTT routes and `POST /api/v1/agent/mcp` allow those headers to be absent for non-browser clients, but if either header is present it must match the same rules.

Once a request has an authenticated session, every unsafe method must also send `X-TownLight-CSRF` with the value of the `townlight_csrf_v1` cookie. Login, bootstrap, and recovery run before the session/CSRF check. Logout and password change are authenticated writes and do require the CSRF header.

### Roles and authority

Operator roles in the current model are `setup_admin`, `meeting_operator`, `records_clerk`, `publish_operator`, and `support_admin`. Session presence is not the same as role authorization: several handlers add an explicit role check, while other authenticated setup routes do not. Do not infer a role requirement from a path alone.

Role checks confirmed in the current handlers include:

- **Setup Admin or Meeting Operator:** automation and publishing reads, custom-metadata reads, agenda reads and writes, catalog writes, schedule automation writes, scheduled recordings, and YouTube upload job views. `support_admin` can additionally read scheduling automation and the catalog.
- **Publish Operator or Setup Admin:** `POST /api/v1/publishing/targets/{target_id}/assets/{asset_sha256}/jobs`.
- **Setup Admin only:** `PUT /api/v1/reference-station-tier`; `/api/v1/agent/policy`, `/api/v1/agent/tokens`, `/api/v1/agent/tokens/{id}`, and `/api/v1/agent/audit` (post-`v0.1.0.17` `main`); automation policy writes; publishing account, target, and credential writes; channel `distribution`, `transport-target`, `fallback-slate`, and `caption-policy` writes; transport proof job creation and receiver receipts; asset caption-track writes; media retention, relink, and replacement writes; and YouTube upload connection start/delete.
- **Any authenticated operator:** authenticated reads and writes without an additional handler check, including station profile updates, channel configuration, media ingest, CG routes, live takeovers, alerts, self-tests, updates, support bundles, and the public-projection reads described above.

Treat bootstrap capabilities, recovery codes, session cookies, CSRF tokens, stream keys, OAuth client secrets, refresh tokens, and authorization URLs as credentials. Do not put them in logs, screenshots, issue reports, or documentation.

## Revisions, server-owned fields, and compatibility

Mutable authority records usually carry a `revision` or `expected_revision`. A stale write is rejected with `409` (`revision_conflict`, `channel_configuration_changed`, or a family-specific conflict code) rather than overwriting newer state. The exact meaning of an omitted or zero revision differs by resource: station profile creation uses `expected_revision: 0`, while some publishing and metadata resources omit it to create revision 1. Read the current document before updating it.

Many handlers derive actor, timestamp, approval, and audit fields from the authenticated session and reject or replace caller-supplied identity fields. The console also strips common browser identity fields before sending requests. Server-owned fields are not client authority even when a request includes a placeholder.

Most JSON request structs reject unknown fields, and several bounded query grammars reject extra, duplicate, or reordered parameters. Send the documented fields only. Some routes accept a bodyless request and reject a non-empty body.

There is no separate published compatibility or deprecation policy for this internal API. A route present here may differ in another tag or candidate. When integrating locally, pin the source revision, read the handler, and cover the contract with a behavior test before depending on it.

## Route families

The main dispatcher is in `crates/station-api/src/lib.rs`. The table lists representative routes and the principal contract for each family; the handler and its tests define exact response shapes.

| Family | Representative routes | Authentication and notes |
| --- | --- | --- |
| Static and health | `GET /`, `/operator.js`, `/operator.css`, `/health` | No session. `/health` returns `200` only when orchestration is ready and `503` otherwise. |
| Authentication | `GET /api/v1/auth/status`; `POST /api/v1/auth/bootstrap`, `/login`, `/recover`; `GET /api/v1/auth/session`; `POST /api/v1/auth/logout`, `/change-password` | Status/bootstrap/login/recover are pre-session. Session/logout/change-password require a session and CSRF on unsafe methods. |
| OTT | `GET /api/v1/ott/catalog`; `POST /api/v1/ott/sessions`, `/beacons` | Deliberately public in the dispatcher; unsafe methods still enforce Origin and Fetch Metadata when supplied. |
| Agent discovery & MCP (`main`) | `GET /robots.txt`, `/llms.txt`, `/api/v1/public/openapi.json`; `GET/PUT /api/v1/agent/policy`; `GET/POST /api/v1/agent/tokens`; `DELETE /api/v1/agent/tokens/{id}`; `GET /api/v1/agent/audit`; `POST /api/v1/agent/mcp` | Public discovery is read-only. Operator routes require `SetupAdmin` session; unsafe writes also require CSRF (managed in the operator console **Agent Access** screen at `?view=agent`). `GET /api/v1/agent/audit` returns `entries`, `rejected_summary`, `ping_count`, `last_ping_unix_ms`, and `audit_persist_failures`. MCP defaults off and uses scoped Bearer tokens (`read`, `schedule_read`), sliding-window rate limits + invalid-Bearer throttle (`429` + `Retry-After`, checked after valid-token lookup so valid tokens are never locked out), immediate mutex-serialized state persistence, and sanitized summaries. Corrupt/unreadable sidecar state is quarantined to `.corrupt.<stamp>` and persists closed defaults (`public_agents_enabled = false`, `delegated_agents_enabled = false`) across restarts until an operator updates policy. Note: `openapi.json` and MCP `serverInfo.version` emit crate version `env!("CARGO_PKG_VERSION")` (`0.1.0`), distinct from installer package version `0.1.0.17`. |
| Station and readiness | `GET/PUT /api/v1/station`; `GET /api/v1/commissioning/report`; `GET /api/v1/station-box-profile`; `GET /api/v1/station-box-profile/readiness`; `GET /api/v1/runtime-safe-to-air`; `GET /api/v1/output-profiles`; `GET /api/v1/headend-profiles`; `GET /api/v1/headend-readiness`; `PUT /api/v1/reference-station-tier` | Authenticated. Reference-tier selection requires Setup Admin; commissioning checks distinguish a Setup Admin session from other authenticated sessions. |
| Media library and ingest | `POST /api/v1/assets/ingest`; `GET /api/v1/assets/ingest/jobs/{job_id}`; `GET /api/v1/assets/transcode/jobs/{job_id}`; `GET /api/v1/assets/readiness-dashboard`; `GET /api/v1/assets/missing-scheduled?...`; `GET /api/v1/assets/{asset_id}` and its `readiness`, `lifecycle`, and `thumbnail` reads; `PUT .../retention`; `POST .../relink`, `.../replacements`; `GET/PUT /api/v1/watch-folders` | Authenticated. Lifecycle reads require Setup Admin or Meeting Operator; lifecycle writes require Setup Admin. Asset IDs are lowercase 64-character SHA-256 digests. |
| Asset caption tracks | `GET /api/v1/assets/{asset_id}/caption-tracks`; `GET/PUT /api/v1/assets/{asset_id}/caption-tracks/{track_id}` | Authenticated; writes require Setup Admin. A track write accepts up to 8 MiB. |
| Channels and live sources | `GET/PUT /api/v1/channels`; `PUT /api/v1/live-sources/{source_id}`; `GET /api/v1/channels/{channel_id}/live-sources`, `/live-authority`, `/active-live-takeover` | Authenticated. Channel output changes can return `409 channel_must_be_stopped`. |
| Live takeovers | `POST /api/v1/live-takeovers`; `GET /api/v1/live-takeovers/{session_id}`; `POST .../{session_id}/take`, `/return`; `GET .../{session_id}/audit` | Authenticated. The handler substitutes the session actor for the takeover actor; transitions use an authority revision. |
| Channel configuration and proofs | `GET /api/v1/channels/{channel_id}/headend-readiness`, `/receiver-receipts`, `/transport-proof`, `/transport-target`, `/fallback-slate`, `/caption-policy`, `/distribution`; write routes under those suffixes; `POST .../transport-proof/jobs`; `GET .../transport-proof/jobs/{job_id}`; `GET/POST .../loudness-proof`; `GET/POST .../caption-proof`; `GET .../loudness-proof/jobs/{job_id}`; `GET .../caption-proof/jobs/{job_id}`; `POST .../headend-profile` | Authenticated. Transport-target reads and transport-proof reads allow Setup Admin, Meeting Operator, or Support Admin. Setup Admin is required for `distribution` reads and writes, `transport-target` writes, transport proof job creation, receiver receipts, `fallback-slate` writes, and `caption-policy` writes. |
| Schedule and commit-to-air | `PUT /api/v1/schedule/items`; `GET /api/v1/schedule/items?channel_id={channel_id}`; `POST /api/v1/schedule/prepare`; `POST /api/v1/schedule/commit`; `GET /api/v1/schedule/commits/{report_id}` | Schedule item writes and commits require Setup Admin or Meeting Operator. Prepare is authenticated and validates the draft; commit derives approval authority from the session. |
| Scheduled recordings | `POST /api/v1/scheduled-recordings`; `GET /api/v1/scheduled-recordings/candidates?...`; `GET /api/v1/scheduled-recordings?...`; `GET /api/v1/scheduled-recordings/{recording_id}` and `/history?limit=`; `POST .../{recording_id}/arm`, `/cancel` | Setup Admin or Meeting Operator. Reads and writes use explicit recording revisions where required by the handler. |
| Scheduling automation | `GET/PUT /api/v1/scheduling/saved-searches`, `/saved-searches/{id}`, `/saved-searches/{id}/history?limit=`; the same pattern for `daypart-blocks` and `recurring-rules`; `POST /api/v1/scheduling/channels/{channel_id}/materializations`; `GET .../materializations/history?limit=` | Reads allow Setup Admin, Meeting Operator, or Support Admin. Writes and materialization require Setup Admin or Meeting Operator. Query limits are bounded (normally 1–128). |
| Catalog and public catalog | `GET /api/v1/catalog/assets?limit=...`; `GET/PUT /api/v1/catalog/assets/{sha256}`; `GET .../history?limit=`; `POST .../{sha256}/publish`, `/withdraw`; `GET /api/v1/public/catalog?...` | Catalog reads allow Setup Admin, Meeting Operator, or Support Admin; writes require Setup Admin or Meeting Operator. `public/catalog` returns a redacted public projection but still requires a session at the current dispatcher. Catalog pages use `limit` 1–1000 and an optional opaque `after_asset_sha256` cursor. |
| Custom metadata | `GET /api/v1/custom-metadata/schemas`; `GET/PUT .../schemas/{schema_id}`; `GET .../schemas/{schema_id}/history?limit=`; `GET/PUT .../records/{metadata_id}`; `GET .../records/{metadata_id}/history?limit=`; `GET .../assets/{asset_sha256}/records` | Reads require Setup Admin or Meeting Operator. Schema writes require Setup Admin; asset metadata record writes allow Setup Admin or Meeting Operator. |
| Agendas | `GET/PUT /api/v1/agendas/{agenda_id}`; `POST .../{agenda_id}/import-text`; `GET .../{agenda_id}/history?limit=`; `GET /api/v1/public/agendas/{agenda_id}` | Agendas require Setup Admin or Meeting Operator. The public agenda route returns a public projection but still requires a session at the current dispatcher. |
| Character generator | `GET /api/v1/cg/templates`; `GET/POST /api/v1/cg/images`; `GET /api/v1/cg/board?channel_id=`; `GET /api/v1/cg/preview?...`; `GET /api/v1/cg/snapshot?...`; `PUT /api/v1/cg/board`; zone, feed, feed-item, bulletin, and audit routes under `/api/v1/cg/` | Authenticated. `POST /api/v1/cg/images` accepts raw PNG/JPEG bytes up to 8 MiB and derives the content identity; no path is accepted. See [Managed CG image assets](cg-image-assets.md). |
| As-run reporting | `GET /api/v1/reporting/as-run/{channel_id}?limit=...` with optional `cursor`; `GET .../{channel_id}/export.csv`; `GET .../{channel_id}/export.xmltv` | Setup Admin or Meeting Operator. Page limits are bounded by the storage contract; exports return CSV or XMLTV with attachment headers. |
| Automation | `GET /api/v1/automation/adapters`; `GET /api/v1/automation/policies`; `GET /api/v1/automation/policies/{policy_id}`, `/status`, `/history?limit=`; `PUT /api/v1/automation/policies/{policy_id}`; `GET /api/v1/automation/jobs/{job_id}` | Reads allow Setup Admin or Meeting Operator. Policy writes require Setup Admin. |
| Publishing authority | `GET /api/v1/publishing/accounts`; `GET/PUT /api/v1/publishing/accounts/{account_id}`; `PUT/DELETE .../accounts/{account_id}/credential`; `GET .../accounts/{account_id}/history?limit=`; `GET /api/v1/publishing/targets`; `GET/PUT /api/v1/publishing/targets/{target_id}`; `GET .../targets/{target_id}/history?limit=`; `POST .../targets/{target_id}/assets/{asset_sha256}/jobs`; `GET .../targets/{target_id}/jobs/{job_id}`; `GET .../targets/{target_id}/jobs?limit=` | Account and target reads allow Setup Admin or Meeting Operator; writes and credential changes require Setup Admin. Execution requests require Publish Operator or Setup Admin. Execution job reads allow Setup Admin or Meeting Operator. Execution requests are bodyless. |
| YouTube uploads | `GET/DELETE /api/v1/youtube-uploads/connection`; `POST /api/v1/youtube-uploads/connection/start`; `GET/POST /api/v1/youtube-uploads/jobs`; `GET /api/v1/youtube-uploads/jobs/{job_id}`; `POST /api/v1/youtube-uploads/jobs/{job_id}/recheck` | Introduced in v0.1.0.17. Connection start and delete require Setup Admin; connection reads and job reads/uploads allow Setup Admin or Meeting Operator. |
| Alerts and operations | `GET/PUT /api/v1/alert-channels`; `POST /api/v1/alert-channels/{channel_id}/test`; `GET /api/v1/alert-rules`; `PUT /api/v1/alert-rules/{rule_id}`; `GET /api/v1/alert-deliveries`; `GET /api/v1/alerts`; `POST /api/v1/alerts/{alert_id}/acknowledge`; `GET /api/v1/system-resources/latest`; `GET /api/v1/self-tests`; `POST /api/v1/self-tests/run?kind=daily` (or `weekly`); `GET /api/v1/self-test-schedules`; `PUT /api/v1/self-test-schedules/{kind}` (`daily` or `weekly`) | Authenticated; the current handlers do not add role checks to these routes. Server-derived actor fields are used where the handler accepts an authenticated body. |
| Updates and support bundles | `GET /api/v1/updates/status`; `POST /api/v1/updates/check`, `/stage`, `/prepare`; `POST /api/v1/updates/apply`; `GET /api/v1/updates/release-notes?version=`; `POST /api/v1/support-bundles`; `GET /api/v1/support-bundles/{bundle_id}/download` | Authenticated. Release notes are returned as `text/markdown`; support bundle downloads are ZIP attachments. Do not put station credentials or private data into support artifacts. |

## Request examples

These examples show the exact headers required by the HTTP boundary. Replace placeholders locally; never paste real cookies, CSRF values, bootstrap capabilities, recovery codes, stream keys, or OAuth secrets into documentation or issue reports. The `Content-Length` value must be the exact byte length of the body.

### Check authentication state

```http
GET /api/v1/auth/status HTTP/1.1
Host: 127.0.0.1:4070
```

The response reports `state` as `bootstrap_required`, `login_required`, or `authenticated`, with `schema_version: 1`. Use the platform listener port `4070` on Windows or `8787` on macOS and Ubuntu.

### Sign in

```http
POST /api/v1/auth/login HTTP/1.1
Host: 127.0.0.1:4070
Origin: http://127.0.0.1:4070
Sec-Fetch-Site: same-origin
Content-Type: application/json
Content-Length: <body-length>

{"username":"operator","password":"<password>"}
```

A successful response sets `townlight_session_v1` and `townlight_csrf_v1`. Before first-account setup, an unauthenticated API request returns `428` with `operator_bootstrap_required`; create the first account through `POST /api/v1/auth/bootstrap` with the one-time capability supplied by the installer or protected handoff.

### Read or create the station profile

Authenticated reads need the session cookie. Unsafe requests also need the CSRF header and the two same-origin headers.

```http
GET /api/v1/station HTTP/1.1
Host: 127.0.0.1:4070
Cookie: townlight_session_v1=<session>
```

```http
PUT /api/v1/station HTTP/1.1
Host: 127.0.0.1:4070
Origin: http://127.0.0.1:4070
Sec-Fetch-Site: same-origin
Cookie: townlight_session_v1=<session>; townlight_csrf_v1=<csrf>
X-TownLight-CSRF: <csrf>
Content-Type: application/json
Content-Length: <body-length>

{"station_id":"11111111-1111-4111-8111-111111111111","display_name":"Example Station","timezone":"America/Denver","expected_revision":0}
```

`station_id` must be a canonical UUID, `display_name` must be non-empty and bounded, and `timezone` must be an IANA timezone. A successful write returns the profile with its new revision; a stale `expected_revision` returns `409 revision_conflict`.

### Start a managed media ingest

```http
POST /api/v1/assets/ingest HTTP/1.1
Host: 127.0.0.1:4070
Origin: http://127.0.0.1:4070
Sec-Fetch-Site: same-origin
Cookie: townlight_session_v1=<session>; townlight_csrf_v1=<csrf>
X-TownLight-CSRF: <csrf>
Content-Type: application/json
Content-Length: <body-length>

{"job_id":"22222222-2222-4222-8222-222222222222","source_path":"C:/Media/council-meeting.mp4"}
```

`source_path` must be absolute and point to a non-empty regular file readable by the station service. On macOS or Ubuntu use an absolute Unix path. The response is `202` with an ingest job; poll `GET /api/v1/assets/ingest/jobs/{job_id}` and wait for the asset to become ready. Admission validates the real media before it can be scheduled.

### Draft, prepare, and commit a schedule item

The schedule draft uses the channel and ready asset identities returned by the station. The asset identity is the 64-character lowercase media SHA-256.

```http
PUT /api/v1/schedule/items HTTP/1.1
Host: 127.0.0.1:4070
Origin: http://127.0.0.1:4070
Sec-Fetch-Site: same-origin
Cookie: townlight_session_v1=<session>; townlight_csrf_v1=<csrf>
X-TownLight-CSRF: <csrf>
Content-Type: application/json
Content-Length: <body-length>

{"item_id":"33333333-3333-4333-8333-333333333333","revision":1,"channel_id":"44444444-4444-4444-8444-444444444444","asset_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","title":"City Council","starts_at_unix_ms":1798761600000,"duration_ms":3600000,"state":"draft"}
```

A schedule draft write requires Setup Admin or Meeting Operator. Prepare a fresh preview before committing:

```http
POST /api/v1/schedule/prepare HTTP/1.1
Host: 127.0.0.1:4070
Origin: http://127.0.0.1:4070
Sec-Fetch-Site: same-origin
Cookie: townlight_session_v1=<session>; townlight_csrf_v1=<csrf>
X-TownLight-CSRF: <csrf>
Content-Type: application/json
Content-Length: <body-length>

{"plan_id":"plan-example","schedule_item_id":"33333333-3333-4333-8333-333333333333"}
```

```http
POST /api/v1/schedule/commit HTTP/1.1
Host: 127.0.0.1:4070
Origin: http://127.0.0.1:4070
Sec-Fetch-Site: same-origin
Cookie: townlight_session_v1=<session>; townlight_csrf_v1=<csrf>
X-TownLight-CSRF: <csrf>
Content-Type: application/json
Content-Length: <body-length>

{"report_id":"report-example","plan_id":"plan-example","schedule_item_id":"33333333-3333-4333-8333-333333333333","operator_notes":"Reviewed against preview."}
```

Commit requires Setup Admin or Meeting Operator. A successful commit returns `201` with a commit report. If the commit gate blocks, the response can be `409` or `422` with the commit-plan document rather than the error envelope.

### Upload a CG image

```http
POST /api/v1/cg/images HTTP/1.1
Host: 127.0.0.1:4070
Origin: http://127.0.0.1:4070
Sec-Fetch-Site: same-origin
Cookie: townlight_session_v1=<session>; townlight_csrf_v1=<csrf>
X-TownLight-CSRF: <csrf>
Content-Type: image/png
Content-Length: <image-byte-length>

<raw PNG or JPEG bytes, up to 8 MiB>
```

This route accepts the raw image body, not multipart form data. The station bounds dimensions and decodes the image before admission, and returns the derived managed image identity. Keep the body within the route's 8 MiB limit.

### Enqueue a finished-meeting YouTube upload

The following routes are part of v0.1.0.17. Connection start requires Setup Admin and must be initiated from the station console because it completes an OAuth loopback callback. Its response contains an `authorization_url`; treat that URL and the client secret as credentials.

```http
POST /api/v1/youtube-uploads/jobs HTTP/1.1
Host: 127.0.0.1:4070
Origin: http://127.0.0.1:4070
Sec-Fetch-Site: same-origin
Cookie: townlight_session_v1=<session>; townlight_csrf_v1=<csrf>
X-TownLight-CSRF: <csrf>
Content-Type: application/json
Content-Length: <body-length>

{"asset_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","title":"City Council meeting","description":"","visibility":"private","made_for_kids":false,"expected_channel_id":"UC1234567890123456789012"}
```

`visibility` defaults to `private` when omitted and is limited to `private`, `unlisted`, or `public`. The asset must be ready managed media, and `expected_channel_id` must match the connected channel at enqueue time. The response is `202` with the upload job view. Poll `GET /api/v1/youtube-uploads/jobs/{job_id}` or `GET /api/v1/youtube-uploads/jobs?asset_id={asset_id}` for status. Errors include `409 youtube_not_connected`, `409 connection_changed`, `422 invalid_upload`, and `422 asset_unavailable`.

Job views report the original `channel_id` and, when available, `channel_title`. With `asset_id`, supply either `channel_id` to find that destination's job or `exclude_channel_id` to find the most recent job on another destination. The route returns JSON `null` when no job matches. A job can enter `needs_review` after the bounded processing checks finish. Its known video link remains available when one was recorded.

`POST /api/v1/youtube-uploads/jobs/{job_id}/recheck` uses the same login, role and CSRF requirements as enqueue, with no request body. Given a `needs_review` job with a known video for the connected channel, it starts another bounded status check for that video and returns the existing job with status `200`. A repeat request for a job already processing or ready returns the job without resetting its processing budget. The route does not start a new upload.

## Implementation map

- `crates/station-api/src/lib.rs` — HTTP parsing, dispatch, auth-gated routes, body limits, response and error envelopes
- `crates/station-api/src/auth.rs` — session cookies, CSRF, boot binding, login/bootstrap/recovery, password and role checks
- `crates/station-api/src/agent_access.rs` — public discovery renderers, `AgentAccessStore`, scoped Bearer auth, rate limiting, sanitized MCP projections, and atomic state persistence
- `crates/station-api/src/youtube_uploads.rs` — YouTube connection and upload routes
- `web/operator/src/api-client.ts` and `web/operator/src/auth-contract.ts` — bundled console request headers, CSRF handling, and auth-gate behavior
- `docs/cg-image-assets.md` — managed CG image admission and storage boundary
- `crates/station-api/src/lib.rs` tests — transport, auth, CSRF, body-limit, revision, role, and route-family behavior

When changing a route family, update this reference and the affected API or operator contract tests in the same change.
