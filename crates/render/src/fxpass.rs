//! GPU side of script-driven effects: a prepare pass that hands inputs to
//! the shader the way ShaderToy/WebGL does (origin bottom-left; straight
//! sRGB for `color=display`), and a fullscreen fragment pass running the
//! effect's compiled module into a working texture.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use kompy_core::{Node, Precision, Value};
use wgpu::util::DeviceExt;

use super::{Renderer, Tex, working_format};
use crate::fx::{self, ColorMode, Effect, FxTime};

/// Compiled pipeline for one effect source, or why it does not compile.
pub(super) type FxPipeline = Result<Arc<wgpu::RenderPipeline>, String>;

/// Shared GPU objects for effects (made on first use).
pub(super) struct FxShared {
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    vertex: wgpu::ShaderModule,
    prepare: std::collections::HashMap<Precision, wgpu::ComputePipeline>,
}

const VERTEX: &str = r#"
@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}
"#;

fn prepare_source(precision: Precision) -> String {
    let fmt = match precision {
        Precision::F16 => "rgba16float",
        Precision::F32 => "rgba32float",
    };
    format!(
        r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var dst: texture_storage_2d<{fmt}, write>;
@group(0) @binding(2) var<uniform> mode: vec4<u32>;

fn encode(c: vec3<f32>) -> vec3<f32> {{
    let x = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(1.055 * pow(x, vec3<f32>(1.0 / 2.4)) - 0.055, x * 12.92, x <= vec3<f32>(0.0031308));
}}

// Flips rows (shaders see the origin at the bottom-left, as in WebGL) and,
// in display mode, converts the working space (linear ACEScg, premultiplied)
// to straight sRGB.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {{
    let size = textureDimensions(src);
    if (id.x >= size.x || id.y >= size.y) {{ return; }}
    var c = textureLoad(src, vec2<i32>(i32(id.x), i32(size.y - 1u - id.y)), 0);
    if (mode.x == 1u) {{
        let rgb = select(c.rgb / c.a, vec3<f32>(0.0), c.a <= 0.0);
        c = vec4<f32>(encode(work_to_rec709(rgb)), clamp(c.a, 0.0, 1.0));
    }}
    textureStore(dst, vec2<i32>(id.xy), c);
}}
"#
    )
}

impl Renderer {
    fn fx_shared(&mut self) -> &mut FxShared {
        if self.fx_shared.is_none() {
            let device = &self.gpu.device;
            let tex = |binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            };
            let mut entries = vec![
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ];
            entries.extend((2..6).map(tex));
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("fx"), entries: &entries });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("fx"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let vertex = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("fx vertex"),
                source: wgpu::ShaderSource::Wgsl(VERTEX.into()),
            });
            self.fx_shared = Some(FxShared { layout, pipeline_layout, vertex, prepare: Default::default() });
        }
        self.fx_shared.as_mut().unwrap()
    }

    fn fx_pipeline(&mut self, e: &Effect, precision: Precision) -> FxPipeline {
        let key = (e.hash, precision);
        if let Some(p) = self.fx_pipelines.get(&key) {
            return p.clone();
        }
        let result = match fx::compile(e) {
            Err(errors) => Err(format!(
                "{} ({}) does not compile:\n{}",
                e.kind,
                e.location(),
                errors.iter().map(|er| er.to_string()).collect::<Vec<_>>().join("\n")
            )),
            Ok(module) => {
                let entry = fx::entry_point(e);
                let device = self.gpu.device.clone();
                let shared = self.fx_shared();
                let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
                let fragment = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(&e.kind),
                    source: wgpu::ShaderSource::Naga(Cow::Owned(module)),
                });
                let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(&e.kind),
                    layout: Some(&shared.pipeline_layout),
                    vertex: wgpu::VertexState { module: &shared.vertex, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &fragment,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(working_format(precision).into())],
                    }),
                    multiview_mask: None,
                    cache: None,
                });
                match pollster::block_on(scope.pop()) {
                    Some(err) => Err(format!("{} ({}) could not be built for the GPU: {err}", e.kind, e.location())),
                    None => Ok(Arc::new(pipeline)),
                }
            }
        };
        self.fx_pipelines.insert(key, result.clone());
        result
    }

    /// One input made ready for the shader (flipped; straight sRGB in
    /// display mode), in a pooled texture.
    fn fx_prepare(&mut self, encoder: &mut wgpu::CommandEncoder, src: &Tex, display: bool, precision: Precision) -> Tex {
        let device = self.gpu.device.clone();
        let shared = self.fx_shared();
        let pipeline = shared
            .prepare
            .entry(precision)
            .or_insert_with(|| {
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("fx prepare"),
                    source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", crate::color::wgsl_library(), prepare_source(precision)).into()),
                });
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("fx prepare"),
                    layout: None,
                    module: &module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
            .clone();
        let out = self.take_texture(src.width, src.height, precision);
        let mode = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("fx prepare"),
            contents: &[display as u32, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&src.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&out.view) },
                wgpu::BindGroupEntry { binding: 2, resource: mode.as_entire_binding() },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("fx prepare"), timestamp_writes: None });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(src.width.div_ceil(8), src.height.div_ceil(8), 1);
        drop(pass);
        out
    }

    /// Renders an effect node into a new working texture.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_fx(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        e: &Arc<Effect>,
        node: &Node,
        inputs: &BTreeMap<String, super::Rendered>,
        values: &BTreeMap<String, Value>,
        frame: f64,
        size: (u32, u32),
        scale: f32,
        precision: Precision,
        project_duration: u32,
    ) -> Result<Tex> {
        let pipeline = self.fx_pipeline(e, precision).map_err(|m| anyhow!(m))?;
        let (w, h) = size;
        let display = e.color == ColorMode::Display;
        let mut prepared: Vec<Option<Tex>> = Vec::new();
        let mut channels: [Option<[f32; 2]>; 4] = [None; 4];
        for (i, port) in e.inputs.iter().enumerate().take(4) {
            // Unconnected inputs stay unbound (a 1x1 transparent texture),
            // with iChannelResolution zero so a shader can tell.
            if node.inputs.contains_key(&port.name) {
                let src = inputs.get(&port.name).ok_or_else(|| anyhow!("input {} was not rendered", port.name))?;
                prepared.push(Some(self.fx_prepare(encoder, &src.tex, display, precision)));
                channels[i] = Some([w as f32, h as f32]);
            } else {
                prepared.push(None);
            }
        }
        let fps = self.project_fps.max(1e-6);
        let (start, end) = match node.time {
            Some(t) => (t.start as f64, t.end as f64),
            None => (0.0, project_duration as f64),
        };
        let local = frame - start;
        let time = FxTime { seconds: local / fps, frame: local, progress: (local / (end - start).max(1.0)).clamp(0.0, 1.0), fps };
        let k = fx::pack(e, [w as f32, h as f32], scale, &time, &channels, values);
        let bytes: Vec<u8> = k.iter().flatten().flat_map(|f| f.to_le_bytes()).collect();
        let device = self.gpu.device.clone();
        let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&e.kind),
            contents: &bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let target = self.take_texture(w, h, precision);
        {
            let views: Vec<&wgpu::TextureView> =
                (0..4).map(|i| prepared.get(i).and_then(|t| t.as_ref()).map_or(&self.dummy, |t| &t.view)).collect();
            let shared = self.fx_shared.as_ref().expect("fx_pipeline creates the shared state");
            let mut entries = vec![
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ];
            for (i, v) in views.iter().enumerate() {
                entries.push(wgpu::BindGroupEntry { binding: 2 + i as u32, resource: wgpu::BindingResource::TextureView(v) });
            }
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &shared.layout, entries: &entries });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(&e.kind),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        // Prepared inputs go back to the pool; commands run in order.
        self.pool.extend(prepared.into_iter().flatten());
        if w == 0 || h == 0 {
            bail!("empty frame");
        }
        Ok(target)
    }

    /// Picks up added, changed or removed effect files. Returns true when the
    /// node kinds changed (callers then refresh catalogs).
    pub fn sync_effects(&mut self) -> bool {
        let generation = fx::registry().generation();
        if generation == self.fx_generation {
            return false;
        }
        match crate::kinds::load_kinds() {
            Ok(kinds) => {
                self.catalog = Arc::new(crate::kinds::catalog_of(&kinds));
                self.kinds = kinds;
                self.fx_generation = generation;
                // Effects are rebuilt from source hashes; old pipelines for
                // sources that no longer exist are dropped.
                let live: std::collections::HashSet<u64> = fx::registry().effects().iter().map(|e| e.hash).collect();
                self.fx_pipelines.retain(|(h, _), _| live.contains(h));
                true
            }
            Err(e) => {
                log::error!("reloading node kinds failed: {e:#}");
                false
            }
        }
    }
}
