//! Script-driven effects: shader files (GLSL in the ShaderToy/WebGL style,
//! or WGSL) that become node kinds named `fx.<file-stem>`.
//!
//! A file starts with comment lines that describe the node:
//!
//! ```text
//! // @kompy name="Chromatic Wave" category="Stylize" inputs=1 color=display
//! // @param float amount = 0.02 [0, 0.1] "Strength of the split"
//! // @param color tint = [1, 0.8, 0.6, 1]
//! ```
//!
//! then the shader: GLSL with `void mainImage(out vec4 fragColor, in vec2
//! fragCoord)`, or WGSL with `fn main_image(frag_coord: vec2<f32>) ->
//! vec4<f32>`. See docs/effects.md for the full format.
//!
//! Effects come from three places, later ones replacing earlier ones with
//! the same stem: built-in examples (embedded), the user library
//! (`~/Library/Application Support/kompy/effects/`) and the project's
//! `effects/` folder. [`registry`] holds them; renderers and catalogs read
//! it, and pick up changes by its generation number.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::SystemTime;

use kompy_core::{ParamSpec, ParamType, PortSpec, Value};

/// Built-in example effects, embedded at build time.
static BUILT_IN: &[(&str, &str)] = &[
    ("chromatic_aberration", include_str!("../effects/chromatic_aberration.glsl")),
    ("wave_distort", include_str!("../effects/wave_distort.glsl")),
    ("pixelate", include_str!("../effects/pixelate.glsl")),
    ("film_grain", include_str!("../effects/film_grain.glsl")),
    ("glitch", include_str!("../effects/glitch.glsl")),
    ("kaleidoscope", include_str!("../effects/kaleidoscope.glsl")),
    ("crt", include_str!("../effects/crt.glsl")),
    ("light_rays", include_str!("../effects/light_rays.glsl")),
    ("gradient_noise", include_str!("../effects/gradient_noise.glsl")),
    ("plasma", include_str!("../effects/plasma.glsl")),
    ("sparkles", include_str!("../effects/sparkles.glsl")),
    ("ripple_wgsl", include_str!("../effects/ripple_wgsl.wgsl")),
];

/// Where an effect file lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    BuiltIn,
    Library,
    Project,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Glsl,
    Wgsl,
}

/// Which color space the shader works in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMode {
    /// Straight-alpha sRGB in and out, like a web canvas (the default).
    Display,
    /// Kompy's working space (linear ACEScg), premultiplied alpha.
    Linear,
}

/// An error in an effect file, at a line of that file (1-based; 0 when it
/// is not tied to a line).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct FxError {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for FxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line > 0 { write!(f, "line {}: {}", self.line, self.message) } else { write!(f, "{}", self.message) }
    }
}

/// One parsed effect file.
#[derive(Clone, Debug)]
pub struct Effect {
    /// Node kind: `fx.<stem>`.
    pub kind: String,
    pub stem: String,
    pub label: String,
    pub category: String,
    pub doc: String,
    pub origin: Origin,
    pub path: Option<PathBuf>,
    pub lang: Lang,
    pub color: ColorMode,
    /// Image inputs, bound to iChannel0.. in order.
    pub inputs: Vec<PortSpec>,
    pub params: Vec<ParamSpec>,
    /// The whole file.
    pub source: String,
    /// Hash of the source, for pipeline caching and render signatures.
    pub hash: u64,
}

impl Effect {
    /// Whether the picture can change from frame to frame on its own.
    pub fn uses_time(&self) -> bool {
        ["iTime", "iFrame", "iTimeDelta", "uProgress", "iDate"].iter().any(|w| self.source.contains(w))
    }

    /// Where it came from, for messages: "project effects/glow.glsl".
    pub fn location(&self) -> String {
        match (&self.path, self.origin) {
            (Some(p), Origin::Project) => format!("project effects/{}", p.file_name().map(|f| f.to_string_lossy()).unwrap_or_default()),
            (Some(p), _) => p.display().to_string(),
            (None, _) => format!("built-in {}", self.stem),
        }
    }
}

/// File-name stems that are valid kind suffixes.
pub fn valid_stem(stem: &str) -> bool {
    !stem.is_empty() && stem.len() <= 48 && stem.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Turns any name into a valid stem ("Chromatic Wave" -> "chromatic_wave").
pub fn stem_from_name(name: &str) -> String {
    let mut s = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('_') {
            s.push('_');
        }
    }
    let s = s.trim_matches('_').to_string();
    if s.is_empty() { "effect".into() } else { s.chars().take(48).collect() }
}

// ---- header parsing --------------------------------------------------------

/// Splits a header line into words, keeping quoted strings and [lists] whole.
fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quote, mut depth) = (false, 0);
    for c in s.chars() {
        match c {
            '"' => {
                quote = !quote;
                cur.push(c);
            }
            '[' if !quote => {
                depth += 1;
                cur.push(c);
            }
            ']' if !quote => {
                depth -= 1;
                cur.push(c);
            }
            c if c.is_whitespace() && !quote && depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches('"').to_string()
}

fn parse_list(s: &str) -> Result<Vec<String>, String> {
    let inner = s.trim().strip_prefix('[').and_then(|x| x.strip_suffix(']')).ok_or_else(|| format!("expected a [list], got {s:?}"))?;
    Ok(inner.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
}

fn parse_nums(s: &str, n: usize) -> Result<Vec<f64>, String> {
    let v: Result<Vec<f64>, _> = parse_list(s)?.iter().map(|x| x.parse::<f64>()).collect();
    let v = v.map_err(|_| format!("expected {n} numbers in {s:?}"))?;
    if v.len() != n {
        return Err(format!("expected {n} numbers in {s:?}, got {}", v.len()));
    }
    Ok(v)
}

/// Names a shader can not use for params (they are built-in uniforms).
const RESERVED: &[&str] = &[
    "iResolution", "iTime", "iTimeDelta", "iFrame", "iFrameRate", "iMouse", "iDate", "iChannelTime", "iChannelResolution",
    "iChannel0", "iChannel1", "iChannel2", "iChannel3", "iSampler", "uProgress", "uFrameRate", "size", "scale", "frame", "mix",
    "mask", "main", "mainImage", "main_image",
];

fn valid_ident(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_') && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

/// Parses `@param <type> <name> = <default> [range or options] "doc"`.
fn parse_param(rest: &str) -> Result<ParamSpec, String> {
    let t = tokens(rest);
    if t.len() < 4 || t[2] != "=" {
        return Err("write @param <type> <name> = <default> [min, max] \"doc\", e.g. @param float amount = 0.5 [0, 1]".into());
    }
    let (ty, name, default) = (t[0].as_str(), t[1].clone(), t[3].as_str());
    if !valid_ident(&name) {
        return Err(format!("param name {name:?} must be an identifier (letters, digits, _)"));
    }
    if RESERVED.contains(&name.as_str()) {
        return Err(format!("param name {name:?} is reserved by the effect system; pick another"));
    }
    let mut extra = t[4..].iter();
    let mut range: Option<String> = None;
    let mut doc = String::new();
    for x in extra.by_ref() {
        if x.starts_with('[') {
            range = Some(x.clone());
        } else if x.starts_with('"') {
            doc = unquote(x);
        } else {
            return Err(format!("unexpected {x:?} after the default of {name}"));
        }
    }
    let minmax = |r: &Option<String>| -> Result<(Option<f64>, Option<f64>), String> {
        match r {
            None => Ok((None, None)),
            Some(r) => {
                let v = parse_nums(r, 2)?;
                Ok((Some(v[0]), Some(v[1])))
            }
        }
    };
    let num = |s: &str| s.parse::<f64>().map_err(|_| format!("default {s:?} of {name} is not a number"));
    let (ty, default) = match ty {
        "float" => {
            let (min, max) = minmax(&range)?;
            (ParamType::Float { min, max }, Value::Number(num(default)?))
        }
        "int" => {
            let (min, max) = minmax(&range)?;
            (ParamType::Int { min, max }, Value::Number(num(default)?.round()))
        }
        "bool" => (
            ParamType::Bool,
            Value::Bool(match default {
                "true" => true,
                "false" => false,
                o => return Err(format!("default {o:?} of {name} must be true or false")),
            }),
        ),
        "color" => {
            let v = parse_nums(default, 4).or_else(|_| parse_nums(default, 3).map(|mut v| {
                v.push(1.0);
                v
            }))?;
            (ParamType::Color, Value::Vec4([v[0], v[1], v[2], v[3]]))
        }
        "point" => {
            let v = parse_nums(default, 2)?;
            (ParamType::Point, Value::Vec2([v[0], v[1]]))
        }
        "enum" => {
            let options = parse_list(range.as_deref().ok_or_else(|| format!("enum {name} needs its options, e.g. [wave, ripple]"))?)?;
            if options.iter().any(|o| !valid_ident(o)) {
                return Err(format!("enum options of {name} must be identifiers"));
            }
            if !options.iter().any(|o| o == default) {
                return Err(format!("default {default:?} of {name} is not one of {}", options.join(", ")));
            }
            (ParamType::Enum { options }, Value::String(default.to_string()))
        }
        o => return Err(format!("unknown param type {o:?}; use float, int, bool, color, point or enum")),
    };
    ty.check(&default).map_err(|e| format!("default of {name} {e}"))?;
    let label = name.replace('_', " ");
    let label = label[..1].to_uppercase() + &label[1..];
    Ok(ParamSpec { name, label, ty, default, doc })
}

/// Parses an effect file. `stem` is its file name without extension.
pub fn parse(stem: &str, source: &str, origin: Origin, path: Option<PathBuf>, lang: Lang) -> Result<Effect, Vec<FxError>> {
    let mut errors = Vec::new();
    if !valid_stem(stem) {
        errors.push(FxError { line: 0, message: format!("file name {stem:?} must be lowercase letters, digits and _ (it becomes the node kind fx.{stem})") });
    }
    let mut label = stem.replace('_', " ");
    let mut category = "Effects".to_string();
    let mut doc = String::new();
    let mut n_inputs: Option<usize> = None;
    let mut named_inputs: Vec<PortSpec> = Vec::new();
    let mut color = ColorMode::Display;
    let mut params: Vec<ParamSpec> = Vec::new();
    let mut seen_kompy = false;
    for (i, line) in source.lines().enumerate() {
        let lineno = i + 1;
        let Some(c) = line.trim().strip_prefix("//") else { continue };
        let c = c.trim();
        if let Some(rest) = c.strip_prefix("@kompy") {
            seen_kompy = true;
            for kv in tokens(rest) {
                let Some((k, v)) = kv.split_once('=') else {
                    errors.push(FxError { line: lineno, message: format!("expected key=value in @kompy, got {kv:?}") });
                    continue;
                };
                match k {
                    "name" => label = unquote(v),
                    "category" => category = unquote(v),
                    "inputs" => match v.parse::<usize>() {
                        Ok(n) if n <= 4 => n_inputs = Some(n),
                        _ => errors.push(FxError { line: lineno, message: format!("inputs must be 0 to 4, got {v:?}") }),
                    },
                    "color" => match unquote(v).as_str() {
                        "display" => color = ColorMode::Display,
                        "linear" => color = ColorMode::Linear,
                        o => errors.push(FxError { line: lineno, message: format!("color must be display or linear, got {o:?}") }),
                    },
                    o => errors.push(FxError { line: lineno, message: format!("unknown @kompy key {o:?}; use name, category, inputs or color") }),
                }
            }
        } else if let Some(rest) = c.strip_prefix("@param") {
            match parse_param(rest) {
                Ok(p) if params.iter().any(|q| q.name == p.name) => {
                    errors.push(FxError { line: lineno, message: format!("param {} is declared twice", p.name) })
                }
                Ok(p) => params.push(p),
                Err(e) => errors.push(FxError { line: lineno, message: e }),
            }
        } else if let Some(rest) = c.strip_prefix("@input") {
            let t = tokens(rest);
            match t.first() {
                Some(name) if valid_ident(name) && name != "mask" => named_inputs.push(PortSpec {
                    name: name.clone(),
                    label: t.get(1).map(|l| unquote(l)).unwrap_or_else(|| name.clone()),
                    doc: String::new(),
                    ty: Default::default(),
                    variadic: false,
                }),
                _ => errors.push(FxError { line: lineno, message: "write @input <name> \"Label\"".into() }),
            }
        } else if let Some(rest) = c.strip_prefix("@doc") {
            if !doc.is_empty() {
                doc.push(' ');
            }
            doc.push_str(rest.trim());
        }
    }
    if !seen_kompy {
        errors.push(FxError { line: 1, message: "missing the header line, e.g. // @kompy name=\"My Effect\" inputs=1".into() });
    }
    let n = n_inputs.unwrap_or(named_inputs.len());
    if named_inputs.len() > n {
        errors.push(FxError { line: 0, message: format!("{} @input lines but inputs={n}", named_inputs.len()) });
    }
    let mut inputs = named_inputs;
    let defaults = ["source", "input1", "input2", "input3"];
    while inputs.len() < n {
        let name = defaults[inputs.len()].to_string();
        let label = if name == "source" { "Source".to_string() } else { format!("Input {}", inputs.len()) };
        inputs.push(PortSpec { name, label, doc: String::new(), ty: Default::default(), variadic: false });
    }
    match lang {
        Lang::Glsl if !source.contains("mainImage") => {
            errors.push(FxError { line: 0, message: "GLSL effects define void mainImage(out vec4 fragColor, in vec2 fragCoord)".into() })
        }
        Lang::Wgsl if !source.contains("fn main_image") => errors.push(FxError {
            line: 0,
            message: "WGSL effects define fn main_image(frag_coord: vec2<f32>) -> vec4<f32>".into(),
        }),
        _ => {}
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut h = DefaultHasher::new();
    (stem, source, lang == Lang::Wgsl).hash(&mut h);
    Ok(Effect {
        kind: format!("fx.{stem}"),
        stem: stem.to_string(),
        label,
        category,
        doc,
        origin,
        path,
        lang,
        color,
        inputs,
        params,
        source: source.to_string(),
        hash: h.finish(),
    })
}

// ---- shader generation and compilation ------------------------------------

/// Uniform slots (vec4 each) before the params.
pub const PARAM_BASE: usize = 8;

/// The GLSL or WGSL module for an effect, and how many lines precede the
/// user's file in it (to map compiler errors back).
fn wrap(e: &Effect) -> (String, usize) {
    let slots = (PARAM_BASE + e.params.len()).max(PARAM_BASE + 1);
    let mut h = String::new();
    match e.lang {
        Lang::Glsl => {
            h.push_str("#version 450\n");
            h.push_str(&format!("layout(set = 0, binding = 0) uniform KompyUniforms {{ vec4 _k[{slots}]; }};\n"));
            h.push_str("layout(set = 0, binding = 1) uniform sampler _kSampler;\n");
            for i in 0..4 {
                h.push_str(&format!("layout(set = 0, binding = {}) uniform texture2D _kTex{i};\n", 2 + i));
                h.push_str(&format!("#define iChannel{i} sampler2D(_kTex{i}, _kSampler)\n"));
            }
            h.push_str(
                "vec3 iResolution; float iTime; float iTimeDelta; float iFrameRate; int iFrame; vec4 iMouse; vec4 iDate;\n\
                 float iChannelTime[4]; vec3 iChannelResolution[4]; float uProgress; float uFrameRate;\n",
            );
            for p in &e.params {
                match &p.ty {
                    ParamType::Float { .. } => h.push_str(&format!("float {};\n", p.name)),
                    ParamType::Int { .. } => h.push_str(&format!("int {};\n", p.name)),
                    ParamType::Bool => h.push_str(&format!("bool {};\n", p.name)),
                    ParamType::Color => h.push_str(&format!("vec4 {};\n", p.name)),
                    ParamType::Point => h.push_str(&format!("vec2 {};\n", p.name)),
                    ParamType::Enum { options } => {
                        h.push_str(&format!("int {};\n", p.name));
                        for (i, o) in options.iter().enumerate() {
                            h.push_str(&format!("const int {}_{o} = {i};\n", p.name));
                        }
                    }
                    _ => {}
                }
            }
            h.push_str("layout(location = 0) out vec4 _kOut;\n");
        }
        Lang::Wgsl => {
            h.push_str(&format!("struct KompyUniforms {{ k: array<vec4<f32>, {slots}> }};\n"));
            h.push_str("@group(0) @binding(0) var<uniform> _kU: KompyUniforms;\n");
            h.push_str("@group(0) @binding(1) var iSampler: sampler;\n");
            for i in 0..4 {
                h.push_str(&format!("@group(0) @binding({}) var iChannel{i}: texture_2d<f32>;\n", 2 + i));
            }
            h.push_str(
                "var<private> iResolution: vec3<f32>; var<private> iTime: f32; var<private> iTimeDelta: f32;\n\
                 var<private> iFrameRate: f32; var<private> iFrame: i32; var<private> iMouse: vec4<f32>; var<private> iDate: vec4<f32>;\n\
                 var<private> iChannelResolution: array<vec3<f32>, 4>; var<private> uProgress: f32; var<private> uFrameRate: f32;\n",
            );
            for p in &e.params {
                match &p.ty {
                    ParamType::Float { .. } => h.push_str(&format!("var<private> {}: f32;\n", p.name)),
                    ParamType::Int { .. } => h.push_str(&format!("var<private> {}: i32;\n", p.name)),
                    ParamType::Bool => h.push_str(&format!("var<private> {}: bool;\n", p.name)),
                    ParamType::Color => h.push_str(&format!("var<private> {}: vec4<f32>;\n", p.name)),
                    ParamType::Point => h.push_str(&format!("var<private> {}: vec2<f32>;\n", p.name)),
                    ParamType::Enum { options } => {
                        h.push_str(&format!("var<private> {}: i32;\n", p.name));
                        for (i, o) in options.iter().enumerate() {
                            h.push_str(&format!("const {}_{o}: i32 = {i};\n", p.name));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let header_lines = h.lines().count();
    // The user's file, with any #version line blanked (we set our own) so
    // line numbers stay the same.
    let body: String = e
        .source
        .lines()
        .map(|l| if l.trim_start().starts_with("#version") { "" } else { l })
        .collect::<Vec<_>>()
        .join("\n");
    let mut s = h;
    s.push_str(&body);
    s.push('\n');
    let assign_params = |glsl: bool| {
        let mut a = String::new();
        for (i, p) in e.params.iter().enumerate() {
            let slot = PARAM_BASE + i;
            let k = if glsl { format!("_k[{slot}]") } else { format!("_kU.k[{slot}]") };
            let line = match (&p.ty, glsl) {
                (ParamType::Float { .. }, _) => format!("{} = {k}.x;", p.name),
                (ParamType::Int { .. } | ParamType::Enum { .. }, true) => format!("{} = int({k}.x);", p.name),
                (ParamType::Int { .. } | ParamType::Enum { .. }, false) => format!("{} = i32({k}.x);", p.name),
                (ParamType::Bool, _) => format!("{} = {k}.x != 0.0;", p.name),
                (ParamType::Color, _) => format!("{} = {k};", p.name),
                (ParamType::Point, _) => format!("{} = {k}.xy;", p.name),
                _ => continue,
            };
            a.push_str("    ");
            a.push_str(&line);
            a.push('\n');
        }
        a
    };
    let display = e.color == ColorMode::Display;
    match e.lang {
        Lang::Glsl => {
            s.push_str(&format!("vec3 _kLinear(vec3 c) {{ return {} * mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), step(vec3(0.04045), c)); }}\n", crate::color::rec709_to_work_literal("mat3")));
            s.push_str("void main() {\n");
            s.push_str("    iResolution = _k[0].xyz; iTime = _k[0].w; iTimeDelta = _k[1].x; iFrame = int(_k[1].y);\n");
            s.push_str("    uProgress = _k[1].z; uFrameRate = _k[1].w; iFrameRate = _k[1].w; iMouse = _k[2]; iDate = _k[7];\n");
            s.push_str("    for (int i = 0; i < 4; i++) { iChannelResolution[i] = _k[3 + i].xyz; iChannelTime[i] = iTime; }\n");
            s.push_str(&assign_params(true));
            s.push_str("    vec4 col = vec4(0.0);\n");
            s.push_str("    mainImage(col, vec2(gl_FragCoord.x, iResolution.y - gl_FragCoord.y));\n");
            if display {
                s.push_str("    float a = clamp(col.a, 0.0, 1.0);\n");
                s.push_str("    _kOut = vec4(_kLinear(clamp(col.rgb, 0.0, 1.0)) * a, a);\n");
            } else {
                s.push_str("    _kOut = col;\n");
            }
            s.push_str("}\n");
        }
        Lang::Wgsl => {
            s.push_str(&format!("fn _kLinear(c: vec3<f32>) -> vec3<f32> {{ return {} * select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c < vec3<f32>(0.04045)); }}\n", crate::color::rec709_to_work_literal("mat3x3<f32>")));
            s.push_str("@fragment\nfn _kompy_fs(@builtin(position) _kp: vec4<f32>) -> @location(0) vec4<f32> {\n");
            s.push_str("    iResolution = _kU.k[0].xyz; iTime = _kU.k[0].w; iTimeDelta = _kU.k[1].x; iFrame = i32(_kU.k[1].y);\n");
            s.push_str("    uProgress = _kU.k[1].z; uFrameRate = _kU.k[1].w; iFrameRate = _kU.k[1].w; iMouse = _kU.k[2]; iDate = _kU.k[7];\n");
            s.push_str("    for (var i = 0; i < 4; i++) { iChannelResolution[i] = _kU.k[3 + i].xyz; }\n");
            s.push_str(&assign_params(false));
            s.push_str("    let col = main_image(vec2<f32>(_kp.x, iResolution.y - _kp.y));\n");
            if display {
                s.push_str("    let a = clamp(col.a, 0.0, 1.0);\n");
                s.push_str("    return vec4<f32>(_kLinear(clamp(col.rgb, vec3<f32>(0.0), vec3<f32>(1.0))) * a, a);\n");
            } else {
                s.push_str("    return col;\n");
            }
            s.push_str("}\n");
        }
    }
    (s, header_lines)
}

/// The entry point name of the generated fragment stage.
pub fn entry_point(e: &Effect) -> &'static str {
    match e.lang {
        Lang::Glsl => "main",
        Lang::Wgsl => "_kompy_fs",
    }
}

fn map_line(raw: usize, header: usize, file_lines: usize) -> usize {
    if raw > header && raw <= header + file_lines { raw - header } else { 0 }
}

fn first_line(msg: &str) -> String {
    msg.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(msg).to_string()
}

/// Compiles an effect to a validated naga module. Errors carry the line in
/// the effect file.
pub fn compile(e: &Effect) -> Result<naga::Module, Vec<FxError>> {
    let (src, header) = wrap(e);
    let file_lines = e.source.lines().count();
    let module = match e.lang {
        Lang::Glsl => {
            let mut fe = naga::front::glsl::Frontend::default();
            fe.parse(&naga::front::glsl::Options::from(naga::ShaderStage::Fragment), &src).map_err(|errs| {
                errs.errors
                    .iter()
                    .map(|er| FxError {
                        line: er.location(&src).map_or(0, |l| map_line(l.line_number as usize, header, file_lines)),
                        message: er.kind.to_string(),
                    })
                    .collect::<Vec<_>>()
            })?
        }
        Lang::Wgsl => naga::front::wgsl::parse_str(&src).map_err(|er| {
            vec![FxError {
                line: er.location(&src).map_or(0, |l| map_line(l.line_number as usize, header, file_lines)),
                message: first_line(&er.emit_to_string(&src)).trim_start_matches("error: ").to_string(),
            }]
        })?,
    };
    let mut v = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty());
    v.validate(&module).map_err(|er| {
        let line = er.location(&src).map_or(0, |l| map_line(l.line_number as usize, header, file_lines));
        let mut message = er.as_inner().to_string();
        let mut source: Option<&dyn std::error::Error> = std::error::Error::source(er.as_inner());
        while let Some(s) = source {
            message.push_str(": ");
            message.push_str(&s.to_string());
            source = s.source();
        }
        vec![FxError { line, message }]
    })?;
    Ok(module)
}

/// A working-space color param as the sRGB value a display-mode shader expects.
fn display_color(c: [f64; 4]) -> [f32; 4] {
    use kompy_core::color::{Gamut, Transfer, apply};
    let rgb = apply(Gamut::Rec709.from_working(), [c[0], c[1], c[2]]).map(|v| Transfer::Srgb.encode(v).unwrap_or(0.0) as f32);
    [rgb[0], rgb[1], rgb[2], c[3] as f32]
}

/// Timing of one evaluation.
pub struct FxTime {
    /// Seconds since the node's start (its time range start, else 0).
    pub seconds: f64,
    pub frame: f64,
    pub progress: f64,
    pub fps: f64,
}

/// The uniform block: built-in values, then one vec4 per param.
pub fn pack(e: &Effect, size: [f32; 2], scale: f32, time: &FxTime, channels: &[Option<[f32; 2]>; 4], values: &std::collections::BTreeMap<String, Value>) -> Vec<[f32; 4]> {
    let mut k = vec![[0.0f32; 4]; (PARAM_BASE + e.params.len()).max(PARAM_BASE + 1)];
    k[0] = [size[0], size[1], 1.0, time.seconds as f32];
    k[1] = [(1.0 / time.fps.max(1e-6)) as f32, time.frame.floor() as f32, time.progress as f32, time.fps as f32];
    for (i, c) in channels.iter().enumerate() {
        if let Some(r) = c {
            k[3 + i] = [r[0], r[1], 1.0, 0.0];
        }
    }
    // Deterministic date: renders must not depend on the wall clock.
    k[7] = [2026.0, 0.0, 1.0, time.seconds as f32];
    for (i, p) in e.params.iter().enumerate() {
        let v = values.get(&p.name).unwrap_or(&p.default);
        k[PARAM_BASE + i] = match (&p.ty, v) {
            (ParamType::Enum { options }, Value::String(s)) => [options.iter().position(|o| o == s).unwrap_or(0) as f32, 0.0, 0.0, 0.0],
            (ParamType::Color, Value::Vec4(c)) => match e.color {
                ColorMode::Display => display_color(*c),
                ColorMode::Linear => [c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32],
            },
            // Points are project pixels from the frame centre (y down); the
            // shader gets fragCoord pixels (origin bottom-left, y up).
            (ParamType::Point, Value::Vec2(p)) => {
                [size[0] * 0.5 + p[0] as f32 * scale, size[1] * 0.5 - p[1] as f32 * scale, 0.0, 0.0]
            }
            (_, Value::Bool(b)) => [*b as i32 as f32, 0.0, 0.0, 0.0],
            (_, v) => [v.as_f64().unwrap_or(0.0) as f32, 0.0, 0.0, 0.0],
        };
    }
    k
}

// ---- registry ---------------------------------------------------------------

/// A file that failed to load (bad header or unreadable).
#[derive(Clone, Debug, serde::Serialize)]
pub struct LoadError {
    pub file: String,
    pub errors: Vec<FxError>,
}

#[derive(Default)]
struct State {
    project_dir: Option<PathBuf>,
    effects: Vec<Arc<Effect>>,
    errors: Vec<LoadError>,
    generation: u64,
    /// Files seen at the last scan, with modification times.
    stamp: Vec<(PathBuf, Option<SystemTime>)>,
}

/// All effects available to this process.
pub struct Registry {
    state: RwLock<State>,
}

/// The process-wide registry (built-ins loaded on first use).
pub fn registry() -> &'static Registry {
    static R: OnceLock<Registry> = OnceLock::new();
    R.get_or_init(|| {
        let r = Registry { state: RwLock::new(State::default()) };
        r.reload();
        r
    })
}

/// The user's effect library folder.
pub fn library_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("KOMPY_EFFECTS_LIBRARY") {
        return Some(PathBuf::from(d));
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/kompy/effects"))
}

/// A project's effects folder.
pub fn project_effects_dir(project_dir: &Path) -> PathBuf {
    project_dir.join("effects")
}

fn effect_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("glsl" | "frag" | "wgsl")))
        .collect();
    v.sort();
    v
}

fn lang_of(path: &Path) -> Lang {
    if path.extension().and_then(|e| e.to_str()) == Some("wgsl") { Lang::Wgsl } else { Lang::Glsl }
}

impl Registry {
    /// Sets the project whose `effects/` folder to load, and reloads.
    pub fn set_project_dir(&self, dir: Option<&Path>) {
        self.state.write().unwrap().project_dir = dir.map(Path::to_path_buf);
        self.reload();
    }

    pub fn project_dir(&self) -> Option<PathBuf> {
        self.state.read().unwrap().project_dir.clone()
    }

    /// Bumped on every reload that changed anything.
    pub fn generation(&self) -> u64 {
        self.state.read().unwrap().generation
    }

    pub fn effects(&self) -> Vec<Arc<Effect>> {
        self.state.read().unwrap().effects.clone()
    }

    pub fn get(&self, kind: &str) -> Option<Arc<Effect>> {
        self.state.read().unwrap().effects.iter().find(|e| e.kind == kind).cloned()
    }

    pub fn errors(&self) -> Vec<LoadError> {
        self.state.read().unwrap().errors.clone()
    }

    fn dirs(&self) -> Vec<(Origin, PathBuf)> {
        let st = self.state.read().unwrap();
        let mut v = Vec::new();
        if let Some(l) = library_dir() {
            v.push((Origin::Library, l));
        }
        if let Some(p) = &st.project_dir {
            v.push((Origin::Project, project_effects_dir(p)));
        }
        v
    }

    fn scan(&self) -> Vec<(PathBuf, Option<SystemTime>)> {
        self.dirs()
            .iter()
            .flat_map(|(_, d)| effect_files(d))
            .map(|p| {
                let m = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
                (p, m)
            })
            .collect()
    }

    /// Re-reads every effect file. Returns true if anything changed.
    pub fn reload(&self) -> bool {
        let mut effects: Vec<Arc<Effect>> = Vec::new();
        let mut errors = Vec::new();
        let put = |e: Effect, effects: &mut Vec<Arc<Effect>>| {
            effects.retain(|x| x.stem != e.stem);
            effects.push(Arc::new(e));
        };
        for (stem, src) in BUILT_IN {
            let lang = if src.contains("fn main_image") { Lang::Wgsl } else { Lang::Glsl };
            match parse(stem, src, Origin::BuiltIn, None, lang) {
                Ok(e) => put(e, &mut effects),
                Err(errs) => errors.push(LoadError { file: format!("built-in {stem}"), errors: errs }),
            }
        }
        for (origin, dir) in self.dirs() {
            for path in effect_files(&dir) {
                let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let file = path.display().to_string();
                match std::fs::read_to_string(&path) {
                    Ok(src) => match parse(&stem, &src, origin, Some(path.clone()), lang_of(&path)) {
                        Ok(e) => put(e, &mut effects),
                        Err(errs) => errors.push(LoadError { file, errors: errs }),
                    },
                    Err(e) => errors.push(LoadError { file, errors: vec![FxError { line: 0, message: e.to_string() }] }),
                }
            }
        }
        effects.sort_by(|a, b| a.kind.cmp(&b.kind));
        let stamp = self.scan();
        let mut st = self.state.write().unwrap();
        let changed = st.effects.len() != effects.len()
            || st.effects.iter().zip(&effects).any(|(a, b)| a.hash != b.hash || a.origin != b.origin)
            || st.errors.len() != errors.len();
        st.effects = effects;
        st.errors = errors;
        st.stamp = stamp;
        if changed || st.generation == 0 {
            st.generation += 1;
        }
        changed
    }

    /// Cheap check of the effect folders' files and modification times;
    /// reloads when something changed. Returns true if effects changed.
    pub fn poll(&self) -> bool {
        let now = self.scan();
        if now == self.state.read().unwrap().stamp {
            return false;
        }
        self.reload()
    }

    /// Writes an effect file (atomically) into the project's or the user's
    /// library folder, reloads, and returns the compile errors (empty when
    /// it compiles).
    pub fn write(&self, stem: &str, code: &str, scope: Origin) -> Result<(PathBuf, Vec<FxError>), String> {
        if !valid_stem(stem) {
            return Err(format!("effect name {stem:?} must be lowercase letters, digits and _ (it becomes fx.{stem})"));
        }
        let lang = if code.contains("fn main_image") { Lang::Wgsl } else { Lang::Glsl };
        let dir = match scope {
            Origin::Project => project_effects_dir(&self.project_dir().ok_or("the project has no folder yet; save it first")?),
            Origin::Library => library_dir().ok_or("no user library folder (HOME is not set)")?,
            Origin::BuiltIn => return Err("built-in effects can not be changed; save a copy to the project or library".into()),
        };
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let ext = if lang == Lang::Wgsl { "wgsl" } else { "glsl" };
        // A stem lives in one file per folder: drop other extensions.
        for other in ["glsl", "frag", "wgsl"] {
            if other != ext {
                let _ = std::fs::remove_file(dir.join(format!("{stem}.{other}")));
            }
        }
        let path = dir.join(format!("{stem}.{ext}"));
        kompy_core::file::write_atomic(&path, code.as_bytes()).map_err(|e| e.to_string())?;
        self.reload();
        let errors = match parse(stem, code, scope, Some(path.clone()), lang) {
            Err(errs) => errs,
            Ok(e) => compile(&e).err().unwrap_or_default(),
        };
        Ok((path, errors))
    }
}

/// Starting point for a new effect.
pub fn template(name: &str) -> String {
    format!(
        "// @kompy name=\"{name}\" category=\"Effects\" inputs=1 color=display\n\
         // @param float amount = 0.5 [0, 1] \"How strong the effect is\"\n\
         // @param color tint = [1, 1, 1, 1]\n\
         // @doc Describe what the effect does.\n\
         \n\
         void mainImage(out vec4 fragColor, in vec2 fragCoord) {{\n\
         \x20   vec2 uv = fragCoord / iResolution.xy;\n\
         \x20   vec4 src = texture(iChannel0, uv);\n\
         \x20   // iTime animates; uProgress runs 0..1 over the node's time range.\n\
         \x20   float pulse = 0.5 + 0.5 * sin(iTime * 3.0);\n\
         \x20   vec3 col = mix(src.rgb, src.rgb * tint.rgb, amount * pulse);\n\
         \x20   fragColor = vec4(col, src.a);\n\
         }}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glsl(src: &str) -> Effect {
        parse("t", src, Origin::Project, None, Lang::Glsl).unwrap()
    }

    #[test]
    fn header_maps_to_params_and_inputs() {
        let e = glsl(
            "// @kompy name=\"Chromatic Wave\" category=\"Stylize\" inputs=2 color=linear\n\
             // @param float amount = 0.02 [0, 0.1] \"Strength\"\n\
             // @param color tint = [1, 0.8, 0.6, 1]\n\
             // @param point center = [0, 0]\n\
             // @param int steps = 8 [1, 64]\n\
             // @param bool invert = false\n\
             // @param enum mode = wave [wave, ripple, twist]\n\
             void mainImage(out vec4 c, in vec2 p) { c = vec4(0.0); }\n",
        );
        assert_eq!(e.label, "Chromatic Wave");
        assert_eq!(e.category, "Stylize");
        assert_eq!(e.color, ColorMode::Linear);
        assert_eq!(e.inputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["source", "input1"]);
        assert_eq!(e.params.len(), 6);
        assert_eq!(e.params[0].ty, ParamType::Float { min: Some(0.0), max: Some(0.1) });
        assert!(matches!(&e.params[5].ty, ParamType::Enum { options } if options.len() == 3));
        assert!(compile(&e).is_ok(), "{:?}", compile(&e).err());
    }

    #[test]
    fn errors_name_the_file_line() {
        let src = "// @kompy name=\"Bad\" inputs=0\n\nvoid mainImage(out vec4 c, in vec2 p) {\n    c = vec4(nope);\n}\n";
        let errs = compile(&glsl(src)).unwrap_err();
        assert_eq!(errs[0].line, 4, "{errs:?}");
        assert!(errs[0].message.contains("nope"), "{errs:?}");
        let errs = parse("t", "// @kompy inputs=9\n// @param float x = big\nvoid mainImage(out vec4 c, in vec2 p) {}", Origin::Project, None, Lang::Glsl).unwrap_err();
        assert_eq!(errs.iter().map(|e| e.line).collect::<Vec<_>>(), [1, 2], "{errs:?}");
        let errs = parse("t", "// @kompy inputs=1\n// @param float iTime = 1\nvoid mainImage(out vec4 c, in vec2 p) {}", Origin::Project, None, Lang::Glsl).unwrap_err();
        assert!(errs[0].message.contains("reserved"), "{errs:?}");
    }

    #[test]
    fn wgsl_effects_compile() {
        let src = "// @kompy name=\"W\" inputs=1\n// @param float amount = 0.5 [0, 1]\n\
                   fn main_image(frag_coord: vec2<f32>) -> vec4<f32> {\n\
                   \x20   let uv = frag_coord / iResolution.xy;\n\
                   \x20   return textureSampleLevel(iChannel0, iSampler, uv, 0.0) * amount;\n}\n";
        let e = parse("w", src, Origin::Project, None, Lang::Wgsl).unwrap();
        assert!(compile(&e).is_ok(), "{:?}", compile(&e).err());
        let bad = parse("w", &src.replace("amount;", "amountx;"), Origin::Project, None, Lang::Wgsl).unwrap();
        let errs = compile(&bad).unwrap_err();
        assert_eq!(errs[0].line, 5, "{errs:?}");
    }

    #[test]
    fn built_ins_parse_and_compile() {
        for (stem, src) in BUILT_IN {
            let lang = if src.contains("fn main_image") { Lang::Wgsl } else { Lang::Glsl };
            let e = parse(stem, src, Origin::BuiltIn, None, lang).unwrap_or_else(|e| panic!("{stem}: {e:?}"));
            if let Err(e) = compile(&e) {
                panic!("{stem}: {e:?}");
            }
        }
    }

    #[test]
    fn stems() {
        assert_eq!(stem_from_name("Chromatic Wave!"), "chromatic_wave");
        assert!(valid_stem("glow_2") && !valid_stem("Glow"));
    }
}
