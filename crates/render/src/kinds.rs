//! Node kinds: manifest parsing, generated WGSL headers and uniform packing.
//!
//! A shader only writes its entry points. The host prepends a header that
//! declares `P` (the params uniform, one field per numeric param in manifest
//! order), `out_tex`, `samp`, one `in_<name>` texture per pass input, and a
//! few helpers (`in_bounds`, `uv_of`, `store`, `premul`), plus the color
//! helpers from `crate::color` (`to_work`, `srgb_to_work`, `luma`).

use std::collections::BTreeMap;
use std::fmt::Write;

use anyhow::{Context, Result, bail};
use kompy_core::{Catalog, NodeKindSpec, ParamSpec, ParamType, PortSpec, Precision, Value};
use serde::Deserialize;

include!(concat!(env!("OUT_DIR"), "/embedded_nodes.rs"));

#[derive(Clone, Debug, Deserialize)]
pub struct PassSpec {
    pub entry: String,
    /// Node input ports, earlier passes (`pass0`, `pass1`...), or the host
    /// texture `media` for kinds whose `source` loads one.
    #[serde(default)]
    pub inputs: Vec<String>,
}

/// Where a kind's host-side data comes from, besides its inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Image,
    /// Text shaped and rasterized to a coverage texture on the CPU.
    Text,
    /// SVG rasterized with resvg at output resolution.
    Svg,
    /// Vector shape: SDF primitives, or a path flattened to segments.
    Shape,
    /// Rectangle/ellipse mask (SDF in the shader), chainable via `mask`.
    Mask,
    /// Bezier mask: path flattened to segments, chainable via `mask`.
    BezierMask,
    /// Video file decoded with ffmpeg.
    Video,
    /// Numbered still images (shot.%04d.png, shot.####.exr).
    Sequence,
    /// 3D: a mesh added to a scene (outputs a scene, not an image).
    Mesh3d,
    /// 3D: a light added to a scene.
    Light3d,
    /// 3D: renders a scene into an image.
    Render3d,
    /// A posed SVG character sheet, rasterized at its displayed size.
    Character,
    /// Puts its input on the parent stack's clock (time range, fades).
    Strip,
    /// Layers its inputs, `layers.0` in front, on a clock of its own.
    Stack,
}

impl Source {
    /// Kinds whose shader reads `SEG`, a storage buffer of line segments
    /// `vec4(x0, y0, x1, y1)` in project pixels relative to the frame center.
    pub fn uses_segments(self) -> bool {
        matches!(self, Source::Shape | Source::BezierMask)
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Manifest {
    #[serde(flatten)]
    spec: NodeKindSpec,
    passes: Vec<PassSpec>,
    #[serde(default)]
    source: Option<Source>,
    /// Adds a `mask` input and a `mix` param, applied by one shared pass
    /// after the kind's own passes (see `Renderer::apply_mix`).
    #[serde(default)]
    maskable: bool,
}

/// Name of the optional mask input that maskable kinds get.
pub const MASK_PORT: &str = "mask";
/// Name of the mix param that maskable kinds get.
pub const MIX_PARAM: &str = "mix";

/// Extra uniform fields the host fills for a `source` kind.
fn source_fields(source: Option<Source>) -> &'static [(&'static str, FieldTy)] {
    match source {
        // The file's color space (`kompy_core::color` transfer and gamut ids).
        Some(Source::Image | Source::Sequence) => &[("media_transfer", FieldTy::I32), ("media_gamut", FieldTy::I32)],
        // Plus the original's size: a proxy texture is smaller but must land
        // exactly where the original would.
        Some(Source::Video) => &[("media_transfer", FieldTy::I32), ("media_gamut", FieldTy::I32), ("media_size", FieldTy::Vec2)],
        // Texture pixel that lands on `position` (text alignment anchor).
        Some(Source::Text) => &[("anchor", FieldTy::Vec2)],
        Some(Source::Svg) => &[],
        Some(Source::Shape) => &[("seg_count", FieldTy::I32)],
        Some(Source::Mask) => &[("chain", FieldTy::I32)],
        Some(Source::BezierMask) => &[("seg_count", FieldTy::I32), ("chain", FieldTy::I32)],
        Some(Source::Mesh3d | Source::Light3d | Source::Render3d) => &[],
        Some(Source::Character | Source::Strip | Source::Stack) => &[],
        None => &[],
    }
}

/// A value for a host-filled uniform field, written as the field's type.
#[derive(Clone, Copy, Debug)]
pub enum Extra {
    Num(f64),
    Vec2([f32; 2]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldTy {
    F32,
    I32,
    Vec2,
    Vec4,
}

impl FieldTy {
    fn size_align(self) -> (usize, usize) {
        match self {
            FieldTy::F32 | FieldTy::I32 => (4, 4),
            FieldTy::Vec2 => (8, 8),
            FieldTy::Vec4 => (16, 16),
        }
    }

    fn wgsl(self) -> &'static str {
        match self {
            FieldTy::F32 => "f32",
            FieldTy::I32 => "i32",
            FieldTy::Vec2 => "vec2<f32>",
            FieldTy::Vec4 => "vec4<f32>",
        }
    }
}

#[derive(Clone, Debug)]
struct Field {
    name: String,
    ty: FieldTy,
    offset: usize,
}

/// A loaded node kind.
#[derive(Debug)]
pub struct Kind {
    pub spec: NodeKindSpec,
    pub passes: Vec<PassSpec>,
    pub source: Option<Source>,
    pub maskable: bool,
    /// A script-driven effect (shader file) instead of compute passes.
    pub fx: Option<std::sync::Arc<crate::fx::Effect>>,
    shader: String,
    fields: Vec<Field>,
    uniform_size: usize,
}

/// Fixed fields at the start of every params block.
const BUILTIN_FIELDS: &[(&str, FieldTy)] =
    &[("size", FieldTy::Vec2), ("scale", FieldTy::F32), ("frame", FieldTy::F32)];

impl Kind {
    fn new(mut m: Manifest, shader: &str) -> Result<Self> {
        if m.maskable {
            if m.spec.input(MASK_PORT).is_some() || m.spec.param(MIX_PARAM).is_some() {
                bail!("maskable kinds get \"{MASK_PORT}\" and \"{MIX_PARAM}\" automatically; remove them from the manifest");
            }
            m.spec.inputs.push(PortSpec {
                name: MASK_PORT.into(),
                label: "Mask".into(),
                doc: "Limits the effect to where this input's alpha is opaque.".into(),
                ty: Default::default(),
                variadic: false,
            });
            m.spec.params.push(ParamSpec {
                name: MIX_PARAM.into(),
                label: "Mix".into(),
                ty: ParamType::Float { min: Some(0.0), max: Some(1.0) },
                default: Value::Number(1.0),
                doc: "Blends between the unaffected input (0) and the effect (1).".into(),
            });
        }
        for p in &m.spec.params {
            if BUILTIN_FIELDS.iter().any(|(n, _)| *n == p.name) || source_fields(m.source).iter().any(|(n, _)| *n == p.name) {
                bail!("param {:?} collides with a built-in uniform field; rename it", p.name);
            }
        }
        let mut fields = Vec::new();
        let mut offset: usize = 0;
        let mut push = |name: &str, ty: FieldTy| {
            let (size, align) = ty.size_align();
            offset = offset.next_multiple_of(align);
            fields.push(Field { name: name.to_string(), ty, offset });
            offset += size;
        };
        for (n, t) in BUILTIN_FIELDS {
            push(n, *t);
        }
        for p in &m.spec.params {
            let ty = match p.ty {
                ParamType::Float { .. } => FieldTy::F32,
                ParamType::Int { .. } | ParamType::Bool | ParamType::Enum { .. } => FieldTy::I32,
                ParamType::Color => FieldTy::Vec4,
                ParamType::Point => FieldTy::Vec2,
                ParamType::String | ParamType::File | ParamType::Path => continue,
            };
            push(&p.name, ty);
        }
        for (n, t) in source_fields(m.source) {
            push(n, *t);
        }
        let uniform_size = offset.next_multiple_of(16);
        for (i, pass) in m.passes.iter().enumerate() {
            for input in &pass.inputs {
                let known = m.spec.input(input).is_some()
                    || (input == "media" && m.source.is_some())
                    || input.strip_prefix("pass").and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n < i);
                if !known {
                    bail!("pass {i} reads unknown input {input:?}");
                }
            }
        }
        Ok(Self {
            spec: m.spec,
            passes: m.passes,
            source: m.source,
            maskable: m.maskable,
            fx: None,
            shader: shader.to_string(),
            fields,
            uniform_size,
        })
    }

    /// The input a bypassed, out-of-range or mixed-out node shows: the
    /// first port that is not the mask.
    pub fn main_input(&self) -> Option<&str> {
        self.spec.inputs.iter().map(|p| p.name.as_str()).find(|n| *n != MASK_PORT)
    }

    /// Whether the shader reads the frame time (so results differ per frame
    /// even when no param changes, e.g. animated noise).
    pub fn uses_frame(&self) -> bool {
        match &self.fx {
            Some(e) => e.uses_time(),
            None => self.shader.contains("P.frame"),
        }
    }

    /// A node kind for an effect file: its params and inputs, plus the
    /// generic mask and mix.
    pub fn from_effect(e: std::sync::Arc<crate::fx::Effect>) -> Result<Self> {
        let spec = NodeKindSpec {
            kind: e.kind.clone(),
            label: e.label.clone(),
            category: e.category.clone(),
            doc: if e.doc.is_empty() { format!("Effect from {}.", e.location()) } else { e.doc.clone() },
            inputs: e.inputs.clone(),
            params: e.params.clone(),
            output: Default::default(),
        };
        let mut kind = Kind::new(Manifest { spec, passes: Vec::new(), source: None, maskable: true }, "")?;
        kind.fx = Some(e);
        Ok(kind)
    }

    pub fn uniform_size(&self) -> usize {
        self.uniform_size
    }

    /// Every texture any pass reads, in binding order (binding 3 onward).
    /// Each pass binds all of them; ones it does not read get a dummy.
    pub fn texture_slots(&self) -> Vec<String> {
        let mut slots: Vec<String> = Vec::new();
        for p in &self.passes {
            for i in &p.inputs {
                if !slots.contains(i) {
                    slots.push(i.clone());
                }
            }
        }
        slots
    }

    /// Full WGSL module: generated header + the kind's shader. One module
    /// serves every pass (each pass is an entry point).
    pub fn wgsl(&self, precision: Precision) -> String {
        let fmt = match precision {
            Precision::F16 => "rgba16float",
            Precision::F32 => "rgba32float",
        };
        let mut s = String::from("struct Params {\n");
        for f in &self.fields {
            writeln!(s, "    {}: {},", f.name, f.ty.wgsl()).unwrap();
        }
        s.push_str("};\n");
        writeln!(s, "@group(0) @binding(0) var out_tex: texture_storage_2d<{fmt}, write>;").unwrap();
        s.push_str("@group(0) @binding(1) var<uniform> P: Params;\n");
        s.push_str("@group(0) @binding(2) var samp: sampler;\n");
        let slots = self.texture_slots();
        for (i, input) in slots.iter().enumerate() {
            writeln!(s, "@group(0) @binding({}) var in_{input}: texture_2d<f32>;", 3 + i).unwrap();
        }
        if self.uses_segments() {
            writeln!(s, "@group(0) @binding({}) var<storage, read> SEG: array<vec4<f32>>;", 3 + slots.len()).unwrap();
        }
        s.push_str(crate::color::wgsl_library());
        s.push_str(HELPERS);
        s.push_str(&self.shader);
        s
    }

    pub fn uses_segments(&self) -> bool {
        self.source.is_some_and(Source::uses_segments)
    }

    /// Packs the params uniform for resolved values.
    pub fn pack(&self, size: [f32; 2], scale: f32, frame: f32, values: &BTreeMap<String, Value>, extra: &[(&str, Extra)]) -> Vec<u8> {
        let mut buf = vec![0u8; self.uniform_size];
        let put = |buf: &mut Vec<u8>, off: usize, xs: &[f32]| {
            for (i, x) in xs.iter().enumerate() {
                buf[off + i * 4..off + i * 4 + 4].copy_from_slice(&x.to_le_bytes());
            }
        };
        for f in &self.fields {
            match f.name.as_str() {
                "size" => put(&mut buf, f.offset, &size),
                "scale" => put(&mut buf, f.offset, &[scale]),
                "frame" => put(&mut buf, f.offset, &[frame]),
                name => {
                    if let Some((_, v)) = extra.iter().find(|(n, _)| *n == name) {
                        match (f.ty, v) {
                            (FieldTy::I32, Extra::Num(x)) => {
                                buf[f.offset..f.offset + 4].copy_from_slice(&(*x as i32).to_le_bytes())
                            }
                            (_, Extra::Num(x)) => put(&mut buf, f.offset, &[*x as f32]),
                            (_, Extra::Vec2(p)) => put(&mut buf, f.offset, p),
                        }
                        continue;
                    }
                    let spec = self.spec.param(name).expect("fields come from params");
                    let v = values.get(name).unwrap_or(&spec.default);
                    match (f.ty, &spec.ty) {
                        (FieldTy::F32, _) => put(&mut buf, f.offset, &[v.as_f64().unwrap_or(0.0) as f32]),
                        (FieldTy::I32, ParamType::Enum { options }) => {
                            let idx = v.as_str().and_then(|s| options.iter().position(|o| o == s)).unwrap_or(0) as i32;
                            buf[f.offset..f.offset + 4].copy_from_slice(&idx.to_le_bytes());
                        }
                        (FieldTy::I32, _) => {
                            let n = v.as_f64().unwrap_or(0.0) as i32;
                            buf[f.offset..f.offset + 4].copy_from_slice(&n.to_le_bytes());
                        }
                        (FieldTy::Vec2, _) => {
                            let p = v.as_vec2().unwrap_or_default();
                            put(&mut buf, f.offset, &[p[0] as f32, p[1] as f32]);
                        }
                        (FieldTy::Vec4, _) => {
                            let c = v.as_vec4().unwrap_or_default();
                            put(&mut buf, f.offset, &c.map(|x| x as f32));
                        }
                    }
                }
            }
        }
        buf
    }
}

const HELPERS: &str = r#"
fn in_bounds(id: vec3<u32>) -> bool { return f32(id.x) < P.size.x && f32(id.y) < P.size.y; }
fn uv_of(id: vec3<u32>) -> vec2<f32> { return (vec2<f32>(id.xy) + 0.5) / P.size; }
fn store(id: vec3<u32>, c: vec4<f32>) { textureStore(out_tex, vec2<i32>(id.xy), c); }
fn premul(c: vec4<f32>) -> vec4<f32> { return vec4<f32>(c.rgb * c.a, c.a); }
fn unpremul(c: vec4<f32>) -> vec4<f32> { return select(vec4<f32>(c.rgb / c.a, c.a), vec4<f32>(0.0), c.a <= 0.0); }
// Pixel center in project pixels (independent of preview scale).
fn proj_px(id: vec3<u32>) -> vec2<f32> { return (vec2<f32>(id.xy) + 0.5) / P.scale; }
// Separable gaussian along `dir` ((1,0) or (0,1)), sigma in output pixels.
// Pairs taps through bilinear filtering; very large sigmas widen the stride
// (at most ~48 samples per side) so the cost stays bounded.
fn gaussian(src: texture_2d<f32>, uv: vec2<f32>, dir: vec2<f32>, sigma: f32) -> vec4<f32> {
    if (sigma < 0.3) { return textureSampleLevel(src, samp, uv, 0.0); }
    let texel = dir / P.size;
    let n = i32(ceil(sigma * 3.0));
    let stride = max(1, n / 48);
    var sum = textureSampleLevel(src, samp, uv, 0.0);
    var wsum = 1.0;
    var i = 1;
    loop {
        if (i > n) { break; }
        let j = i + stride;
        let w0 = exp(-f32(i * i) / (2.0 * sigma * sigma));
        let w1 = exp(-f32(j * j) / (2.0 * sigma * sigma));
        let w = w0 + w1;
        let off = (f32(i) * w0 + f32(j) * w1) / w;
        sum += (textureSampleLevel(src, samp, uv + texel * off, 0.0)
              + textureSampleLevel(src, samp, uv - texel * off, 0.0)) * w;
        wsum += 2.0 * w;
        i += 2 * stride;
    }
    return sum / wsum;
}
"#;

/// All kinds embedded in this build, by kind name.
pub fn load_kinds() -> Result<BTreeMap<String, Kind>> {
    let mut kinds = BTreeMap::new();
    for (folder, manifest, shader) in EMBEDDED_NODES {
        let m: Manifest = serde_json::from_str(manifest).with_context(|| format!("nodes/{folder}/manifest.json"))?;
        if m.spec.kind != *folder {
            bail!("nodes/{folder}: manifest kind {:?} must match its folder name", m.spec.kind);
        }
        for p in &m.spec.params {
            p.ty.check(&p.default).map_err(|e| anyhow::anyhow!("nodes/{folder}: default for {:?} {e}", p.name))?;
            let reserved = BUILTIN_FIELDS.iter().map(|(n, _)| *n).chain(source_fields(m.source).iter().map(|(n, _)| *n));
            if reserved.clone().any(|n| n == p.name) {
                bail!("nodes/{folder}: param name {:?} is reserved by the generated header", p.name);
            }
        }
        let kind = Kind::new(m, shader).with_context(|| format!("nodes/{folder}"))?;
        kinds.insert(folder.to_string(), kind);
    }
    // Effect files (built-in, user library, project) as `fx.*` kinds. A
    // file that fails here is skipped; the registry reports why.
    for e in crate::fx::registry().effects() {
        match Kind::from_effect(e.clone()) {
            Ok(k) => {
                kinds.insert(e.kind.clone(), k);
            }
            Err(err) => log::warn!("effect {} skipped: {err:#}", e.location()),
        }
    }
    Ok(kinds)
}

/// The core catalog (specs only) for a set of kinds.
pub fn catalog_of(kinds: &BTreeMap<String, Kind>) -> Catalog {
    Catalog::new(kinds.values().map(|k| k.spec.clone()))
}
