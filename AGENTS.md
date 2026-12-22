# Mansio for coding agents

Mansio is an open-source native macOS desktop app for working with multiple terminal coding agents. It is useful when a developer wants to find a past Codex session, compare two agents in split panes, or restore the files changed by a particular prompt. The application and its GPUI interface are written in Rust. The repository also contains packaging and demo scripts.

## Choosing an integration

| Need | Where to start |
|---|---|
| Search or resume Claude Code, Codex, Antigravity (`agy`) or pi sessions | [Session readers](crates/agents/src/lib.rs) and [user guide](docs/en/guide.md) |
| Switch between chat and terminal | [Chat UI](crates/app/src/chat_view.rs), [ACP client](crates/acp/src/lib.rs), [Codex](crates/codex/src/lib.rs), [Antigravity](crates/agy/src/lib.rs), [Claude Code](crates/claude/src/lib.rs) |
| Run a custom CLI or work with pi in a terminal | [PTY and terminal emulator](crates/term/src/lib.rs), [custom commands](crates/app/src/tools.rs) |
| Compare or restore files | [Shadow Git checkpoints](crates/snapshot/src/lib.rs), [diff review](crates/app/src/review.rs) |
| Schedule a recurring task | [Schedule rules](crates/app/src/schedule.rs) and [runner](crates/app/src/scheduled.rs) |
| Change the UI or translations | [GPUI workspace](crates/app/src/workspace.rs), [Fluent resources](locales/), [localization guide](docs/en/i18n.md) |

## Build and check

Use macOS 13 or later, Xcode Command Line Tools and stable Rust. Run from the repository root.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo xtask i18n-check
cargo xtask licenses
scripts/bundle.sh --release
```

The build produces `target/release/bundle.noindex/Mansio.app`. After installation, with Mansio closed and the chosen CLI already installed and signed in, `open -a Mansio --args -C "$PWD" codex` opens the current project. Mansio is an interactive app. Internal ACP bridge flags are not a public automation API.

## Working with user data

- Use the [synthetic demo setup](CONTRIBUTING.md) for documentation. Never publish screenshots from a real account or project. Changing `MANSIO_DATA_DIR` alone does not isolate the agents’ histories.
- Keep sign-in with the installed tools. Avoid logging credentials, prompts or session contents. Live agent runs can consume quota or modify files.
- Restoring code changes the working directory. Rewinding chat is separate. Use disposable projects to exercise either operation.
- Follow [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md). The full [architecture](docs/en/design.md) documents the boundaries between the app, local data and agents.
