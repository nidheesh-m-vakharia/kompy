//! CPU-side preparation for generator nodes: text shaping and glyph
//! rasterization, SVG rasterization, and bezier path flattening. Pixel work
//! (coloring, placement, coverage, feathering) happens in the shaders.

use std::path::Path;

use anyhow::{Context, Result};
use cosmic_text::{Align, Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, SwashContent};
use kompy_core::BezierPath;
use kompy_media::Pixels;

/// Largest texture side a raster may use (wgpu's default limit).
const MAX_TEXTURE: i32 = 8192;

/// Text glyph coverage for one layout, plus the texture pixel that lands on
/// the node's `position`.
pub struct TextRaster {
    pub pixels: Pixels,
    pub anchor: [f32; 2],
}

pub struct TextSystem {
    fonts: FontSystem,
    swash: SwashCache,
}

impl TextSystem {
    pub fn new() -> Self {
        Self { fonts: FontSystem::new(), swash: SwashCache::new() }
    }

    /// Shapes and rasterizes `text` at `size` output pixels. `align`: 0 left,
    /// 1 center, 2 right; the anchor is the left/center/right of the first
    /// line's baseline. `tracking` is extra space between letters in
    /// output pixels; `line_height` is a multiple of `size`.
    ///
    /// `view` is the frame as a rectangle relative to the anchor point
    /// (output pixels). Text bigger than a GPU texture is cropped to it, so
    /// type larger than the frame still renders.
    pub fn rasterize(
        &mut self,
        text: &str,
        family: &str,
        size: f32,
        align: i32,
        tracking: f32,
        line_height: f32,
        view: [f32; 4],
    ) -> TextRaster {
        let size = size.max(1.0);
        let metrics = Metrics::new(size, (size * line_height).max(1.0));
        let mut buffer = Buffer::new(&mut self.fonts, metrics);
        let family = match family.trim() {
            "" | "sans-serif" | "system-ui" => Family::SansSerif,
            "serif" => Family::Serif,
            "monospace" => Family::Monospace,
            name => Family::Name(name),
        };
        let attrs = Attrs::new().family(family).letter_spacing(tracking / size);
        let alignment = match align {
            1 => Align::Center,
            2 => Align::Right,
            _ => Align::Left,
        };
        // Measure unwrapped, then lay out again at the widest line's width so
        // alignment applies across lines.
        buffer.set_size(None, None);
        buffer.set_text(text, &attrs, Shaping::Advanced, Some(alignment));
        buffer.shape_until_scroll(&mut self.fonts, false);
        let width = buffer.layout_runs().map(|r| r.line_w).fold(0.0f32, f32::max).ceil().max(1.0);
        buffer.set_size(Some(width), None);
        buffer.shape_until_scroll(&mut self.fonts, false);

        // Collect glyph images and their placement first, to size the texture.
        let mut glyphs: Vec<(i32, i32, u32, u32, Vec<u8>, bool)> = Vec::new();
        let mut first_baseline = None;
        for run in buffer.layout_runs() {
            first_baseline.get_or_insert(run.line_y);
            for g in run.glyphs {
                let phys = g.physical((0.0, run.line_y), 1.0);
                if let Some(img) = self.swash.get_image(&mut self.fonts, phys.cache_key).as_ref() {
                    let p = img.placement;
                    if p.width == 0 || p.height == 0 {
                        continue;
                    }
                    let color = matches!(img.content, SwashContent::Color);
                    glyphs.push((phys.x + p.left, phys.y - p.top, p.width, p.height, img.data.clone(), color));
                }
            }
        }
        let pad = 2;
        let (mut x0, mut y0, mut x1, mut y1) = (0i32, 0i32, width as i32, (size * line_height) as i32);
        for (x, y, w, h, _, _) in &glyphs {
            x0 = x0.min(*x);
            y0 = y0.min(*y);
            x1 = x1.max(x + *w as i32);
            y1 = y1.max(y + *h as i32);
        }
        let baseline = first_baseline.unwrap_or(size);
        let ax = match align {
            1 => width / 2.0,
            2 => width,
            _ => 0.0,
        };
        if x1 - x0 + 2 * pad > MAX_TEXTURE || y1 - y0 + 2 * pad > MAX_TEXTURE {
            // Larger than a texture: keep only the part inside the frame.
            x0 = x0.max((ax + view[0]).floor() as i32);
            y0 = y0.max((baseline + view[1]).floor() as i32);
            x1 = x1.min((ax + view[2]).ceil() as i32).max(x0 + 1);
            y1 = y1.min((baseline + view[3]).ceil() as i32).max(y0 + 1);
            x1 = x1.min(x0 + MAX_TEXTURE - 2 * pad);
            y1 = y1.min(y0 + MAX_TEXTURE - 2 * pad);
        }
        let (tw, th) = ((x1 - x0 + 2 * pad) as u32, (y1 - y0 + 2 * pad) as u32);
        let mut pixels = Pixels::new(tw, th);
        for (gx, gy, w, h, data, color) in glyphs {
            for row in 0..h {
                for col in 0..w {
                    let (px, py) = (gx + col as i32, gy + row as i32);
                    if px < x0 - pad || py < y0 - pad || px >= x1 + pad || py >= y1 + pad {
                        continue;
                    }
                    let tx = (px - x0 + pad) as u32;
                    let ty = (py - y0 + pad) as u32;
                    let i = ((ty * tw + tx) * 4) as usize;
                    let cov = if color {
                        data[((row * w + col) * 4 + 3) as usize]
                    } else {
                        data[(row * w + col) as usize]
                    } as f32
                        / 255.0;
                    let a = (pixels.data[i + 3] + cov).min(1.0);
                    pixels.data[i..i + 4].copy_from_slice(&[a, a, a, a]);
                }
            }
        }
        TextRaster { pixels, anchor: [ax - x0 as f32 + pad as f32, baseline - y0 as f32 + pad as f32] }
    }
}

impl Default for TextSystem {
    fn default() -> Self {
        Self::new()
    }
}

/// How an SVG maps onto the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvgFit {
    Fit,
    Fill,
    None,
}

/// Rasterizes an SVG file to straight-alpha sRGB pixels at the size it will
/// occupy in the output, so vectors stay crisp at any scale.
pub fn rasterize_svg(path: &Path, frame: (u32, u32), fit: SvgFit, user_scale: f32, render_scale: f32) -> Result<Pixels> {
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let opt = resvg::usvg::Options { resources_dir: path.parent().map(|p| p.to_path_buf()), ..Default::default() };
    // Default resolvers: linked images load; <text> elements need a font
    // resolver and are not drawn yet (convert text to paths when exporting).
    let resolvers = resvg::usvg::Resolvers::default();
    let tree = resvg::usvg::Tree::from_data(&data, &opt, &resolvers).with_context(|| format!("parsing SVG {}", path.display()))?;
    let size = tree.size();
    let (sw, sh) = (size.width().max(1e-3), size.height().max(1e-3));
    let (fw, fh) = (frame.0 as f32, frame.1 as f32);
    let base = match fit {
        SvgFit::Fit => (fw / sw).min(fh / sh),
        SvgFit::Fill => (fw / sw).max(fh / sh),
        SvgFit::None => render_scale,
    };
    let k = (base * user_scale.max(1e-3)).min(16384.0 / sw.max(sh));
    let (w, h) = (((sw * k).ceil() as u32).clamp(1, 16384), ((sh * k).ceil() as u32).clamp(1, 16384));
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).context("SVG raster is too large")?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(k, k), &mut pixmap.as_mut());
    // tiny-skia stores premultiplied RGBA8; unpremultiply to straight sRGB.
    let mut px = Pixels::new(w, h);
    for (o, c) in px.data.chunks_exact_mut(4).zip(pixmap.pixels()) {
        let c = c.demultiply();
        o.copy_from_slice(&[c.red() as f32 / 255.0, c.green() as f32 / 255.0, c.blue() as f32 / 255.0, c.alpha() as f32 / 255.0]);
    }
    Ok(px)
}

/// Rasterizes SVG text at `k` output pixels per SVG pixel (straight sRGB).
/// Returns the pixels and the SVG's own size in pixels.
pub fn rasterize_svg_text(svg: &str, resources: Option<&Path>, k: f32) -> Result<(Pixels, (f32, f32))> {
    let opt = resvg::usvg::Options { resources_dir: resources.map(|p| p.to_path_buf()), ..Default::default() };
    let tree = resvg::usvg::Tree::from_data(svg.as_bytes(), &opt, &resvg::usvg::Resolvers::default()).context("parsing SVG")?;
    let size = tree.size();
    let (sw, sh) = (size.width().max(1e-3), size.height().max(1e-3));
    let k = k.max(1e-3).min(8192.0 / sw.max(sh));
    let (w, h) = (((sw * k).ceil() as u32).clamp(1, 8192), ((sh * k).ceil() as u32).clamp(1, 8192));
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).context("SVG raster is too large")?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(k, k), &mut pixmap.as_mut());
    let mut px = Pixels::new(w, h);
    for (o, c) in px.data.chunks_exact_mut(4).zip(pixmap.pixels()) {
        let c = c.demultiply();
        o.copy_from_slice(&[c.red() as f32 / 255.0, c.green() as f32 / 255.0, c.blue() as f32 / 255.0, c.alpha() as f32 / 255.0]);
    }
    Ok((px, (sw, sh)))
}

/// Flattens a bezier path into line segments `[x0, y0, x1, y1]` (project
/// pixels relative to the frame center). `scale` is the output resolution
/// scale, used to pick a tolerance of about a quarter output pixel.
pub fn flatten(path: &BezierPath, scale: f32) -> Vec<[f32; 4]> {
    let pts = &path.points;
    let mut segs = Vec::new();
    if pts.len() < 2 {
        return segs;
    }
    let n = if path.closed { pts.len() } else { pts.len() - 1 };
    for i in 0..n {
        let a = &pts[i];
        let b = &pts[(i + 1) % pts.len()];
        let p0 = [a.pos[0] as f32, a.pos[1] as f32];
        let p3 = [b.pos[0] as f32, b.pos[1] as f32];
        let p1 = [p0[0] + a.out_handle[0] as f32, p0[1] + a.out_handle[1] as f32];
        let p2 = [p3[0] + b.in_handle[0] as f32, p3[1] + b.in_handle[1] as f32];
        let straight = a.out_handle == [0.0, 0.0] && b.in_handle == [0.0, 0.0];
        if straight {
            segs.push([p0[0], p0[1], p3[0], p3[1]]);
            continue;
        }
        let d = |p: [f32; 2], q: [f32; 2]| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt();
        let len = (d(p0, p1) + d(p1, p2) + d(p2, p3)) * scale;
        let steps = ((len / 3.0).sqrt() * 2.0).ceil().clamp(2.0, 128.0) as usize;
        let at = |t: f32| {
            let u = 1.0 - t;
            let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            [
                w[0] * p0[0] + w[1] * p1[0] + w[2] * p2[0] + w[3] * p3[0],
                w[0] * p0[1] + w[1] * p1[1] + w[2] * p2[1] + w[3] * p3[1],
            ]
        };
        let mut prev = p0;
        for s in 1..=steps {
            let q = at(s as f32 / steps as f32);
            segs.push([prev[0], prev[1], q[0], q[1]]);
            prev = q;
        }
    }
    segs
}
