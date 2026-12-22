//! Assets: gpui-kit's default icon bundle, plus the few Lucide icons Mansio uses that
//! the default bundle leaves out (`assets/icons`, ISC licensed, see `LICENSE-LUCIDE`).

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

macro_rules! extra_icons {
    ($($name:literal),* $(,)?) => {
        &[$((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*]
    };
}

const EXTRA: &[(&str, &[u8])] = extra_icons![
    "blocks",
    "box",
    "brain",
    "brush-cleaning",
    "calendar-clock",
    "camera",
    "chart-column",
    "circle",
    "circle-dot",
    "clock",
    "columns-2",
    "diff",
    "file",
    "file-diff",
    "file-pen",
    "folder",
    "git-branch",
    "layout-list",
    "list-checks",
    "message-square",
    "messages-square",
    "monitor",
    "move",
    "paperclip",
    "pencil",
    "play",
    "rotate-ccw",
    "shield-alert",
    "square-pen",
    "square-terminal",
    "sticky-note",
    "trash",
    "wrench",
    "x",
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, data)) = EXTRA.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(data)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut names = gpui_kit::assets::Assets.list(path)?;
        names.extend(
            EXTRA
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::from(*name)),
        );
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::Assets;
    use gpui_kit::AssetSource as _;

    /// Every icon the code names loads: a missing one draws as blank space.
    #[test]
    fn every_icon_used_is_bundled() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut missing = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            for (start, _) in text.match_indices("\"icons/") {
                let rest = &text[start + 1..];
                let Some(end) = rest.find('"') else { continue };
                let path = &rest[..end];
                if path.ends_with(".svg") && !matches!(Assets.load(path), Ok(Some(_))) {
                    missing.push(path.to_owned());
                }
            }
        }
        assert!(missing.is_empty(), "missing icons: {missing:?}");
    }
}
