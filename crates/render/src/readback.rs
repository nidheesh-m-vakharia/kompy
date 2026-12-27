//! GPU -> CPU readback with the output transform applied on the GPU.

use anyhow::{Result, anyhow};
use kompy_media::Pixels;

use crate::Gpu;
use crate::renderer::Tex;

/// The encoding of read-back pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// The working space (linear ACEScg), premultiplied (EXR, internal tests).
    LinearPremultiplied,
    /// The working space (linear ACEScg), straight alpha.
    LinearStraight,
    /// sRGB primaries and transfer, straight alpha (PNG, JPEG, WebP, GIF, TIFF).
    SrgbStraight,
    /// Rec.709 primaries, BT.1886 (gamma 2.4) transfer, straight alpha (video).
    Bt709Straight,
}

pub struct Readback {
    pipeline: wgpu::ComputePipeline,
}

impl Readback {
    pub fn new(gpu: &Gpu) -> Self {
        let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("output transform"),
            source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", crate::color::wgsl_library(), include_str!("shaders/output.wgsl")).into()),
        });
        let pipeline = gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("output transform"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { pipeline }
    }

    /// Converts and copies `tex` to CPU memory. Blocks until the GPU is done.
    pub fn read(&self, gpu: &Gpu, tex: &Tex, encoding: Encoding) -> Result<Pixels> {
        use wgpu::util::DeviceExt;
        let (w, h) = (tex.width, tex.height);
        let device = &gpu.device;
        let dst = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("readback"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let dst_view = dst.create_view(&Default::default());
        let (mode, straight) = match encoding {
            Encoding::LinearPremultiplied => (0u32, 0u32),
            Encoding::LinearStraight => (0, 1),
            Encoding::SrgbStraight => (1, 1),
            Encoding::Bt709Straight => (2, 1),
        };
        let params: Vec<u8> = [mode, straight, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("output transform"),
            contents: &params,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&tex.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&dst_view) },
                wgpu::BindGroupEntry { binding: 2, resource: ubuf.as_entire_binding() },
            ],
        });
        let row = (w * 16).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: row as u64 * h as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        encoder.copy_texture_to_buffer(
            dst.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| anyhow!("GPU poll failed: {e}"))?;
        rx.recv()?.map_err(|e| anyhow!("readback map failed: {e}"))?;
        let mapped = slice.get_mapped_range();
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            let start = y * row as usize;
            data.extend(mapped[start..start + w as usize * 16].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        }
        drop(mapped);
        buffer.unmap();
        Ok(Pixels { width: w, height: h, data })
    }
}
