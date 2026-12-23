//! The macOS menu bar. Rebuilt when the interface language changes.

use gpui_kit::*;

use crate::l10n::t;
use crate::terminal_view::{Copy, Paste};
use crate::workspace::{
    CloseTab, DeleteSession, Find, FindNext, FindPrevious, FocusComposer, ForkSession, LargerText,
    NewSession, NextTab, NextWaiting, OpenBrowser, OpenFile, OpenSettings, OpenSideChat, OpenTasks,
    OpenUsage, PreviousTab, QuickSwitch, RefreshSessions, RenameSession, ReopenTab,
    RewindConversation, ShowShortcuts, SmallerText, ToggleCli, ToggleComposer, TogglePin,
    ToggleSidebar, ToggleSplit, ToggleTimeline, UsualText,
};
use crate::{Hide, HideOthers, Minimize, Quit, ShowAll, Zoom};

pub fn install(cx: &mut App) {
    let menus = vec![
        Menu {
            name: t!(cx, "app-name").into(),
            items: vec![
                MenuItem::action(t!(cx, "menu-updates"), crate::CheckUpdates),
                MenuItem::action(t!(cx, "menu-settings"), OpenSettings),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-hide"), Hide),
                MenuItem::action(t!(cx, "menu-hide-others"), HideOthers),
                MenuItem::action(t!(cx, "menu-show-all"), ShowAll),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-quit"), Quit),
            ],
            disabled: false,
        },
        Menu {
            name: t!(cx, "menu-file").into(),
            items: vec![
                MenuItem::action(t!(cx, "menu-new-session"), NewSession),
                MenuItem::action(t!(cx, "menu-quick-switch"), QuickSwitch),
                MenuItem::action(t!(cx, "menu-open-file"), OpenFile),
                MenuItem::action(t!(cx, "menu-next-waiting"), NextWaiting),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-close-tab"), CloseTab),
                MenuItem::action(t!(cx, "menu-reopen-tab"), ReopenTab),
            ],
            disabled: false,
        },
        Menu {
            name: t!(cx, "menu-edit").into(),
            items: vec![
                // The system's own actions also reach a page in the browser.
                MenuItem::os_action(t!(cx, "menu-copy"), Copy, OsAction::Copy),
                MenuItem::os_action(t!(cx, "menu-paste"), Paste, OsAction::Paste),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-find"), Find),
                MenuItem::action(t!(cx, "menu-find-next"), FindNext),
                MenuItem::action(t!(cx, "menu-find-previous"), FindPrevious),
            ],
            disabled: false,
        },
        Menu {
            name: t!(cx, "menu-session").into(),
            items: vec![
                MenuItem::action(t!(cx, "session-rename"), RenameSession),
                MenuItem::action(t!(cx, "menu-toggle-pin"), TogglePin),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-fork"), ForkSession),
                MenuItem::action(t!(cx, "menu-rewind"), RewindConversation),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-focus-composer"), FocusComposer),
                MenuItem::action(t!(cx, "menu-refresh"), RefreshSessions),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "session-delete"), DeleteSession),
            ],
            disabled: false,
        },
        Menu {
            name: t!(cx, "menu-view").into(),
            items: vec![
                MenuItem::action(t!(cx, "menu-toggle-cli"), ToggleCli),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-toggle-sidebar"), ToggleSidebar),
                MenuItem::action(t!(cx, "menu-toggle-timeline"), ToggleTimeline),
                MenuItem::action(t!(cx, "menu-toggle-composer"), ToggleComposer),
                MenuItem::action(t!(cx, "menu-side-chat"), OpenSideChat),
                MenuItem::action(t!(cx, "menu-browser"), OpenBrowser),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-split"), ToggleSplit),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-tasks"), OpenTasks),
                MenuItem::action(t!(cx, "menu-usage"), OpenUsage),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-larger-text"), LargerText),
                MenuItem::action(t!(cx, "menu-smaller-text"), SmallerText),
                MenuItem::action(t!(cx, "menu-usual-text"), UsualText),
            ],
            disabled: false,
        },
        Menu {
            name: t!(cx, "menu-window").into(),
            items: vec![
                MenuItem::action(t!(cx, "menu-minimize"), Minimize),
                MenuItem::action(t!(cx, "menu-zoom"), Zoom),
                MenuItem::separator(),
                MenuItem::action(t!(cx, "menu-next-tab"), NextTab),
                MenuItem::action(t!(cx, "menu-previous-tab"), PreviousTab),
            ],
            disabled: false,
        },
        Menu {
            name: t!(cx, "menu-help").into(),
            items: vec![MenuItem::action(t!(cx, "menu-shortcuts"), ShowShortcuts)],
            disabled: false,
        },
    ];
    cx.set_menus(menus);
}
