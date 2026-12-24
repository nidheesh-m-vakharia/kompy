//! Kompy desktop app.

mod assets;
mod graph;
mod inspector;
mod palette;
mod panels;
mod render_worker;
mod theme;
mod timeline;
mod toolbar;
mod viewer;
mod workspace;

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, Bounds, QuitMode, WindowBounds, WindowOptions, prelude::*, px, size};
use kompy_core::Session;

fn main() {
    env_logger::init();
    let dir: Option<PathBuf> = std::env::args().nth(1).map(Into::into);
    // The catalog comes from the embedded node manifests; it needs no GPU.
    let catalog = match kompy_render::kinds::load_kinds() {
        Ok(kinds) => Arc::new(kompy_render::kinds::catalog_of(&kinds)),
        Err(e) => {
            eprintln!("kompy: node catalog failed to load: {e:#}");
            std::process::exit(1);
        }
    };
    let session = match &dir {
        Some(d) if d.join(kompy_core::file::PROJECT_FILE).exists() => match Session::open(catalog, d) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("kompy: {e}");
                std::process::exit(1);
            }
        },
        // A folder that does not exist yet becomes the save location.
        Some(d) => kompy_core::Session::with_project(catalog, Default::default(), Some(d.clone())),
        None => Session::new(catalog),
    }
    .into_shared();

    gpui_platform::application().with_assets(assets::Assets).with_quit_mode(QuitMode::LastWindowClosed).run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Kompy".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(gpui::point(px(12.0), px(12.0))),
                }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| workspace::Workspace::new(session, window, cx)),
        )
        .unwrap();
        cx.activate(true);
    });
}
