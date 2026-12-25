//! Node kinds: manifest parsing, generated WGSL headers and uniform packing.
//!
//! A shader only writes its entry points. The host prepends a header that
//! declares `P` (the params uniform, one field per numeric param in manifest
//! order), `out_tex`, `samp`, one `in_<name>` texture per pass input, and a
//! few helpers (`in_bounds`, `uv_of`, `store`, `premul`).

use std::collections::BTreeMap;
use std::fmt::Write;

use anyhow::{Context, Result, bail};
use kompy_core::{Catalog, NodeKindSpec, ParamType, Precision, Value};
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
}

/// Extra uniform fields the host fills for a `source` kind.
fn source_fields(source: Option<Source>) -> &'static [(&'static str, FieldTy)] {
    match source {
        Some(Source::Image | Source::Sequence) => &[("media_is_linear", FieldTy::I32)],
        // Texture pixel that lands on `position` (text alignment anchor).
        Some(Source::Text) => &[("anchor", FieldTy::Vec2)],
        Some(Source::Svg) => &[],
        Some(Source::Shape) => &[("seg_count", FieldTy::I32)],
        Some(Source::Mask) => &[("chain", FieldTy::I32)],
        Some(Source::BezierMask) => &[("seg_count", FieldTy::I32), ("chain", FieldTy::I32)],
        // 0 = sRGB, 1 = BT.709, 2 = linear (resolved from the colorspace param).
        Some(Source::Video) => &[("media_transfer", FieldTy::I32)],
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
    shader: String,
    fields: Vec<Field>,
    uniform_size: usize,
}

/// Fixed fields at the start of every params block.
const BUILTIN_FIELDS: &[(&str, FieldTy)] =
    &[("size", FieldTy::Vec2), ("scale", FieldTy::F32), ("frame", FieldTy::F32)];

impl Kind {
    fn new(m: Manifest, shader: &str) -> Result<Self> {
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
        Ok(Self { spec: m.spec, passes: m.passes, source: m.source, shader: shader.to_string(), fields, uniform_size })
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
    Ok(kinds)
}

/// The core catalog (specs only) for a set of kinds.
pub fn catalog_of(kinds: &BTreeMap<String, Kind>) -> Catalog {
    Catalog::new(kinds.values().map(|k| k.spec.clone()))
}
