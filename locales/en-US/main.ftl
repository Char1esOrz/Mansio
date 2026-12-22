# Mansio — application shell strings (en-US, source language).
# See docs/en/i18n.md for conventions. Message IDs are kebab-case and prefixed by area.

## App

# The language's own name for itself, shown in the language picker.
locale-native-name = English
app-name = Mansio
app-tagline = A waystation for your terminal coding agents

## Sidebar

session-list-title = Sessions
# $count (number): number of sessions in a project group
session-count =
    { $count ->
        [one] { $count } session
       *[other] { $count } sessions
    }
session-search-placeholder = Search sessions…

## Settings

settings-title = Settings
settings-language = Language
# Shown as the first option of the language picker.
settings-language-system = Follow system
