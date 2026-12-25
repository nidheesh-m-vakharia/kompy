//! Motion blur: average several sub-frame renders spread over the shutter.
//!
//! Each sample is an ordinary render with animated params evaluated at
//! `frame + offset` (video uses the nearest source frame); the samples are
//! summed on the GPU with equal weights, in linear premultiplied light.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use anyhow::Result;
use kompy_core::Precision;
use wgpu::util::DeviceExt;

use super::{RenderRequest, Rendered, Renderer, Tex};

/// Sub-frame offsets (in frames) for `samples` samples over `shutter` of a
/// frame, centred on the frame.
pub fn sample_offsets(samples: u32, shutter: f64) -> Vec<f64> {
    let n = samples.max(1);
    (0..n).map(|i| ((i as f64 + 0.5) / n as f64 - 0.5) * shutter).collect()
}

impl Renderer {
    /// Renders with the project's motion blur (`settings.motion_blur`); a
    /// plain render when it is off. The result is not cached.
    pub fn render_blurred(&mut self, req: &RenderRequest) -> Result<Rendered> {
        let mb = req.project.settings.motion_blur;
        if mb.samples <= 1 || mb.shutter <= 0.0 {
            return self.render(req);
        }
        let offsets = sample_offsets(mb.samples, mb.shutter.min(1.0));
        let w = 1.0 / offsets.len() as f32;
        let precision = req.project.settings.precision;
        let mut acc: Option<Tex> = None;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for off in &offsets {
            self.time_offset = *off;
            let sample = self.render(req);
            self.time_offset = 0.0;
            let sample = sample?;
            sample.signature.hash(&mut hasher);
            let (width, height) = (sample.tex.width, sample.tex.height);
            let out = self.new_texture(width, height, precision);
            let (a, ka): (&wgpu::TextureView, f32) = match &acc {
                Some(t) => (&t.view, 1.0),
                None => (&sample.tex.view, 0.0),
            };
            self.accumulate(precision, a, ka, &sample.tex.view, w, &out);
            // The previous accumulator goes back to the pool (the queue
            // keeps it alive until the pass above has run).
            if let Some(prev) = acc.replace(out)
                && self.pool.len() < 8
            {
                self.pool.push(prev);
            }
        }
        let tex = acc.expect("at least one sample");
        Ok(Rendered { tex: Arc::new(tex), signature: hasher.finish() })
    }

    fn accumulate(&mut self, precision: Precision, a: &wgpu::TextureView, ka: f32, b: &wgpu::TextureView, kb: f32, out: &Tex) {
        let device = self.gpu.device.clone();
        let pipeline = self.accum_pipelines.entry(precision).or_insert_with(|| {
            let fmt = match precision {
                Precision::F16 => "rgba16float",
                Precision::F32 => "rgba32float",
            };
            let src = include_str!("shaders/accumulate.wgsl").replace("FORMAT", fmt);
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("accumulate"),
                source: wgpu::ShaderSource::Wgsl(src.into()),
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("accumulate"),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let k: Vec<u8> = [ka, kb, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let kbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("accumulate"),
            contents: &k,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(a) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(b) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&out.view) },
                wgpu::BindGroupEntry { binding: 3, resource: kbuf.as_entire_binding() },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(out.width.div_ceil(8), out.height.div_ceil(8), 1);
        }
        self.gpu.queue.submit([encoder.finish()]);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn offsets_are_centred_and_span_the_shutter() {
        let o = super::sample_offsets(4, 0.5);
        assert_eq!(o, vec![-0.1875, -0.0625, 0.0625, 0.1875]);
        assert_eq!(super::sample_offsets(1, 0.5), vec![0.0]);
    }
}
