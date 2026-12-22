#!/usr/bin/env python3
"""Creates a home directory with invented projects and sessions, for screenshots.

Usage: scripts/demo-home.py <new directory>
Then:  open --env HOME=<directory> --env SHELL=/bin/zsh <path to>/Mansio.app

Nothing in it is real, and nothing in it goes online: `claude` is a stand-in that only
answers Mansio's start-up requests, and the other agents are empty commands.
"""

import json
import os
import random
import subprocess
import sys
import time
import uuid

CLAUDE = r'''#!/usr/bin/env python3
import json, sys
MODELS = [{"value": "default", "displayName": "Default", "description": ""}]
PARTS = [("messages", 52400, "used"), ("mcp_tools", 9300, "used"), ("system_tools", 14100, "used"),
         ("system_prompt", 4100, "used"), ("skills", 3700, "used"), ("memory_files", 600, "used"),
         ("autocompact_buffer", 33000, "buffer"), ("free_space", 282800, "free"),
         ("mcp_tools_deferred", 18200, "deferred"), ("system_tools_deferred", 6400, "deferred")]
TOOLS = [("search_issues", 3100, True), ("read_issue", 2900, True), ("comment", 3300, True),
         ("create_release", 9800, False), ("list_workflows", 8400, False)]
USAGE = {"model": "claude-sonnet-5-5", "totalTokens": 84200, "maxTokens": 400000,
         "categories": [{"id": i, "name": i, "tokens": n, "kind": k} for i, n, k in PARTS],
         "mcpTools": [{"name": "mcp__tracker__" + n, "serverName": "tracker", "tokens": t, "isLoaded": l}
                      for n, t, l in TOOLS],
         "memoryFiles": [{"path": "CLAUDE.md", "type": "Project", "tokens": 600}],
         "skills": {"skillFrontmatter": [{"name": n, "source": "user", "tokens": t} for n, t in
                                         (("release-notes", 1500), ("map-styles", 1300), ("changelog", 900))]}}
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    if message.get("type") != "control_request":
        continue
    kind = message["request"].get("subtype")
    answer = {"initialize": {"commands": [{"name": "compact", "description": "Compact"}], "models": MODELS},
              "get_context_usage": USAGE}.get(kind, {})
    print(json.dumps({"type": "control_response", "response": {
        "subtype": "success", "request_id": message["request_id"], "response": answer}}), flush=True)
'''

OLD = '''use std::time::Duration;

/// Fetches a tile, trying again when the server is busy.
pub async fn fetch(client: &Client, url: &str) -> Result<Tile, Error> {
    for _ in 0..5 {
        match client.get(url).await {
            Ok(tile) => return Ok(tile),
            Err(_) => sleep(Duration::from_secs(1)).await,
        }
    }
    Err(Error::GaveUp)
}
'''

NEW = '''use std::time::Duration;

const ATTEMPTS: u32 = 5;
const FIRST_DELAY: Duration = Duration::from_millis(250);

/// Fetches a tile, trying again with growing pauses when the server is busy.
pub async fn fetch(client: &Client, url: &str) -> Result<Tile, Error> {
    for attempt in 0..ATTEMPTS {
        match client.get(url).await {
            Ok(tile) => return Ok(tile),
            Err(error) if error.is_temporary() => {
                sleep(FIRST_DELAY * 2u32.pow(attempt)).await
            }
            Err(error) => return Err(error),
        }
    }
    Err(Error::GaveUp)
}
'''

TEST = "#[test]\nfn waits_longer_each_time() {}\n"

ANSWER = """Retries now back off instead of waiting a fixed second:

- The pause starts at **250 ms** and doubles after each attempt.
- Only temporary errors are retried; a missing tile fails at once.

```rust
Err(error) if error.is_temporary() => {
    sleep(FIRST_DELAY * 2u32.pow(attempt)).await
}
```

All 42 tests pass. Should I add a little jitter, so that many clients do not retry in step?"""

# Project, first prompt, hours ago, agent.
SESSIONS = [
    ("atlas", "Retry tile downloads with exponential backoff", 0, "claude"),
    ("atlas", "Why does the map flicker when zooming out?", 3, "codex"),
    ("atlas", "Add an offline mode that keeps the last region", 26, "claude"),
    ("ledger", "Import bank statements from CSV files", 1, "codex"),
    ("ledger", "Round amounts the way accountants expect", 50, "claude"),
    ("field-notes", "Draft the release notes for 0.4", 5, "claude"),
    ("field-notes", "Make search ignore accents", 74, "codex"),
]


def stamp(seconds):
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(seconds))


def write(path, text, executable=False):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as file:
        file.write(text)
    if executable:
        os.chmod(path, 0o755)


def git(directory, *arguments):
    subprocess.run(
        ["git", "-c", "user.name=Demo", "-c", "user.email=demo@example.com", *arguments],
        cwd=directory, check=True, stdout=subprocess.DEVNULL,
    )


class Session:
    """A Claude Code session file with only the fields Mansio reads."""

    def __init__(self, home, directory, start):
        self.id, self.parent, self.now = str(uuid.uuid4()), None, start
        self.directory, self.lines = directory, []
        folder = "".join(c if c.isalnum() else "-" for c in directory)
        self.path = os.path.join(home, ".claude", "projects", folder, self.id + ".jsonl")

    def add(self, role, content, tokens=0, model="claude-sonnet-5-5"):
        message = {"role": role, "content": content}
        record = {"type": role, "uuid": str(uuid.uuid4()), "parentUuid": self.parent,
                  "sessionId": self.id, "cwd": self.directory, "timestamp": stamp(self.now),
                  "isSidechain": False, "entrypoint": "cli", "version": "2.1.0", "message": message}
        if role == "assistant":
            message.update(id="msg_" + uuid.uuid4().hex, model=model, type="message", stop_reason="end_turn", usage={
                "input_tokens": 12, "output_tokens": tokens // 60,
                "cache_creation_input_tokens": tokens // 25, "cache_read_input_tokens": tokens})
            record["requestId"] = "req_" + uuid.uuid4().hex
            # What is left of the 20 seconds a record takes is the wait for the first token.
            record["thinkingDurationMs"] = random.randint(17800, 19300)
        self.parent = record["uuid"]
        # Compact, as Claude Code writes them.
        self.lines.append(json.dumps(record, separators=(",", ":")))
        self.now += 20

    def fail(self):
        self.lines.append(json.dumps({"type": "system", "subtype": "api_error", "uuid": str(uuid.uuid4()),
                                      "parentUuid": self.parent, "timestamp": stamp(self.now)},
                                     separators=(",", ":")))

    def save(self):
        write(self.path, "\n".join(self.lines) + "\n")
        os.utime(self.path, (self.now, self.now))


def codex_session(home, directory, prompt, when):
    session = str(uuid.uuid4())
    records = [
        {"timestamp": stamp(when), "type": "session_meta", "payload": {"id": session, "cwd": directory}},
        {"timestamp": stamp(when), "type": "event_msg", "payload": {"type": "user_message", "message": prompt}},
    ]
    for step in range(random.randint(4, 30)):
        began, done = when + step * 40, when + step * 40 + random.randint(9, 24)
        tokens = random.randint(20000, 90000)
        records += [
            {"timestamp": stamp(began), "type": "turn_context", "payload": {"model": "gpt-6-luna"}},
            {"timestamp": stamp(done), "type": "response_item", "payload": {"type": "reasoning"}},
            {"timestamp": stamp(done), "type": "event_msg", "payload": {
                "type": "item_completed", "item": {"type": "Reasoning"},
                "started_at_ms": int(began) * 1000 + random.randint(1800, 4200)}},
            {"timestamp": stamp(done), "type": "token_usage_record", "payload": {
                "thread_id": session, "response_id": f"r{step}", "model": "gpt-6-luna", "usage": {
                    "input_tokens": tokens, "cached_input_tokens": tokens * 7 // 10,
                    "output_tokens": tokens // 90}}},
        ]
    path = f"{home}/.codex/sessions/{time.strftime('%Y/%m/%d', time.gmtime(when))}/rollout-{session}.jsonl"
    write(path, "".join(json.dumps(record, separators=(",", ":")) + "\n" for record in records))
    os.utime(path, (when, when))


def main():
    if len(sys.argv) != 2 or os.path.exists(sys.argv[1]):
        sys.exit(__doc__)
    home = os.path.realpath(sys.argv[1])
    random.seed(4)
    now = time.time()
    write(f"{home}/bin/claude", CLAUDE, True)
    for name in ("codex", "agy", "pi", "opencode"):
        write(f"{home}/bin/{name}", "#!/bin/sh\ncat\n", True)
    write(f"{home}/.zshenv", f'export PATH="{home}/bin:$PATH"\n')
    write(f"{home}/.zshrc", "PROMPT='%1~ $ '\n")
    # /etc/zprofile puts the system's directories first; put the stand-ins back in front.
    write(f"{home}/.zprofile", f'export PATH="{home}/bin:$PATH"\n')

    for project in ("atlas", "ledger", "field-notes"):
        root = f"{home}/Projects/{project}"
        write(f"{root}/README.md", f"# {project.title()}\n\nAn invented project.\n")
        write(f"{root}/Cargo.toml", f'[package]\nname = "{project}"\nversion = "0.4.0"\n')
        write(f"{root}/src/main.rs", "fn main() {}\n")
        if project == "atlas":
            write(f"{root}/src/tiles.rs", OLD)
            write(f"{root}/CLAUDE.md", "Run `cargo test` before you finish.\n")
            write(f"{root}/.mcp.json", '{"mcpServers": {"tracker": {"command": "tracker-mcp"}}}\n')
        git(root, "init", "-q", "-b", "main")
        git(root, "add", "-A")
        git(root, "commit", "-qm", "Draw tiles at half zoom levels")
    atlas = f"{home}/Projects/atlas"
    git(atlas, "switch", "-qc", "retry-backoff")
    write(f"{atlas}/src/tiles.rs", NEW)
    write(f"{atlas}/tests/retry.rs", TEST)

    first = None
    for project, prompt, hours, agent in SESSIONS:
        directory = f"{home}/Projects/{project}"
        if agent == "codex":
            codex_session(home, directory, prompt, now - hours * 3600)
            continue
        session = Session(home, directory, now - hours * 3600 - 120)
        session.add("user", prompt)
        if hours == 0:
            first = session
            tool = "toolu_" + uuid.uuid4().hex[:20]
            session.add("assistant", [{"type": "tool_use", "id": tool, "name": "Edit", "input": {
                "file_path": f"{atlas}/src/tiles.rs", "old_string": OLD, "new_string": NEW}}], 61000)
            session.add("user", [{"type": "tool_result", "tool_use_id": tool, "content": "Updated"}])
            tool = "toolu_" + uuid.uuid4().hex[:20]
            session.add("assistant", [{"type": "tool_use", "id": tool, "name": "Write", "input": {
                "file_path": f"{atlas}/tests/retry.rs", "content": TEST}}], 68000)
            session.add("user", [{"type": "tool_result", "tool_use_id": tool, "content": "Created"}])
            tool = "toolu_" + uuid.uuid4().hex[:20]
            session.add("assistant", [{"type": "tool_use", "id": tool, "name": "Bash", "input": {
                "command": "cargo test", "description": "Run the tests"}}], 72000)
            session.add("user", [{"type": "tool_result", "tool_use_id": tool,
                                  "content": "test result: ok. 42 passed; 0 failed"}])
            session.add("assistant", [{"type": "text", "text": ANSWER}], 84200)
        else:
            session.add("assistant", [{"type": "text", "text": "Done. The change is small and tested."}], 40000)
        session.save()

    # Older work, for the usage page.
    for day in range(2, 200):
        if random.random() < 0.3:
            continue
        project = random.choice(("atlas", "ledger", "field-notes"))
        session = Session(home, f"{home}/Projects/{project}", now - day * 86400)
        session.add("user", random.choice(("Tidy up the error messages", "Speed up the start",
                                           "Fix the failing test", "Explain this module")))
        model = random.choice(("claude-sonnet-5-5", "claude-sonnet-5-5", "claude-opus-5-5", "claude-haiku-5-5"))
        for _ in range(random.randint(3, 40)):
            if random.random() < 0.01:
                session.fail()
            session.add("assistant", [{"type": "text", "text": "Done."}], random.randint(20000, 160000), model)
        session.save()

    tab = {"agent": "claude", "session_id": first.id, "cwd": atlas, "title": SESSIONS[0][1]}
    shell = {"agent": "shell", "session_id": None, "cwd": atlas, "title": ""}
    write(f"{home}/Library/Application Support/Mansio/settings.json", json.dumps({
        "appearance": "dark", "recent_directories": [atlas], "open_tabs": [tab, shell],
        "active_tab": 0, "snapshots": False, "notifications": False,
        "permissions_shown": True}, indent=2))
    print(home)


if __name__ == "__main__":
    main()
