//! Kompy's agent interface: an MCP server over any byte stream.
//!
//! Every edit goes through the shared `Session` (the same command bus the UI
//! uses) with `Actor::Agent(<client name>)`, so agent edits are validated,
//! undoable by the person, and show up live in the UI.
//!
//! The server does not own a GPU. Whoever hosts it passes a [`RenderFn`]:
//! the desktop app hands in its render worker on GPUI's shared device;
//! headless mode (`kompy mcp --headless`) hands in its own renderer.
//!
//! Transports: [`serve`] runs one MCP session over any `AsyncRead +
//! AsyncWrite`; [`listen`] accepts connections on a Unix socket (no TCP).
//! The `kompy mcp` CLI is a stdio bridge to that socket.

pub mod check;
mod audio_tools;
mod export;
pub mod frames;
mod server;
mod track;
mod transport;

use std::path::PathBuf;
use std::sync::Arc;

pub use export::{ExportManager, settings_from_export_node};
pub use track::{MAX_TRACKS, TrackInfo, TrackManager, TrackReport, TrackRequest, TrackState};
pub use server::KompyServer;
pub use transport::{
    AgentHandle, RegistryEntry, bridge_stdio, find_socket, listen, registry_dir, serve, socket_path_for, spawn_listener,
};

use kompy_core::Project;
use kompy_media::Pixels;
use kompy_media::encode::FrameEncoding;

/// A frame to render for the agent or an export.
#[derive(Clone)]
pub struct RenderJob {
    pub project: Arc<Project>,
    /// Project folder, for resolving relative media paths.
    pub dir: Option<PathBuf>,
    pub node: String,
    pub frame: i64,
    pub scale: f32,
    pub encoding: FrameEncoding,
    /// Apply the project's motion blur (exports and agent frames; off for
    /// thumbnails and checks, which want speed).
    pub motion_blur: bool,
}

/// Renders a job and reads it back to CPU memory. Called from worker
/// threads; may block.
pub type RenderFn = Arc<dyn Fn(RenderJob) -> anyhow::Result<Pixels> + Send + Sync>;

/// Background jobs a host shares with its agents, so the UI can show and
/// cancel what an agent started (and the other way round).
#[derive(Clone, Default)]
pub struct Jobs {
    pub exports: Arc<ExportManager>,
    pub tracks: Arc<TrackManager>,
}

/// A `RenderFn` backed by its own renderer (and cache) on `gpu`. The app
/// passes GPUI's shared device; the CLI a headless one.
pub fn gpu_render_fn(gpu: kompy_render::Gpu) -> anyhow::Result<RenderFn> {
    use kompy_render::{Encoding, Readback, RenderRequest, Renderer};
    let renderer = Renderer::new(gpu.clone())?;
    let readback = Readback::new(&gpu);
    let state = parking_lot::Mutex::new((renderer, readback));
    Ok(Arc::new(move |job: RenderJob| {
        let mut st = state.lock();
        let (renderer, readback) = &mut *st;
        let req = RenderRequest { project: &job.project, dir: job.dir.as_deref(), node: &job.node, frame: job.frame, scale: job.scale };
        let r = if job.motion_blur { renderer.render_blurred(&req)? } else { renderer.render(&req)? };
        let enc = match job.encoding {
            FrameEncoding::SrgbStraight => Encoding::SrgbStraight,
            FrameEncoding::Bt709Straight => Encoding::Bt709Straight,
            FrameEncoding::LinearPremultiplied => Encoding::LinearPremultiplied,
        };
        readback.read(renderer.gpu(), &r.tex, enc)
    }))
}
