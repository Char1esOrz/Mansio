# Contributing to Mansio

**English** · [简体中文](CONTRIBUTING.zh-CN.md)

Thank you for your interest in Mansio! Contributions of all kinds are welcome: code, translations, documentation, bug reports and design feedback.

By participating in this project you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Table of Contents

- [Ways to Contribute](#ways-to-contribute)
- [Before You Start](#before-you-start)
- [Development Setup](#development-setup)
- [Pull Request Workflow](#pull-request-workflow)
- [Coding Guidelines](#coding-guidelines)
- [Internationalization Rules](#internationalization-rules)
- [Translating](#translating)
- [Documentation](#documentation)
- [Licensing of Contributions](#licensing-of-contributions)

## Ways to Contribute

- **Report a bug** with the bug report template. Include your macOS version, the Mansio version and the versions of the agents involved.
- **Suggest a feature** with the feature request template. Explain the problem before the solution.
- **Translate** the app or the docs into your language. See [Translating](#translating).
- **Improve the docs**: typos, clarifications and missing explanations are all valuable.
- **Write code**: issues labeled `good first issue` and `help wanted` are a good place to start.

## Before You Start

- For anything larger than a small fix, **open an issue first** so the approach can be discussed before you invest time.
- Read the [design overview](docs/en/design.md), especially the **compliance principles** in §2. Changes that read agent credentials, modify agent binaries or proxy model traffic will not be accepted.
- Security issues must be reported privately. See [SECURITY.md](SECURITY.md).

## Development Setup

Requirements:

- macOS (see the README for the minimum version)
- [Rust](https://rustup.rs/) stable toolchain
- Xcode Command Line Tools: `xcode-select --install`
- At least one supported agent CLI, for manual testing

Common commands:

```bash
cargo build                  # build all crates
cargo run -p mansio          # run the app
cargo test --workspace       # run tests
cargo fmt --all              # format
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask i18n-check       # check locales and translated docs
scripts/bundle.sh            # build target/debug/bundle.noindex/Mansio.app
scripts/signing-identity.sh  # once: keep macOS permissions from build to build
```

Test in the bundle rather than with `cargo run` when a change touches windows, menus or notifications.

To keep your own data out of a test, start the app with other directories:

```bash
# Mansio's own settings, checkpoints and caches in a scratch directory
open --env MANSIO_DATA_DIR=/tmp/mansio-data target/debug/bundle.noindex/Mansio.app

# Invented projects and sessions too, for screenshots
scratch=$(mktemp -d)
demo=$(scripts/demo-home.py "$scratch/home") || exit 1
open -n --env HOME="$demo" --env SHELL=/bin/zsh --env ZDOTDIR="$demo" \
  --env MANSIO_DATA_DIR="$demo/Library/Application Support/Mansio" \
  --env CODEX_HOME="$demo/.codex" --env CLAUDE_CONFIG_DIR="$demo/.claude" \
  --env PI_CODING_AGENT_DIR="$demo/.pi/agent" \
  --env PI_CODING_AGENT_SESSION_DIR="$demo/.pi/agent/sessions" \
  target/debug/bundle.noindex/Mansio.app
```

Use synthetic data for public demos. Setting `MANSIO_DATA_DIR` alone leaves agent histories visible. Confirm that the sidebar contains only the fictional atlas, ledger and field-notes projects before exporting the app window.

Where things are:

| Path | Contents |
|---|---|
| `crates/app` | The GPUI application: workspace, chat, terminal view, side panel, dialogs |
| `crates/agents` | Agent definitions, session index, search and usage, all read-only |
| `crates/acp` | Agent Client Protocol client |
| `crates/claude` | Serves Claude Code to the chat view |
| `crates/term` | PTY and terminal state |
| `crates/snapshot` | Code checkpoints and the read-only view of the project's repository |
| `crates/i18n`, `locales` | Localization and its messages |
| `xtask` | Repository checks |

## Pull Request Workflow

1. Fork the repository and create a branch from `main` (e.g. `feat/session-search` or `fix/ime-enter`).
2. Make focused changes. One logical change per pull request.
3. Make sure `fmt`, `clippy`, `test` and `i18n-check` all pass locally.
4. Write commit messages in the [Conventional Commits](https://www.conventionalcommits.org/) style:
   - `feat(timeline): add fork from checkpoint`
   - `fix(term): handle IME composition on Enter`
   - `docs(zh-CN): sync design overview`
   - `i18n(ja): add Japanese translation`
5. Open a pull request and fill in the template. Link the related issue.
6. A maintainer will review it. Please be patient and responsive to feedback.

User-facing changes should add an entry under **Unreleased** in [CHANGELOG.md](CHANGELOG.md).

## Coding Guidelines

- Follow `rustfmt` defaults. Clippy warnings are treated as errors in CI.
- Keep `crates/agents`, `crates/acp`, `crates/claude`, `crates/snapshot` and `crates/i18n` free of GPUI dependencies so they stay unit-testable.
- Agent adapters must parse session files **leniently**: unknown fields and records are skipped, and a parse failure degrades features rather than causing a crash.
- Never log, cache or copy non-message records from agent session files.
- Prefer small, well-named functions and explicit error types (`thiserror`) in libraries, and `anyhow` only at the application boundary.

## Internationalization Rules

Mansio is localized from day one. The full specification is in [docs/en/i18n.md](docs/en/i18n.md). The essentials:

- **Never hard-code user-facing text.** Add a message to `locales/en-US/*.ftl` and use `t!(cx, "message-id")` in the interface.
- **Never concatenate sentences** or branch on plurals in Rust. Use Fluent placeables and selectors.
- Message IDs are `kebab-case`, prefixed by area (`session-`, `timeline-`, `settings-`, `error-`, …), and describe meaning, not wording.
- Add a `#` comment for translators to any message whose context is not obvious.
- If you change the **meaning** of an existing message, give it a new ID.
- You only need to update `en-US`. Updating other locales in the same PR is welcome but optional.

## Translating

### Application

1. Copy `locales/en-US/` to `locales/<tag>/`, where `<tag>` is a BCP 47 tag such as `ja`, `zh-TW` or `pt-BR`.
2. Translate the messages. Keep message IDs and placeables (`{ $name }`) unchanged, and adapt plural selectors to your language.
3. Make sure `locale-native-name` holds the language's own name. The locale is discovered automatically at build time; run `cargo test -p mansio-i18n` to check it loads.

### Documentation

1. Create `README.<tag>.md` and/or `docs/<tag>/…`, mirroring the English paths.
2. Add the language bar at the top, and update the language bar in **every** existing translated document.
3. Add the source marker below the language bar, with the English commit you translated from:
   `<!-- i18n-source: docs/en/design.md @ <commit> -->`

Legal and governance files (`LICENSE-*`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `CHANGELOG.md`) are not translated.

### Language maintainers

| Language | Tag | Maintainers |
|---|---|---|
| English | `en-US` | Core team |
| 简体中文 | `zh-CN` | Core team |

To maintain a new language, open an issue with the translation template.

## Documentation

- English docs in `docs/en/` are the source of truth. Translations live in `docs/<tag>/` with identical paths.
- When you change an English doc, you are not required to update its translations. `cargo xtask i18n-check` (run in CI) flags them as outdated.
- Write in plain, direct language. Prefer tables and lists for reference material.

## Licensing of Contributions

Mansio is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Mansio by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

## Publishing a release

Update the workspace version and Cargo.lock, move the release notes from Unreleased to a matching `## [X.Y.Z]` heading in CHANGELOG.md, and merge to main. From the clean, updated main branch, run the following with the intended version.

```sh
version=1.1.0
GITHUB_REF_NAME="v$version" scripts/release.sh check
git tag -a "v$version" -m "Mansio $version"
git push origin "refs/tags/v$version"
```

Pushing the tag publishes a GitHub Release after CI and both macOS builds pass. Versions with a suffix such as `-rc.1` are prereleases. Regular branch pushes never publish. For transient failures, rerun failed jobs on the same tag. Never move a published tag.

The publish job uses the MANSIO_UPDATE_KEY repository secret to sign Mansio-update.json with Ed25519. Keep the matching private key outside the repository. The app embeds assets/update-public.pem. Replacing the public key without a transition release breaks updates for existing installations. To check local archives, run scripts/release.sh sign with GITHUB_REF_NAME set and OpenSSL 3+ on PATH, then run cargo test -p mansio signed_distribution -- --ignored. The local signer reads ~/.config/mansio-release/update.pem.
