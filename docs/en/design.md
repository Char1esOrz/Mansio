# Mansio Design Overview

**English** · [简体中文](../zh-CN/design.md)

> This document explains how Mansio works and why it is built this way. For how to use it, see the [user guide](guide.md).

## 1. Scope

**Mansio is a macOS desktop GUI that wraps terminal coding agents.** The agents keep running as their native CLIs (Claude Code, Codex, Antigravity `agy`, pi and others). Mansio neither replaces nor modifies them. It addresses what is tedious in a terminal:

- Switching between agents and sessions means remembering IDs and typing `--resume`.
- Rewinding a session to an earlier point, for the conversation and the code, means typing commands or digging through TUI menus.
- Session history is scattered across each agent's own directories and is hard to browse or search.
- Typing CJK or multi-line text into a TUI is unreliable.

The name comes from the **mansio**, a waystation of the Roman *cursus publicus*. Couriers rested and resupplied there, then rode on from where they had stopped. Each agent is a courier, and Mansio is where they all stop.

**Non-goals**

- Mansio is not an agent and never calls model APIs directly.
- No Agent SDK, and no print mode (`-p`) for conversations. Chats use the interactive programs the vendors ship.
- macOS only. No cross-platform support.

## 2. Compliance principles (hard constraints)

Anthropic's and Google's current terms both draw the line at **how credentials are used**. Running the official CLI unmodified, and letting it sign in and make requests itself, is allowed. Handing subscription OAuth credentials to third-party software, or using a CLI as a model proxy, is not. Mansio therefore:

1. **Never touches credentials.** It never reads, copies or stores `~/.claude` credentials, `~/.codex/auth.json`, `~/.pi/agent/auth.json`, Keychain items or any other credential store, and never proxies model requests.
2. **Only launches unmodified official binaries.** Each CLI signs in on its own.
3. **Runs each session through the CLI's own supported interfaces:** its terminal interface in a PTY, exactly as if the user were working in a terminal, or, for the chat view, the structured interface the CLI itself ships: the interactive `claude` with JSON input and output, and Codex's app server (`codex app-server`). The chat view of Antigravity is a second view of the terminal interface that runs in the same tab (§5.7). Mansio only exchanges messages with it; the CLI still signs in and talks to its model by itself.
4. **Parses only message records** when reading session files. Every other record, such as metadata or anything authentication-related, is skipped, never cached and never copied.

References:

- [Claude Code — Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance)
- [Claude Agent SDK overview](https://code.claude.com/docs/en/agent-sdk/overview)
- [Antigravity FAQ](https://antigravity.google/docs/faq/): running the unmodified CLI headless or wrapping it through ACP is permitted; using its credentials in third-party software is not
- Reporting on the revised Antigravity terms ([Chip Dispatch](https://chipdispatch.com/articles/google-rewrites-antigravity-terms-bans-now-stop-at-the-app); secondary source, check Google's own text)

## 3. Technology choices

| Layer | Choice | Notes |
|---|---|---|
| Language | Rust | Team preference; a single language across the stack |
| UI | [GPUI](https://github.com/zed-industries/zed) + [gpui-component](https://github.com/longbridge/gpui-component) | Metal rendering performs well with long lists and heavy terminal output; Zed is a mature precedent for the same kind of app |
| Terminal | `alacritty_terminal` (VT parsing) + custom GPUI rendering | Same approach as Zed; the largest single piece of work |
| PTY | `alacritty_terminal::tty` | The PTY and I/O event loop that ship with `alacritty_terminal`; no second PTY crate |
| Session index | In memory; `serde_json` (lenient JSONL parsing) and `rusqlite` (Antigravity's database, read-only) | Rescanned every few seconds while the window is active |
| Code snapshots | Shadow Git repository, through the `git` command | |
| Localization | Project Fluent (`fluent-bundle`, `fluent-langneg`) | See [i18n.md](i18n.md) |
| Settings | JSON in `~/Library/Application Support/Mansio` | |
| Packaging | `scripts/bundle.sh` | Notarization needs a developer account and is still to do |

**Dependency versions**: GPUI and gpui-component change quickly and must match each other. Pin an exact rev or version in `Cargo.lock` and treat upgrades as separate work.

**License boundaries**: GPUI, gpui-component and alacritty_terminal are Apache-2.0 and safe to depend on. **Zed's application code is GPL/AGPL and opcode is AGPL. Use them for ideas only and never copy their code.**

### Rejected alternatives

- **Tauri 2 or Electron with a web frontend**: easier to make look polished, and most similar projects use it, but the team chose an all-Rust stack with native performance.
- **SwiftUI plus Rust (UniFFI)**: the best native feel, but two languages and an FFI boundary to maintain, and streaming Markdown in long lists performs poorly.
- **The Agent SDK**: using a Claude subscription through it violates its terms.
- **tmux as the backend**: rendering would have to go through control mode, which adds a layer of complexity.

## 4. Supported agents (verified locally, 2026-12-21)

| | Claude Code | Codex | Antigravity (`agy`) | pi |
|---|---|---|---|---|
| Version | 2.1.352 | codex-cli 0.174.0 | 1.6.1 | 1.10.0 |
| Session storage | `~/.claude/projects/<encoded cwd>/<id>.jsonl` | `~/.codex/session_index.jsonl` (ID and title) + `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`, later `.jsonl.zst` | `~/.gemini/antigravity/conversation_summaries.db` (SQLite with FTS) + `conversations/*.db` | `~/.pi/agent/sessions/<encoded cwd>/` |
| Resume | `claude -r <id>` | `codex resume <id>` | `agy -r <id>` (`--conversation`) | `pi --session <id>` |
| Fork | `claude -r <id> --fork-session` | `codex fork <id>` | Whole session, with `agy acp` | `pi --fork <id>` |
| Built-in rewind | `/rewind` (Esc Esc; can restore code as well) | Esc Esc backtrack | Esc Esc (conversation only) or `/rewind` | Session tree |

Session files are **internal formats** that change between versions. Each agent gets its own adapter. A parsing failure only degrades the experience (no timeline) and never prevents opening or switching sessions. The Antigravity SQLite database is **opened read-only and no lock is held**.

## 5. Architecture

```
 app (GPUI): sessions │ tabs, chats, prompt box │ side panel
   │          │           │            │            │
 agents     acp ──────► claude       term        snapshot
 session    ACP client  ACP server   PTY and     shadow Git
 files,                 for the      terminal
 usage                  `claude`     screen
                        program
```

`app` holds the interface and the state of tabs. The other crates know nothing of GPUI and can be tested by themselves. `i18n` serves the messages.

### 5.1 Process model

PTYs run inside the GUI process. Agents persist their own sessions, so if the GUI quits or crashes, reopening it reconnects through `--resume`. Only the turn in progress is interrupted. The session layer is kept separate from the UI layer, so it can later move into a standalone daemon (agents keep running when the window closes) with few changes.

### 5.2 Browsing and switching sessions

- Sessions from all agents are grouped by project directory (cwd), with title, time and the last few messages, and can be searched.
- Search also looks in what was said. A query of two or more characters, a quarter second after typing stops, is matched (ignoring case) against the prompts and answers of every session, newest session first, up to 200 matches and three a session; results list each session once with the text around each match. Session files are read line by line and only lines whose raw text matches are parsed, so the 750 MB of local history this was tried on is searched in about 0.15 s. Only message text is searched: tool output, attachments and files are skipped. Antigravity's text is read from its own search table (`conversations_fts`, read-only); sessions it has not indexed yet fall back to Mansio's copy of their chat. The `mansio-agents` crate's `search` module holds this.
- Within a project, sessions are listed by the time of their last message, which the records themselves carry. The time of the file would not do: agents write to it when they only open a session. The projects' order is Mansio's own and is kept in the settings (`projects.rs`): a new project goes to the top, and nothing but the user's dragging moves one afterwards, so the list does not shift under the pointer. An empty project stays until its directory is gone or the user removes it; a removed one comes back when one of its sessions gets a newer message.
- Double-clicking a past session opens a new PTY tab and runs the matching resume command.
- Live session PTYs stay resident, so switching tabs is instant.
- `⌘K` opens a global session switcher.

### 5.3 Rewind

**Checkpoints**: every prompt the user sends is a checkpoint.

- **Code rewind**: Mansio snapshots the working directory at each checkpoint itself, which works the same for every agent.
  - The shadow repository lives at `~/Library/Application Support/Mansio/snapshots/<project hash>` and is accessed through a separate `GIT_DIR`, so the user's repository is never touched.
  - Snapshots respect the project's `.gitignore`.
  - Directories that are not Git repositories are supported too.
- **Conversation rewind**:
  - In a terminal tab: each agent's own interface (`/rewind`, Esc Esc, `/tree`), combined with restoring the code snapshot.
  - In a chat tab, Claude Code: pointing at one of the user's messages offers "Rewind to here" and "Fork from here". They follow ACP's draft session cursors: Mansio's Claude Code server announces a cursor before each user message after the first (`cursor_update`, named by the message's record ID, which Mansio supplies with each prompt). Rewind (`session/rewind`) restarts `claude` with `--resume=<id> --resume-session-at=<assistant record>`, which works in the stream-json mode too; the next message continues from there, on a new branch of the same file. Fork (`session/fork`) starts `claude --resume=<source> --resume-session-at=<record> --fork-session --session-id=<new>`, and the reply carries the history up to that point for the new tab to show. The rewound message goes back into the composer. Claude Code saves a fork only with its first message, so until then the tab remembers where it came from and forks again when restored.
  - In a chat tab, Codex: the same two actions, through the app server's own `thread/fork` and `thread/revert`. After a revert Codex goes on in a new file, whose first record (`history_base`) names an older file and where in it the history ends. The files of a session count as one, and its timeline and search follow that chain.
  - In a chat tab, Antigravity: Mansio presses Esc twice in the `agy` of the tab and picks the message in the list agy shows ("Rewind Conversation (chat only)"), counting equal messages from the end. It goes on only if that list, and not the one of `/rewind`, which can also change files, is on the screen. agy's own record tells whether it worked. A fork is a copy of the whole session, which agy makes only through `agy acp`; Mansio runs that for the copy alone, opens the copy in a new tab and takes it back the same way.
  - Editing a message is a rewind followed by sending the changed text. Before the first message there is no point to go back to: rewinding or editing it starts a new session, and the old one stays.
  - The time under a message comes from the agent's record: the timestamps of Claude Code's records, the start of a Codex turn, and the steps in agy's database.
  - Session files are never edited.
- **Snapshot triggers**: a prompt sent from Mansio's message box, or Return pressed in the terminal (§8).

### 5.4 Status detection

A chat reports when its turn starts and ends and when the agent asks something. For terminal tabs Mansio watches activity: a session that keeps producing output is working, one that falls quiet after at least five seconds of work has finished, and the terminal bell asks for attention. The output itself is never parsed. Status drives the badges, the waiting list, the number on the Dock icon and notifications.

### 5.5 Prompt box

A multi-line editor below the terminal writes to the PTY with bracketed paste. This avoids IME problems inside TUIs.

### 5.6 Quick actions

Each agent's common slash commands and key sequences are buttons above the prompt box. Users add their own in `quick-actions.json`.

### 5.7 Chat view

Sessions can be shown as a conversation instead of a terminal: messages, collapsible thoughts, tool call cards with their output and diffs, plans, permission requests as buttons, and pickers for model, effort and mode. The chat view speaks the [Agent Client Protocol](https://agentclientprotocol.com) (ACP, the `mansio-acp` crate). None of the three supported agents is reached that way directly; behind the protocol stands a part of Mansio for each. Mansio offers the agent no file system or terminal access of its own; the agent uses its own tools. "Chat / CLI" (⌘⇧M) switches a tab between the chat and the agent's command line interface.

**Antigravity.** A tab has one `agy`, the official program in a terminal, as a user would run it. The chat view is another way to look at it, so switching ends nothing: background commands, subagents and the turn in progress go on. The `mansio-agy` crate stands between the two, in Mansio's process:

- What was said and done is read from the record agy keeps of each conversation (`~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript_full.jsonl`), as it grows.
- What agy is doing (idle, working, the number of background tasks, model, mode, context use) comes from agy's own `title` setting, a command that agy runs with its state as JSON. Mansio passes itself as that command (`mansio --agy-state`) for this process only, with `--settings`; the user's settings files stay as they are. Of the state only what the chat needs is written to a file that the user alone can read, and the file goes when the tab closes. The account's address is among what is dropped.
- Messages are pasted into agy's composer, and it is checked that they arrived whole before Return is pressed. What the user was writing there goes into the chat's message box when they switch to the chat, and is put back if a message of the chat goes out meanwhile. Permission questions, choices and plans are read from the screen and shown as cards; the answer is given with the keys agy names on the screen. If the screen shows something that Mansio does not know, it presses nothing and offers to show the command line interface.
- A model is chosen with agy's `/model`, which also makes it agy's default for new conversations. The mode is changed with Shift+Tab. Both, and the effort, are given to agy again when the tab is reopened.

Since 1.6.2, agy gives a new conversation its ID only with the first message. Until then the chat goes by an ID of Mansio's own, which is never saved.

The parser reads agy's screen as text and was checked with agy 1.6.1 and 1.6.2. A later version may look different; the chat then says that it could not do something, and the command line interface works in any case.

Until an agent has replayed a session's history, Mansio shows its last copy of it: the updates the agent sent, kept in `~/Library/Application Support/Mansio/chats/<session>.jsonl` (readable by the user only, removed after 30 days unused). The copy holds only conversation updates, never anything about sign-in. Messages typed meanwhile are sent once the session is open. Tabs restored at launch start in the background, so a tab is ready when it is chosen.

**Claude Code** has no ACP server, but it has the structured mode the Claude desktop app uses: the official `claude`, unmodified and interactive (never `-p`), with `--input-format stream-json --output-format stream-json --verbose --permission-prompt-tool=stdio`. Messages, streamed text and permission questions travel as JSON lines on its standard input and output. Mansio runs itself as the go-between (`mansio --claude-acp`, the `mansio-claude` crate): it serves ACP to the chat view and starts one `claude` per session in the session's directory, translating messages and tool calls into session updates and permission questions into ACP permission requests. Models and their effort levels come from `claude`'s own list, of which the menu shows the newest of each family and keeps the rest under "More models". A new session starts with the model and effort chosen in Mansio's settings (the newest Opus at medium effort at first), and an earlier one with the model that answered last in it; both are set for the session only (`--model`, `--effort`, `apply_flag_settings`), and the user's settings files stay as they are; modes are its permission modes (`--allow-dangerously-skip-permissions` only makes "Bypass permissions" available to choose; a session starts in the user's default mode), and the context details show its own breakdown (`get_context_usage`), including the part it keeps free for auto-compaction. `claude --resume` does not replay a conversation, so the history is read from the session's file under `~/.claude/projects/`, following its last branch; only message records are read. `claude` signs in by itself, and no credential or model request passes through Mansio.

**Codex** has its app server (`codex app-server`), the structured interface behind its editor extension: JSON messages on standard input and output. Mansio sits in between in the same way (`mansio --codex-acp`, the `mansio-codex` crate), with one `codex` per open session, because `codex` locks a conversation while it is open. Commands and file changes that need approval become ACP permission requests. The permission modes are the three of `codex`'s own `/permissions`, plus the user's own settings when `config.toml` has any; "Full access" is never kept for a reopened tab. `codex` signs in by itself, and no credential or model request passes through Mansio.

For Claude Code and Codex the chat and the command line interface are two programs. Switching closes one and opens the same session in the other, so it is refused while a turn or a background task runs.

**Messages while the agent works.** A message sent during a turn waits above the message box and goes out when the turn ends. "Send now" (or ⌘↩) hands it over at once, in the way each program has for it: Claude Code's message priority `now`, Codex's `turn/steer`, and in agy the key that sends its queued message. The agent takes it up in the same turn. An agent that has no such way is stopped first.

**When the usage limit is used up.** Each program says so in its own way: Claude Code with a `rate_limit_event`, Codex with the error `usageLimitExceeded`, agy with a notice on its screen. The chat then shows until when it has to wait, and a switch. If the switch is on (the setting under General decides how it starts), Mansio waits until the limit is reset, asks the agent's own program whether it really is (§5.11), and sends one short message that asks the agent to go on. If the limit is still used up, it waits for the next reset, five times at most. The wait is saved with the tab. Nothing happens while Mansio is closed or the Mac sleeps; it is made up for afterwards, unless more than a day has passed. This only waits: it does not go around a limit, switch accounts or models, or buy anything.

All chats share one menu for model and effort. It shows the models used most and keeps the others under "More models": for Claude Code the newest of each family, for Antigravity Gemini Neon, Carbon and Helium.

**Files and images.** Typing `@` in the composer lists the project's files and folders (Git's view of them, as the Files page lists them); the choice goes into the text as `@path`. Files dropped on the chat or chosen with the attach button are mentioned the same way, and images (pasted, dropped or chosen) are attached. A message goes to the agent as ACP content blocks: its text, an embedded `resource` with the text of each file it mentions (up to 256 KB, when the agent declares `embeddedContext`; a `resource_link` otherwise), and its images. Antigravity takes them as they are. For Claude Code, a message without images is sent as plain text, so `claude` reads the `@` mentions itself as it does in its terminal; a message with images has to be a list of blocks, where `claude` does not expand mentions, so the server adds each embedded file as a text block (`<file path="…">`), which the history replay and session titles leave out.

### 5.8 Extensions panel

The side panel's Extensions page shows what the active tab's agent loads in its working directory: MCP servers, skills (`SKILL.md` frontmatter), plugins and instruction files, marked as project, global, plugin or built-in. Sources: Claude Code reads `~/.claude/skills`, enabled plugins, `.mcp.json`, and only the `mcpServers` tables of `~/.claude.json`; Codex reads `~/.codex/config.toml` and `~/.codex/skills`; Antigravity reads `~/.gemini/config` and the project's `.agents/` folders up to the repository root; pi reads `~/.pi/agent`. From MCP entries only the name, transport, program or URL and on/off state are kept. Environment variables, headers and arguments that look like options are skipped, and URLs lose their query and user info.

### 5.9 Side panel and context details

The side panel has nine pages: Overview, Timeline, Changes, Tasks, Files, Terminal, Browser, Side chat and Extensions. Overview gathers what the others know (branch, uncommitted lines, MCP servers), the project's instruction file and Claude Code's memory index, and the files the agent created in the chat, which are the completed edits without an earlier text whose file still exists. Its buttons put a prompt in the message box; publishing asks the agent to look for private content first and to wait for the user's decision on name and visibility. Changes compares the working tree of the user's own repository with its last commit, including untracked files; Git runs with `GIT_OPTIONAL_LOCKS=0` and nothing is written to the repository. Files lists what Git lists (tracked and untracked, ignored files left out), or walks the directory outside a repository, and previews text files read-only. Terminal is a login shell in the tab's directory. Tasks shows the agent's plan, which agy reports through its `update_steps` tool, and the tool calls of the current turn.

**Background tasks.** The Tasks page also lists what an agent leaves running. Claude Code reports its background commands and subagents in its message stream, and Mansio asks it for their output and to stop them. For Codex they are the commands whose process outlives the turn's wait for them. Mansio's two servers pass both on as an extension of ACP. For agy they come from its record and its count of running tasks. Their output is read from the files agy writes. agy stops a task only on its own page, so Stop leads to the command line interface.

**Side chat.** Claude Code has a request of its own for questions beside the conversation. For Codex and agy, Mansio forks the conversation and asks the copy, Codex's without saving it and agy's in its plan mode, which changes nothing. agy saves the copy, so Mansio remembers which conversation it belongs to, leaves it out of the list and deletes it with the original.

**Browser.** `web_view.rs` puts a `WKWebView`, the WebKit that comes with macOS, beneath GPUI's own drawing, so menus and dialogs cover the page as usual. This adds about 0.3 MB to the app, where a bundled browser engine would add far more. Website data stays in WebKit's store for Mansio's bundle identifier. The servers offered on the start page are the processes listening on a port whose working directory is in the project (`lsof`). A page can neither open other apps nor download files.

The chat composer's context ring opens what fills the context window. Claude Code counts it by kind and lists MCP tools, memory files and skills with their sizes (`get_context_usage`); Mansio passes on only names, sources and sizes. Codex and agy report only the total, so the split there is an estimate from the size of instruction files and the skill list, and is marked as such. The same card has the compact button and, for agy, the tokens of the last turn and of the session, counted from its record.

agy's auto-compaction threshold is a server default that depends on the model (512K for Gemini Neon, measured, in a window of 1,048,576 tokens, that is 1M). Users can choose their own in Settings; Mansio passes it when it starts agy through agy's own `AGY_CLI_AUTO_COMPACT_OVERRIDE` environment variable and does not change agy's configuration files. With a threshold set, the ring and percentage count against it, as agy's own `/context` does. For Claude Code the threshold goes into `CLAUDE_CODE_AUTO_COMPACT_WINDOW`, which makes it work with a context of that size and compact a little below it. Both are read only at the start, so choosing one in the context card starts the agent again with the same conversation.

### 5.10 Usage statistics

Tokens are read from what each agent writes for itself, never from its servers: Claude Code's `usage` on assistant records (one record a content block, so each message and request ID counts once, across files, since forks copy history; subagent files included), Codex's usage record of each response, or the differences between its running totals in older files (records a fork copied from its source are left out), pi's `usage` on assistant messages, and Antigravity's `PLANNER_RESPONSE` rows in `brain/<id>/.system_generated/logs/transcript_full.jsonl` (where to look follows CC Switch, MIT). Input is counted without cache reads and writes, which are columns of their own; every model response is a request. What was read is kept in `usage.db`, a SQLite file in Mansio's data folder: for each request its time, model, project folder, token counts and duration, and whether it failed. Files are read again only when their size or modification time changed, and the figures stay when an agent deletes a session. Mansio reads new records every half hour while it runs, so that short-lived files are not missed. 840 MB of local history take about 2.2 s the first time and 0.6 s after.

Agents do not record speed as such, so it is worked out from the times of the records. Claude Code: from the message a reply answers to the reply's last record, with the recorded length of the first thought telling when output began. Codex: the start of the turn or of the previous result, and the start of the first item. Antigravity: the start and end times of each step in its conversation database. Requests without usable times are left out of the averages. The success rate counts the errors Claude Code, Antigravity and pi record; Codex records none, so it has no rate.

 The page (⌘⇧U, or the chart button in the sidebar) filters by agent and by today, the last 24 hours, 7, 30 or 90 days or all, and shows four totals that switch the chart (gpui-kit's, by hour for the two short periods and by day for the others), sortable tables by model, project and day, and a 53-week heat map. Costs are estimates at the providers' API list prices, kept in `crates/agents/src/pricing.rs` with the pages they come from; they count hour-long cache writes, fast mode and the higher prices of long prompts. Models not in the table have no cost, unless the user gives a price in `prices.json`.

### 5.11 Usage limits

`crates/agents/src/limits.rs` asks each agent's own program for the limits of its account, in the way that program offers: `get_usage` in `claude`'s structured mode (with no session saved, and MCP servers and hooks off), `account/rateLimits/read` of `codex app-server`, and `agy --no-server usage --json`. None of them sends a message to a model. Each program signs in by itself; Mansio neither reads a token nor calls a vendor's address for this, as section 2 demands. pi has no limits of its own.

The answers are brought into one form: groups of models that share limits, and in each the windows of time with the percentage used and the time of the reset. The length of a window comes from the answer, since plans differ. The sidebar shows the two shortest windows of each group that count for every model, and the card shows all of them. Programs are run at launch, every 15 minutes while the window is active, after a turn or on coming back when the figures are older than 5 minutes, and by hand. Hidden agents are excluded from automatic queries. Figures from an earlier answer stay, with their age, when a later attempt fails.

Opening the interactive agy quota page explicitly requests a fresh reading even if the sidebar group is hidden. The terminal view recognizes the open page after Return, keeps the original PTY alive and offers a separate view of the fresh result. It clears the previous reading before querying and discards late replies from older requests.

### 5.12 Scheduled tasks

A task is a message that Mansio sends at its time, in a new conversation, through the same chat view as a message the user types; there is no other way of running an agent for it. `schedule.rs` has the tasks and the rules for their times and no user interface, `scheduled.rs` starts the runs and follows them, and `tasks_view.rs` is the page. Tasks and their last 30 runs are in `scheduled.json`; a file that cannot be read is kept beside it as `scheduled.json.bad`.

- **When.** Times are local. Mansio looks every five seconds, starts one task per look, and waits 20 seconds after its start or the Mac's waking. Of the times missed within seven days only the latest is made up for, and the run says how many others there were. These are the rules of the Claude desktop app's scheduled tasks. Nothing is installed in the system, so nothing runs while Mansio is closed.
- **Runs.** A run opens a tab in the background. It is over when the agent's turn ends and nothing runs in the background any more; a run that waits for a usage limit (§5.7) goes on after a restart, any other ended with Mansio. If the run before is still going on, or the folder or agent is missing, the time is skipped and that is recorded.
- **Permissions.** Each task has its own mode. Modes in which an agent never asks are not offered, because nobody may be watching. What there is to choose is remembered from the last chat with that agent, since only a running agent says so.
- **Sleep.** While a task is scheduled Mansio asks macOS not to slow it down (`NSProcessInfo`'s activity). Only the user's switch keeps the Mac from sleeping when idle.

## 6. Repository layout

```
crates/
├── app/        the application: GPUI interface
├── agents/     agent definitions; read-only sessions, usage and extensions
├── acp/        Agent Client Protocol client
├── agy/        the chat's view of a running `agy`
├── claude/     ACP server in front of the `claude` program
├── codex/      ACP server in front of `codex app-server`
├── term/       PTY and terminal screen (alacritty_terminal)
├── snapshot/   checkpoints in a shadow Git repository
└── i18n/       Fluent messages and choice of language
xtask/          repository checks: translations and licenses
locales/        messages, one directory a language
scripts/        bundling, icon, demo data
docs/en, docs/zh-CN
```

## 7. User interface

- Three panes: a session list grouped by project on the left, terminal tabs with the native input in the center, and a collapsible timeline on the right.
- Shortcuts: `⌘K` switch session, `⌘T` new session, `⌘/` for the rest.
- Light, dark or as the system. Colors and the five text sizes of the chrome are defined in `theme.rs`; views do not use literal values. The user's text size scales all five, and rows whose height depends on their text use `theme::scaled`.
- A first launch never starts an agent in the home directory: picking an agent opens the dialog that asks for a project. Agents that the shell of a terminal tab would not find link to their official installation instructions; Mansio does not install anything itself.
- **Localized from day one.** The UI ships in English, Simplified Chinese, Traditional Chinese and Japanese. No user-facing string is hard-coded, and the language can be switched at runtime. See [i18n.md](i18n.md).

## 8. Implementation notes


- **Agent configuration.** Agents with history are defined in code (`crates/agents`). Commands that start a new session (`/clear`, `/new`) are not offered as quick actions, because the tab would lose track of its session.
- **Git.** The Changes page reads the user's repository without writing to it (`GIT_OPTIONAL_LOCKS=0`): branch, last commit subject, and files that differ from HEAD. Committing is left to the agent: "Ask agent to commit" and "Ask agent to review" put a prompt in the message box, so the user sees and sends it.
- **Programs and data folders.** `locate.rs` finds each agent's program: the user's choice, else what an interactive login shell finds, else the folders installers use. `mansio-agents`' `dirs` module does the same for data folders and passes a chosen one to the agent in its own variable (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `PI_CODING_AGENT_DIR`). No path of a particular Mac is written in the code.
- **Deleting.** Codex and agy have commands that delete a conversation and clean their databases, so Mansio runs those and then removes what they leave. Claude Code and pi have none, so Mansio removes the files that carry the conversation's ID, and its prompts from Claude Code's history file. The conversation's own file goes last, so that a deletion that failed halfway can be repeated. IDs must be UUIDs, since paths are made from them. A conversation that is running elsewhere is left alone.
- **Cleaning up.** `crates/agents/src/clean.rs` looks only at places where agents make folders without being told where, so a folder that the user chose cannot be found by it. A folder is offered for deletion if no conversation uses it, nothing changed in it for a day, and it holds nothing but empty folders and files known to be of no use. This is checked again right before the deletion, which removes just those and never follows links. A folder with any other file is shown, but not offered. Every folder in which the user starts a session is remembered in the settings and left out, as are those of open tabs.
- **macOS permissions.** macOS holds Mansio responsible for what the agents do, so one permission serves all. It asks for no more than an agent is likely to need: the protected folders one by one, never full disk access, which would open everything to every agent. A folder is checked by listing it, but only after the user pressed Ask, since looking is what makes macOS ask. For the local network there is neither a way to ask nor to check, so Mansio connects a UDP socket to a random link-local address, which sends nothing but makes macOS ask (Apple's TN3179). Permissions are tied to the code signature: ad hoc signed builds lose them with every update, and the page says so.
- **Pull requests.** `pull_request.rs` runs the user's own `gh pr view` when the Changes page is shown, at most once a minute, and only in repositories with a remote. `gh` uses its own sign-in, which Mansio never reads. Without `gh`, a sign-in or a network, nothing is shown. Opening a pull request and fixing checks are prompts for the agent.
- **Split panes.** `Workspace::split` holds the IDs of two tabs; one of them is always the active tab, so the side panel, shortcuts and message box follow it as before. A tab already on screen only takes the focus; another one replaces the active pane. Tabs in either pane count as seen for notifications.
- **Other agents.** `tools.rs` lists known CLIs that the shell of a terminal tab finds and the user's own from `agents.json`. They run as programs in a terminal tab. Such tabs are not reopened at launch, since Mansio cannot resume them and will not rerun an arbitrary command unasked.
- **Change review.** Diffs come from the same shadow repository as checkpoints, and are shown with gpui-kit's diff viewer. Notes on lines use the viewer's annotations: + beside a hovered line or a selection opens a box under it, Return saves, Escape cancels; the review page's arrow keys and Escape leave a box being written alone. "Send to agent" writes one message listing each note with its `path:line`, the code it is about and its text, and puts it in the active tab's message box rather than sending it. Syntax colors (in diffs and in code blocks) come from syntect with bat's syntax collection, through gpui-kit's `syntect` feature, and follow the theme. Comparing with the working directory writes a tree object but records no checkpoint.
- **Antigravity's run state** is read from its database for sessions that run elsewhere; a tab of Mansio's knows it from agy itself (§5.7).
- **Checkpoint triggers.** A chat message waits for its checkpoint, for five seconds at most, so the agent cannot change files first. In a terminal tab a checkpoint is recorded when a prompt is sent from the prompt box or Return is pressed in the terminal. If nothing changed since the last checkpoint, none is recorded.
- **Conversation rewind.** Terminal tabs use each agent's own interface (`/rewind`, Esc Esc, `/tree`); chats rewind and fork at any message (§5.3). Truncating session files remains out of scope.
- **Antigravity prompts.** Prompts are read from Antigravity's search index, which covers only some conversations. Newer conversations are stored as protocol buffers that Mansio does not parse.

## 9. Known risks

| Risk | Mitigation |
|---|---|
| GPUI and gpui-component APIs are unstable | Pin versions; keep UI code separate from core |
| Terminal rendering in GPUI is a lot of work | Validate first in M1; borrow ideas from Zed (never its code) |
| CJK input (composition, candidate window position, Enter conflicts) | Validate in M1; the native input box is the fallback |
| Agents' session formats change between versions | Isolated adapters, lenient parsing, graceful degradation |
| Agents' terms change | Keep to the principles in §2 and review them regularly |
| Translations fall behind English | Source-commit markers and CI staleness reports (see [i18n.md §3.3](i18n.md#33-keeping-translations-in-sync)) |

## 10. Related projects

| Project | Stack | Relationship to Mansio |
|---|---|---|
| [Clave](https://github.com/codika-io/clave) | Electron + xterm.js, MIT | Closest in agent coverage (Claude, Codex, agy, pi), but has no timeline or rewind |
| [opcode](https://github.com/getAsterisk/opcode) | Tauri 2 + React, AGPL | Reference for the timeline and checkpoint UX; Claude Code only |
| [agent-session-manager-desktop](https://github.com/izll/agent-session-manager-desktop) | Wails + Svelte + tmux, MIT | Global history search, per-hunk revert |
| cmux | Swift + Ghostty, GPL | Highlights which agent needs attention |
| [CC Switch](https://github.com/farion1231/cc-switch) | Tauri + React, MIT | Usage statistics from session logs, with speed and first token; where Antigravity keeps its token counts |

## 11. License

`MIT OR Apache-2.0`, consistent with the Rust ecosystem and with Mansio's dependencies.
