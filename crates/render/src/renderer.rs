//! Graph evaluation on the GPU.
//!
//! Pull-based: rendering a node renders its inputs first. Each node's result
//! is keyed by a signature (kind, params resolved at the frame, input
//! signatures, size, precision), so after an edit only the changed node and
//! its downstream re-render; everything else is a cache hit.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{Result, anyhow, bail};
use kompy_core::{Catalog, Precision, Project, Value};
use kompy_media::Pixels;
use wgpu::util::DeviceExt;

use crate::Gpu;
use crate::kinds::{Kind, catalog_of, load_kinds};

/// A GPU image: linear light, premultiplied alpha.
pub struct Tex {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

impl Tex {
    fn bytes(&self) -> u64 {
        let bpp = self.texture.format().block_copy_size(None).unwrap_or(8) as u64;
        self.width as u64 * self.height as u64 * bpp
    }
}

#[derive(Clone)]
pub struct Rendered {
    pub tex: Arc<Tex>,
    pub signature: u64,
}

#[derive(Clone, Copy)]
pub struct RenderRequest<'a> {
    pub project: &'a Project,
    /// Project folder, for resolving relative media paths.
    pub dir: Option<&'a Path>,
    pub node: &'a str,
    pub frame: i64,
    /// Resolution scale (1.0 = full project size). Lower while interacting.
    pub scale: f32,
}

/// Counters for the last render, to check incremental behavior.
#[derive(Clone, Copy, Debug, Default)]
pub struct RenderStats {
    pub nodes_rendered: usize,
    pub cache_hits: usize,
    /// Video frames read from a proxy instead of the original.
    pub proxy_frames: usize,
}

struct CacheEntry {
    tex: Arc<Tex>,
    last_used: u64,
}

struct MediaEntry {
    modified: Option<SystemTime>,
    tex: Arc<Tex>,
    color: kompy_core::color::Detected,
}

pub struct Renderer {
    gpu: Gpu,
    /// Runs param expressions (JavaScript); `None` if QuickJS failed to start,
    /// in which case expression params report that error when rendered.
    script: Option<kompy_script::ScriptEngine>,
    kinds: BTreeMap<String, Kind>,
    catalog: Arc<Catalog>,
    pipelines: HashMap<(String, Precision), (wgpu::BindGroupLayout, Vec<wgpu::ComputePipeline>)>,
    mix_pipelines: HashMap<Precision, wgpu::ComputePipeline>,
    over_pipelines: HashMap<Precision, wgpu::ComputePipeline>,
    sampler: wgpu::Sampler,
    dummy: wgpu::TextureView,
    cache: HashMap<u64, CacheEntry>,
    cache_budget: u64,
    pool: Vec<Tex>,
    /// 3D: the rasterizer (created on first use) and uploaded meshes.
    raster3d: Option<kompy_3d::Raster3d>,
    meshes: HashMap<scene3d::MeshKey, Arc<kompy_3d::GpuMesh>>,
    media: HashMap<PathBuf, MediaEntry>,
    host: host::HostCaches,
    /// Frame rate of the project being rendered (for video time mapping).
    project_fps: f64,
    tick: u64,
    /// Incremented on every cache access, for LRU order within a render.
    clock: u64,
    /// Fraction of a frame added to animated params (motion blur samples).
    time_offset: f64,
    accum_pipelines: HashMap<Precision, wgpu::ComputePipeline>,
    /// Script-driven effects: shared GPU objects, pipelines by source hash
    /// (or the compile error), and the registry generation loaded.
    fx_shared: Option<fxpass::FxShared>,
    fx_pipelines: HashMap<(u64, Precision), fxpass::FxPipeline>,
    fx_generation: u64,
    pub stats: RenderStats,
    /// Read heavy footage from its proxy when that has enough pixels for
    /// the request (the viewer only; see `kompy_media::proxy`).
    use_proxies: bool,
}

#[path = "fxpass.rs"]
mod fxpass;
#[path = "host.rs"]
mod host;
#[path = "motion.rs"]
mod motion;
#[path = "scene3d.rs"]
mod scene3d;
#[path = "timeline.rs"]
mod timeline;
pub use timeline::strip_opacity;

impl Renderer {
    pub fn new(gpu: Gpu) -> Result<Self> {
        let kinds = load_kinds()?;
        let catalog = Arc::new(catalog_of(&kinds));
        let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear clamp"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let dummy = gpu
            .device
            .create_texture(&tex_desc(1, 1, wgpu::TextureFormat::Rgba16Float, wgpu::TextureUsages::TEXTURE_BINDING))
            .create_view(&Default::default());
        Ok(Self {
            gpu,
            kinds,
            catalog,
            pipelines: HashMap::new(),
            mix_pipelines: HashMap::new(),
            over_pipelines: HashMap::new(),
            sampler,
            dummy,
            cache: HashMap::new(),
            cache_budget: 1 << 30,
            pool: Vec::new(),
            raster3d: None,
            meshes: HashMap::new(),
            script: kompy_script::ScriptEngine::new().map_err(|e| log::warn!("expressions unavailable: {e}")).ok(),
            media: HashMap::new(),
            host: Default::default(),
            project_fps: 30.0,
            tick: 0,
            clock: 0,
            time_offset: 0.0,
            accum_pipelines: HashMap::new(),
            fx_shared: None,
            fx_pipelines: HashMap::new(),
            fx_generation: crate::fx::registry().generation(),
            stats: RenderStats::default(),
            use_proxies: false,
        })
    }

    /// Lets this renderer read video proxies (building them as needed).
    /// For the interactive viewer; exports and agent frames leave it off so
    /// they always read the original.
    pub fn set_use_proxies(&mut self, on: bool) {
        self.use_proxies = on;
    }

    pub fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    pub fn catalog(&self) -> &Arc<Catalog> {
        &self.catalog
    }

    pub fn set_cache_budget(&mut self, bytes: u64) {
        self.cache_budget = bytes;
    }

    pub fn cache_bytes(&self) -> u64 {
        self.cache.values().map(|e| e.tex.bytes()).sum()
    }

    /// Output size in pixels for a project at a scale.
    pub fn output_size(project: &Project, scale: f32) -> (u32, u32) {
        let s = |v: u32| ((v as f32 * scale).round() as u32).max(1);
        (s(project.settings.width), s(project.settings.height))
    }

    /// Renders a node at a frame and submits the GPU work.
    pub fn render(&mut self, req: &RenderRequest) -> Result<Rendered> {
        self.sync_effects();
        // An active layout renders at its size with its overrides applied.
        if let Some(layout) = req.project.active() {
            let resolved = req.project.for_layout(Some(layout)).map_err(|e| anyhow!(e))?;
            return self.render(&RenderRequest { project: &resolved, ..*req });
        }
        let node = req
            .project
            .find(req.node)
            .ok_or_else(|| anyhow!("no node with id or name {:?}", req.node))?;
        self.tick += 1;
        self.project_fps = req.project.settings.frame_rate.as_f64();
        self.stats = RenderStats::default();
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let mut visiting = Vec::new();
        let out = self.eval(req, &node.id.clone(), &mut encoder, &mut visiting)?;
        self.gpu.queue.submit([encoder.finish()]);
        self.evict(Some(out.signature));
        Ok(out)
    }

    fn eval(
        &mut self,
        req: &RenderRequest,
        id: &str,
        encoder: &mut wgpu::CommandEncoder,
        visiting: &mut Vec<String>,
    ) -> Result<Rendered> {
        if visiting.iter().any(|v| v == id) {
            bail!("graph has a cycle through {id}");
        }
        let node = req.project.nodes.get(id).ok_or_else(|| anyhow!("link to missing node {id}"))?;
        let (w, h) = Self::output_size(req.project, req.scale);
        let precision = req.project.settings.precision;

        let kind = self.kinds.get(&node.kind).ok_or_else(|| match node.kind.strip_prefix("fx.") {
            Some(stem) => anyhow!(
                "{} ({}) uses the effect {:?}, which is no longer available; restore effects/{stem}.glsl or pick another effect",
                node.id,
                node.name,
                node.kind
            ),
            None => anyhow!("unknown node kind {:?}", node.kind),
        })?;
        if kind.source == Some(crate::kinds::Source::Render3d) {
            let node = node.clone();
            return self.eval_render3d(req, &node, encoder, visiting);
        }
        if kind.source == Some(crate::kinds::Source::Strip) {
            return self.eval_strip(req, node, encoder, visiting);
        }
        if kind.source == Some(crate::kinds::Source::Stack) {
            return self.eval_stack(req, node, encoder, visiting);
        }
        if kind.spec.output == kompy_core::PortType::Scene {
            bail!(
                "{} ({}) outputs a 3D scene, not an image; connect it to a Render 3D node's scene input and view that",
                node.id,
                node.kind
            );
        }
        if node.bypass || !node.visible_at(req.frame) {
            // A bypassed node, or an effect outside its time range, passes
            // its first input through (merge: the background). A source
            // node (no inputs) outside its range is transparent.
            return match kind.main_input().and_then(|p| node.inputs.get(p)) {
                Some(link) => {
                    visiting.push(id.to_string());
                    let r = self.eval(req, &link.node.clone(), encoder, visiting);
                    visiting.pop();
                    r
                }
                None => self.transparent(w, h, precision, encoder),
            };
        }

        // Inputs first.
        visiting.push(id.to_string());
        let mut inputs: BTreeMap<String, Rendered> = BTreeMap::new();
        let ports = kind.spec.ports(&node.inputs);
        for port in ports {
            let r = match node.inputs.get(&port) {
                Some(link) => self.eval(req, &link.node.clone(), encoder, visiting)?,
                None => self.transparent(w, h, precision, encoder)?,
            };
            inputs.insert(port, r);
        }
        visiting.pop();

        let kind = &self.kinds[&node.kind];
        // Sub-frame time for motion blur; 0 for plain renders.
        let frame = req.frame as f64 + self.time_offset;
        let uses_frame = kind.uses_frame();
        let mut values = self.param_values(req.project, node, kind, frame)?;
        // `follow` ("node:point") pins the translate to a character's contact
        // point or a tracker's track at this frame (translate is then an
        // offset from it).
        if let Some(target) = values.get("follow").and_then(Value::as_str).filter(|f| !f.is_empty()).map(String::from) {
            let (who, point) = target.split_once(':').ok_or_else(|| {
                anyhow!("follow {target:?} on {} must be \"node:point\", e.g. \"hero:hand_r\" or \"Tracker:track_1\"", node.id)
            })?;
            let at = self.follow_point(req.project, req.dir, who, point, req.frame)?;
            let base = values.get("translate").and_then(Value::as_vec2).unwrap_or([0.0, 0.0]);
            values.insert("translate".into(), Value::Vec2([base[0] + at[0], base[1] + at[1]]));
        }
        let kind = &self.kinds[&node.kind];

        let host = match kind.source {
            Some(source) => Some(self.prepare_source(source, req.dir, node, &values, req.frame, req.scale, (w, h))?),
            None => None,
        };
        if host.as_ref().is_some_and(|h| h.empty) {
            return self.transparent(w, h, precision, encoder);
        }

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        node.kind.hash(&mut hasher);
        for (k, v) in &values {
            k.hash(&mut hasher);
            hash_value(v, &mut hasher);
        }
        for (k, r) in &inputs {
            k.hash(&mut hasher);
            r.signature.hash(&mut hasher);
        }
        (w, h, precision as u8).hash(&mut hasher);
        if uses_frame {
            frame.to_bits().hash(&mut hasher);
        }
        if let Some(h) = &host {
            h.sig.hash(&mut hasher);
        }
        if let Some(e) = &self.kinds[&node.kind].fx {
            // The effect's source, and its clock (iTime runs from the node's start).
            e.hash.hash(&mut hasher);
            node.time.map(|t| (t.start, t.end)).hash(&mut hasher);
        }
        let signature = hasher.finish();

        if let Some(e) = self.cache.get_mut(&signature) {
            e.last_used = { self.clock += 1; self.clock };
            self.stats.cache_hits += 1;
            return Ok(Rendered { tex: e.tex.clone(), signature });
        }

        // Script-driven effect: one fullscreen fragment pass.
        if let Some(e) = self.kinds[&node.kind].fx.clone() {
            let kind = &self.kinds[&node.kind];
            let maskable = kind.maskable;
            let main_input = kind.main_input().map(String::from);
            let mut result = self.render_fx(encoder, &e, node, &inputs, &values, frame, (w, h), req.scale, precision, req.project.settings.duration)?;
            if maskable {
                let amount = values.get(crate::kinds::MIX_PARAM).and_then(Value::as_f64).unwrap_or(1.0) as f32;
                let mask = node.inputs.contains_key(crate::kinds::MASK_PORT).then(|| inputs[crate::kinds::MASK_PORT].tex.clone());
                if amount < 1.0 || mask.is_some() {
                    let original = match &main_input {
                        Some(port) => inputs[port].tex.clone(),
                        None => self.transparent(w, h, precision, encoder)?.tex,
                    };
                    let mixed = self.apply_mix(encoder, &original, &result, mask.as_deref(), amount, precision)?;
                    self.pool.push(std::mem::replace(&mut result, mixed));
                }
            }
            let tex = Arc::new(result);
            self.cache.insert(signature, CacheEntry { tex: tex.clone(), last_used: { self.clock += 1; self.clock } });
            self.evict(Some(signature));
            self.stats.nodes_rendered += 1;
            return Ok(Rendered { tex, signature });
        }

        // Render the passes.
        let kind_name = node.kind.clone();
        self.ensure_pipelines(&kind_name, precision)?;
        let kind = &self.kinds[&kind_name];
        let extra = host.as_ref().map(|h| h.extra.clone()).unwrap_or_default();
        let seg_buf = kind.uses_segments().then(|| {
            let segs = host.as_ref().map(|h| h.segments.as_slice()).unwrap_or(&[]);
            let mut bytes: Vec<u8> = segs.iter().flatten().flat_map(|f| f.to_le_bytes()).collect();
            if bytes.is_empty() {
                bytes = vec![0; 16];
            }
            self.gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("segments"),
                contents: &bytes,
                usage: wgpu::BufferUsages::STORAGE,
            })
        });
        let uniform = kind.pack([w as f32, h as f32], req.scale, frame as f32, &values, &extra);
        let ubuf = self.gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&kind_name),
            contents: &uniform,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let slots = kind.texture_slots();
        let pass_count = kind.passes.len();
        let maskable = kind.maskable;
        let main_input = kind.main_input().map(String::from);
        let pass_inputs: Vec<Vec<String>> = kind.passes.iter().map(|p| p.inputs.clone()).collect();

        let mut pass_outputs: Vec<Tex> = Vec::new();
        for pass in 0..pass_count {
            let target = self.take_texture(w, h, precision);
            let (layout, pipelines) = &self.pipelines[&(kind_name.clone(), precision)];
            let views: Vec<&wgpu::TextureView> = slots
                .iter()
                .map(|slot| {
                    if !pass_inputs[pass].contains(slot) {
                        return &self.dummy;
                    }
                    if let Some(r) = inputs.get(slot) {
                        return &r.tex.view;
                    }
                    if slot == "media" {
                        return host.as_ref().and_then(|h| h.tex.as_ref()).map_or(&self.dummy, |t| &t.view);
                    }
                    let n: usize = slot.strip_prefix("pass").unwrap().parse().unwrap();
                    &pass_outputs[n].view
                })
                .collect();
            let mut entries = vec![
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&target.view) },
                wgpu::BindGroupEntry { binding: 1, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ];
            for (i, v) in views.iter().enumerate() {
                entries.push(wgpu::BindGroupEntry { binding: 3 + i as u32, resource: wgpu::BindingResource::TextureView(v) });
            }
            if let Some(b) = &seg_buf {
                entries.push(wgpu::BindGroupEntry { binding: 3 + views.len() as u32, resource: b.as_entire_binding() });
            }
            let bind_group =
                self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries });
            {
                let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(&kind_name), timestamp_writes: None });
                cpass.set_pipeline(&pipelines[pass]);
                cpass.set_bind_group(0, &bind_group, &[]);
                cpass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
            }
            pass_outputs.push(target);
        }
        let mut result = pass_outputs.pop().unwrap();
        // Intermediates go back to the pool. Later passes in this encoder
        // may reuse them; GPU commands run in order, so that is safe.
        self.pool.extend(pass_outputs);
        if maskable {
            let amount = values.get(crate::kinds::MIX_PARAM).and_then(Value::as_f64).unwrap_or(1.0) as f32;
            let mask = node.inputs.contains_key(crate::kinds::MASK_PORT).then(|| inputs[crate::kinds::MASK_PORT].tex.clone());
            if amount < 1.0 || mask.is_some() {
                let original = match &main_input {
                    Some(port) => inputs[port].tex.clone(),
                    None => self.transparent(w, h, precision, encoder)?.tex,
                };
                let mixed = self.apply_mix(encoder, &original, &result, mask.as_deref(), amount, precision)?;
                self.pool.push(std::mem::replace(&mut result, mixed));
            }
        }
        let tex = Arc::new(result);
        self.cache.insert(signature, CacheEntry { tex: tex.clone(), last_used: { self.clock += 1; self.clock } });
        self.evict(Some(signature));
        self.stats.nodes_rendered += 1;
        Ok(Rendered { tex, signature })
    }

    /// The shared mask/mix pass: `original + (effect - original) * mix * mask.a`.
    fn apply_mix(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        original: &Tex,
        effect: &Tex,
        mask: Option<&Tex>,
        amount: f32,
        precision: Precision,
    ) -> Result<Tex> {
        if !self.mix_pipelines.contains_key(&precision) {
            let fmt = match precision {
                Precision::F16 => "rgba16float",
                Precision::F32 => "rgba32float",
            };
            let source = include_str!("shaders/mix.wgsl").replace("FORMAT", fmt);
            let module = self.gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("mix"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            let pipeline = self.gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("mix"),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
            self.mix_pipelines.insert(precision, pipeline);
        }
        let target = self.take_texture(effect.width, effect.height, precision);
        let pipeline = &self.mix_pipelines[&precision];
        let params: Vec<u8> = [amount.to_bits(), mask.is_some() as u32, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let ubuf = self.gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mix"),
            contents: &params,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let mask_view = mask.map_or(&effect.view, |m| &m.view);
        let bind_group = self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mix"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&target.view) },
                wgpu::BindGroupEntry { binding: 1, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&original.view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&effect.view) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(mask_view) },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("mix"), timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(effect.width.div_ceil(8), effect.height.div_ceil(8), 1);
        drop(pass);
        Ok(target)
    }

    fn transparent(&mut self, w: u32, h: u32, precision: Precision, encoder: &mut wgpu::CommandEncoder) -> Result<Rendered> {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ("transparent", w, h, precision as u8).hash(&mut hasher);
        let signature = hasher.finish();
        if let Some(e) = self.cache.get_mut(&signature) {
            e.last_used = { self.clock += 1; self.clock };
            return Ok(Rendered { tex: e.tex.clone(), signature });
        }
        // A new (not pooled) texture: wgpu zero-initializes it.
        let _ = encoder;
        let tex = Arc::new(self.new_texture(w, h, precision));
        self.cache.insert(signature, CacheEntry { tex: tex.clone(), last_used: { self.clock += 1; self.clock } });
        Ok(Rendered { tex, signature })
    }

    /// A node's params at `frame` (fractional for motion blur), with any
    /// expressions run. Everything that renders reads params through here,
    /// so cache signatures are built from resolved values.
    pub(crate) fn param_values(&self, project: &Project, node: &kompy_core::Node, kind: &Kind, frame: f64) -> Result<BTreeMap<String, Value>> {
        kind.spec
            .params
            .iter()
            .map(|p| {
                let v = match node.params.get(&p.name) {
                    Some(param) if param.expression().is_some() => {
                        let engine = self.script.as_ref().ok_or_else(|| {
                            anyhow!("{}.{} has an expression, but the script engine failed to start", node.name, p.name)
                        })?;
                        engine.resolve(project, &node.id, &p.name, frame).map_err(|e| anyhow!("{e}"))?
                    }
                    Some(param) => param.value_at(frame),
                    None => p.default.clone(),
                };
                Ok((p.name.clone(), v))
            })
            .collect()
    }

    fn cache_lookup(&mut self, signature: u64) -> Option<Rendered> {
        let e = self.cache.get_mut(&signature)?;
        self.clock += 1;
        e.last_used = self.clock;
        Some(Rendered { tex: e.tex.clone(), signature })
    }

    fn cache_insert(&mut self, signature: u64, tex: Tex) -> Rendered {
        let tex = Arc::new(tex);
        self.clock += 1;
        self.cache.insert(signature, CacheEntry { tex: tex.clone(), last_used: self.clock });
        self.evict(Some(signature));
        Rendered { tex, signature }
    }

    fn take_texture(&mut self, w: u32, h: u32, precision: Precision) -> Tex {
        let format = working_format(precision);
        if let Some(i) = self.pool.iter().position(|t| t.width == w && t.height == h && t.texture.format() == format) {
            return self.pool.swap_remove(i);
        }
        self.new_texture(w, h, precision)
    }

    fn new_texture(&self, w: u32, h: u32, precision: Precision) -> Tex {
        let format = working_format(precision);
        let texture = self.gpu.device.create_texture(&tex_desc(
            w,
            h,
            format,
            wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
        ));
        let view = texture.create_view(&Default::default());
        Tex { texture, view, width: w, height: h }
    }

    /// Drops least-recently-used results until the cache fits its budget.
    /// Runs after every node during a render, so a large graph never holds
    /// more than the budget; `keep` (the texture just produced) stays. A
    /// texture evicted mid-render may be reused by a later node in the same
    /// command encoder: commands run in order, so that is safe.
    fn evict(&mut self, keep: Option<u64>) {
        let mut total = self.cache_bytes();
        if total <= self.cache_budget {
            return;
        }
        let mut entries: Vec<(u64, u64, u64)> =
            self.cache.iter().filter(|(k, _)| Some(**k) != keep).map(|(k, e)| (e.last_used, *k, e.tex.bytes())).collect();
        entries.sort();
        for (_, key, bytes) in entries {
            if total <= self.cache_budget {
                break;
            }
            if let Some(e) = self.cache.remove(&key)
                && let Ok(tex) = Arc::try_unwrap(e.tex)
                && self.pool.len() < 8
            {
                self.pool.push(tex);
            }
            total -= bytes;
        }
    }

    fn ensure_pipelines(&mut self, kind_name: &str, precision: Precision) -> Result<()> {
        let key = (kind_name.to_string(), precision);
        if self.pipelines.contains_key(&key) {
            return Ok(());
        }
        let kind = &self.kinds[kind_name];
        if precision == Precision::F32 && !self.gpu.device.features().contains(wgpu::Features::FLOAT32_FILTERABLE) {
            bail!("32-bit float precision needs a GPU with filterable float32 textures; use 16-bit");
        }
        let device = &self.gpu.device;
        let mut entries = vec![
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format: working_format(precision),
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ];
        for i in 0..kind.texture_slots().len() {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 3 + i as u32,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
        }
        if kind.uses_segments() {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 3 + kind.texture_slots().len() as u32,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            });
        }
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(kind_name), entries: &entries });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(kind_name),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let source = kind.wgsl(precision);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(kind_name),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipelines = kind
            .passes
            .iter()
            .map(|p| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(&p.entry),
                    layout: Some(&pipeline_layout),
                    module: &module,
                    entry_point: Some(&p.entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
            .collect();
        if let Some(e) = pollster::block_on(scope.pop()) {
            bail!("shader for node kind {kind_name:?} failed to compile: {e}");
        }
        self.pipelines.insert(key, (layout, pipelines));
        Ok(())
    }

    /// Uploads a decoded video frame (16-bit RGBA bytes) as an Rgba16Unorm
    /// texture: no CPU conversion; the GPU normalizes on sampling.
    pub fn upload_rgba16(&self, frame: &kompy_media::video::RawFrame) -> Tex {
        if !self.gpu.device.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) {
            return self.upload(&frame.to_pixels());
        }
        let texture = self.gpu.device.create_texture_with_data(
            &self.gpu.queue,
            &tex_desc(frame.width, frame.height, wgpu::TextureFormat::Rgba16Unorm, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST),
            wgpu::util::TextureDataOrder::LayerMajor,
            &frame.bytes,
        );
        let view = texture.create_view(&Default::default());
        Tex { texture, view, width: frame.width, height: frame.height }
    }

    /// Uploads 8-bit RGBA bytes as they are (proxy frames): no conversion.
    pub fn upload_rgba8(&self, width: u32, height: u32, bytes: &[u8]) -> Tex {
        let texture = self.gpu.device.create_texture_with_data(
            &self.gpu.queue,
            &tex_desc(width, height, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST),
            wgpu::util::TextureDataOrder::LayerMajor,
            bytes,
        );
        let view = texture.create_view(&Default::default());
        Tex { texture, view, width, height }
    }

    /// Uploads RGBA float pixels as an Rgba16Float texture.
    pub fn upload(&self, pixels: &Pixels) -> Tex {
        let halfs: Vec<u16> = pixels.data.iter().map(|v| half::f16::from_f32(*v).to_bits()).collect();
        let bytes: Vec<u8> = halfs.iter().flat_map(|h| h.to_le_bytes()).collect();
        let texture = self.gpu.device.create_texture_with_data(
            &self.gpu.queue,
            &tex_desc(pixels.width, pixels.height, wgpu::TextureFormat::Rgba16Float, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST),
            wgpu::util::TextureDataOrder::LayerMajor,
            &bytes,
        );
        let view = texture.create_view(&Default::default());
        Tex { texture, view, width: pixels.width, height: pixels.height }
    }
}

/// Media paths are stored relative to the project folder.
pub fn resolve_media(dir: Option<&Path>, file: &str) -> PathBuf {
    let p = Path::new(file);
    match dir {
        Some(d) if p.is_relative() => d.join(p),
        _ => p.to_path_buf(),
    }
}

pub fn working_format(p: Precision) -> wgpu::TextureFormat {
    match p {
        Precision::F16 => wgpu::TextureFormat::Rgba16Float,
        Precision::F32 => wgpu::TextureFormat::Rgba32Float,
    }
}

fn tex_desc(w: u32, h: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    }
}

fn hash_value(v: &Value, h: &mut impl Hasher) {
    match v {
        Value::Bool(b) => (0u8, b).hash(h),
        Value::Number(n) => (1u8, n.to_bits()).hash(h),
        Value::String(s) => (2u8, s).hash(h),
        Value::Vec2(a) => (3u8, a.map(f64::to_bits)).hash(h),
        Value::Vec4(a) => (4u8, a.map(f64::to_bits)).hash(h),
        Value::Path(p) => {
            (5u8, p.closed, p.points.len()).hash(h);
            for q in &p.points {
                (q.pos.map(f64::to_bits), q.in_handle.map(f64::to_bits), q.out_handle.map(f64::to_bits)).hash(h);
            }
        }
    }
}
