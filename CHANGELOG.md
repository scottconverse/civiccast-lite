# CivicCast Lite changelog

Only entries under a versioned release heading describe published releases. `main` work stays under an unreleased candidate heading until the release is built, verified, signed where required, and published.

## [Unreleased]

### Added

- ForkCommons Agent-Ready Standard **Level 3 backend** in `station-api`: public `/robots.txt` (dynamic `Content-Signal`), `/llms.txt`, and `/api/v1/public/openapi.json`; `SetupAdmin` session operator routes (unsafe writes also require CSRF: `/api/v1/agent/policy`, `/api/v1/agent/tokens`, `/api/v1/agent/audit`); and scoped Bearer `POST /api/v1/agent/mcp` (default disabled, rate-limited, sanitized `station_box_profile` and `list_channels` summaries, atomic file replace via `MoveFileExW` on Windows / rename + dir sync on Unix, zero audit disk writes on rejected calls).
- Integration test `crates/station-api/tests/agent_access_api.rs` and root `install-manifest.json` aligned with the published `v0.1.0.17` Windows, macOS, and Ubuntu installers.

### Fixed

- Added `"Allow"` to `ALLOWED_RESPONSE_HEADERS` and `405 => "Method Not Allowed"` in `write_response`; guarded `Authorization` prefix matching against UTF-8 char-boundary panics; bounded persisted audit target/outcome lengths; updated 3 `#[cfg(test)]` callers in `station-api`.
- Added the **Agent Access** operator console screen (`?view=agent`, `web/operator/src/agent-access.tsx` + `agent-access-contract.ts`) with SetupAdmin role gating, policy toggles (`public_agents_enabled`, `ai_training_allowed`, `delegated_agents_enabled`, `rate_limit_per_minute`), scoped token creation with one-time copyable reveal, two-click instant revocation, activity metrics (`ping_count`, `rejected_summary`, `audit_persist_failures`), audit log table, unit tests, and Edge Playwright browser tests. Updated `dist/*`, `/llms.txt`, `docs/llms.txt`, `README.md`, `docs/API.md`, `docs/USER-MANUAL.md`, and `docs/index.html`.
- Hardened `agent_access.rs` after Wave 1 Six-Desk and pre-merge dual audits: fail-closed startup recovery on corrupt/unreadable `{db}.agent-access.json` (quarantined to `.corrupt.<stamp>`, setting and persisting both `public_agents_enabled = false` and `delegated_agents_enabled = false` across restarts until an operator updates policy), `rate_limit_per_minute` load clamping, separated in-memory `ping` counters so `ping` floods cannot evict tool-read audit logs, bounded in-memory `rejected_summary` + `audit_persist_failures` exposed on `GET /api/v1/agent/audit`, oldest-inactive-first token pruning + stale `rate_windows` sweeping, invalid-Bearer `429` throttling that checks valid tokens first (preventing valid-agent lockout and ignoring missing `Authorization` headers), immediate mutex-serialized sidecar persistence (removing the 2s flush throttle so revoked tokens cannot resurrect and tool-read records persist immediately), propagated Unix dir-sync errors, honest API-only `/llms.txt` note including `DELETE /api/v1/agent/tokens/{id}`, and `install-manifest.json` updated to `agent_readiness_level: 1` / `unreleased_main_level: 3`.
- Expanded `crates/station-api/tests/agent_access_api.rs` with focused regression tests, updated `docs/llms.txt`, `SECURITY.md`, `README.md`, `docs/API.md`, `docs/USER-MANUAL.md`, and `docs/index.html`, pinned the remaining 3 floating Actions refs in `windows-kernel.yml`, and added a SHA-pinned `forkcommons-agent-check` manifest check job.
- Updated `docs/USER-MANUAL.md` (fixed stale `0.1.0.16` package filenames to `0.1.0.17`, added non-technical, technical, and architecture Mermaid coverage), `docs/architecture/overview.md` (updated baseline to `v0.1.0.17` and added agent/MCP trust-boundary diagram), `docs/API.md`, `README.md`, and `docs/index.html`.

## [v0.1.0.17](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.17)

Published as a prerelease from `bf36fa8`. The December 19, 2026 audit used `e05c804` as its baseline.

### Added

- Resumable YouTube uploads for finished meetings from ready managed media, including a channel-bound OAuth connection flow and upload enqueue/status views. This release introduces these routes and console workflows.

### Changed

- Installer, hosted-build workflow, and related sandbox and proof scripts identify package version `0.1.0.17` (runtime and updater version `0.1.17`).

### Fixed

- Keep the full operator sidebar accessible and clarify sign-in, sign-out, policy loading, and Health alert retries.
- Separate unavailable and empty viewer catalogs, allow immediate retry, and restore the selected channel on browser Back and Forward.
- Refresh schedule timing before takes, skip repeated initialization on verified steady-state database opens, and let finished-meeting uploads progress during other publishing work.
- Bound YouTube processing attempts, preserve the original destination for previous jobs, and require fresh confirmation after a definite connection rejection.
- Run relevant pull-request checks for operator-console and binary-only changes.
- Changes merged at `94abe74` address Windows Rust kernel CI startup and the five reported Windows workspace test failures.

## [v0.1.0.16](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.16)

- The playout engine lets retired GStreamer recording inputs shut down before releasing them, reducing interruptions at scheduled transitions.
- The station prepares indexed playback copies of MPEG-TS recordings in the background to improve seek and resume accuracy. It preserves the original recordings.
- The station can read durable channel journal records from v12 and v13. The live station-worker protocol uses v14.
- Removed unwired analytics, production control room, remote contribution, and subscription contract crates.
- First-party code and documentation in this release use Apache-2.0. Third-party components retain their terms. [Release license](https://github.com/scottconverse/civiccast-lite/blob/v0.1.0.16/LICENSE)
- All three packages include build provenance. The macOS package includes a GStreamer plugin and license inventory, and its installer unloads the previous station job before loading the new one. The Ubuntu package uses Cargo's release profile.
- The public Apple silicon installer is Developer ID-signed, notarized, and stapled. [Mac signing run](https://github.com/scottconverse-apps/civiccast-lite-macos-signing/actions/runs/47208804968)

## [v0.1.0.14](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.14)

- Manual schedule times and previews use the station profile’s time zone. The console asks for a different time if the entered wall time is skipped or repeated during a daylight-saving transition.
- The console updates on-air readiness independently of alerts and other panels. If readiness cannot be fetched, the console shows it as unavailable.
- Editing a manual draft requires a new approval preview. The channel schedule shows current and upcoming items first and lets operators expand the list.
- The console retries an interrupted dispatch status check and shows when dispatch status cannot be refreshed.
- A failed station read offers a retry. Failed start or stop requests show an error on the affected channel, and background refreshes preserve unsaved alert rule edits.
- The Windows installer loads the PowerShell modules it needs to verify and extract the bundled TSDuck runtime.
- The macOS station service initializes its GStreamer registry without opening a desktop session.

## [v0.1.0.13](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.13)

- Published packages for Windows x64, macOS on Apple silicon, and Ubuntu 26 amd64.
- The signed Windows installer embeds a rebuilt GStreamer 1.28.6 installer with a signed setup engine. That Windows package passed a clean install and a short three-channel cable and HLS playout check on Halo.
- A GitHub Actions run from the release tag rebuilt all three installer candidates and verified the signed GStreamer input in the Windows candidate.

## [v0.1.0.12](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.12)

- Published packages for Windows x64, macOS on Apple silicon, and Ubuntu 26 amd64.
- The independent HLS viewer can resume after a connection interruption.
- Ubuntu accepts the protected credential ACL created by systemd.
- CivicCast Lite is the public project name. The v0.1.0.12 packages retain the filenames and service identifiers they shipped with.

## Inherited Townlight Station changes

> Windows delivery: this package is included in [MSI 1.7.0.1](https://github.com/townlight/townlight/releases/tag/townlight-beta-1-windows-1.7.0.1); [installed acceptance](https://github.com/townlight/townlight/releases/download/townlight-beta-1-windows-1.7.0.1/ACCEPTANCE-Windows-1.7.0.1.md) applies only to the identified artifact. Earlier entries retain their original release context.


All notable changes to TownLight Station will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## Inherited unreleased changes at separation

> Historical Townlight Station notes inherited at separation. They are retained as recorded and are not CivicCast Lite release notes for v0.1.0.16 or v0.1.0.17.

### Changed

- Replaced the withdrawn one-station-week/three-station-week commissioning checks with the current
  exact-candidate fresh-install, configure, run, restart, and four-to-eight-hour beta-soak evidence
  boundary. Added an honest public project-status report and marked historical proof language as
  superseded without changing the candidate-specific records.

### Added

- Commissioning now uses the canonical 11-screen operator workflow over the server's 22 ordered
  authority checks. Every current check is assigned exactly once; missing, unknown, or duplicated
  authority remains visibly blocked with its evidence, and an unmapped server-selected current step
  overrides stale browser navigation instead of falling back to a different screen. Publishing and
  automation gaps use explicit server-owned routes to their existing setup workspaces. The displayed
  30-minute objective is labeled as an operator target that still requires separate timed proof.

- The live-audio worker process proof now waits for a bounded real UDP datagram from its generated
  fixture before transferring the input port to the worker. This removes a fixed startup sleep that
  could race under load while retaining the end-to-end decoded-audio amplitude assertion.

- Added a bounded, deterministic as-run runtime-projection foundation that accepts
  only already authenticated catalog/schedule-enriched journal takes, exposes
  explicit unavailable states, and renders escaped UTC CSV/XMLTV without asserting
  export delivery or field proof.

- Added single-writer SQLite persistence for a bounded as-run projection checkpoint
  and append-only immutable projection evidence. Exact replay is durable and
  idempotent across restart; conflicting evidence and checkpoint rollback fail closed.

- Added authenticated Setup Admin/Meeting Operator bounded as-run page and CSV/XMLTV
  export reads with server-attributed append-only access audit records. No browser
  route can submit an aired fact, catalog binding, schedule binding, or projection.

- Added a trusted durable-journal adapter for timed scheduled-airing events. It
  persists replay-safe projections with exact schedule/catalog joins where
  available, and explicitly marks unavailable taxonomy/authority and untimed gaps.

- The operator console now includes a Publishing authority workspace. Enabled Setup Admins can
  create and revise bounded account and target records with the server's exact compare-and-swap
  revision, while permitted readers can inspect redacted current records, bounded immutable
  history, and the authoritative commissioning readiness state. The browser accepts no credential
  secret or trusted connection-test evidence and explicitly distinguishes connection authority
  from publication, delivery, receiver acceptance, and audience reach.

- Caption egress evidence now has an append-only SQLite authority bound to the exact installed
  candidate/source commit, channel output configuration and sink, committed schedule report and
  asset, caption policy revision, caption track revision/digest, proof-owned MPEG-TS artifact hash,
  and independent decoded-text digest. Verified outcomes require nonempty decoded cues and exact
  expected/decoded count and digest equality; stale policy, track, schedule, or output bindings fail
  closed. The independent decoder now accepts only an exact executable path, hashes that decoder,
  bounds capture/output size and execution time, parses its SRT result, and hashes canonical semantic
  text; a real generated CEA-708 MPEG-TS capture proves the path. Durable proof jobs now bind the
  precomputed expected window, enforce one active request per channel/sink, advance by leased CAS,
  recover expired work without retaining partial capture facts, and atomically append the immutable
  proof with terminal completion. Authenticated per-channel APIs now create those jobs from bounded
  operator intent only: the server requires the exact acknowledged asset on a fresh on-air runtime,
  selects a future cue-bearing window, derives policy/track/candidate/configuration facts, rejects
  forged authority fields, and exposes channel-scoped job status plus bounded proof history. The
  channel controller now serializes caption and loudness use of the exact final-sink capture tap,
  renews leases while waiting/capturing/analyzing, starts only inside the bounded scheduled on-air
  window, verifies every worker identity and artifact digest, atomically promotes the proof-owned
  transport, independently decodes it off-loop, rechecks candidate/configuration authority at the
  final write boundary, and atomically records either verified or honest mismatch evidence. Disabled
  or controllerless channels and every operational failure become durable failed truth while cleanup
  removes only deterministic TownLight-owned artifacts. The service uses only a private absolute
  decoder path, and the installer now stages a pinned hash-verified BtbN LGPL FFmpeg executable and
  its license with decoder hashes in the candidate and installation receipts.

- Asset caption authority now stores bounded, ordered, non-overlapping cue sets against the exact
  content-addressed media identity, language, and CEA service. Writes require ready media, reject
  on-air mutation and identity rebinding, use compare-and-swap revisions, and append a complete
  immutable cue snapshot for every accepted change. Authenticated asset routes expose compact track
  lists and full current/audit reads; only Setup Admins may replace cue authority, and caller-forged
  actor, audit, path identity, stale revision, oversized body, or occupied service slots fail closed.
  The Media console now provides a responsive per-asset editor with bounded WebVTT/SRT import,
  timing/text validation, source provenance, current cue digest, and immutable revision visibility.
  Scheduled playout now selects the channel-policy-matching track only after the exact asset take is
  acknowledged, translates the committed media offset into bounded worker-relative cue delays,
  catches up still-active cues, skips expired cues, and fails visibly on a mismatched worker
  acknowledgment without treating dispatch as decode-back proof.

- Setup Admins can now persist a stopped-channel CEA-708/disabled policy with bounded service and
  language metadata through the operator console and an audited revision-guarded API. Worker
  protocol v7 carries the exact durable authority before Ready; the media graph applies the selected
  service and rejects caption cues when the policy is disabled or absent.

- Setup Admins can now append accepted or rejected external receiver evidence for an exact enabled
  output. The server binds each immutable receipt to the authenticated actor, verified installed
  candidate, and canonical output configuration; stale receipts remain historical and cannot turn
  headend readiness or commissioning green. Local transport and external evidence remain separate in
  both the API and operator console.

- Output proof now captures the exact selected UDP/SRT branch rather than a shared loudness/mux
  variant. The bounded request supports the required ten-minute commissioning sample, migrates
  existing proof/job tables without losing history, and advances commissioning only for a current
  candidate/configuration-bound passing 600-second proof.

- Commissioning support bundles now receive an append-only operator-attributed receipt only when the
  server can bind them to a completed guided broadcast. The commissioning report reopens the
  managed ZIP and verifies its current size and SHA-256; missing or changed bytes fail closed.

- StationBox network readiness now uses the configured Windows Time source for a bounded
  three-sample UDP request/reply proof. A hostname-backed completed exchange proves name resolution;
  SRT, arbitrary destinations, headend delivery, and receiver acceptance remain explicitly unknown.

- A shared-machine Windows Sandbox ownership guard now serializes pre-launch checks, rejects any
  active or unknown sandbox owner, records only exact harness-launched process identity in immutable
  evidence, and contains no broad cleanup or process-termination path. Its exact-name process
  snapshot works under the ordinary user token instead of requiring elevated CIM access. Read-only
  checks now report `none_observed`, exact TownLight ownership, or `external_or_unclaimed` instead
  of calling an idle instant "available"; every observed process remains a no-touch launch blocker.
  The clean-install harness uses that guard as its only launch path, mounts only the exact candidate,
  installer verifier, and guest harness as separate read-only inputs, writes only to a dedicated
  TownLight ProgramData evidence boundary, authenticates the exact clean commit and installer on
  both sides, and waits for guest-authored evidence without terminating the shared Sandbox host.

- Windows development Cargo execution now starts through a checked-in GStreamer environment wrapper,
  with the target runner retained as a second fail-closed boundary, preventing test binaries and their
  child processes from opening modal missing-runtime dialogs.

- Installer preflight now rejects an existing TownLight application tree, service, or matching AppId uninstall registration before `ssInstall` can replace binaries, remove the private runtime, or stop a working service. It atomically claims an empty candidate directory, uses no-overwrite file staging, rejects an existing runtime root, and rolls back only candidate-owned application/services. The full setup executable is clean-install/reinstall-only; signed maintenance updates remain the in-place path, while ProgramData preserved by uninstall still permits reinstall.

- Fresh TownLight Station repository and native Rust control-plane foundation.
- Versioned station-profile read/write API with typed JSON errors.
- SQLite WAL persistence using the database runtime included with Windows.
- Validation for station identity, operator-visible name, and IANA timezone.
- HTTP health endpoint and end-to-end transport tests.
- Optimistic revision checks that reject stale station-profile updates without losing the winning change.
- Acyclic workspace boundaries for the domain model, SQLite storage, HTTP API, and `stationd` process.
- Versioned, bounded command and event frames for the channel-worker boundary, including incompatible-version and truncation rejection.
- Durable per-channel event journals with checksums, strict sequences, identity isolation, synchronized writes, restart recovery, and visible corruption failures.
- Executable `channel-worker` process that journals readiness, heartbeat, plan, rejection, and shutdown events before emitting them.
- Local-only duplex Windows named-pipe transport with a protected ACL, first-instance ownership, scoped names, and process-level command/event contract tests.
- Station-side worker supervisor with bounded launch and response waits, startup handshake validation, strict identity and sequence checks, restart recovery, acknowledged shutdown, and forced cleanup on failure or drop.
- Programmatically built persistent GStreamer video graph with raw fallback/program selection, OpenH264 encoding, uninterrupted MPEG-TS muxing, UDP output, bounded switch acknowledgement, and machine tests that verify TS framing and per-PID continuity across switches.
- Persistent stereo AAC joins the video graph through a synchronized source selector and sample-domain rate adjuster; the UDP proof now rejects missing A/V streams, backward PTS, and excessive A/V timing divergence across source switches.
- Native media validation and atomic SHA-256-addressed ingest with stored-copy revalidation and idempotent duplicate handling.
- Dynamic real-file decode into an already-running channel graph, live-clock source alignment, one-segment output timing, and ten-run fallback/file/fallback transport stress proof.
- Durable worker commands and events for identity-verified asset load, on-air take, and fallback return; the supervised process proof recovers the full transition journal after restart.
- Heap-backed media hashing avoids overflowing the constrained Windows worker main-thread stack.
- Transactional replacement of prepared file legs while fallback stays live, including generation-scoped GStreamer elements, ordered decoder teardown, canonical video-rate repair, and repeated two-asset worker/journal proof.
- Typed schedule and commit-to-air domain with active overlap, missing/unready/short-media, nearest-gap, adjacency, and time-overflow checks.
- SQLite schedule authority and loopback JSON endpoints that rerun the gate under a write lock and atomically persist operator approval before dispatch; race failures leave no report and do not change the draft item.
- Validated channel/output configuration plus daemon-owned per-channel orchestration that preloads approved assets, takes them at their scheduled start, returns to fallback at their scheduled end, and advances dispatch state only after durable worker acknowledgments.
- Crash reconciliation for queued and acknowledged schedule work: a replacement worker reloads the content-addressed asset and retakes it only while its committed time window remains active.
- Forward migration of the dispatch-status constraint so existing approval rows survive introduction of the terminal `completed` state.
- Exact-candidate installed-machine proof of timed asset preload, on-air take, fallback return, worker shutdown, database status, and durable per-channel journal evidence.
- Managed media-ingest API that is the only public route to `ready`: it validates real A/V, atomically copies and hashes into the station library, revalidates stored bytes, and rejects caller-declared readiness or invalid sources without library pollution.
- Durable background media-ingest jobs with visible pending/running/completed/failed state, atomic job-plus-asset completion, duplicate identity rejection, readable failure details, attempt counts, and automatic retry recovery after daemon interruption.
- Media-readiness dashboard and bounded upcoming-schedule missing-media alerts that check the filesystem, plus a Commit-to-Air gate that rejects formerly ready assets whose admitted file disappeared.
- Durable local, USB, and SMB/NAS watch-folder configuration and scan health, with extension filtering, size-and-mtime settle windows, persistent restart-safe observations, deterministic deduplication, post-copy identity verification, and bounded retry backoff for transient source failures.
- Ingest-time EBU R128 integrated-loudness analysis with atomic per-asset persistence, a -24 LUFS ±2 LU gate, operator-readable normalization guidance, per-asset readiness detail, dashboard visibility, and installer enforcement of the required private-runtime analyzer.
- Channel-worker ownership of fallback graph startup and shutdown, with supervisor proof that durable readiness corresponds to real MPEG-TS output.
- Native Windows Service Control Manager hosting for `stationd`, including loopback-only service configuration, cooperative stop and operating-system shutdown, startup status, persistent data-directory creation, and a machine-proven install/start/health/stop lifecycle.
- Self-contained elevated Windows installer with a hash-pinned private GStreamer runtime, delayed-auto service recovery, activation health gate, immutable candidate receipt, failed-install rollback, uninstall, and station-data-preserving reinstall proof.
- HTTP `Expect: 100-continue` support so standard Windows clients can submit API bodies without a request-body deadlock.
- Blocking per-client sockets behind the cooperative nonblocking listener, eliminating a Windows race that aborted clients which did not send request bytes immediately after connecting.

### Fixed

- Unattended clean installation no longer rolls back a healthy, exact candidate merely because the
  host cannot launch an interactive browser. Silent setup still queries the service-owned auth
  state and provisions the same protected one-time bootstrap authority, but leaves that authority
  in its ACL-protected handoff instead of exposing it or making console launch an activation gate.
