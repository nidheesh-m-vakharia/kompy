//! A small 3D engine for Kompy: meshes (primitives, OBJ, glTF), a scene of
//! objects and lights, and a forward PBR rasterizer on wgpu (Vulkan on
//! Linux/Windows, Metal on macOS). It renders into any linear, premultiplied
//! working texture, so 3D composites like every other image.

mod mesh;
mod raster;
mod scene;

pub use glam;
pub use mesh::{CpuMesh, Primitive, load_file};
pub use raster::{GpuMesh, Raster3d, Target};
pub use scene::{Camera, Light, LightKind, Material, Object, Scene};
