//! Kompy's GPU side: graph evaluation, effect shaders and caching.

mod display;
mod gpu;
mod test_pattern;

pub use display::{DisplayTransform, ViewerTarget};
pub use gpu::Gpu;
pub use test_pattern::TestPattern;

/// Working texture format: linear light, premultiplied alpha, half float.
pub const WORKING_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Display texture format handed to the UI. Values are sRGB-encoded by the
/// display transform; the format itself is non-sRGB so samplers pass them through.
pub const DISPLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
