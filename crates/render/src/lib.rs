//! Kompy's GPU side: graph evaluation, effect shaders and caching.

pub mod character;
pub mod color;
pub mod fx;
mod display;
mod gpu;
pub mod kinds;
mod readback;
mod renderer;
pub mod sources;

pub use display::{DisplayTransform, ViewerTarget};
pub use gpu::Gpu;
pub use readback::{Encoding, Readback};
pub use renderer::{RenderRequest, RenderStats, Rendered, Renderer, Tex, resolve_media, strip_opacity, working_format};

/// Display texture format handed to the UI. Values are sRGB-encoded by the
/// display transform; the format itself is non-sRGB so samplers pass them through.
pub const DISPLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Device features the renderer uses when present: 32-bit float filtering
/// (32-bit precision) and 16-bit normalized textures (fast video upload).
pub const OPTIONAL_FEATURES: wgpu::Features =
    wgpu::Features::FLOAT32_FILTERABLE.union(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
