# Security policy

Submit suspected vulnerabilities using [GitHub's private vulnerability form](https://github.com/scottconverse/civiccast-lite/security/advisories/new). Sign in to GitHub to open the form. If you cannot use it, contact the maintainer identified in [CODEOWNERS](.github/CODEOWNERS) to arrange another private channel.

Include the affected version, the relevant component, and the impact you observed. Remove credentials, stream keys, recovery codes, private station data, and personal information from any attachments. Use public issues for ordinary bugs and documentation feedback.

## Supported versions

| Version | Status | Notes |
| --- | --- | --- |
| `v0.1.0.17` (prerelease) | Current prerelease | Signed Windows/macOS and Ubuntu 26.04 packages (`bf36fa8`). Does not yet include post-`v0.1.0.17` Agent-Ready endpoints. |
| `main` (unreleased) | Development | Adds loopback discovery (`/robots.txt`, `/llms.txt`, `/api/v1/public/openapi.json`), `SetupAdmin` `/api/v1/agent/{policy,tokens,audit}` APIs and `?view=agent` console screen, and default-disabled scoped Bearer `POST /api/v1/agent/mcp` (`unreleased_main_level: 3`). |
| `< v0.1.0.17` | Unsupported | Earlier prereleases; upgrade to `v0.1.0.17`. |
