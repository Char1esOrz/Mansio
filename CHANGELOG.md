# Changelog

All notable changes to Mansio are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.1.0]

### Added

- Check for stable updates from the Mansio menu. Daily checks can be disabled in Settings → General. Downloads require confirmation and are verified before installation.
- Answer Antigravity questions in chat with multiple selections and optional custom text.

### Fixed

- Long approval options now wrap inside the card and scroll in narrow windows.

Install this release manually once to enable future in-app updates.

## [1.0.0]

### Languages and documentation

- Japanese and Traditional Chinese interfaces, macOS permission prompts and quick starts.
- A source map for coding agents and a documentation index in `llms.txt`.

### Changed

- The README now shows the current GPUI interface using simulated projects and sessions.
- System language matching honors Chinese script preferences and the order of preferred languages.

### Fixed

- Command-Q now uses the active window and keeps the confirmation for working sessions. Custom shortcuts cannot take over Command-Q.

### Packaging and interface

- A bilingual custom agent editor with quoted arguments, conflict detection and a shortcut from New Session.
- Accessible labels for standard buttons, switches, settings tabs and agent choices.
- Local disk image packaging and an opt-in Developer ID and notarization workflow.

### Added

- Scheduled tasks (⌘⇧S): an agent does something every hour, every day, on workdays or on chosen days, each run in a conversation of its own, with its own folder, model, effort and permissions. A time missed within the last week is made up for once. A switch keeps the Mac awake for them.
- "Send now", or ⌘↩: a message reaches the agent while it works instead of waiting for the end of its turn.
- Settings → Clean up: folders that agents made on their own and no conversation uses, empty conversations, and conversations in temporary folders, to tick and delete. Folders you chose for a project are never listed.
- When a usage limit is used up, a chat shows when it is reset and, if you leave the switch on, goes on by itself then. Settings → General has the switch for new waits.
- Projects can be put in any order in the sidebar by dragging them, and taken off the list, with or without their conversations; the folder on the disk stays as it is. A project without conversations stays in the list, ready for a new one.
- "Chat / CLI" at the right end of the tab bar, ⌘⇧M and the View menu switch a tab between the chat and the agent's own command line interface. The session and the message being written go along, and the tab opens the same way at the next launch.
- Under each of your messages in a chat, while the pointer is on it: when it was sent and how long ago, and buttons to fork from here, rewind to here, edit it in place and send it again, or copy it. They work for Claude Code, Codex and Antigravity, on the first message too, which starts a new conversation and leaves the old one in the list.
- Rewinding an Antigravity chat, through the list that agy opens on Esc Esc. Files are left alone. In a folder that agy has not been told to trust, the chat asks you first.
- Codex sessions that Codex has compressed (`.jsonl.zst`) are listed, searched and counted in the usage statistics.
- Project charter: design overview, internationalization specification and contribution guidelines, in English and Simplified Chinese.
- Dual licensing under MIT or Apache-2.0.
- Usage limits at the bottom of the sidebar: how much of the 5-hour and weekly limits of Claude Code, Codex and Antigravity is used, with a card that has every limit and when it resets. Choose which agents are shown, and whether to see what is used or what is left. Each agent's own program is asked, which sends no message and uses nothing up.
- A font and a text size for the whole window, chats included: Settings → General, or ⌘+, ⌘− and ⌘0.
- Built-in browser in the side panel (⌘⇧B), for looking at what the agent builds: it offers the servers the project runs, opens local links from chats and terminals, and puts a picture of the page with its address into the message. It uses the WebKit of macOS.
- Side chat (⌘;): questions about a conversation that do not become part of it, also while the agent works.
- Background tasks of Claude Code and Codex chats on the Tasks page: commands and subagents with their time and output, and a button that stops them.
- Delete a conversation, with everything the agent and Mansio keep for it.
- Settings → Permissions, shown once at the first launch: what macOS lets Mansio and its agents do (local network, notifications, the Documents, Desktop and Downloads folders, and for some tools screen recording and accessibility), with a button that asks for each. Full disk access is not among them.
- Settings → Command line tools: choose the program and the data folder of each agent. Mansio looks in the login shell's PATH and in the folders installers use, Homebrew's included.
- Usage statistics for today and the last 24 hours, by hour.
- The sidebar can be resized by dragging its edge, and the scrollbars can be dragged.
- Chat view for Codex, run as its editor extension runs it (`codex app-server`): Mansio serves it to the chat view itself (`mansio --codex-acp`, new `mansio-codex` crate), with streamed replies, thoughts, tool calls, approvals, model, effort and permission pickers, rewind, fork and compaction.
- Side panel: an Overview page with the project's folder, branch, instructions, memory, MCP servers, the files the agent created and the uncommitted changes, with buttons that ask the agent to commit them, or to publish a project that has no remote yet.
- Context details: a bar and a list of what fills the window, the MCP tools, memory files and skills with their sizes, tools loaded only when needed, the auto-compaction threshold with a menu to change it (also for Claude Code), and the button that compacts the conversation.
- Usage statistics: success rate, output speed and time to the first token for each model, project and day; tables that sort by any column; a chart of cost, requests, tokens or cache hits. The figures stay when an agent deletes its old sessions.
- One menu for model and effort in every chat, with older and rarely used models under "More models".
- Chat view for Claude Code, run as the Claude desktop app runs it (`claude` with stream-json input and output, never `-p`): Mansio serves it to the chat view itself (`mansio --claude-acp`, new `mansio-claude` crate), with streamed replies, tool calls, permission buttons, model and permission-mode pickers, slash commands, history from the session file and Claude's own context breakdown.
- Find in a chat, or in a terminal's screen and history (⌘F, ⌘G, ⌘⇧G).
- Reopen closed tabs (⌘⇧T).
- Open a file of the project by name (⌘P).
- Rename, pin and hide sessions.
- Shortcuts can be changed in `shortcuts.json`.
- ↑ in an empty chat message box brings back earlier messages.
- Changes page: open review comments on the pull request, with a button that puts them in the message box for the agent.
- A log, and Copy Diagnostics in Settings for bug reports.
- A user guide, and the licenses of included software in the app.
- Terminals: ⌘-click opens web links, and files dropped from Finder or the project tree are typed in as paths.
- The window opens where it was, and the Dock icon shows how many sessions wait for you.
- Claude Code chats: one menu for model and effort, with the newest model of each family and the others under "More models". Digits choose in it.
- Default model and effort for new Claude Code chats, in Settings; Opus at medium effort at first.
- Usage statistics: estimated cost at API list prices, with the price of each model and prices of your own in `prices.json`.
- Settings → Command line tools: the installed version of each agent's program, and buttons that update it.
- A message sent while the agent works is shown above the prompt box and can be edited or removed.
- `scripts/signing-identity.sh`, so that builds from source keep their macOS permissions.
- Copy buttons on code blocks and on an agent's answer in a chat, and tooltips with shortcuts on the icon buttons.
- `scripts/demo-home.py`: a home directory with invented projects and sessions, for screenshots.
- Changes page: the branch's pull request with its review state and checks, read with the GitHub CLI, and buttons that ask the agent to open one or fix failing checks.
- File previews show highlighted code, formatted Markdown and images, and files can be dragged from the project tree into a message.
- Split panes: two tabs side by side (⌘\ or ⌥-click a tab), restored at launch.
- Other terminal agents: known CLIs on the PATH and any command from `agents.json` in the new-session dialog.
- Keyboard shortcut sheet (⌘/ or the Help menu).
- First launch: picking an agent asks for a project directory instead of starting in the home directory, and agents that are not installed link to their official installation instructions; ⌘R looks for newly installed agents.
- `MANSIO_DATA_DIR` keeps Mansio's own data in another directory.
- Changes page: the branch and last commit, and buttons that ask the agent to commit or review the uncommitted changes.
- Review notes: comment on lines in change review and send all notes, with their files, lines and code, to the agent's message box.
- Continuous integration: formatting, Clippy and tests on every push and pull request, `cargo xtask i18n-check` for locales and translated documents, and a release workflow that builds the app for a version tag.
- Usage statistics (⌘⇧U): tokens by day, model and project for Claude Code, Codex, Antigravity and pi, from their own session records, with a year-long heat map, a daily chart and detail tables.
- Search in what was said: the sidebar search also matches the prompts and answers of every session, across projects and agents, and shows the text around each match.
- Syntax highlighting for code blocks in chats, for diffs in tool cards, and in change review, which now uses gpui-kit's diff viewer (line numbers, collapsed unchanged lines, word-level changes).
- Files and images in the chat view: type `@` to mention a project file or folder from a list; paste, drop or attach images to send with a message. Mentioned files go to Antigravity as embedded context; Claude Code reads them itself, as in its terminal.
- Rewind and fork in the chat view: in a Claude Code chat, pointing at one of your messages offers "Rewind to here" (the conversation continues from just before it, with the message back in the composer) and "Fork from here" (a new tab from that point); the side panel's Fork copies a whole Claude Code or Antigravity chat. Built on ACP's draft session cursors, `session/rewind` and `session/fork`.
- Chats open at once: chats in the same directory share one agent process, restored tabs start in the background, and the last copy of a conversation is shown until the agent has replayed it.
- Setting for agy's auto-compaction threshold, passed through `AGY_CLI_AUTO_COMPACT_OVERRIDE`; the context details count against it.
- Initial Fluent resources for `en-US` and `zh-CN`.
- `mansio-i18n`: Fluent localizer with build-time locale discovery, language negotiation and an `en-XA` pseudo-locale for debug builds.
- `mansio-term`: PTY-backed terminal on `alacritty_terminal`, running agents through the user's login shell, with key encoding, bracketed paste, mouse-wheel reporting, selection and color snapshots.
- `mansio` app (milestone M1): a single GPUI window that runs one agent in a custom-rendered terminal, with CJK wide characters, IME composition, selection, copy and paste, scrollback and localized menus.
- `scripts/bundle.sh`: builds an ad-hoc-signed `Mansio.app` with its icon; `--release` for an optimized build.
- `mansio-agents`: agent definitions (new session, resume, fork, native rewind) and read-only session indexing for Claude Code, Codex, Antigravity and pi.
- `mansio-snapshot`: shadow Git checkpoints of a working directory, with restore and undo.
- Workspace: session sidebar grouped by directory with search, terminal tabs that reopen at launch, prompt box, timeline with "restore code to here", quick switcher (⌘K), new-session dialog, settings with runtime language switching, working/idle/attention status and macOS notifications, localized menu bar.
- App icon.
- Change review: clicking a timeline entry shows the files that turn changed and their diffs; "All Changes" covers the whole session.
- Quick actions above the prompt box, per agent, with user-defined buttons in `quick-actions.json`.
- Waiting inbox at the top of the sidebar for sessions that finished or rang the bell in the background; ⌘I goes to the next one.
- Appearance settings: dark, light or system appearance (light terminal palette included), terminal font and size, and scrollback length, all applied without restarting.
- Terminal color schemes, chosen separately for dark and light mode.
- Cursor shape (as the program asks, block, bar or underline) and optional blinking.
- Side panel pages: Changes (the working tree of the project's own repository against its last commit, read-only, with the diff view), Tasks, Files (Git-aware tree and read-only preview) and Terminal; the panel can be resized by dragging its edge.
- Context popover in the chat composer: context window use with an estimated split, last turn and session token counts, and quota from agy's `/usage`, which is run in the background and kept out of the conversation.
- agy's `update_steps` tool calls are shown as a plan checklist.
- Extensions page in the side panel: MCP servers, skills, plugins and instruction files of the active tab's agent, by project and global scope (`mansio_agents::extensions`). Secrets in server entries are never read; URLs lose their query and user info.
- Manual context compaction: a Compact button in the chat view, which reports the context usage before and after, and a `/compact` quick action for Antigravity.
- Chat view for Antigravity through its Agent Client Protocol server (`agy acp`): streamed Markdown, thoughts, tool call cards with diffs, plans, permission requests, model, reasoning and mode pickers, slash command suggestions, stop, and a switch to the terminal and back. New `mansio-acp` crate.
- Box-drawing (U+2500–U+257F) and block element (U+2580–U+259F) characters are drawn as shapes instead of font glyphs.
- The window has no separate title bar: the window controls sit in the sidebar, the sidebar can be hidden (⌘B), and project groups can be collapsed.
- Antigravity sessions whose title agy left empty in its shared summaries take the title from the command line's own summaries; sessions that never got a message are no longer listed.
- Claude Code sessions started by the desktop app are marked "Desktop" in the sidebar. Opening a session that changed within the last minute, or that Antigravity reports as running, asks for confirmation first, so two processes do not write to the same session.

### Changed

- An Antigravity tab runs one `agy`, and the chat is a view of it. Switching between chat and command line interface no longer starts agy again, so background tasks and subagents go on, and the switch works at any time. What you were writing goes along. The Tasks page lists agy's background tasks.
- A model chosen in an Antigravity chat also becomes agy's default, as with agy's own `/model`.
- The sidebar is quieter: one line for each session, with its time or state at the right, menus that appear under the pointer, and New Session, Usage and search at the top. Sessions that wait for you are counted in the title bar.
- Projects keep their places in the sidebar. They used to follow their newest session, so opening or deleting a conversation moved whole projects up or down.
- Settings have pages (General, Terminal, Agents, Command line tools, Permissions) instead of one long list.
- Chrome text uses five named sizes (`theme.rs`) instead of twelve; secondary text has more contrast in both themes.
- Tabs are wider and scroll on their own, so the new-tab and chat/terminal buttons stay in view; a tab's close button replaces its status dot under the pointer.
- New app icon: the lit doorway of a waystation with a pair of ears, and a terminal prompt inside for a face.

### Fixed

- A new Antigravity chat did not open with agy 1.6.2, which gives a conversation its ID only with the first message.
- A message sent while the agent worked was in the message box again after a restart.
- Plan mode in Claude Code made a chat forget that Haiku was chosen, since Claude Code plans with Sonnet then.
- Switching a Claude Code or Codex tab while it had background tasks ended them. It is refused now, with the reason.
- Opening a conversation no longer makes it look new. The time of a session is that of its last message, not of its file, which agents also touch when they only open it.
- A chat that asks for permission counts as waiting for you, in the sidebar, the title bar, the Dock icon and ⌘I. It was shown as working until its turn ended.
- A Codex session that was rewound was listed once more for each time, and its timeline and search had only what came after.
- A chat reopened after its conversation went on in the terminal could show it as it was before.
- The font and its size in Settings changed the terminal only. The terminal's font now also counts for commands, code and diffs in chats, and the interface has a font and a size of its own; every installed font can be chosen.
- Builds from source no longer show up as further copies of Mansio in Spotlight and the Apps view: `scripts/bundle.sh` puts them into `target/<profile>/bundle.noindex`.
- Permission questions show the whole command instead of its first line, every file an edit touches, and the agent's reason. A command too long for the box says so.
- Titles of tool calls in Claude Code and Codex chats follow the language of the interface.
- Restoring a checkpoint could delete files outside the project through a symbolic link, and could overwrite files that had come to be ignored without a way back.
- The checkpoint before a message is finished before the agent gets the message, and a failure to record one is shown.
- Closing a Claude Code chat ends its `claude` even while other chats of the same project are open.
- A chat whose `claude` ended by itself offers a restart, and a chat closed before its first message opens again.
- Permission questions that come at the same time are asked one after the other; the first was lost.
- Messages were lost when one was queued after another, when the agent was stopped, after a failed fork, and on rewinding with text in the prompt box.
- One unreadable value in `settings.json` no longer resets all settings; the old file is kept as `settings.json.bad`.
- Sessions that begin with a large image are listed.
- Antigravity's permission modes are translated, and its context figures use the same units as elsewhere.
- Claude Code chats can switch to "Bypass permissions"; the picker also offers Auto, follows changes Claude makes itself, and goes back when a change is refused. Long notices wrap.
- A chat reopened after a restart keeps the model and permission mode chosen in it, except "Bypass permissions", which has to be chosen again. The message being written is kept too.
- The timeline no longer stays empty after switching tabs quickly.
- The sidebar no longer reshuffles while several sessions work at once: only a session that has just come into use moves to the top.
- Long prompts in the timeline are cut to four lines, and the tags Claude Code puts around pasted text are not shown.
- Restored tabs are shown at launch even if the active tab ran another terminal agent, which is not reopened.
- Agents whose PATH is set in `.zshrc` count as installed, as a terminal tab finds them too.
- Closing a tab ends its shell in the side panel.
- The side panel's page titles and refresh button no longer run out of the panel in English: pages are icons, and the open one also shows its title.
- Session titles in the sidebar use the full width of their row.
- Code blocks, tables and change review use the window's colors instead of a neutral gray.
- The chat composer's send button stays in view in a narrow window or pane.
- Light theme: your messages in a chat stand out from the background, and switches have a white knob.
- Dialogs are as tall as their content instead of leaving empty space at the bottom.
- Missing "rotate" and "branch" icons, which left blank space in buttons that use them.
