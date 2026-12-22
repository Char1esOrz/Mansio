<div align="center">

# Mansio

**A waystation for your terminal coding agents.**

**English** · [简体中文](README.zh-CN.md)

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![Platform: macOS](https://img.shields.io/badge/platform-macOS-lightgrey.svg)](#requirements)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org/)
[![Status: RC 1](https://img.shields.io/badge/status-RC%201-blue.svg)](#project-status)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/main-light.png">
  <img src="docs/images/main-dark.png" alt="Mansio's window: sessions by project on the left, a chat with an agent in the middle, the project's changes on the right">
</picture>

</div>

---

Mansio is a native macOS application that brings your terminal coding agents together under one roof. It runs [Claude Code](https://code.claude.com/), [Codex](https://github.com/openai/codex), [Antigravity](https://antigravity.google/) (`agy`), [pi](https://pi.dev/) and other CLI agents **exactly as they are**: unmodified, in real pseudo-terminals, signed in on their own. Around them, it adds what the terminal is missing: a unified session browser, one-click switching, and time-travel rewind for both conversations and code.

Mansio is written in Rust and renders with [GPUI](https://github.com/zed-industries/zed), the GPU-accelerated UI framework behind the Zed editor.

> **Why the name?** The Roman *cursus publicus* ran a network of waystations along its roads. At each *mansio*, a courier could rest and resupply, then ride on from where they had stopped. Mansio does the same for your agents.

| Reviewing changes | Usage statistics |
| --- | --- |
| ![Reviewing changes](docs/images/review.png) | ![Usage statistics](docs/images/usage.png) |

## Table of Contents

- [Features](#features)
- [Supported Agents](#supported-agents)
- [Project Status](#project-status)
- [Requirements](#requirements)
- [Building from Source](#building-from-source)
- [Design Principles](#design-principles)
- [Documentation](#documentation)
- [Localization](#localization)
- [Contributing](#contributing)
- [Security](#security)
- [Trademarks](#trademarks)
- [License](#license)

## Features

- **Unified session browser:** sessions from Claude Code, Codex, Antigravity and pi, grouped by project directory, in the order you give the projects. Search matches titles and also what was said: prompts and answers in every session, across projects and agents.
- **Names and pins:** rename, pin or hide sessions in the list. The agents' files stay as they are.
- **Deleting:** remove a conversation together with everything the agent and Mansio keep for it. Your project's files, its checkpoints and the usage figures stay.
- **Cleaning up:** a page in the settings lists what agents leave behind, such as folders without conversations and empty conversations, for you to choose what goes. Folders you chose yourself are never on it.
- **Instant switching:** live sessions stay open in tabs. Click a past session to resume it in a new tab, or press ⌘K to jump to any tab or session. You never need to look up an ID or type `--resume`.
- **Split panes:** two sessions side by side, chat or terminal, with a divider to drag. Press ⌘\ to split, or ⌥-click a tab to open it beside the current one. The split comes back at the next launch.
- **Any terminal agent:** other CLIs on your PATH (OpenCode, Amp, Aider, Cursor, Copilot, Goose, Kimi, Qwen Code and more) are offered in the new-session dialog, and any command can be added in Settings → Custom agents or `agents.json`. They run in a terminal tab, without history, search or usage.
- **Chat or CLI:** one click, or ⌘⇧M, switches a session between the chat and the agent's own command line interface, and back.
- **Fork:** copy a session into a new one and try another path.
- **Rewind:** the timeline lists every prompt of the session. "Restore code to here" puts the working directory back to how it was when that prompt was sent, and can itself be undone. "Rewind conversation" opens the agent's own rewind (`/rewind` in Claude Code, Esc Esc in Codex and Antigravity, `/tree` in pi). In a chat, point at one of your messages to see when it was sent, and to fork from there, rewind to just before it, edit it and send it again, or copy it.
- **Change review:** click any entry in the timeline to see which files that turn changed and the diff of each, with line numbers and syntax colors. "All Changes" shows everything since the session began. Hover a line, or select several, and press + to leave a note; "Send to agent" puts all notes, with their files, lines and code, in the message box.
- **Code checkpoints:** whenever a prompt is sent, Mansio records the working directory in a shadow Git repository kept in its own data folder. Your repository, index and branches are never touched.
- **Prompt box:** a multi-line editor under the terminal with full IME support. Prompts are pasted into the agent, so CJK text and long prompts arrive intact.
- **Status at a glance:** each tab shows whether its agent is working, idle, finished or needs attention. Background sessions that finish send a macOS notification.
- **Waiting inbox:** sessions that finished, or need your answer, while you were elsewhere are marked in the sidebar and counted at its top. ⌘I jumps to the one that has waited longest.
- **Quick actions:** buttons above the prompt box for common commands, such as interrupting the agent, compacting its context or switching models. Add your own in `quick-actions.json` (Settings → Customize…).
- **Appearance:** dark, light or follow the system; font and text size of the window (⌘+ / ⌘−), and of the terminal and code; scrollback length.
- **Chat view:** Claude Code, Codex and Antigravity sessions can be shown as a conversation, like a desktop chat app. Claude Code runs as the Claude desktop app runs it (the interactive `claude` with structured input and output, never `-p`); Codex as its editor extension runs it (`codex app-server`); for Antigravity the chat is a second view of the `agy` that runs in the tab, so you can go back and forth while it works and nothing it does ends. The view has streamed Markdown replies, collapsible thoughts, tool call cards with output and diffs, permission requests as buttons, pickers for model, effort and mode, and slash command suggestions. Code blocks and diffs are syntax highlighted. Type `@` to mention a project file or folder; paste, drop or attach images to send them with the message. Any chat tab can switch to the agent's own terminal and back, keeping the session. A message can wait until the agent is done, or reach it at once (⌘↩).
- **Side panel:** pages like a desktop coding app, resizable by dragging its edge: Overview (the project's folder, branch, instructions, memory and MCP servers, the files the agent created and the uncommitted changes); Timeline; Changes (the branch, the last commit and the uncommitted files in the project's Git repository, with diffs, the branch's pull request with its checks, and buttons that ask the agent to review, commit, open a pull request or fix failing checks; Mansio itself never writes to the repository); Tasks (the agent's plan, the steps of the current turn, and what runs in the background, with its output and a button to stop it); Files (the project tree with a read-only preview: highlighted code, formatted Markdown and images; drag a file into a message, or press Mention); Terminal (a shell in the project directory); Browser; Side chat; and Extensions.
- **Built-in browser:** see what the agent builds next to the conversation (⌘⇧B). It offers the servers your project runs, opens `localhost` links from chats and terminals, and adds a picture of the page to your message.
- **Side chat:** ask about a conversation without adding to it, even while the agent works (⌘;).
- **Context details:** a ring in the chat composer opens what fills the context window, down to single MCP tools, memory files and skills, with the auto-compaction threshold and a button that compacts the conversation. For Antigravity, also the tokens of the last turn and of the session.
- **Command line tools:** see the installed version of each agent's program and update it from Settings. Mansio finds them where your shell does, installed by Homebrew, npm or the vendor's installer; you can also choose the program and data folder yourself.
- **Permissions in one place:** Settings shows which macOS permissions Mansio and its agents have (folders, local network, notifications) and can ask for each beforehand, so agents are not held up in the middle of their work. Full disk access is never asked for.
- **Usage limits:** the 5-hour and weekly limits of Claude Code, Codex and Antigravity side by side at the bottom of the sidebar, with the time each one resets. Show or hide any of them. Mansio asks each agent's own program, which sends no message and uses nothing up. When a limit is used up, a chat can wait for the reset and go on by itself; a switch turns that on or off.
- **Scheduled tasks:** have an agent do something every hour, every day or on chosen days, each run in a conversation of its own with its own folder, model and permissions. A time missed while the Mac slept is made up for.
- **Usage statistics:** tokens by hour, day, model and project for every agent, read from the agents' own session records: estimated cost at API list prices, requests, cache hit rate, success rate, output speed and time to the first token, with a daily chart, sortable tables and a year-long heat map (⌘⇧U). The figures stay when an agent deletes its old sessions.
- **Extensions panel:** the side panel lists the MCP servers, skills, plugins and instruction files (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`) the active tab's agent loads, for the project and globally. Read-only; only names, descriptions and addresses are read, never environment variables, headers or tokens.
- **Manual compaction:** a button in the context details and a `/compact` quick action for every agent that supports it.
- **Terminal rendering:** ⌘-click opens links, dropped files are typed in as paths; built-in color schemes (One Dark, Catppuccin, Tokyo Night, Dracula, Gruvbox, Nord, Solarized, GitHub Light), cursor shape and blinking, and box-drawing and block characters drawn as shapes so borders and bars join without gaps.
- **Desktop app sessions:** Claude Code sessions started by the desktop app are marked as such, and Mansio asks before opening a session that may still be open somewhere else.
- **Tabs survive restarts:** open tabs come back at the next launch and resume their sessions when you select them.
- **Multilingual:** English and Simplified Chinese, switchable at runtime in Settings.

### Keyboard shortcuts

| Shortcut | Action |
|---|---|
| ⌘T | New session |
| ⌘K | Switch to a tab or session |
| ⌘P | Open a file of the project |
| ⌘F, ⌘G / ⌘⇧G | Find in the tab, next / previous match |
| ⌘I | Go to the next session waiting for you |
| ⌘W / ⌘⇧T | Close tab / reopen it |
| ⌘1 … ⌘9, ⌃Tab, ⌘⇧[ / ⌘⇧] | Select tab |
| ⌘L / ⌘E | Focus / hide the prompt box |
| ⌘B / ⌘J | Toggle sidebar / timeline |
| ⌘; | Side chat |
| ⌘⇧M | Switch between chat and CLI |
| ⌘⇧B | Browser |
| ⌘\ | Split or single pane |
| ⌘⇧D | Fork the current session |
| ⌘⇧R | Rewind the conversation |
| ⌘R | Refresh the session list |
| ⌘, | Settings |
| ⌘⇧U | Usage statistics |
| ⌘⇧S | Scheduled tasks |
| ⌘+ / ⌘− / ⌘0 | Larger, smaller or usual text |
| ⌘/ | All keyboard shortcuts |

## Supported Agents

| Agent | Command | Resume | Fork | Session history | Timeline | Conversation rewind |
|---|---|:---:|:---:|:---:|:---:|---|
| Claude Code | `claude` | ✅ | ✅ | ✅ | ✅ | `/rewind` |
| Codex | `codex` | ✅ | ✅ | ✅ | ✅ | Esc Esc |
| Antigravity | `agy` | ✅ | chat¹ | ✅ | ✅ | Esc Esc |
| pi | `pi` | ✅ | ✅ | ✅ | ✅ | `/tree` |
| Shell | login shell | — | — | — | — | — |

Code checkpoints work for every agent.

¹ In the chat view.

## Project Status

**1.0.0-rc.1** is available to build from source on macOS. You can build and run it locally without an Apple Developer account. Downloads are not notarized by Apple.

| Milestone | Scope | Status |
|---|---|---|
| M1 | Terminal rendering, PTY, IME, i18n foundation | ✅ Done |
| M2 | Tabs, session browser, resume, quick switcher | ✅ Done |
| M3 | Prompt box, code checkpoints, timeline, rewind and fork | ✅ Done |
| M4 | Antigravity and pi, status detection, notifications | ✅ Done |
| M5 | Configurable agents, visual polish, signed 1.0 | Local candidate ready · distribution pending |

## Requirements

- macOS 13 Ventura or later on Apple silicon or Intel
- At least one supported agent CLI, installed and signed in
- Git (included with the Xcode Command Line Tools), for code checkpoints

To build from source, you also need:

- [Rust](https://rustup.rs/) (stable toolchain)
- Xcode Command Line Tools (`xcode-select --install`)

## Building from Source

```bash
git clone https://github.com/Char1esOrz/Mansio.git mansio
cd mansio
scripts/bundle.sh --release      # builds target/release/bundle.noindex/Mansio.app
cp -R target/release/bundle.noindex/Mansio.app /Applications/
```

Run `scripts/dmg.sh` to create a local disk image in `target/release/bundle.noindex/`.

By default, without a local certificate, the bundle is signed ad hoc, which is enough for local use and for macOS to allow notifications. That signature changes with every build, so macOS asks for access to your files again after each one. If you rebuild often, run `scripts/signing-identity.sh` once: it creates a certificate for this Mac only, and later builds keep their permissions.

Run the bundle rather than the bare binary: macOS only gives a full window, menu bar and notifications to apps inside a bundle.

Command-line arguments are optional: `open -a Mansio --args [-C <directory>] [program [args...]]` opens the program in a new tab. Set `MANSIO_LOCALE` (for example `zh-CN`, or `en-XA` for pseudo-localization in debug builds) to override the language setting, and `MANSIO_DATA_DIR` to keep settings, chats and checkpoints in another directory, for example to try a first launch.

Settings, the list of open tabs, code checkpoints and a copy of each chat (so it opens at once) are stored in `~/Library/Application Support/Mansio`.

## Design Principles

1. **Your agents, unmodified.** Mansio starts the official CLI binaries in pseudo-terminals. It does not patch or re-implement them, and it does not proxy their traffic.
2. **Hands off credentials.** Mansio never reads, stores or forwards authentication tokens or API keys. Each agent signs in on its own, exactly as it does in a terminal.
3. **Local first.** Mansio has no telemetry and no cloud component. It reads session files only to index them, and only the message records.
4. **Degrade gracefully.** Session formats are internal to each agent and may change. If Mansio cannot parse one, you can still open and use the session in its terminal.

## Documentation

| Document | English | 简体中文 |
|---|---|---|
| User guide | [docs/en/guide.md](docs/en/guide.md) | [docs/zh-CN/guide.md](docs/zh-CN/guide.md) |
| Design overview | [docs/en/design.md](docs/en/design.md) | [docs/zh-CN/design.md](docs/zh-CN/design.md) |
| Internationalization | [docs/en/i18n.md](docs/en/i18n.md) | [docs/zh-CN/i18n.md](docs/zh-CN/i18n.md) |
| Contributing guide | [CONTRIBUTING.md](CONTRIBUTING.md) | [CONTRIBUTING.zh-CN.md](CONTRIBUTING.zh-CN.md) |

## Localization

| Language | Tag | Application | Documentation |
|---|---|:---:|:---:|
| English | `en-US` | ✅ source | ✅ source |
| 简体中文 (Simplified Chinese) | `zh-CN` | ✅ | ✅ |

Help is welcome for more languages. The app uses [Project Fluent](https://projectfluent.org/), so translators never need to touch Rust code. See [docs/en/i18n.md](docs/en/i18n.md) for how to add a language.

## Contributing

Contributions of all kinds are welcome: code, translations, documentation, bug reports and design feedback. Please read the [contributing guide](CONTRIBUTING.md) before opening a pull request.

This project follows a [Code of Conduct](CODE_OF_CONDUCT.md). By participating, you agree to uphold it.

## Security

Please do **not** report security vulnerabilities through public issues. See [SECURITY.md](SECURITY.md) for how to report them privately.

## Trademarks

Mansio is an independent open-source project. It is not affiliated with, endorsed by or sponsored by Anthropic, OpenAI, Google or any other agent vendor. Claude, Claude Code, Codex, Antigravity, Gemini and other product names are trademarks of their respective owners and are used here only to identify compatible software.

Using an agent through Mansio is still subject to that agent's own terms of service.

## License

Mansio is dual-licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT License ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Mansio by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
