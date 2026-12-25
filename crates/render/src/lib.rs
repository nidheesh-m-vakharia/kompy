//! Kompy's GPU side: graph evaluation, effect shaders and caching.

mod display;
mod gpu;
pub mod kinds;
mod readback;
mod renderer;
pub mod sources;

pub use display::{DisplayTransform, ViewerTarget};
pub use gpu::Gpu;
pub use readback::{Encoding, Readback};
pub use renderer::{RenderRequest, RenderStats, Rendered, Renderer, Tex, resolve_media, working_format};

/// Display texture format handed to the UI. Values are sRGB-encoded by the
/// display transform; the format itself is non-sRGB so samplers pass them through.
pub const DISPLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
