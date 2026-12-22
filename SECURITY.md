# Security Policy

## Supported Versions

Mansio is pre-release software. Until 1.0, only the latest release (or the `main` branch, before the first release) receives security fixes.

| Version | Supported |
|---|:---:|
| `main` | ✅ |

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues, pull requests or discussions.**

Report security problems through [a private vulnerability report](https://github.com/Char1esOrz/Mansio/security/advisories/new). Remove credentials, personal data and unrelated session content from any attachments.

Please include:

- A description of the issue and its impact
- Steps to reproduce, or a proof of concept
- Affected versions and your macOS version
- Any suggested mitigation

### What to expect

- Acknowledgement within **3 business days**.
- An initial assessment within **10 business days**.
- Coordinated disclosure: we will agree on a disclosure date with you and credit you in the advisory unless you prefer to remain anonymous.

## Scope

Mansio runs agent CLIs locally and reads their session files. The following are especially relevant:

- Any path by which Mansio could read, store, log or transmit agent credentials (OAuth tokens, API keys, Keychain items)
- Command injection through session IDs, project paths, agent configuration or quick-action definitions
- Shadow Git snapshots exposing or modifying files outside the intended project directory
- Content from an agent's terminal output being able to trigger actions in Mansio

Vulnerabilities in the agent CLIs themselves (Claude Code, Codex, Antigravity, pi, …) should be reported to their respective vendors.
