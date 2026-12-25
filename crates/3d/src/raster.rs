//! GPU side: mesh buffers and the forward PBR pass.

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use crate::mesh::CpuMesh;
use crate::scene::{Camera, Light, LightKind, Scene};

const MAX_LIGHTS: usize = 8;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LightU {
    pos_kind: [f32; 4],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameU {
    view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    ambient: [f32; 4],
    light_count: [u32; 4],
    lights: [LightU; MAX_LIGHTS],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ObjectU {
    model: [[f32; 4]; 4],
    normal_m: [[f32; 4]; 4],
    base_color: [f32; 4],
    params: [f32; 4],
    emissive: [f32; 4],
}

/// A mesh uploaded to the GPU.
#[derive(Debug)]
pub struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
}

impl GpuMesh {
    pub fn upload(device: &wgpu::Device, mesh: &CpuMesh) -> Self {
        let verts: Vec<Vertex> = (0..mesh.positions.len())
            .map(|i| Vertex { pos: mesh.positions[i].into(), normal: mesh.normals[i].into(), uv: mesh.uvs[i].into() })
            .collect();
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh vertices"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh indices"),
            contents: bytemuck::cast_slice(&mesh.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        Self { vertices, indices, count: mesh.indices.len() as u32 }
    }
}

/// Where to render: a linear, premultiplied working texture.
pub struct Target<'a> {
    pub view: &'a wgpu::TextureView,
    pub format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
}

struct Pipelines {
    mesh: wgpu::RenderPipeline,
    background: wgpu::RenderPipeline,
}

/// The forward renderer. Pipelines are cached per (format, sample count);
/// multisample and depth buffers are cached per size.
pub struct Raster3d {
    module: wgpu::ShaderModule,
    bg_module: wgpu::ShaderModule,
    frame_layout: wgpu::BindGroupLayout,
    object_layout: wgpu::BindGroupLayout,
    bg_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    white: wgpu::TextureView,
    pipelines: HashMap<(wgpu::TextureFormat, u32), Pipelines>,
    buffers: HashMap<(wgpu::TextureFormat, u32, u32, u32), (Option<wgpu::TextureView>, wgpu::TextureView)>,
}

fn uniform_entry(binding: u32, vis: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: vis,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

impl Raster3d {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let module = device.create_shader_module(wgpu::include_wgsl!("shaders/pbr.wgsl"));
        let bg_module = device.create_shader_module(wgpu::include_wgsl!("shaders/background.wgsl"));
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("3d frame"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT)],
        });
        let object_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("3d object"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT), texture_entry(1), sampler_entry(2)],
        });
        let bg_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("3d background"),
            entries: &[texture_entry(0), sampler_entry(1)],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("3d"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let white = device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("3d white"),
                    size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &[255, 255, 255, 255],
            )
            .create_view(&Default::default());
        Self { module, bg_module, frame_layout, object_layout, bg_layout, sampler, white, pipelines: HashMap::new(), buffers: HashMap::new() }
    }

    fn pipelines(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat, samples: u32) -> &Pipelines {
        let (module, bg_module, fl, ol, bl) = (&self.module, &self.bg_module, &self.frame_layout, &self.object_layout, &self.bg_layout);
        self.pipelines.entry((format, samples)).or_insert_with(|| {
            let multisample = wgpu::MultisampleState { count: samples, ..Default::default() };
            let mesh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("3d mesh"),
                bind_group_layouts: &[Some(fl), Some(ol)],
                immediate_size: 0,
            });
            let mesh = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("3d mesh"),
                layout: Some(&mesh_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
                    }],
                },
                // Both faces drawn (open meshes and planes); the shader flips
                // back-face normals.
                primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample,
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            });
            let bg_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("3d background"),
                bind_group_layouts: &[Some(bl)],
                immediate_size: 0,
            });
            let background = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("3d background"),
                layout: Some(&bg_pipeline_layout),
                vertex: wgpu::VertexState { module: bg_module, entry_point: Some("bg_vs"), compilation_options: Default::default(), buffers: &[] },
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample,
                fragment: Some(wgpu::FragmentState {
                    module: bg_module,
                    entry_point: Some("bg_fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            });
            Pipelines { mesh, background }
        })
    }

    /// Renders `scene` from `camera` into `target`, over `background` if
    /// given (else transparent). Encodes into `encoder`; the caller submits.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        scene: &Scene,
        camera: &Camera,
        target: &Target,
        background: Option<&wgpu::TextureView>,
    ) {
        // MSAA where the format allows it (not for 32-bit float).
        let samples = if target.format == wgpu::TextureFormat::Rgba32Float { 1 } else { 4 };
        self.pipelines(device, target.format, samples);
        let key = (target.format, samples, target.width, target.height);
        if !self.buffers.contains_key(&key) {
            // Keep only the latest size: resolution changes are rare.
            self.buffers.clear();
            let tex = |format, label| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d { width: target.width, height: target.height, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: samples,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            };
            let color = (samples > 1).then(|| tex(target.format, "3d msaa"));
            self.buffers.insert(key, (color, tex(DEPTH, "3d depth")));
        }

        let aspect = target.width as f32 / target.height.max(1) as f32;
        let view_proj = camera.projection(aspect) * camera.view();
        let mut lights: Vec<Light> = scene.lights.clone();
        if lights.is_empty() {
            // No lights in the scene: a key light from above the camera.
            lights.push(Light { kind: LightKind::Directional, position: camera.position + Vec3::new(0.0, 3.0, 0.0) - camera.target, color: Vec3::ONE, intensity: 3.0 });
        }
        let mut frame = FrameU {
            view_proj: view_proj.to_cols_array_2d(),
            camera_pos: camera.position.extend(1.0).into(),
            ambient: camera.ambient.extend(1.0).into(),
            light_count: [lights.len().min(MAX_LIGHTS) as u32, 0, 0, 0],
            lights: [LightU::zeroed(); MAX_LIGHTS],
        };
        for (slot, l) in frame.lights.iter_mut().zip(&lights) {
            let kind = if l.kind == LightKind::Point { 1.0 } else { 0.0 };
            slot.pos_kind = [l.position.x, l.position.y, l.position.z, kind];
            slot.color = [l.color.x, l.color.y, l.color.z, l.intensity];
        }
        let frame_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("3d frame"),
            contents: bytemuck::bytes_of(&frame),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let frame_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.frame_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: frame_buf.as_entire_binding() }],
        });
        let object_groups: Vec<(wgpu::BindGroup, &Arc<GpuMesh>)> = scene
            .objects
            .iter()
            .map(|o| {
                let m = &o.material;
                let u = ObjectU {
                    model: o.model.to_cols_array_2d(),
                    normal_m: Mat4::from_mat3(glam::Mat3::from_mat4(o.model).inverse().transpose()).to_cols_array_2d(),
                    base_color: m.base_color.extend(1.0).into(),
                    params: [m.metallic, m.roughness, if m.texture.is_some() { 1.0 } else { 0.0 }, 0.0],
                    emissive: m.emissive.extend(0.0).into(),
                };
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("3d object"),
                    contents: bytemuck::bytes_of(&u),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let tex = m.texture.as_ref().unwrap_or(&self.white);
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.object_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(tex) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    ],
                });
                (group, &o.mesh)
            })
            .collect();
        let bg_group = background.map(|bg| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.bg_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(bg) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            })
        });

        let pipes = &self.pipelines[&(target.format, samples)];
        let (msaa, depth) = &self.buffers[&key];
        let (view, resolve) = match msaa {
            Some(m) => (m, Some(target.view)),
            None => (target.view, None),
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("3d"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: resolve,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        if let Some(bg) = &bg_group {
            pass.set_pipeline(&pipes.background);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);
        }
        pass.set_pipeline(&pipes.mesh);
        pass.set_bind_group(0, &frame_group, &[]);
        for (group, mesh) in &object_groups {
            pass.set_bind_group(1, group, &[]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.count, 0, 0..1);
        }
    }
}
