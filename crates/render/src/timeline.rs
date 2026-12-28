//! Timeline nodes: a strip puts its source on its stack's clock; a stack
//! layers strips. Time is remapped only at strips (by their range's offset),
//! so a stack fed through a strip plays as footage on the parent's clock.

use std::hash::{Hash, Hasher};

use anyhow::Result;
use kompy_core::{Node, Precision, Value};

use super::{Rendered, RenderRequest, Renderer, Tex, working_format};

impl Renderer {
    /// A strip: transparent outside its time range; inside, its source at
    /// `Node::strip_source_frame` (offset and speed), faded by its opacity
    /// and fade-in/out.
    pub(super) fn eval_strip(
        &mut self,
        req: &RenderRequest,
        node: &Node,
        encoder: &mut wgpu::CommandEncoder,
        visiting: &mut Vec<String>,
    ) -> Result<Rendered> {
        let (w, h) = Self::output_size(req.project, req.scale);
        let precision = req.project.settings.precision;
        let link = node.inputs.get("source").map(|l| l.node.clone());
        if !node.visible_at(req.frame) || link.is_none() {
            return self.transparent(w, h, precision, encoder);
        }
        let local = node.strip_source_frame(req.frame);
        visiting.push(node.id.clone());
        let source = self.eval(&RenderRequest { frame: local, ..*req }, &link.unwrap(), encoder, visiting);
        visiting.pop();
        let source = source?;
        if node.bypass {
            return Ok(source);
        }
        let values = self.param_values(req.project, node, &self.kinds[&node.kind], req.frame as f64)?;
        let amount = (strip_opacity(node, &values, req.frame, req.project.settings.frame_rate.as_f64()) as f32).clamp(0.0, 1.0);
        if amount >= 1.0 {
            return Ok(source);
        }
        let mut hs = std::collections::hash_map::DefaultHasher::new();
        ("strip", source.signature, amount.to_bits()).hash(&mut hs);
        let signature = hs.finish();
        if let Some(hit) = self.cache_lookup(signature) {
            self.stats.cache_hits += 1;
            return Ok(hit);
        }
        let clear = self.transparent(w, h, precision, encoder)?;
        let out = self.apply_mix(encoder, &clear.tex, &source.tex, None, amount, precision)?;
        self.stats.nodes_rendered += 1;
        Ok(self.cache_insert(signature, out))
    }

    /// A stack: its layers composited bottom (highest index) to top
    /// (`layers.0`); transparent outside its own range and past its length.
    pub(super) fn eval_stack(
        &mut self,
        req: &RenderRequest,
        node: &Node,
        encoder: &mut wgpu::CommandEncoder,
        visiting: &mut Vec<String>,
    ) -> Result<Rendered> {
        let (w, h) = Self::output_size(req.project, req.scale);
        let precision = req.project.settings.precision;
        let values = self.param_values(req.project, node, &self.kinds[&node.kind], req.frame as f64)?;
        let length = values.get("length").and_then(Value::as_f64).unwrap_or(0.0) as i64;
        if node.bypass || !node.visible_at(req.frame) || req.frame < 0 || (length > 0 && req.frame >= length) {
            return self.transparent(w, h, precision, encoder);
        }
        let spec = &self.kinds["stack"].spec;
        let ports = spec.ports(&node.inputs);
        visiting.push(node.id.clone());
        let mut layers = Vec::with_capacity(ports.len());
        for port in &ports {
            let id = node.inputs[port].node.clone();
            match self.eval(req, &id, encoder, visiting) {
                Ok(r) => layers.push(r),
                Err(e) => {
                    visiting.pop();
                    return Err(e);
                }
            }
        }
        visiting.pop();
        match layers.len() {
            0 => return self.transparent(w, h, precision, encoder),
            1 => return Ok(layers.pop().unwrap()),
            _ => {}
        }
        let mut hs = std::collections::hash_map::DefaultHasher::new();
        ("stack", w, h, precision as u8).hash(&mut hs);
        layers.iter().for_each(|l| l.signature.hash(&mut hs));
        let signature = hs.finish();
        if let Some(hit) = self.cache_lookup(signature) {
            self.stats.cache_hits += 1;
            return Ok(hit);
        }
        let mut acc: Option<Tex> = None;
        for fg in layers.iter().rev().skip(1) {
            let bottom = acc.as_ref().unwrap_or(&layers.last().unwrap().tex);
            let out = self.apply_over(encoder, bottom, &fg.tex, precision);
            if let Some(old) = acc.replace(out) {
                self.pool.push(old);
            }
        }
        self.stats.nodes_rendered += 1;
        Ok(self.cache_insert(signature, acc.unwrap()))
    }

    /// `fg` over `bg` (premultiplied) into a new texture.
    fn apply_over(&mut self, encoder: &mut wgpu::CommandEncoder, bg: &Tex, fg: &Tex, precision: Precision) -> Tex {
        if !self.over_pipelines.contains_key(&precision) {
            let fmt = match precision {
                Precision::F16 => "rgba16float",
                Precision::F32 => "rgba32float",
            };
            let source = include_str!("shaders/over.wgsl").replace("FORMAT", fmt);
            let module = self.gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("over"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            let pipeline = self.gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("over"),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
            self.over_pipelines.insert(precision, pipeline);
        }
        debug_assert_eq!(fg.texture.format(), working_format(precision));
        let target = self.take_texture(fg.width, fg.height, precision);
        let pipeline = &self.over_pipelines[&precision];
        let bind_group = self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("over"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&target.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&bg.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&fg.view) },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("over"), timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(fg.width.div_ceil(8), fg.height.div_ceil(8), 1);
        drop(pass);
        target
    }
}

/// A strip's opacity at `frame`: its opacity param times the fade ramps at
/// the ends of its time range (fades need a range to measure from).
pub fn strip_opacity(node: &Node, values: &std::collections::BTreeMap<String, Value>, frame: i64, fps: f64) -> f64 {
    let num = |k: &str| values.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let mut o = values.get("opacity").and_then(Value::as_f64).unwrap_or(1.0);
    if let Some(t) = node.time {
        let (fi, fo) = (num("fade_in") * fps, num("fade_out") * fps);
        let f = frame as f64;
        if fi > 0.0 {
            o *= ((f - t.start as f64) / fi).clamp(0.0, 1.0);
        }
        if fo > 0.0 {
            o *= ((t.end as f64 - f) / fo).clamp(0.0, 1.0);
        }
    }
    o
}
