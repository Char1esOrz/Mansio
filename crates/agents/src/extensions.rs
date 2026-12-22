//! Read-only discovery of what extends an agent: MCP servers, skills, plugins and
//! instruction files, for one working directory.
//!
//! Only names, descriptions, transports and addresses are read. Environment variables,
//! headers, tokens and every other field of an MCP server entry are skipped, URLs lose their
//! query string and user info, and command arguments that look like options are left out.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::AgentKind;
use crate::dirs::{claude_state, data_dir};

/// Where an extension comes from.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// The working directory or one of its ancestors inside the repository.
    Project,
    /// The user's own configuration, for every project.
    User,
    /// Bundled by an installed plugin, named here.
    Plugin(String),
    /// Shipped with the agent itself.
    Builtin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub scope: Scope,
    /// `stdio`, `http` or `sse`.
    pub transport: String,
    /// The program and package for stdio servers, or the URL without query or user info.
    pub target: String,
    pub enabled: bool,
    /// The file that declares it.
    pub source: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub scope: Scope,
    /// Its `SKILL.md`.
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plugin {
    pub name: String,
    pub enabled: bool,
    pub source: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extensions {
    pub mcp_servers: Vec<McpServer>,
    pub skills: Vec<Skill>,
    pub plugins: Vec<Plugin>,
    /// Instruction files the agent reads, such as `CLAUDE.md` or `AGENTS.md`, that exist.
    pub instructions: Vec<(Scope, PathBuf)>,
    /// The index of what Claude Code remembers about the project, if it kept anything.
    pub memory: Option<PathBuf>,
}

/// Everything `agent` would load when started in `cwd`.
pub fn discover(agent: AgentKind, home: &Path, cwd: &Path) -> Extensions {
    let mut found = Extensions::default();
    let project = project_dirs(cwd, home);
    match agent {
        AgentKind::Claude => claude(home, cwd, &project, &mut found),
        AgentKind::Codex => codex(home, &project, &mut found),
        AgentKind::Antigravity => agy(home, &project, &mut found),
        AgentKind::Pi => pi(home, &project, &mut found),
        AgentKind::Shell => {}
    }
    found.instructions.retain(|(_, path)| path.is_file());
    dedup_instructions(&mut found.instructions);
    found
        .skills
        .sort_by(|a, b| (&a.scope, a.name.to_lowercase()).cmp(&(&b.scope, b.name.to_lowercase())));
    found
        .mcp_servers
        .sort_by(|a, b| (&a.scope, &a.name).cmp(&(&b.scope, &b.name)));
    found
}

/// The working directory and its ancestors up to the repository root (the first directory
/// holding `.git`), never reaching the home directory. Nearest first.
fn project_dirs(cwd: &Path, home: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for dir in cwd.ancestors() {
        if dir == home || dir.parent().is_none() {
            break;
        }
        dirs.push(dir.to_path_buf());
        if dir.join(".git").exists() {
            return dirs;
        }
    }
    // Not in a repository: only the directory itself.
    dirs.truncate(1);
    dirs
}

fn claude(home: &Path, cwd: &Path, project: &[PathBuf], found: &mut Extensions) {
    let config = data_dir(AgentKind::Claude, home);
    // Named after the path, with a dash for everything but letters and digits.
    let folder: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let memory = config
        .join("projects")
        .join(folder)
        .join("memory/MEMORY.md");
    found.memory = memory.is_file().then_some(memory);
    skills_in(&config.join("skills"), Scope::User, &mut found.skills);
    found
        .instructions
        .push((Scope::User, config.join("CLAUDE.md")));
    for dir in project {
        skills_in(
            &dir.join(".claude/skills"),
            Scope::Project,
            &mut found.skills,
        );
        for name in ["CLAUDE.md", "CLAUDE.local.md", ".claude/CLAUDE.md"] {
            found.instructions.push((Scope::Project, dir.join(name)));
        }
    }
    if let Some(dir) = project.last() {
        mcp_json(&dir.join(".mcp.json"), Scope::Project, found);
    }

    // `~/.claude.json` also holds unrelated state; only the two server tables are read.
    let state_path = claude_state(home);
    if let Some(state) = read_json(&state_path) {
        servers_from(state.get("mcpServers"), Scope::User, &state_path, found);
        let key = cwd.to_string_lossy();
        let local = state
            .get("projects")
            .and_then(|projects| projects.get(key.as_ref()))
            .and_then(|project| project.get("mcpServers"));
        servers_from(local, Scope::Project, &state_path, found);
    }

    // Enabled plugins and what they bundle.
    let settings = read_json(&config.join("settings.json"));
    let enabled = settings
        .as_ref()
        .and_then(|settings| settings.get("enabledPlugins"))
        .and_then(Value::as_object);
    let installed_path = config.join("plugins/installed_plugins.json");
    let installed = read_json(&installed_path);
    let Some(plugins) = installed
        .as_ref()
        .and_then(|installed| installed.get("plugins"))
        .and_then(Value::as_object)
    else {
        return;
    };
    for (id, installs) in plugins {
        let on = enabled
            .and_then(|enabled| enabled.get(id))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let name = id.split('@').next().unwrap_or(id).to_string();
        found.plugins.push(Plugin {
            name: name.clone(),
            enabled: on,
            source: installed_path.clone(),
        });
        if !on {
            continue;
        }
        let install = installs
            .as_array()
            .and_then(|installs| installs.first())
            .unwrap_or(installs);
        let Some(root) = install.get("installPath").and_then(Value::as_str) else {
            continue;
        };
        let root = PathBuf::from(root);
        let scope = Scope::Plugin(name);
        skills_in(&root.join("skills"), scope.clone(), &mut found.skills);
        mcp_json(&root.join(".mcp.json"), scope.clone(), found);
        let manifest = root.join(".claude-plugin/plugin.json");
        if let Some(manifest_json) = read_json(&manifest) {
            servers_from(manifest_json.get("mcpServers"), scope, &manifest, found);
        }
    }
}

fn codex(home: &Path, project: &[PathBuf], found: &mut Extensions) {
    let config = data_dir(AgentKind::Codex, home);
    skills_in(&config.join("skills"), Scope::User, &mut found.skills);
    skills_in(
        &config.join("skills/.system"),
        Scope::Builtin,
        &mut found.skills,
    );
    skills_in(&home.join(".agents/skills"), Scope::User, &mut found.skills);
    found
        .instructions
        .push((Scope::User, config.join("AGENTS.md")));
    codex_toml(&config.join("config.toml"), Scope::User, found);
    for dir in project {
        skills_in(
            &dir.join(".agents/skills"),
            Scope::Project,
            &mut found.skills,
        );
        skills_in(
            &dir.join(".codex/skills"),
            Scope::Project,
            &mut found.skills,
        );
        found
            .instructions
            .push((Scope::Project, dir.join("AGENTS.md")));
    }
    if let Some(dir) = project.last() {
        codex_toml(&dir.join(".codex/config.toml"), Scope::Project, found);
    }
}

fn codex_toml(path: &Path, scope: Scope, found: &mut Extensions) {
    let Some(table) = fs::read_to_string(path)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
    else {
        return;
    };
    if let Some(servers) = table.get("mcp_servers").and_then(toml::Value::as_table) {
        for (name, server) in servers {
            let Ok(server) = serde_json::to_value(server) else {
                continue;
            };
            if let Some(entry) = server_entry(name, &server, scope.clone(), path) {
                found.mcp_servers.push(entry);
            }
        }
    }
    if let Some(plugins) = table.get("plugins").and_then(toml::Value::as_table) {
        for (id, plugin) in plugins {
            found.plugins.push(Plugin {
                name: id.split('@').next().unwrap_or(id).to_string(),
                enabled: plugin
                    .get("enabled")
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(true),
                source: path.to_path_buf(),
            });
        }
    }
}

fn agy(home: &Path, project: &[PathBuf], found: &mut Extensions) {
    let config = home.join(".gemini/config");
    skills_in(&config.join("skills"), Scope::User, &mut found.skills);
    skills_in(
        &home.join(".gemini/antigravity-cli/builtin/skills"),
        Scope::Builtin,
        &mut found.skills,
    );
    let mcp_path = config.join("mcp_config.json");
    if let Some(mcp) = read_json(&mcp_path) {
        servers_from(mcp.get("mcpServers"), Scope::User, &mcp_path, found);
    }
    found
        .instructions
        .push((Scope::User, home.join(".gemini/GEMINI.md")));
    if let Ok(entries) = fs::read_dir(config.join("plugins")) {
        for entry in entries.flatten() {
            let root = entry.path();
            let manifest = root.join("plugin.json");
            if !manifest.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let scope = Scope::Plugin(name.clone());
            skills_in(&root.join("skills"), scope.clone(), &mut found.skills);
            if let Some(manifest_json) = read_json(&manifest) {
                servers_from(manifest_json.get("mcpServers"), scope, &manifest, found);
            }
            found.plugins.push(Plugin {
                name,
                enabled: true,
                source: manifest,
            });
        }
    }
    for dir in project {
        for folder in [".agents", ".agent", "_agents", "_agent"] {
            skills_in(
                &dir.join(folder).join("skills"),
                Scope::Project,
                &mut found.skills,
            );
        }
        for name in ["GEMINI.md", "AGENTS.md"] {
            found.instructions.push((Scope::Project, dir.join(name)));
        }
    }
}

fn pi(home: &Path, project: &[PathBuf], found: &mut Extensions) {
    let config = data_dir(AgentKind::Pi, home);
    skills_in(&config.join("skills"), Scope::User, &mut found.skills);
    skills_in(&home.join(".agents/skills"), Scope::User, &mut found.skills);
    found
        .instructions
        .push((Scope::User, config.join("AGENTS.md")));
    extensions_in(&config.join("extensions"), found);
    for dir in project {
        skills_in(&dir.join(".pi/skills"), Scope::Project, &mut found.skills);
        skills_in(
            &dir.join(".agents/skills"),
            Scope::Project,
            &mut found.skills,
        );
        extensions_in(&dir.join(".pi/extensions"), found);
        for name in ["AGENTS.md", "CLAUDE.md"] {
            found.instructions.push((Scope::Project, dir.join(name)));
        }
    }
}

/// pi extensions: TypeScript files or folders.
fn extensions_in(dir: &Path, found: &mut Extensions) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let name = name
            .strip_suffix(".ts")
            .or_else(|| name.strip_suffix(".js"))
            .unwrap_or(&name)
            .to_string();
        found.plugins.push(Plugin {
            name,
            enabled: true,
            source: path,
        });
    }
}

/// Every `<dir>/<name>/SKILL.md`.
fn skills_in(dir: &Path, scope: Scope, skills: &mut Vec<Skill>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path().join("SKILL.md");
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let (name, description) = frontmatter(&text);
        skills.push(Skill {
            name: name.unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned()),
            description: description.unwrap_or_default(),
            scope: scope.clone(),
            path,
        });
    }
}

/// `name` and `description` from YAML frontmatter, including folded and literal blocks.
fn frontmatter(text: &str) -> (Option<String>, Option<String>) {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    let body: Vec<&str> = lines.take_while(|line| line.trim() != "---").collect();
    let field = |key: &str| -> Option<String> {
        let start = body.iter().position(|line| {
            line.strip_prefix(key)
                .is_some_and(|rest| rest.starts_with(':'))
        })?;
        let value = body[start][key.len() + 1..].trim();
        let text = if value.is_empty() || value.starts_with('>') || value.starts_with('|') {
            body[start + 1..]
                .iter()
                .take_while(|line| {
                    line.starts_with(' ') || line.starts_with('\t') || line.is_empty()
                })
                .map(|line| line.trim())
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            value.to_string()
        };
        let text = text
            .strip_prefix('"')
            .and_then(|text| text.strip_suffix('"'))
            .or_else(|| {
                text.strip_prefix('\'')
                    .and_then(|text| text.strip_suffix('\''))
            })
            .map(str::to_string)
            .unwrap_or(text);
        (!text.is_empty()).then_some(text)
    };
    (field("name"), field("description"))
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// A `.mcp.json`-style file: `{"mcpServers": {...}}`.
fn mcp_json(path: &Path, scope: Scope, found: &mut Extensions) {
    if let Some(json) = read_json(path) {
        servers_from(json.get("mcpServers"), scope, path, found);
    }
}

fn servers_from(table: Option<&Value>, scope: Scope, source: &Path, found: &mut Extensions) {
    let Some(table) = table.and_then(Value::as_object) else {
        return;
    };
    for (name, server) in table {
        if let Some(entry) = server_entry(name, server, scope.clone(), source) {
            found.mcp_servers.push(entry);
        }
    }
}

/// Reads only the transport, address and on/off state of one server entry.
fn server_entry(name: &str, server: &Value, scope: Scope, source: &Path) -> Option<McpServer> {
    let text = |key: &str| server.get(key).and_then(Value::as_str);
    let url = text("url")
        .or_else(|| text("serverUrl"))
        .or_else(|| text("httpUrl"));
    let (transport, target) = if let Some(url) = url {
        let transport = text("type")
            .or_else(|| text("transport"))
            .filter(|kind| *kind == "sse")
            .unwrap_or("http");
        (transport.to_string(), redact_url(url))
    } else {
        let command = text("command")?;
        let program = Path::new(command)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| command.to_string());
        // The first positional argument is usually the package or script; options and
        // anything after them may carry secrets.
        let package = server
            .get("args")
            .and_then(Value::as_array)
            .and_then(|args| {
                args.iter()
                    .filter_map(Value::as_str)
                    .find(|arg| !arg.starts_with('-') && !arg.contains('='))
            })
            .map(|arg| format!(" {arg}"))
            .unwrap_or_default();
        ("stdio".to_string(), format!("{program}{package}"))
    };
    let disabled = server.get("disabled").and_then(Value::as_bool) == Some(true)
        || server.get("enabled").and_then(Value::as_bool) == Some(false);
    Some(McpServer {
        name: name.to_string(),
        scope,
        transport,
        target,
        enabled: !disabled,
        source: source.to_path_buf(),
    })
}

/// Drops user info, query and fragment, which can carry keys.
fn redact_url(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or(url);
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let rest = rest.rsplit_once('@').map(|(_, host)| host).unwrap_or(rest);
            format!("{scheme}://{rest}")
        }
        None => url.to_string(),
    }
}

fn dedup_instructions(list: &mut Vec<(Scope, PathBuf)>) {
    let mut seen = BTreeSet::new();
    list.retain(|(_, path)| seen.insert(path.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_folded_frontmatter() {
        let text =
            "---\nname: theme\ndescription: >-\n  Create themes.\n  Use for colors.\n---\n# Body";
        assert_eq!(
            frontmatter(text),
            (
                Some("theme".to_string()),
                Some("Create themes. Use for colors.".to_string())
            )
        );
        let quoted = "---\ndescription: \"Quoted: yes\"\nname: q\n---";
        assert_eq!(
            frontmatter(quoted),
            (Some("q".to_string()), Some("Quoted: yes".to_string()))
        );
        assert_eq!(frontmatter("# no frontmatter"), (None, None));
    }

    #[test]
    fn hides_secrets_in_servers() {
        let server = serde_json::json!({
            "url": "https://user:pw@example.com/mcp?key=secret",
            "headers": {"Authorization": "Bearer x"},
        });
        let entry = server_entry("a", &server, Scope::User, Path::new("x")).unwrap();
        assert_eq!(entry.target, "https://example.com/mcp");
        assert_eq!(entry.transport, "http");
        let stdio = serde_json::json!({
            "command": "/usr/local/bin/npx",
            "args": ["-y", "--api-key=abc", "@scope/server", "--token", "t"],
            "env": {"TOKEN": "t"},
            "disabled": true,
        });
        let entry = server_entry("b", &stdio, Scope::User, Path::new("x")).unwrap();
        assert_eq!(entry.target, "npx @scope/server");
        assert!(!entry.enabled);
    }

    #[test]
    fn discovers_project_and_user_extensions() {
        let root = std::env::temp_dir().join(format!("mansio-ext-{}", std::process::id()));
        let home = root.join("home");
        let repo = root.join("repo");
        let cwd = repo.join("sub");
        for dir in [
            home.join(".gemini/config/skills/global-skill"),
            repo.join(".git"),
            repo.join(".agents/skills/repo-skill"),
            cwd.clone(),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(
            home.join(".gemini/config/skills/global-skill/SKILL.md"),
            "---\nname: global-skill\ndescription: Everywhere.\n---\n",
        )
        .unwrap();
        fs::write(
            repo.join(".agents/skills/repo-skill/SKILL.md"),
            "---\nname: repo-skill\ndescription: Here.\n---\n",
        )
        .unwrap();
        fs::write(
            home.join(".gemini/config/mcp_config.json"),
            r#"{"mcpServers": {"docs": {"serverUrl": "https://example.com/mcp"}}}"#,
        )
        .unwrap();
        fs::write(repo.join("AGENTS.md"), "rules").unwrap();

        let found = discover(AgentKind::Antigravity, &home, &cwd);
        let skills: Vec<_> = found
            .skills
            .iter()
            .map(|skill| (skill.name.as_str(), skill.scope.clone()))
            .collect();
        assert_eq!(
            skills,
            [
                ("repo-skill", Scope::Project),
                ("global-skill", Scope::User)
            ]
        );
        assert_eq!(found.mcp_servers.len(), 1);
        assert_eq!(
            found.instructions,
            [(Scope::Project, repo.join("AGENTS.md"))]
        );
        fs::remove_dir_all(root).unwrap();
    }
}
