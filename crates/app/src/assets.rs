//! Embedded UI assets: Raycast icons (MIT, see THIRD_PARTY.md).

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../assets/icons/", $name, ".svg")) as &[u8])),*]
    };
}

static ICONS: &[(&str, &[u8])] = icons![
    "plus", "undo", "redo", "play", "pause", "rewind", "image", "layers", "folder", "upload", "eye", "eye_off",
    "network", "split", "viewer", "trash", "duplicate", "search", "stars", "text", "video", "film", "wand",
    "droplets", "solid", "crop", "mask", "download", "command", "chevron_right", "chevron_down", "stopwatch",
    "swatch", "link", "xmark", "warning", "save",
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let name = path.strip_prefix("icons/").and_then(|p| p.strip_suffix(".svg"));
        Ok(name.and_then(|n| ICONS.iter().find(|(k, _)| *k == n)).map(|(_, b)| Cow::Borrowed(*b)))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS.iter().map(|(n, _)| format!("icons/{n}.svg").into()).collect())
    }
}
