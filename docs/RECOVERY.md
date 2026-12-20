# Recover CivicCast Lite from GitHub

The [CivicCast Lite repository](https://github.com/scottconverse/civiccast-lite) is the starting point for a fresh machine. Clone it for development, or install the published package for your platform. The build uses the checked-in source, lockfiles and packaging scripts plus the pinned upstream inputs documented in the [build guide](BUILDING.md).

## Install the published prerelease

Download the installer and SHA256SUMS.txt from the [v0.1.0.17 prerelease](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.17). It provides Windows x64, Apple silicon macOS, and Ubuntu 26.04 amd64 packages. The release source is tag v0.1.0.17 at commit bf36fa881e2118d7f891fcf65aab8d92d5cf09be. Verify the download and create a new operator using the [user manual](USER-MANUAL.md). The Mac download is Developer ID-signed, notarized, and stapled.

## Resume development or rebuild a candidate

Clone https://github.com/scottconverse/civiccast-lite.git and use main for continued development. Record the exact commit before building. Read [AGENTS.md](../AGENTS.md), the [build guide](BUILDING.md), and the [architecture overview](architecture/overview.md).

To reproduce the release build, dispatch [Build installers](https://github.com/scottconverse/civiccast-lite/actions/runs/50592204542) at tag `v0.1.0.17` with `version=0.1.0.17`. For the verified signed Windows GStreamer input, enable `use_signed_gstreamer`. That redistributable is a [v0.1.0.13 release asset](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.13).

Use release assets for durable installer downloads and Actions artifacts for temporary build outputs.

## Access for signing and publishing

- Windows uses the [CivicCast signing workflow](https://github.com/scottconverse/civiccast/actions/workflows/sign-native-installer.yml) and the project Azure Trusted Signing profile. An authorized maintainer can follow the signing and assembly steps in the [build guide](BUILDING.md).
- macOS uses the [CivicCast Lite signing repository](https://github.com/scottconverse-apps/civiccast-lite-macos-signing) with Apple Developer ID and Apple notarization credentials managed in the GitHub organization. Dispatch the workflow with the exact product release tag. [v0.1.0.17 signing run](https://github.com/scottconverse-apps/civiccast-lite-macos-signing/actions/runs/50592204573)
- Signing and publication depend on access to those GitHub and signing accounts. Keep credentials in the configured secret stores. The source checkout needs no machine-local signing keys.

## Station data

A fresh station creates its own operator, schedule, media library, and output settings. To recover a specific station, use its protected backup, including configuration, media, journals, and recovery material. Follow the [backup and recovery instructions](USER-MANUAL.md#technical-users). Historical test-machine recovery is documented [here](history/2026-11-test-machine-handoff.md). Keep private test media, station archives, and credentials in protected storage.
