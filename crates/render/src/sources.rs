//! CPU-side preparation for generator nodes: text shaping and glyph
//! rasterization, SVG rasterization, and bezier path flattening. Pixel work
//! (coloring, placement, coverage, feathering) happens in the shaders.

use std::path::Path;

use anyhow::{Context, Result};
use cosmic_text::{Align, Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Stretch, Style, SwashCache, SwashContent, Weight};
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

/// Which face of a family to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Face<'a> {
    /// A family name; "" (or sans-serif, system-ui), serif and monospace
    /// pick the system's generic families.
    pub family: &'a str,
    /// 100 (thin) to 900 (black); 400 is regular.
    pub weight: u16,
    pub italic: bool,
    /// 1 (ultra-condensed) to 9 (ultra-expanded); 5 is normal.
    pub stretch: u16,
}

impl<'a> Face<'a> {
    pub fn regular(family: &'a str) -> Self {
        Self { family, weight: 400, italic: false, stretch: 5 }
    }
}

/// Text weight names, in order from 100 to 900 (the text node's enum).
pub const WEIGHTS: [&str; 9] = ["thin", "extra_light", "light", "regular", "medium", "semibold", "bold", "extra_bold", "black"];
/// Stretch names, in order from 1 to 9 (the text node's enum).
pub const STRETCHES: [&str; 9] =
    ["ultra_condensed", "extra_condensed", "condensed", "semi_condensed", "normal", "semi_expanded", "expanded", "extra_expanded", "ultra_expanded"];

/// Laid-out text measured the way the renderer draws it, in output pixels.
/// Ink bounds are relative to the anchor (the aligned point on the first
/// baseline); y grows down.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct TextMetrics {
    /// Widest line's advance width.
    pub width: f32,
    /// Lines times line height.
    pub height: f32,
    pub lines: usize,
    pub ink: [f32; 4],
}

/// An installed family and its faces.
#[derive(Clone, Debug, serde::Serialize)]
pub struct FontFamily {
    pub family: String,
    pub faces: Vec<FontFace>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct FontFace {
    pub weight: u16,
    pub style: &'static str,
    pub stretch: &'static str,
}

/// Glyph images of one layout: (x, y, w, h, coverage or RGBA, is color),
/// placed relative to the layout's top left, plus its geometry.
struct Laid {
    glyphs: Vec<(i32, i32, u32, u32, Vec<u8>, bool)>,
    width: f32,
    lines: usize,
    baseline: f32,
    /// The anchor's x: 0, half the width or the width for left/center/right.
    ax: f32,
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
        face: Face,
        size: f32,
        align: i32,
        tracking: f32,
        line_height: f32,
        view: [f32; 4],
    ) -> TextRaster {
        let size = size.max(1.0);
        let Laid { glyphs, width, baseline, ax, .. } = self.lay_out(text, face, size, align, tracking, line_height);
        let pad = 2;
        let (mut x0, mut y0, mut x1, mut y1) = (0i32, 0i32, width as i32, (size * line_height) as i32);
        for (x, y, w, h, _, _) in &glyphs {
            x0 = x0.min(*x);
            y0 = y0.min(*y);
            x1 = x1.max(x + *w as i32);
            y1 = y1.max(y + *h as i32);
        }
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

    /// Lays `text` out and collects its glyph images (shared by rasterize
    /// and measure, so measurements match what is drawn).
    fn lay_out(&mut self, text: &str, face: Face, size: f32, align: i32, tracking: f32, line_height: f32) -> Laid {
        let metrics = Metrics::new(size, (size * line_height).max(1.0));
        let mut buffer = Buffer::new(&mut self.fonts, metrics);
        let family = match face.family.trim() {
            "" | "sans-serif" | "system-ui" => Family::SansSerif,
            "serif" => Family::Serif,
            "monospace" => Family::Monospace,
            name => Family::Name(name),
        };
        let stretch = [
            Stretch::UltraCondensed,
            Stretch::ExtraCondensed,
            Stretch::Condensed,
            Stretch::SemiCondensed,
            Stretch::Normal,
            Stretch::SemiExpanded,
            Stretch::Expanded,
            Stretch::ExtraExpanded,
            Stretch::UltraExpanded,
        ][(face.stretch.clamp(1, 9) - 1) as usize];
        let attrs = Attrs::new()
            .family(family)
            .weight(Weight(face.weight.clamp(1, 1000)))
            .style(if face.italic { Style::Italic } else { Style::Normal })
            .stretch(stretch)
            .letter_spacing(tracking / size);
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

        let mut glyphs = Vec::new();
        let (mut first_baseline, mut lines) = (None, 0);
        for run in buffer.layout_runs() {
            lines += 1;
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
        let ax = match align {
            1 => width / 2.0,
            2 => width,
            _ => 0.0,
        };
        Laid { glyphs, width, lines, baseline: first_baseline.unwrap_or(size), ax }
    }

    /// Measures `text` exactly as `rasterize` would lay it out.
    pub fn measure(&mut self, text: &str, face: Face, size: f32, align: i32, tracking: f32, line_height: f32) -> TextMetrics {
        let size = size.max(1.0);
        let l = self.lay_out(text, face, size, align, tracking, line_height);
        let mut ink = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for (x, y, w, h, _, _) in &l.glyphs {
            ink = [ink[0].min(*x as f32), ink[1].min(*y as f32), ink[2].max((*x + *w as i32) as f32), ink[3].max((*y + *h as i32) as f32)];
        }
        if l.glyphs.is_empty() {
            ink = [0.0; 4];
        } else {
            ink = [ink[0] - l.ax, ink[1] - l.baseline, ink[2] - l.ax, ink[3] - l.baseline];
        }
        TextMetrics { width: l.width, height: l.lines.max(1) as f32 * size * line_height, lines: l.lines, ink }
    }

    /// Installed families and their faces, sorted by name. `query` keeps the
    /// families whose name contains it (case-insensitive).
    pub fn families(&mut self, query: &str) -> Vec<FontFamily> {
        let q = query.to_lowercase();
        let mut by_name: std::collections::BTreeMap<String, std::collections::BTreeSet<FontFace>> = Default::default();
        for f in self.fonts.db().faces() {
            let Some((name, _)) = f.families.first() else { continue };
            if name.starts_with('.') || !name.to_lowercase().contains(&q) {
                continue;
            }
            let style = match f.style {
                cosmic_text::fontdb::Style::Normal => "normal",
                cosmic_text::fontdb::Style::Italic => "italic",
                cosmic_text::fontdb::Style::Oblique => "oblique",
            };
            let stretch = STRETCHES[(f.stretch.to_number().clamp(1, 9) - 1) as usize];
            by_name.entry(name.clone()).or_default().insert(FontFace { weight: f.weight.0, style, stretch });
        }
        by_name.into_iter().map(|(family, faces)| FontFamily { family, faces: faces.into_iter().collect() }).collect()
    }

    /// Whether `family` names an installed family (or a generic one).
    pub fn has_family(&mut self, family: &str) -> bool {
        let f = family.trim();
        matches!(f, "" | "sans-serif" | "system-ui" | "serif" | "monospace")
            || self.fonts.db().faces().any(|face| face.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(f)))
    }
}

/// A process-wide text system for measuring and font queries (agent tools),
/// loaded on first use. The renderer keeps its own.
pub fn with_text_system<R>(f: impl FnOnce(&mut TextSystem) -> R) -> R {
    static SHARED: std::sync::LazyLock<std::sync::Mutex<TextSystem>> = std::sync::LazyLock::new(|| std::sync::Mutex::new(TextSystem::new()));
    f(&mut SHARED.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Font resolver for SVG `<text>`: the system fonts, loaded when an SVG first
/// needs one.
fn svg_fonts() -> &'static resvg::usvg::FontdbResolver {
    static FONTS: std::sync::LazyLock<resvg::usvg::FontdbResolver> = std::sync::LazyLock::new(resvg::usvg::FontdbResolver::system);
    &FONTS
}

fn svg_resolvers() -> resvg::usvg::Resolvers<'static> {
    resvg::usvg::Resolvers { font: svg_fonts(), ..Default::default() }
}

fn svg_options(resources: Option<&Path>) -> resvg::usvg::Options {
    // SVGs without a font-family get the system sans, like text nodes.
    resvg::usvg::Options { resources_dir: resources.map(|p| p.to_path_buf()), font_family: "Helvetica".into(), ..Default::default() }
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
    let opt = svg_options(path.parent());
    // Linked images load; <text> is drawn with the system fonts.
    let tree = resvg::usvg::Tree::from_data(&data, &opt, &svg_resolvers()).with_context(|| format!("parsing SVG {}", path.display()))?;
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
    let opt = svg_options(resources);
    let tree = resvg::usvg::Tree::from_data(svg.as_bytes(), &opt, &svg_resolvers()).context("parsing SVG")?;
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
