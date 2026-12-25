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

mod export;
mod server;
mod transport;

use std::path::PathBuf;
use std::sync::Arc;

pub use export::{ExportManager, settings_from_export_node};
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
}

/// Renders a job and reads it back to CPU memory. Called from worker
/// threads; may block.
pub type RenderFn = Arc<dyn Fn(RenderJob) -> anyhow::Result<Pixels> + Send + Sync>;
