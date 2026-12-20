# CivicCast Lite

CivicCast Lite is an open-source broadcast station for local government, community media, and independent producers. Run a council meeting live on one channel while a recorded video podcast plays on another. Each channel can feed a cable headend, one RTMP or RTMPS destination, and an independent viewer website.

> **Release status (audit date 2026-12-19):** Published prerelease **v0.1.0.16** at tag `v0.1.0.16` (commit `f4d94ea`). The `main` branch audited at `e05c804` is the **unpublished v0.1.0.17 candidate**; its installer and hosted-build definitions target package `0.1.0.17` (runtime and updater version `0.1.17`), but no v0.1.0.17 release is claimed here.

[Project website](https://scottconverse.github.io/civiccast-lite/) · [Download v0.1.0.16](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.16) · [User manual](docs/USER-MANUAL.md) · [Architecture diagrams](docs/architecture/overview.md)

## Get started

1. Download the package and [SHA256SUMS.txt](https://github.com/scottconverse/civiccast-lite/releases/download/v0.1.0.16/SHA256SUMS.txt) from the [v0.1.0.16 release](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.16). Choose Windows x64, macOS on Apple silicon, or Ubuntu 26.04 amd64.
2. Follow the [new-user setup](docs/USER-MANUAL.md#new-users) to verify the package, create the first operator, and open the local console.
3. Import a recording or configure a live source. Start with one channel and verify picture and sound at each receiving endpoint.

The installers use CivicCast Lite download names. The service names and on-disk paths retain the identifiers shown in the manual.

Published v0.1.0.16 includes live RTMP and RTMPS distribution. Resumable YouTube uploads of finished meetings are present in the unpublished v0.1.0.17 candidate on `main` and are absent from v0.1.0.16. [v0.1.0.16 source](https://github.com/scottconverse/civiccast-lite/tree/v0.1.0.16) · [YouTube upload change on main](https://github.com/scottconverse/civiccast-lite/pull/11)

## How it works

The Rust station service owns scheduling, operator authentication, and SQLite state. It supervises one channel worker per enabled channel. GStreamer handles playout, source switching, and distribution. The local operator console uses React and TypeScript. Viewers can watch the station's own HLS feed over HTTPS without a platform account.

| Path | Use it for |
| --- | --- |
| Cable MPEG-TS | An IP handoff to a compatible cable headend or decoder |
| RTMP or RTMPS | YouTube or another compatible streaming service |
| Independent HLS | Your station's website using the generated viewer assets |

## Release verification and limits

The checks below are historical records tied to the published releases they name. The unpublished v0.1.0.17 candidate on `main` does not inherit these results.

**Published v0.1.0.16 (commit `f4d94ea`)** had a native installation and startup check with the original Apple silicon package and an isolated WSL installation and startup check on Ubuntu 26.04 amd64. Short real-footage playout checks ran on Halo. The journal compatibility fix was verified on Windows and Ubuntu. The final Windows x64 installer carries a verified Scott Converse Authenticode signature and timestamp. [Windows signing run](https://github.com/scottconverse/civiccast/actions/runs/47013222383)

The published v0.1.0.16 Apple silicon installer is Developer ID-signed, notarized, and stapled. Gatekeeper accepted the package, and the public download matched the published checksum. [Mac signing run](https://github.com/scottconverse-apps/civiccast-lite-macos-signing/actions/runs/47208804968)

The v0.1.0.16 Windows workspace suite reported 1,255 passes, five failures, and two ignored tests; later `main` commits address Windows CI startup and those reported test failures, but those changes belong to the unpublished v0.1.0.17 candidate and do not establish a verified `.17` package. The planned Windows and macOS endurance soaks were canceled before the corrected runs started. [Release notes](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.16)

**Published v0.1.0.14 (commit `6d03fd4`)** passed clean installation, service startup, and operator console checks on Windows x64, macOS arm64, and Ubuntu 26.04 amd64. The Windows check used the final signed installer. [Hosted build and Unix checks](https://github.com/scottconverse/civiccast-lite/actions/runs/45429657255) · [Signed Windows check](https://github.com/scottconverse/civiccast/actions/runs/45434131285)

Earlier playout and capacity checks:

- **macOS** passed short cable and portal checks at 3, 6, and 9 channels. The cable receiver also recovered picture and sound after a channel-worker restart.
- **Windows** passed a native clean install and a short three-channel cable and portal check with real recordings on Halo. An earlier nine-channel R7 test found an intermittent picture freeze.
- **Ubuntu** passed a local RTMP receiver recovery test. Physical R9 capacity and playback in YouTube's viewer remain unverified.

The 3-, 6-, and 9-channel figures describe test tiers. Capacity depends on the machine, media, encoder, and outputs.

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
