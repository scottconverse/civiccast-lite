# Recover CivicCast Lite from GitHub

The [CivicCast Lite repository](https://github.com/scottconverse/civiccast-lite) is the starting point for a fresh machine. Clone it for development, or install the published package for your platform. The build uses the checked-in source, lockfiles and packaging scripts plus the pinned upstream inputs documented in the [build guide](BUILDING.md).

## Install the published prerelease

Download the installer and SHA256SUMS.txt from the [v0.1.0.16 prerelease](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.16). It provides Windows x64, Apple silicon macOS, and Ubuntu 26.04 amd64 packages. The release source is tag v0.1.0.16 at commit f4d94ea61f9ccf6670fe2f900b02b6303f862298. Verify the download and create a new operator using the [user manual](USER-MANUAL.md). The Mac download is Developer ID-signed, notarized, and stapled.

## Resume development or rebuild a candidate

Clone https://github.com/scottconverse/civiccast-lite.git and use main for continued development. Record the exact commit before building. Read [AGENTS.md](../AGENTS.md), the [build guide](BUILDING.md), and the [architecture overview](architecture/overview.md).

The v0.1.0.17 candidate baseline is e05c804c6704fdd8b292a39523db71dbd66a5004. A clean [GitHub-hosted installer run](https://github.com/scottconverse/civiccast-lite/actions/runs/47419149608) built Windows x64, Apple silicon macOS, and Ubuntu 26.04 amd64. GitHub no longer retains the artifacts from that run. Build new artifacts by dispatching [Build installers](https://github.com/scottconverse/civiccast-lite/actions/workflows/build-installers.yml) from a branch at the intended commit, using the corresponding version input. For the v0.1.0.17 baseline, use 0.1.0.17. For the verified signed Windows GStreamer input, enable use_signed_gstreamer. That redistributable is a [v0.1.0.13 release asset](https://github.com/scottconverse/civiccast-lite/releases/tag/v0.1.0.13).

A successful candidate build is one stage of release work. The public download still comes from v0.1.0.16. Use release assets for durable installer downloads and Actions artifacts for temporary build outputs.

## Access for signing and publishing

- Windows uses the [CivicCast signing workflow](https://github.com/scottconverse/civiccast/actions/workflows/sign-native-installer.yml) and the project Azure Trusted Signing profile. An authorized maintainer can follow the signing and assembly steps in the [build guide](BUILDING.md).
- macOS uses the [CivicCast Lite signing repository](https://github.com/scottconverse-apps/civiccast-lite-macos-signing) with Apple Developer ID and Apple notarization credentials managed in the GitHub organization. The [v0.1.0.16 signing run](https://github.com/scottconverse-apps/civiccast-lite-macos-signing/actions/runs/47208804968) passed notarization and Gatekeeper. The [v0.1.0.17 signing attempt](https://github.com/scottconverse-apps/civiccast-lite-macos-signing/actions/runs/47419379928) failed. Review the run before signing another candidate, and confirm the workflow pins the intended source commit.
- Signing and publication depend on access to those GitHub and signing accounts. Keep credentials in the configured secret stores. The source checkout needs no machine-local signing keys.

## Station data

A fresh station creates its own operator, schedule, media library, and output settings. To recover a specific station, use its protected backup, including configuration, media, journals, and recovery material. Follow the [backup and recovery instructions](USER-MANUAL.md#technical-users). Historical test-machine recovery is documented [here](history/2026-11-test-machine-handoff.md). Keep private test media, station archives, and credentials in protected storage.
