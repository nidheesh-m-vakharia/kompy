use std::sync::Arc;

use glam::{Mat4, Vec3};

use crate::raster::GpuMesh;

/// Metal/roughness material. Colors are linear RGB.
#[derive(Clone, Debug)]
pub struct Material {
    pub base_color: Vec3,
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: Vec3,
    /// Base color texture (linear, premultiplied), multiplied with `base_color`.
    pub texture: Option<wgpu::TextureView>,
}

impl Default for Material {
    fn default() -> Self {
        Self { base_color: Vec3::splat(0.8), metallic: 0.0, roughness: 0.5, emissive: Vec3::ZERO, texture: None }
    }
}

#[derive(Clone, Debug)]
pub struct Object {
    pub mesh: Arc<GpuMesh>,
    pub model: Mat4,
    pub material: Material,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LightKind {
    /// Parallel light arriving from `position` toward the origin.
    Directional,
    /// Light at `position`, falling off with the inverse square of distance.
    Point,
}

#[derive(Clone, Copy, Debug)]
pub struct Light {
    pub kind: LightKind,
    pub position: Vec3,
    pub color: Vec3,
    pub intensity: f32,
}

/// Meshes and lights; built by chaining Mesh 3D and Light 3D nodes.
#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub objects: Vec<Object>,
    pub lights: Vec<Light>,
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub position: Vec3,
    pub target: Vec3,
    /// Vertical field of view in degrees.
    pub fov_y: f32,
    pub ambient: Vec3,
}

impl Camera {
    pub fn view(&self) -> Mat4 {
        let up = if (self.target - self.position).normalize_or_zero().abs().y > 0.999 { Vec3::Z } else { Vec3::Y };
        glam::camera::rh::view::look_at_mat4(self.position, self.target, up)
    }

    pub fn projection(&self, aspect: f32) -> Mat4 {
        let dist = (self.target - self.position).length().max(0.01);
        // wgpu clip space: Y up, depth in [0, 1] (the DirectX convention).
        glam::camera::rh::proj::directx::perspective(self.fov_y.clamp(1.0, 170.0).to_radians(), aspect, (dist * 0.01).max(0.001), dist * 100.0 + 100.0)
    }
}
