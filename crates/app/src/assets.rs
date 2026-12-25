//! Embedded UI assets: Raycast icons (MIT, see THIRD_PARTY.md), falling back
//! to the component library's bundled icons.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

include!(concat!(env!("OUT_DIR"), "/embedded_icons.rs"));

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == "brand/logo.svg" {
            return Ok(Some(Cow::Borrowed(include_bytes!("../../../assets/logo.svg"))));
        }
        if let Some((_, bytes)) = EMBEDDED.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        gpui_component_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut v: Vec<SharedString> = EMBEDDED.iter().filter(|(p, _)| p.starts_with(path)).map(|(p, _)| (*p).into()).collect();
        if "brand/logo.svg".starts_with(path) {
            v.push("brand/logo.svg".into());
        }
        // Our overrides replace the library's icons of the same path.
        let ours: std::collections::HashSet<SharedString> = v.iter().cloned().collect();
        v.extend(gpui_component_assets::Assets.list(path)?.into_iter().filter(|p| !ours.contains(p)));
        Ok(v)
    }
}
