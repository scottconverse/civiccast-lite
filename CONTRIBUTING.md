# Contributing

CivicCast Lite was developed in small, executable vertical slices.

## Setup

1. Install the pinned toolchain for your platform from [Build and package CivicCast Lite](docs/BUILDING.md): Rust 1.97.1 on Windows x64, or Rust 1.100.0 on macOS arm64 and Ubuntu 26.04 amd64. That guide also covers the Windows signing procedure.
2. Clone the repository.
3. Read [the architecture](docs/architecture/overview.md) and [project history](SEPARATION.md). `SEPARATION.md` is a dated provenance record, not a current failure list.

## Operator browser regression

The headless browser suite serves the tracked production bundle from
`web/operator/dist` through a deterministic loopback API fixture. It covers failed
then successful sign-in, Media navigation and reload, failed ingest with manual
retry, live take/return, and reaching the last graphics route after desktop sidebar
scrolling with a pointer at 1280x720 and 1366x768 and with the keyboard at 1280x720.

Use the Node.js version in the build guide. On Windows, the suite uses installed Microsoft Edge and needs no browser download:

```powershell
cd web/operator
npm ci --ignore-scripts --no-audit
npm run test:browser
```

On macOS or Ubuntu, install the pinned Playwright Chromium once after installing
dependencies, then run the suite:

```sh
cd web/operator
npm ci --ignore-scripts --no-audit
npx playwright install chromium
npm run test:browser
```

The fixture uses synthetic credentials and local responses only, serves the
production Content Security Policy unchanged, blocks and fails on external
requests, and uses no sleeps as assertions. The suite intentionally tests
`dist/`, so rebuild the tracked bundle separately before testing a source change.
The Operator console pull-request workflow runs these checks for operator and packaging changes. The browser suite includes the operator workflow and an isolated YouTube upload fixture.

To check the viewer portal with Python 3.13, Playwright, and Microsoft Edge installed, run `py -3.13 -B web/portal/portal_browser_test.py` from the checkout root. The test serves the portal on loopback and exercises catalog outages, retries, and navigation history.

## Current issues, pull requests, and security

- Check the repository's open GitHub issues and recent workflow results for current work. The Windows failure links in `SEPARATION.md` record the separation point; do not start from them as though they were still open.
- Keep pull requests focused and include the behavior tests and documentation updates required by the change contract below.
- **Security reports:** Follow the [security policy](SECURITY.md) to arrange a private reporting channel. Share ordinary bugs and documentation feedback in GitHub issues.

## Change contract

- Write a failing behavior test before changing logic or a public interface.
- Confirm the test fails for the intended assertion.
- Implement the smallest passing change, then refactor under green tests.
- Keep station authority in the control plane and media timing in channel workers.
- Never commit secrets, station data, credentials, signing material, or generated database files.
- Update operator, API, or architecture documentation in the same change as behavior.

For authorized Windows Cargo work, use only the pinned wrapper from the workspace root:

```powershell
powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts/invoke-cargo.ps1 test --locked -p <affected-package>
```

Do not invoke raw Cargo or direct test binaries; native loader errors can open
modal dialogs. Reuse unaffected evidence and run only checks that address the change.
