# User Guide

**English** · [简体中文](../zh-CN/guide.md)

## Before you start

Install and sign in to at least one agent in a terminal: `claude`, `codex`, `agy` or `pi`. Mansio runs the same programs with the same sign-in; it never asks for a key or password.

The first launch shows the macOS permissions Mansio and the agents may need. See [Permissions](#permissions).

The sidebar lists the sessions these agents already have on this Mac, grouped by project. Click one to resume it, or press ⌘T to start a new one: choose the agent and the project's directory.

A new project appears at the top and then keeps its place; drag its name to put it elsewhere. The "…" next to the name, or a right-click, also offers **Remove from List**. This never touches the folder on the disk. If the project still has conversations, you choose whether they are deleted too or only taken off the list with it; one that gets a new message brings the project back. A project whose last conversation you delete stays in the list.

## Chat or terminal

Claude Code, Codex and Antigravity open as a chat. "Chat / CLI" at the right end of the tab bar, or ⌘⇧M, switches a tab to the agent's own command line interface and back; the session stays the same. Antigravity can be switched at any time, also while it works: both views show one and the same `agy`. Claude Code and Codex start again when you switch, so Mansio waits until they are idle and have no background tasks. pi and other agents run in a terminal tab. To open every agent in its terminal, turn off the chat in Settings → Agents.

In a chat:

| To | Do this |
|---|---|
| Send, or start a new line | Return, ⇧Return |
| Mention a file or folder | Type `@`, or drop it on the chat |
| Attach an image | Paste, drop, or use the paper clip |
| Use the agent's commands | Type `/` |
| Change the model, effort or permission mode | The menus under the message box. They count for this session only, except that Antigravity also takes a model you choose as its default for new conversations |
| Write ahead | Send while the agent works. The message waits above the box, where you can edit or remove it |
| Tell the agent something at once | ⌘↩ while it works, or "Send now" on a waiting message |
| Bring back an earlier message | ↑ in the empty box |
| See when you sent a message; fork, rewind, edit or copy it | Point at the message |

The four buttons under a message:

- **Fork from here** opens a new tab with the conversation up to this message, which waits in the message box. The original stays as it is.
- **Rewind to here** takes this conversation back to just before the message and puts it in the message box.
- **Edit** opens the message in place. Return sends the changed one instead of it and everything after it; Esc leaves it as it was.
- **Copy** copies its text.

Before the first message there is nothing to go back to, so rewinding or editing it starts a new conversation; the old one stays in the list. Only the conversation goes back: to restore files as well, use the timeline (see below). For Antigravity, Mansio works agy's own rewind list, which takes some seconds.

The model menu also holds the effort, for models that have the setting, and older or rarely used models under "More models". New Claude Code chats start with the model and effort chosen in Settings → Agents; an earlier chat goes on with the model it last used. "Bypass permissions" in Claude Code and "Full access" in Codex let the agent do anything without asking; Mansio never turns them on by itself, and a reopened tab does not keep them.

### Context

The ring under the message box shows how full the context is. Click it for what fills it:

- **Auto-compact at** sets where the agent summarizes earlier messages (Claude Code and Antigravity). Lower uses less of your limits. The agent starts again with the same conversation to take it up; a chat that is working takes it up the next time it opens.
- The list shows each part's size. Click an underlined one, or a group below, for its MCP tools, memory files or skills. Tools marked "loaded when needed" take up nothing until the agent asks for them.
- **Compact conversation** summarizes the conversation now.

Claude Code counts these parts itself. For Codex and Antigravity only the total is exact; sizes marked ≈ are worked out from the files.

In a terminal:

- The prompt box under the terminal (⌘E hides it) takes long and CJK text reliably. You can also type in the terminal itself.
- Hold ⌘ to see where a link leads, and click to open it.
- Files dropped on the terminal are typed in as paths.

## Finding things

- ⌘K goes to any tab or session, ⌘P opens a file of the project, ⌘F searches the current tab.
- The search field in the sidebar looks in titles and in everything that was said.
- The "…" of a session, or a right-click on it, offers to rename, pin or hide it. The agent's own files stay as they are.
- **Delete** in the same menu, or in the Session menu, removes a conversation for good: its messages, everything the agent keeps for it, such as attachments, logs and records in its databases, and Mansio's copy. Your project's files, the checkpoints of its code, the agent's memory of the project and the usage figures stay. A conversation that another program has open is not deleted.
- "Waiting" at the top of the sidebar counts the sessions that finished, or need an answer, while you were elsewhere. Click it or press ⌘I to go to the one that has waited longest. The Dock icon shows how many there are.

## The side panel

Its first page, Overview, sums up the project of the current tab: folder, branch, instruction file, Claude Code's memory, the number of MCP servers turned on, the files the agent created in this chat, and the changes not committed yet. Click a line to go to the page or file behind it. "Commit changes" and "Publish to GitHub" put a request to the agent in the message box, for you to read and send; Mansio itself does not commit or publish.

### Background tasks

The Tasks page lists what a chat runs in the background, such as a development server or a subagent, with the time it has taken. Click one for its output, or press Stop. Antigravity stops tasks only on a page of its own, so Stop takes you to its command line interface.

### Side chat

Press ⌘; to ask something about the conversation without adding to it, also while the agent works. Claude Code answers such questions itself. Codex and Antigravity answer from a copy of the conversation and are told to change nothing. Antigravity keeps that copy in its own history; Mansio hides it and deletes it together with the conversation.

### Browser

Press ⌘⇧B to see a page next to the conversation. The start page offers the servers your project is running. Links to this computer in a chat or terminal, such as `localhost:3000`, open here too; other links open in your default browser. The address field also takes a file or words to search for (with DuckDuckGo).

The camera button puts a picture of the page and its address into the message box, so you can ask the agent to change what you see.

Cookies and sign-ins are kept apart from those of your other browsers. Settings → General removes them. Downloads are left to your default browser.

## Going back

Each time you send a prompt, Mansio records the project's files in a Git repository of its own. In the Timeline page of the side panel:

- **Restore code to here** puts the files back as they were when that prompt was sent. The state before that is recorded first, so this can be undone.
- **Rewind conversation** goes back in what was said. In a chat, point at one of your messages instead.

The two are separate: restoring code does not change the conversation. Files that Git ignores are not recorded.

Click an entry to see what the agent changed since then. Select lines and press + to write notes; "Send to agent" puts them in the message box.

## The agents' programs

Settings → Command line tools shows the installed version of Claude Code, Codex, Antigravity and pi, and updates them with their own `update` commands, or with Homebrew if they came from there. Open chats and terminals use the new version once you reopen them.

Mansio looks for the programs where your login shell looks, then in the folders installers use. If it finds none, or the wrong one, press Change… beside the program. The data folder, where the agent keeps its sessions and sign-in, can be changed the same way; the agent is then started with it too. Antigravity's data folder is fixed.

## Cleaning up

Agents leave things behind. Settings → Clean up lists them, for you to tick and delete:

- **Work folders without conversations:** the desktop apps make a folder for each conversation without a project. When the conversation is gone, the folder stays. One that has files in it is listed too, but can only be opened in the Finder: whether you need the files is for you to decide.
- **Records without conversations:** folders in which an agent kept the conversations of a project, when there is no conversation and no memory left in them. The project's own folder is not touched.
- **Empty conversations:** started, but nothing was ever said.
- **Conversations in temporary folders:** mostly started by other programs or agents. Your conversations without a project are not among them.

Nothing is ticked at first, and what you delete cannot be brought back. Folders in which you have started a session in Mansio never appear, nor does anything used within the last day.

## Permissions

macOS protects some folders and the local network, and asks you when a program first uses them. Mansio and the agents it runs count as one program. The question can come in the middle of an agent's work, or not at all: a program that ends quickly, such as `curl`, may simply be refused. Settings → Permissions therefore shows what is allowed and can ask beforehand:

| Permission | What for |
|---|---|
| Local network | Servers and devices on your network |
| Notifications | Word when an agent is done or waits for you |
| Documents, Desktop, Downloads | Projects and files in these folders, each allowed by itself. Projects elsewhere need no permission |
| Screen recording, Accessibility | Tools that take screenshots or operate other apps. Leave them off unless you use such tools |

These permissions count for every agent Mansio runs. All of them are optional, and System Settings → Privacy & Security takes them back. Mansio does not ask for full disk access: it would let every agent read everything, mail and messages included.

## Adding agents, buttons and shortcuts

The three files are in `~/Library/Application Support/Mansio`.

In Settings → Custom agents, add a name and a command. Quote paths or arguments containing spaces, for example `"/Applications/My Tool" --profile "team one"`. Mansio passes each argument literally. Avoid secrets because commands are stored in plain text. You can also add an agent from New Session. Saving selects it without running it. Removing an entry leaves its open terminals alone.

For manual edits, use `agents.json` and choose Reload from disk in Custom agents. The same format works for both:

```json
[
  { "name": "My agent", "command": ["my-agent", "--verbose"] }
]
```

`quick-actions.json` adds buttons above the prompt box:

```json
{
  "*": [{ "label": "Interrupt twice", "keys": ["esc", "esc"] }],
  "claude": [{ "label": "Continue", "text": "continue" }]
}
```

The keys are `claude`, `codex`, `agy`, `pi`, `shell`, or `*` for all. A button has a `label` and either `text`, sent as a prompt, or `keys`: `esc`, `enter`, `tab`, `shift-tab`, `up`, `down`, `left`, `right`, `space`, `backspace`, and `ctrl-a` to `ctrl-z`.

`shortcuts.json` changes shortcuts; ⌘/ shows them, with a button that opens the file. `null` takes a shortcut away. Restart Mansio after a change:

```json
{ "open-file": "cmd-o", "toggle-composer": null }
```

Keys are written as `cmd-shift-o`, with `cmd` or `ctrl` in them, or a function key. The actions are `new-session`, `close-tab`, `reopen-tab`, `next-tab`, `previous-tab`, `split`, `quick-switch`, `open-file`, `next-waiting`, `find`, `find-next`, `find-previous`, `fork`, `rewind`, `rename`, `toggle-pin`, `refresh`, `focus-composer`, `toggle-composer`, `toggle-sidebar`, `toggle-timeline`, `toggle-cli`, `side-chat`, `browser`, `delete`, `larger-text`, `smaller-text`, `usual-text`, `usage`, `settings`, `shortcuts`.

## Usage and costs

The usage page (⌘⇧U) counts what the agents wrote in their session records on this Mac. Choose a period at the top; today and the last 24 hours are shown by hour. Click one of the four figures to see it over time, and a column's title to sort by it.

- **Success** is the share of requests that did not end in an error. Codex does not record failed requests, so it shows a dash.
- **Speed** and **first token** come from the times in the records and are marked ≈.
- Agents delete old sessions after a while. Mansio keeps their figures from the first time it read them; sessions deleted before that cannot be counted.

The page estimates costs at the providers' API list prices. They are not your bill: use that a subscription covers is counted the same way. For a model it has no price for, add one to `prices.json` (Edit Prices… on that page), in US dollars per million tokens:

```json
{ "my-model": { "input": 1, "output": 5, "cache_read": 0.1, "cache_write": 1.25 } }
```

## Limits

The bottom of the sidebar shows how much of your accounts' 5-hour and weekly limits is used. A limit turns yellow at 80% and red at 95%. Click there for a card with every limit, including those of single models, and the time each one resets.

- The eye beside an agent shows or hides it. An agent that is hidden is not asked either. Antigravity has separate limits for Gemini and for Claude and GPT; the second are hidden at first.
- The link at the bottom of the card switches between what is used and what is left.
- The same choices are in Settings → Agents, where you find them when nothing is shown.

Mansio asks when it starts, every 15 minutes while you use it, after an agent's turn, and when you press the button in the card. It runs each agent's own program for that: `claude`, `codex app-server` and `agy --no-server usage --json`. No message is sent, so asking uses nothing up.

After changing your agy login outside Mansio, open `/usage` in the tab’s CLI view. Mansio queries the current login in a new process and shows the remaining quota. Choose **Read again** to check again or **Show original page** to see agy’s own panel, which can retain values from an earlier login. Esc closes the panel without restarting your session.

Which limits there are depends on your plan: a free Codex account, for example, has one of 30 days. An account billed by use has none, and neither has pi.

### When a limit is used up

The chat shows when the limit is reset, with the switch "Continue when it resets". While it is on, Mansio waits for the reset, checks that there is something to use again, and tells the agent to go on; you get a notification. "Continue now" does it at once, for example after you changed the model.

Settings → General → "Continue after a usage limit is reset" decides whether the switch is on at first. Mansio has to be open. If it was closed or the Mac was asleep at that time, the agent goes on afterwards, unless more than a day has passed.

## Scheduled tasks

An agent can do something at fixed times: look through new issues every morning, or update dependencies every Monday. Choose "Scheduled tasks" at the top of the sidebar, or press ⌘⇧S.

A task has a name, the message the agent gets, a time (every hour, every day, on workdays, on days you choose, or only by hand), an agent and a folder. Model, effort and permissions can be chosen once a chat with that agent has been open in Mansio; "Default" is what the agent itself is set to. Say in the message what the result should be, because nobody may be there to answer questions.

- **Each run is a conversation of its own**, in a tab that opens in the background and has the task's name. A notification tells you when it starts. The tab of the run before is closed if that run is over; its conversation stays in the sidebar.
- **Mansio has to be open and the Mac awake.** A time missed within the last week is made up for once, as soon as that is so again. "Keep the Mac awake while a task is scheduled" stops it from falling asleep by itself; it still sleeps when you close the lid. To have Mansio open after a restart, add it under System Settings → General → Login Items.
- **Permissions are the task's own.** If the agent has to ask you, the run waits for your answer and you get a notification. The modes in which an agent never asks cannot be chosen for a task, but "Default" follows the agent's own settings: if you let it do everything there, for example with agy's `always-proceed`, it does not ask in a task either.
- **A run is skipped** when the one before is still going on, or the folder or the agent is not there. The list says so.

The pencil opens a task to change it and shows its last runs, each with a button that opens the conversation. Deleting a task leaves its conversations.

Runs use up your limits as your own messages do. When a limit is used up during a run, it waits as described above, if "Continue after a usage limit is reset" is on.

## Where things are

| In `~/Library/Application Support/Mansio` | |
|---|---|
| `settings.json` | Settings, open tabs and unsent messages |
| `scheduled.json` | Scheduled tasks and their last runs |
| `chats/` | Copies of chats, so that they open at once |
| `snapshots/` | Code checkpoints |
| `usage.db` | Token counts, models, times and project folders for the usage page |
| `logs/` | Mansio's log |

The built-in browser keeps cookies and other website data in `~/Library/WebKit/dev.mansio.Mansio`.

To remove Mansio, delete the app and these folders. Your sessions belong to the agents and stay.

## Questions

**macOS keeps asking for access to my files.** It asks once for each protected folder, such as Documents, and again whenever the app's signature changes. If you build Mansio yourself, run `scripts/signing-identity.sh` once.

**An agent cannot reach a server on my network, but my terminal can.** macOS gives each app this permission separately. Allow the local network in Settings → Permissions.

**An agent is not offered.** Mansio looks where your login shell looks. Check that the command works in a new terminal window, or choose the program in Settings → Command line tools.

**A chat says the agent stopped.** Press Restart; the session continues. If it happens again, switch the tab to the terminal, where the agent shows its own messages.

**A session is missing from the list.** Sessions without any prompt are left out. Hidden ones are at the end of the list, under "Show hidden sessions".

**How do I report a problem?** Settings → General → Copy Diagnostics gives the versions a report needs. Look through the log before you share it: it can name folders and files.
