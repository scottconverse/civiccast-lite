# CivicCast Lite

CivicCast Lite is an open-source broadcast station for local government, community media, and independent producers. [A Fork Commons project](https://forkcommons.org/public-media.html#shipping-now). Run a council meeting live on one channel while a recorded video podcast plays on another. Each channel can feed a cable headend, one RTMP or RTMPS destination, and an independent viewer website.

> **Current prerelease:** [v0.1.0.17](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.17), built from tag `v0.1.0.17` at `bf36fa8`.

[Project website](https://scottconverse.github.io/civiccast-lite/) · [Download v0.1.0.17](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.17) · [User manual](docs/USER-MANUAL.md) · [Architecture diagrams](docs/architecture/overview.md)

## Get started

1. Download the package and [SHA256SUMS.txt](https://github.com/scottconverse/civiccast-lite/releases/download/v0.1.0.17/SHA256SUMS.txt) from the [v0.1.0.17 release](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.17). Choose Windows x64, macOS on Apple silicon, or Ubuntu 26.04 amd64.
2. Follow the [new-user setup](docs/USER-MANUAL.md#new-users) to verify the package, create the first operator, and open the local console.
3. Import a recording or configure a live source. Start with one channel and verify picture and sound at each receiving endpoint.

The installers use CivicCast Lite download names. The service names and on-disk paths retain the identifiers shown in the manual.

CivicCast Lite supports live RTMP and RTMPS distribution and resumable YouTube uploads of finished meetings. The [operator manual](docs/USER-MANUAL.md#upload-a-finished-meeting-to-youtube) covers the upload workflow.

## How it works

The Rust station service owns scheduling, operator authentication, and SQLite state. It supervises one channel worker per enabled channel. GStreamer handles playout, source switching, and distribution. The local operator console uses React and TypeScript. Viewers can watch the station's own HLS feed over HTTPS without a platform account.

| Path | Use it for |
| --- | --- |
| Cable MPEG-TS | An IP handoff to a compatible cable headend or decoder |
| RTMP or RTMPS | YouTube or another compatible streaming service |
| Independent HLS | Your station's website using the generated viewer assets |

## Release verification and limits

**Published v0.1.0.17 (commit `bf36fa8`)** resolves the December 19 audit findings. See the [release notes](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.17) for the checks and downloads for this build.

**Published v0.1.0.16 (commit `f4d94ea`)** had a native installation and startup check with the original Apple silicon package and an isolated WSL installation and startup check on Ubuntu 26.04 amd64. Short real-footage playout checks ran on Halo. The journal compatibility fix was verified on Windows and Ubuntu. The final Windows x64 installer carries a verified Scott Converse Authenticode signature and timestamp. [Windows signing run](https://github.com/scottconverse/civiccast/actions/runs/47013222383)

The published v0.1.0.16 Apple silicon installer is Developer ID-signed, notarized, and stapled. Gatekeeper accepted the package, and the public download matched the published checksum. [Mac signing run](https://github.com/scottconverse-apps/civiccast-lite-macos-signing/actions/runs/47208804968)

The v0.1.0.16 Windows workspace suite reported 1,255 passes, five failures, and two ignored tests; later `main` commits address Windows CI startup and those reported test failures, and v0.1.0.17 includes those corrections. The planned Windows and macOS endurance soaks were canceled before the corrected runs started. [Release notes](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.16)

**Published v0.1.0.14 (commit `6d03fd4`)** passed clean installation, service startup, and operator console checks on Windows x64, macOS arm64, and Ubuntu 26.04 amd64. The Windows check used the final signed installer. [Hosted build and Unix checks](https://github.com/scottconverse/civiccast-lite/actions/runs/45429657255) · [Signed Windows check](https://github.com/scottconverse/civiccast/actions/runs/45434131285)

Earlier playout and capacity checks:

- **macOS** passed short cable and portal checks at 3, 6, and 9 channels. The cable receiver also recovered picture and sound after a channel-worker restart.
- **Windows** passed a native clean install and a short three-channel cable and portal check with real recordings on Halo. An earlier nine-channel R7 test found an intermittent picture freeze.
- **Ubuntu** passed a local RTMP receiver recovery test. Physical R9 capacity and playback in YouTube's viewer remain unverified.

The 3-, 6-, and 9-channel figures describe test tiers. Capacity depends on the machine, media, encoder, and outputs.

## Agent-Ready access (Level 3 backend, unreleased on `main`)

Post-`v0.1.0.17` source builds implement **Level 3** of the [ForkCommons Agent-Ready Standard](https://github.com/forkcommons/.github/blob/main/docs/AGENT-READY-STANDARD.md) on the loopback-only `stationd` listener (`127.0.0.1` by default — external agents reach it only if you front it with a reverse proxy; the separate static HLS viewer site is independent), including the clickable **Agent Access** operator console screen (`?view=agent`):

- **Discovery (read-only on the listener):** `GET /robots.txt` (dynamic `Content-Signal` directive from operator policy; `ai-train=no` requests crawlers not to train, rather than blocking at the network layer), `GET /llms.txt`, and read-only `GET /api/v1/public/openapi.json` (plus existing `/health` and `/api/v1/ott/catalog`).
- **Operator controls (`SetupAdmin` session; unsafe writes also require CSRF):** `GET/PUT /api/v1/agent/policy`, `GET/POST /api/v1/agent/tokens`, `DELETE /api/v1/agent/tokens/{id}`, and `GET /api/v1/agent/audit`.
- **Scoped Bearer MCP:** `POST /api/v1/agent/mcp` (default **disabled** via `delegated_agents_enabled = false`) accepts only `Authorization: Bearer ccl_agent_...` tokens with `read` or `schedule_read` scopes, sliding-window rate limits plus invalid-Bearer throttling (`429` + `Retry-After`) that checks valid tokens first so invalid-token floods cannot lock out valid agents, sanitized projections for `list_channels` and `station_box_profile`, bounded in-memory ping and rejected-call counters (so `ping` floods cannot evict tool-read audit logs and rejected probes never churn disk), retained inactive-token pruning (oldest-inactive first), immediate mutex-serialized state persistence (eliminating flush races and lost tool-read audit entries), and fail-closed `{db}.agent-access.json` recovery (corrupt/unreadable sidecars are quarantined to `{db}.agent-access.json.corrupt.<stamp>` and boot with both `public_agents_enabled = false` and `delegated_agents_enabled = false`; atomic `MoveFileExW` on Windows, rename + propagated dir sync on Unix). Safe non-`POST` methods (`GET`, `HEAD`, `OPTIONS`) and same-origin unsafe non-`POST` requests return `405 Method Not Allowed` with `Allow: POST`; unsafe non-`POST` requests lacking matching `Origin` / `Sec-Fetch-Site: same-origin` return `403` first.
- **Install manifest:** [`install-manifest.json`](install-manifest.json) declares `agent_readiness_level: 1` for the published `v0.1.0.17` installers and `unreleased_main_level: 3` for the post-`v0.1.0.17` backend on `main`, listing Windows x64, macOS Apple silicon, and Ubuntu 26.04 amd64 packages, `SHA256SUMS.txt`, and platform `stationd auth issue-bootstrap-handoff` commands.

## Project links

- [Technical user guide](docs/USER-MANUAL.md#technical-users)
- [Architecture section](docs/USER-MANUAL.md#architecture) and [full architecture diagrams](docs/architecture/overview.md)
- [Independent viewer portal setup](web/portal/README.md)
- [Recover the project from GitHub](docs/RECOVERY.md)
- [Build and package from source](docs/BUILDING.md), [contributing](CONTRIBUTING.md), and [project history](SEPARATION.md)
- [Internal loopback API reference](docs/API.md) — route families, authentication, body limits, and examples for the current source tree; not a published compatibility contract
- v0.1.0.16 first-party code and documentation use Apache-2.0. Bundled components retain their own terms. [Release license](https://github.com/scottconverse/civiccast-lite/blob/v0.1.0.16/LICENSE) · [Release third-party notices](https://github.com/scottconverse/civiccast-lite/blob/v0.1.0.16/THIRD-PARTY-NOTICES.md)
- The `main` source branch has separate [code](LICENSE-CODE) and [documentation](LICENSE-DOCS) license files.

CivicCast Lite developed from the Rust Townlight Station project. [CivicCast](https://github.com/scottconverse/civiccast) and the [Townlight meeting recorder](https://github.com/townlight/station/tree/main/beta-1) are separate projects.
