//! Mansio: a waystation for your terminal coding agents.
//!
//! Usage: `mansio [-C <dir>] [program [args...]]`. With a program, Mansio opens it in a new
//! tab; without one, it reopens the tabs of the last launch.

mod agy_cli;
mod assets;
mod box_drawing;
mod browser;
mod chat_cache;
mod chat_context;
mod chat_view;
mod cleanup;
mod cli_updates;
mod delete_session;
mod dock;
mod extensions_panel;
mod file_finder;
mod find;
mod fonts;
mod highlight;
mod keymap;
mod l10n;
mod limits_view;
mod locate;
mod logs;
mod markdown;
mod menus;
mod overview;
mod permissions;
mod prices;
mod projects;
mod pull_request;
mod quick_actions;
mod review;
mod schedule;
mod scheduled;
mod session_marks;
mod settings;
mod settings_view;
mod shell;
mod shortcuts;
mod side_panel;
mod sidebar;
mod tasks_view;
mod terminal_view;
mod theme;
mod time;
mod tools;
mod tools_view;
mod ui;
mod updater;
mod usage_view;
mod web_view;
mod workspace;

use std::path::PathBuf;

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::*;
use mansio_agents::AgentKind;

use crate::l10n::t;
use crate::workspace::{LaunchRequest, Workspace};

actions!(
    mansio,
    [
        CheckUpdates,
        Quit,
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Zoom
    ]
);

/// The main window, for application-level actions and notification clicks.
struct MainWindow {
    handle: AnyWindowHandle,
    workspace: WeakEntity<Workspace>,
}

impl Global for MainWindow {}

/// The arguments that run Mansio as the Claude Code or Codex server of its chat view.
pub const CLAUDE_ACP_ARG: &str = "--claude-acp";
pub const CODEX_ACP_ARG: &str = "--codex-acp";

fn parse_args() -> Option<LaunchRequest> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut cwd = None;
    if args.first().map(String::as_str) == Some("-C") && args.len() >= 2 {
        cwd = Some(PathBuf::from(args.remove(1)));
        args.remove(0);
    }
    // macOS adds `-psn_…` when an app is opened from Finder on older systems.
    args.retain(|arg| !arg.starts_with("-psn_"));
    let mut args = args.into_iter();
    let program = args.next()?;
    let rest: Vec<String> = args.collect();
    let cwd = cwd
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .filter(|dir| dir.as_os_str() != "/")
        })
        .unwrap_or_else(workspace::home);
    let known = AgentKind::ALL
        .into_iter()
        .find(|kind| kind.program() == Some(program.as_str()));
    Some(match known {
        Some(agent) if rest.is_empty() => LaunchRequest {
            agent,
            program: None,
            cwd,
        },
        Some(agent) => LaunchRequest {
            agent,
            program: Some((program, rest)),
            cwd,
        },
        None => LaunchRequest {
            agent: AgentKind::Shell,
            program: Some((program, rest)),
            cwd,
        },
    })
}

fn with_workspace(
    cx: &mut App,
    f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) {
    let Some(main) = cx.try_global::<MainWindow>() else {
        return;
    };
    let (handle, workspace) = (main.handle, main.workspace.clone());
    // Global menu actions can also arrive during window event dispatch.
    cx.defer(move |cx| {
        if let Err(error) = handle.update(cx, |_, window, cx| {
            let _ = workspace.update(cx, |workspace, cx| f(workspace, window, cx));
        }) {
            log::warn!("Cannot deliver menu action: {error}");
        }
    });
}

/// Forgets the Claude Code session Mansio was started from, if any: its variables would
/// make the agents started here take themselves for a part of it.
fn leave_outer_session() {
    if std::env::var_os("CLAUDECODE").is_none() {
        return;
    }
    let names: Vec<_> = std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| {
            let name = name.to_string_lossy();
            name.starts_with("CLAUDE") && name != "CLAUDE_CONFIG_DIR"
        })
        .collect();
    for name in names {
        // SAFETY: called first thing in `main`, while there is only this thread.
        unsafe { std::env::remove_var(name) };
    }
}

fn main() {
    // agy runs Mansio this way whenever something about it changes; see `mansio_agy`.
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == mansio_agy::STATE_ARG) {
        if let Some(file) = args.next() {
            mansio_agy::record(std::path::Path::new(&file));
        }
        return;
    }
    // Mansio starts itself this way to serve Claude Code and Codex to its chat view.
    let serve: Option<fn()> = match std::env::args().nth(1).as_deref() {
        Some(CLAUDE_ACP_ARG) => Some(mansio_claude::serve),
        Some(CODEX_ACP_ARG) => Some(mansio_codex::serve),
        _ => None,
    };
    if serve.is_none() {
        leave_outer_session();
    }
    logs::init(serve.is_none());
    if let Some(serve) = serve {
        return serve();
    }
    let launch = parse_args();

    gpui_kit::application()
        .with_assets(assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            settings::init(cx);
            l10n::init(cx);
            terminal_view::init(cx);
            workspace::init(cx);

            cx.on_action(|_: &CheckUpdates, cx| {
                with_workspace(cx, |workspace, window, cx| {
                    workspace.check_updates(true, window, cx)
                });
            });
            cx.on_action(|_: &Quit, cx| {
                if cx.has_global::<MainWindow>() {
                    with_workspace(cx, |workspace, window, cx| {
                        workspace.request_quit(window, cx)
                    });
                } else {
                    cx.quit();
                }
            });
            cx.on_action(|_: &Hide, cx| cx.hide());
            cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
            cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
            cx.on_action(|_: &Minimize, cx| {
                with_workspace(cx, |_, window, _| window.minimize_window())
            });
            cx.on_action(|_: &Zoom, cx| with_workspace(cx, |_, window, _| window.zoom_window()));
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-h", Hide, None),
                KeyBinding::new("cmd-alt-h", HideOthers, None),
                KeyBinding::new("cmd-m", Minimize, None),
            ]);
            menus::install(cx);
            cx.on_system_notification_response(|response, cx| {
                let tag = response.tag.to_string();
                with_workspace(cx, move |workspace, window, cx| {
                    workspace.handle_notification(&tag, window, cx)
                });
            });
            cx.on_window_closed(|cx, _| cx.quit()).detach();

            let (display_id, window_bounds) = settings::window_bounds(cx);
            let options = WindowOptions {
                // Mansio draws its own top bar; the traffic lights sit over the sidebar.
                titlebar: Some(TitlebarOptions {
                    title: Some(t!(cx, "app-name").into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(13.), px(13.))),
                }),
                display_id,
                window_bounds: Some(window_bounds),
                window_min_size: Some(size(px(720.), px(420.))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                theme::apply(window, cx);
                let workspace = cx.new(|cx| Workspace::new(launch, window, cx));
                cx.set_global(MainWindow {
                    handle: window.window_handle(),
                    workspace: workspace.downgrade(),
                });
                let weak = workspace.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    match weak.upgrade() {
                        Some(workspace) => {
                            workspace.update(cx, |workspace, cx| workspace.request_quit(window, cx))
                        }
                        None => cx.quit(),
                    }
                    false
                });
                workspace
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
