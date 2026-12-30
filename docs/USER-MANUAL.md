# CivicCast Lite user manual

This guide covers the public [v0.1.0.17 prerelease](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.17), built from source commit `bf36fa881e2118d7f891fcf65aab8d92d5cf09be`. Use the operator console to run the station. Viewers watch through an independently hosted website, a cable receiver, or a streaming provider.

## New users

### Install and open the console

Download the package for your station machine and `SHA256SUMS.txt` from the [release](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.17). Compare the downloaded file's SHA-256 digest with the matching line in the checksum file. Use `Get-FileHash -Algorithm SHA256 <file>` on Windows, `shasum -a 256 <file>` on macOS, or `sha256sum <file>` on Ubuntu. If the digest differs, download a fresh copy and check again before installing.

| Platform | Package and installation | Operator console on the station |
| --- | --- | --- |
| Windows x64 | `CivicCast-Lite-0.1.0.17-windows-x64-setup.exe`. Check with `Get-AuthenticodeSignature`. Expect a valid Scott Converse Authenticode signature. Run the setup executable with administrator approval. | `http://127.0.0.1:4070/` |
| macOS on Apple silicon | `CivicCast-Lite-0.1.0.17-arm64.pkg`. Open the package in Installer or run `sudo installer -pkg CivicCast-Lite-0.1.0.17-arm64.pkg -target /` from the download folder. The installer is signed with Apple Developer ID and notarized, with the notarization ticket stapled. | `http://127.0.0.1:8787/` |
| Ubuntu 26.04 amd64 | `CivicCast-Lite-0.1.0.17-ubuntu26-amd64.deb`. From the download folder, run `sudo apt install ./CivicCast-Lite-0.1.0.17-ubuntu26-amd64.deb`. | `http://127.0.0.1:8787/` |

The installed service binds to the station's loopback address. Open the console on the station itself. Some console titles and Windows paths display TownLight Station. macOS and Ubuntu retain the CivicCast Lab identifiers listed below.

### Create the first operator

1. On Windows, use the first-operator link supplied by the installer. On macOS and Ubuntu, have the administrator use the protected `operator-bootstrap.capability` handoff in the state directory listed below. The local setup URL has the form `http://127.0.0.1:8787/#/setup/<capability>`. Treat the one-time value and the complete link as credentials.
2. Enter the account details and choose **Create account securely**. Save the one-time recovery codes in protected storage before leaving the screen.
3. Continue to the station or sign in. For a forgotten password, use **Use a recovery code** on the sign-in screen. If the initial link expired before any account was created, have the station administrator reissue the protected handoff.

### Schedule a recorded program

1. In **Managed library**, enter an **Absolute source path** the station service can read and select **Import & verify**. Follow **Ingest and transcode jobs** until the asset shows **Ready**.
2. In **Schedule**, select the intended channel. Under **Create manual draft**, choose the ready asset, enter the title, and set the start time. Check the time against the station's programming schedule.
3. Leave **Air duration (seconds)** at the asset's measured duration to run the entire program. For a 4-hour, 25-minute meeting, the full duration is 15,900 seconds. Leave room for that duration before the next program.
4. Select **Prepare commit**. Review the channel, start, duration, conflicts, and missing-media messages. Once the preview is clear, select **Approve & commit to air**.
5. Check the committed entry and then the on-air state at the scheduled start. Watch and listen at the intended destination to confirm delivery.

Enter the start time in the station time zone shown on the form. If clocks skip or repeat that time during a daylight-saving transition, choose an unambiguous start time.

Prepare a new preview after editing the draft. **Schedule items** shows current and upcoming entries first. Use **Show more** to expand the list. If dispatch status checks end before confirmation, the console labels the displayed status as the last one it received.

### Take a live source and return to the schedule

1. Have the setup administrator configure the channel's live source and confirm the sender is feeding it. In the live takeover screen, select the correct channel and source.
2. Enter the reason and select **Request arm**. Wait for **Armed**. The five-minute arm window is the time available to take the source.
3. Select **Take Live** and **Confirm Take Live**. A live take can interrupt a scheduled program. Check **ON AIR** and verify the program on the receiving side.
4. Select **Return to Schedule**, then **Confirm Return to Schedule**. Returning partway through a recorded program can wait while the station verifies an indexed playback copy. Check which source is now on air and verify each configured destination.

### Check the three destinations

| Destination | What to check |
| --- | --- |
| Cable | Use the configured headend or transport receiver. Tune the expected service and confirm the picture advances and the sound is present. |
| YouTube | In Studio, select the intended broadcast. While the station's channel is sending, play the preview and check picture, motion, and sound. The channel's source selection and YouTube's broadcast visibility are separate controls. |
| Station website | Open the station's viewer site, choose the channel, and press **Play**. The website plays the station's own HLS feed and works independently of YouTube. |

### Upload a finished meeting to YouTube

Finished-meeting uploads are available starting in v0.1.0.17.

1. In the media library, select a **ready** meeting recording.
2. Open **Upload to YouTube**.
3. Check the **named channel**, **title**, and optional **description**.
4. Choose **audience**. Visibility defaults to **Private**. Selecting **Public** requires explicit confirmation.
5. Start the upload. You may close the console. Check progress later on the same asset.
6. Wait for **processing**, then **ready**. Select **Copy watch link**.

**Watch-link behavior.** Private links work for authorized viewers. Unlisted links work for anyone with the link. Public links are broadly visible.

**Exceptions.** If the connection expired, ask the administrator to reconnect the same channel. If status is **Needs review**, check the original destination in YouTube Studio. If the job has a known video for the currently connected channel, **Check processing again** checks that video without uploading it again.

Live outputs use an independent RTMP configuration.

[YouTube resumable uploads](https://developers.google.com/youtube/v3/guides/using_resumable_upload_protocol) · [Google OAuth 2.0 for desktop apps](https://developers.google.com/identity/protocols/oauth2/native-app)

### AI agents and public access (post-v0.1.0.17 `main`)

Main-branch builds after `v0.1.0.17` follow the **ForkCommons Agent-Ready Standard** so local AI assistants and automation tools can inspect station status cleanly while you stay in charge of anything private. The station service listens only on the station computer (`127.0.0.1`) by default; outside bots cannot reach it unless you place a reverse proxy in front of it, and the separate static viewer website stays independent.

- **Public discovery defaults ON** for station health, the catalog, and plain-text discovery guides (`/robots.txt` and `/llms.txt`).
- **AI model training crawlers default OFF** (`ai-train=no` in `robots.txt` — a polite request telling crawlers not to train on your site) unless a Setup Admin turns them on.
- **Delegated AI assistant tools (Model Context Protocol, or MCP) default OFF.** An assistant cannot call those tools unless a Setup Admin explicitly opens **Agent Access** in the operator console (`?view=agent`), enables delegated access, and creates a limited, expirable, revocable access token. You can turn access off or revoke a token in two clicks at any time, and newly created tokens are shown once so you can copy them safely.

## Technical users

### Services, state, and health

| Platform | Supervisor and service status | Private state directory |
| --- | --- | --- |
| Windows | `Get-Service TownLightStation`. Check Windows System log entries from Service Control Manager for service start failures. Check the installed version and source commit in `install-receipt.json` in the state directory. | `C:\ProgramData\TownLight Station` |
| macOS | `sudo launchctl print system/org.civiccast.lab`. The daemon sends stdout and stderr to `service.log` in the state directory. | `/Library/Application Support/CivicCast Lab/state` |
| Ubuntu | `systemctl status civiccast-lab` and `journalctl -u civiccast-lab -n 100 --no-pager`. | `/var/lib/civiccast-lab` |

Check the console's local `/health` endpoint for service availability. In the console, check the worker and on-air state for the affected channel. Recent send times show local progress. Confirm picture and sound on the receiver as a separate check.

### Configure outputs

**Cable.** Use the channel's authorized output configuration to match the headend's supported MPEG-TS transport profile. Confirm the destination, transport, service assignments, and receiver requirements with the headend operator. Test a short program at the receiver before relying on the path for a live event.

**RTMP or RTMPS.** In **Continuous streaming output**, a Setup Admin selects the channel and enters the full provider ingest URL, including its stream key. Select **Save destination**. Each channel has one continuous streaming destination. Use separate credentials when sending different channels to different YouTube broadcasts. Keep ingest URLs out of issue reports, screenshots, and shell history. **Turn off streaming** leaves configured cable and portal paths independent.

**Independent HLS portal.** Point a static HTTPS web server at the generated viewer directory. The package defaults are `public-portal` under the Windows installation directory, `/Library/WebServer/Documents/civiccast-lab` on macOS, and `/var/www/civiccast-lab` on Ubuntu. Administrators can configure an absolute path through `CIVICAST_PORTAL_ROOT`. Give the station service write access and the web server read access to that tree. Serve `.m3u8` as `application/vnd.apple.mpegurl` and `.ts` as `video/mp2t`. Revalidate live playlists and `channels.json`, use `index.html` as the default document, and disable directory listing. Keep the console, private state, and credentials outside the web root. [Portal setup](../web/portal/README.md)

### Connect a channel for YouTube uploads

These steps apply to main-branch builds with finished-meeting uploads.

1. In Google Cloud, configure a **Desktop OAuth client** and enable **YouTube Data API v3**.
2. In Lite's **Publishing** screen, enter the **Desktop client ID** and **client secret**. Enter the **exact expected channel ID**.
3. From a browser running on the station, open Google sign-in. Complete authorization for the intended channel. The on-screen response confirms the channel.
4. Keep desktop credentials and authorization links private. Keep credentials and authorization links out of screenshots.

**Expiry note.** Google External Testing grants expire on typical non-basic scopes after 7 days. Reconnect when the grant expires. Live outputs use an independent RTMP configuration.

[Google OAuth 2.0 for desktop apps](https://developers.google.com/identity/protocols/oauth2/native-app) · [YouTube Data API v3](https://developers.google.com/youtube/v3) · [OAuth token expiration](https://developers.google.com/identity/protocols/oauth2#expiration)

### Agent-Ready discovery, scoped tokens, and MCP (post-v0.1.0.17 `main`)

Main-branch builds expose discovery endpoints, a `SetupAdmin`-gated MCP service, and the **Agent Access** operator console screen (`?view=agent`) on the loopback-only `stationd` listener (`127.0.0.1` by default; state persisted atomically in `<station.db>.agent-access.json`):

- **Read-only discovery routes (no session on the loopback listener):** `GET /robots.txt` (reflects live policy via `Content-Signal`), `GET /llms.txt`, `GET /api/v1/public/openapi.json`, `GET /health`, and `GET /api/v1/ott/catalog`.
- **Operator management (`SetupAdmin` session; unsafe writes `PUT`/`POST`/`DELETE` also require CSRF + exact `Origin` / `Sec-Fetch-Site: same-origin`):**
  - `GET/PUT /api/v1/agent/policy` (`public_agents_enabled`, `ai_training_allowed`, `delegated_agents_enabled`, `rate_limit_per_minute` 1–600)
  - `GET/POST /api/v1/agent/tokens` and `DELETE /api/v1/agent/tokens/{id}`
  - `GET /api/v1/agent/audit` (bounded 250-entry log of authenticated MCP tool/protocol calls excluding `ping`; also returns `rejected_summary`, `ping_count`, `last_ping_unix_ms`, and `audit_persist_failures` so rejected probes never churn disk and `ping` floods cannot evict tool-read records)
- **Delegated MCP (`POST /api/v1/agent/mcp`):** Off by default (`403 delegated_agents_disabled`). Accepts only `Authorization: Bearer ccl_agent_...` tokens with `read` (`station_health`, `station_profile`, `public_catalog`, `list_channels`, sanitized `station_box_profile`) or `schedule_read` (`list_self_test_schedules`) scopes. Safe non-`POST` methods (`GET`, `HEAD`, `OPTIONS`) and same-origin unsafe non-`POST` requests return `405 Method Not Allowed` with `Allow: POST`; unsafe non-`POST` requests lacking matching `Origin` / `Sec-Fetch-Site: same-origin` return `403` first. Rate-limited requests and invalid-Bearer probes return `429` with computed `Retry-After` (valid tokens are checked first so failed attempts from other callers never lock out a valid token, and missing `Authorization` headers do not consume the invalid-token throttle). State and tool-read audit entries persist immediately under the store mutex. If `<station.db>.agent-access.json` is corrupt or unreadable, `stationd` quarantines it to `<station.db>.agent-access.json.corrupt.<stamp>`, persists closed defaults (`public_agents_enabled = false`, `delegated_agents_enabled = false`) across restarts until an operator updates policy, logs a warning, and continues booting normally. Operators can revoke a token anytime via `DELETE /api/v1/agent/tokens/{id}`.
- **Machine-readable install manifest:** [`install-manifest.json`](../install-manifest.json) declares `agent_readiness_level: 1` (published `v0.1.0.17` release) and `unreleased_main_level: 3` (post-`v0.1.0.17` `main` API and operator console screen), listing all three `v0.1.0.17` release packages, `SHA256SUMS.txt`, and exact `stationd auth issue-bootstrap-handoff` commands.

### Back up and recover

Before an upgrade, stop the station service during a maintenance window. Back up `station.db`, the entire `channel-journals` directory, managed media, `media-indexed-resume`, service configuration, and protected credentials as a consistent set. Include every journal generation, manifest, and active file. Preserve paths, ownership, and permissions. Keep operator recovery codes in separate protected storage.

Retain the station's `station-master.key` on macOS and Ubuntu. On macOS the file is in `/Library/Application Support/CivicCast Lab/credentials`. The Ubuntu unit loads it from `/etc/civiccast-lab/credentials/station-master.key` through systemd. Windows protects stored credentials with machine DPAPI. Verify credential recovery before relying on restored state on another machine.

Version 0.1.0.16 reads mixed-version journal history. If journal validation fails, leave the journal files in place and preserve the complete station state and logs. For rollback, stop the service and use the installer that matches your state backup. After restore, confirm service health, sign-in, media readiness, the schedule, channel state, and playback at each receiver.

Journal manifests bind sealed and active files to their filesystem identities. A file-by-file copy can change those identities even when every byte matches. For a same-machine rollback, retain the original state tree and restore it with an identity-preserving operation, such as a same-volume rename while the service is stopped. Keep the original manifest and its files together.

### Diagnose problems

| Symptom | Where to look |
| --- | --- |
| Console unavailable | Check the local port, service status, and supervisor logs. |
| Media stays unready | Check the ingest job's reason, source readability, and available disk space. |
| Commit blocked | Check the preview for missing media, conflicting times, and duration. Correct the draft and prepare again. |
| Indexed resume pending or unavailable | Check asset readiness, derivative preparation logs, disk space, and the next scheduler tick. The scheduler defers the switch, retains healthy current output, and retries while the window is eligible. |
| Journal startup error | Check the service log and channel journal. Mixed-version journal history is retained. Leave the journal in place and preserve full matching state and logs on startup error. Stop before manual deletion or editing and use a matching backup for rollback. |
| RTMP shows progress but the provider preview is blank | Confirm the channel and matching broadcast in the provider UI, and check the provider's ingest status and preview player. |
| Portal stays stale | Check the generated channel list, playlist and newest segments, then verify the server's MIME types and cache behavior. Resume playback manually if browser policy prevents autoplay. |
| Sound continues but picture freezes | Capture the channel, precise time, source type, receiver, and whether another destination shows the same behavior. Keep the capture and corresponding logs together. |

For capacity checks, record the package version, host, active channels, source types, destinations, and receiver results. See the [release notes](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.17) for current evidence and open checks.

## Architecture

The station manages the library, schedule, operators, and configuration. One worker per enabled channel selects a scheduled recording, a live take, or fallback. The service checks the journal before replacement and reconciles the schedule when ready. Partway MPEG-TS playback from a fresh branch uses an indexed copy.

```mermaid
flowchart LR
  Operator["Local operator console"] --> Station["stationd"]
  PublicAgent["Public agent or browser"] -->|"GET /health, /robots.txt, /llms.txt, /api/v1/ott/catalog"| Station
  DelegatedAgent["Scoped Bearer agent"] -->|"POST /api/v1/agent/mcp (off by default)"| Station
  Station --> Schedule[("Schedule, config, and agent-access.json")]
  Station <-->|"Commands and events"| Worker["One worker per enabled channel"]
  Worker --> Cable["Cable receiver"]
  Worker --> RTMP["Optional nonblocking RTMP or RTMPS publisher with bounded handoff"]
  Worker --> HLS["Independent HLS viewer website"]
```

The operator console uses a loopback address. Expose only the generated viewer directory through the website's HTTPS server. Keep station state, media, and credentials outside that directory.

The [full architecture](architecture/overview.md) includes diagrams of the runtime and trust boundaries, media routing, scheduled takes, indexed resume, and worker restart. See the [README](../README.md) for release status and test results.
