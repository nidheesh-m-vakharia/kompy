//! Kompy desktop app.

mod actions;
mod assets;
mod comments;
mod audio_lanes;
mod audio_playback;
mod curves;
mod edit_ui;
mod effects_panel;
mod export_ui;
mod graph;
mod otio_ui;
mod inspector;
mod palette;
mod perf;
mod panels;
mod render_worker;
mod stack_cards;
mod theme;
mod timeline;
mod toolbar;
mod track_ui;
mod viewer;
mod virtual_rows;
mod viewer_tools;
mod workspace;

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, Bounds, QuitMode, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::{Root, Theme, ThemeRegistry, TitleBar};
use kompy_core::Session;

/// Loads the grayscale (Radix gray) theme into the component library.
fn apply_theme(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(e) = registry.load_themes_from_str(include_str!("../assets/theme.json")) {
        log::error!("theme failed to load: {e:#}");
        return;
    }
    let config = ThemeRegistry::global(cx).themes().get("Kompy Gray").cloned();
    if let Some(config) = config {
        let theme = Theme::global_mut(cx);
        theme.apply_config(&config);
        theme.font_size = px(13.0);
        theme.radius = px(6.0);
        theme.radius_lg = px(8.0);
    }
}

fn main() {
    perf::mark_launch();
    env_logger::init();
    let dir: Option<PathBuf> = std::env::args().nth(1).map(Into::into);
    // Effect files in the project's effects/ folder become node kinds too.
    kompy_render::fx::registry().set_project_dir(dir.as_deref());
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
        Some(d) => Session::with_project(catalog, Default::default(), Some(d.clone())),
        None => Session::new(catalog),
    }
    .into_shared();

    gpui_platform::application().with_assets(assets::Assets).with_quit_mode(QuitMode::LastWindowClosed).run(
        move |cx: &mut App| {
            gpui_component::init(cx);
            apply_theme(cx);
            actions::bind(cx);
            // Optional renderer features (both supported by Metal on Apple
            // GPUs): 32-bit float filtering and 16-bit normalized textures.
            #[cfg(target_os = "macos")]
            cx.set_gpu_requirements(Box::new(gpui_wgpu::WgpuDeviceRequirements {
                features: kompy_render::OPTIONAL_FEATURES,
                limits: None,
            }));
            let bounds = Bounds::centered(None, size(px(1480.), px(920.)), cx);
            cx.open_window(
                WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..TitleBar::window_options() },
                |window, cx| {
                    let ws = cx.new(|cx| workspace::Workspace::new(session, window, cx));
                    cx.new(|cx| Root::new(ws, window, cx))
                },
            )
            .unwrap();
            cx.activate(true);
        },
    );
}
