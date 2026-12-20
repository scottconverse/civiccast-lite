# Windows Rust kernel CI

The separate Rust workspace is tested on Windows using the repository-required Cargo launcher and explicit GStreamer runtime/headers. The official 1.28.6 download is SHA-256 checked. This job does not build or publish the Suite MSI and does not replace its pinned beta-1 Python service.

The complete Rust tests run serially on the hosted runner. HTTP fixtures allow 30 seconds for fresh Windows database/bootstrap work; the stalled-request test establishes readiness first and retains its five-second response timeout. Embedded-console checks use the current Townlight spelling. These are test-fixture corrections, not changes to the shipped Station service.

Pull requests touching `crates/**`, `bins/**`, root Cargo files, `.cargo/**`, `scripts/invoke-cargo.ps1`, or `.github/workflows/windows-kernel.yml` run the Rust job. Test-only pull requests that change only crate integration-test files select those files. All other selected changes, including `bins/**`, runtime, manifest, or launcher changes, run the full workspace with `--no-fail-fast`, so one failure does not hide the remaining results. Manual dispatch accepts a bounded Cargo test selection for regressions. Existing passing results remain attributable to their exact run and source.

The separate `.github/workflows/operator-console.yml` pull-request workflow runs for `web/operator/**`, `installer/build-installer.ps1`, `.github/workflows/build-installers.yml`, and itself. It installs the locked dependencies with Node 22.23.5, runs the Node contract tests and production build, then runs the headless browser suite with the Microsoft Edge installation on the Windows runner.
