# Terminal view and application menu (en-US, source language).

## Menu

# Application menu item that quits the app.
menu-quit = Quit Mansio
menu-copy = Copy
menu-paste = Paste

## Terminal

# Shown under the terminal after the program ends.
# $code (number or "unknown"): the exit code of the program.
terminal-exited =
    { $code ->
        [unknown] The program has exited.
       *[other] The program has exited with code { $code }.
    }
# Shown when the program could not be started.
# $program (string): the command, e.g. "claude"; $error (string): the system error message.
terminal-spawn-failed = Could not start “{ $program }”: { $error }

## Menu bar

menu-settings = Settings…
menu-hide = Hide Mansio
menu-hide-others = Hide Others
menu-show-all = Show All
menu-file = File
menu-new-session = New Session…
menu-quick-switch = Switch Session…
menu-open-file = Open File…
menu-toggle-pin = Pin or Unpin
menu-close-tab = Close Tab
menu-reopen-tab = Reopen Closed Tab
menu-find = Find…
menu-find-next = Find Next
menu-find-previous = Find Previous
find-placeholder = Find in this tab
find-none = None
menu-edit = Edit
menu-session = Session
menu-fork = Fork Session
menu-rewind = Rewind Conversation
menu-focus-composer = Focus Prompt Box
menu-refresh = Refresh Sessions
menu-view = View
menu-toggle-cli = Switch Between Chat and CLI
menu-toggle-sidebar = Toggle Sidebar
menu-toggle-timeline = Toggle Timeline
menu-side-chat = Side Chat
menu-toggle-composer = Toggle Prompt Box
menu-window = Window
menu-minimize = Minimize
menu-zoom = Zoom
menu-next-tab = Next Tab
menu-previous-tab = Previous Tab
menu-next-waiting = Next Waiting Session
file-finder-placeholder = Search files by name…
file-finder-none = No matching files
