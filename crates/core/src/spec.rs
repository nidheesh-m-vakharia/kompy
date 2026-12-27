//! Node kind specifications: the ports and parameters each kind has. The
//! render crate loads them from effect manifests; core uses them to validate
//! every command and to create nodes with defaults.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::value::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ParamType {
    Float {
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
    },
    Int {
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
    },
    Bool,
    /// Linear ACEScg RGBA (Kompy's working space), straight (not
    /// premultiplied) for editing. Commands also take sRGB hex ("#rrggbb").
    Color,
    /// A position or size in project pixels.
    Point,
    Enum {
        options: Vec<String>,
    },
    String,
    /// A media file path, stored relative to the project folder.
    File,
    /// A bezier path (masks and shapes).
    Path,
}

impl ParamType {
    pub fn animatable(&self) -> bool {
        matches!(
            self,
            ParamType::Float { .. }
                | ParamType::Int { .. }
                | ParamType::Color
                | ParamType::Point
                | ParamType::Path
        )
    }

    /// Human description of valid values, used in error messages.
    pub fn describe(&self) -> String {
        let range = |min: &Option<f64>, max: &Option<f64>| match (min, max) {
            (Some(a), Some(b)) => format!(" in [{a}, {b}]"),
            (Some(a), None) => format!(" >= {a}"),
            (None, Some(b)) => format!(" <= {b}"),
            (None, None) => String::new(),
        };
        match self {
            ParamType::Float { min, max } => format!("a number{}", range(min, max)),
            ParamType::Int { min, max } => format!("an integer{}", range(min, max)),
            ParamType::Bool => "true or false".into(),
            ParamType::Color => "a color: [r, g, b, a] in linear ACEScg (Kompy's working space), or an sRGB hex string \"#rrggbb\" / \"#rrggbbaa\"".into(),
            ParamType::Point => "a point [x, y] in pixels".into(),
            ParamType::Enum { options } => format!("one of {}", options.join(", ")),
            ParamType::String => "a string".into(),
            ParamType::File => "a file path relative to the project folder".into(),
            ParamType::Path => "a path {\"points\": [{\"id\", \"pos\": [x, y], \"in_handle\", \"out_handle\"}], \"closed\"}".into(),
        }
    }

    /// Checks a value against this type, returning a reason if invalid.
    pub fn check(&self, v: &Value) -> Result<(), String> {
        let in_range = |n: f64, min: &Option<f64>, max: &Option<f64>| {
            n.is_finite() && min.is_none_or(|m| n >= m) && max.is_none_or(|m| n <= m)
        };
        let ok = match (self, v) {
            (ParamType::Float { min, max }, Value::Number(n)) => in_range(*n, min, max),
            (ParamType::Int { min, max }, Value::Number(n)) => n.fract() == 0.0 && in_range(*n, min, max),
            (ParamType::Bool, Value::Bool(_)) => true,
            (ParamType::Color, Value::Vec4(c)) => c.iter().all(|x| x.is_finite()),
            (ParamType::Point, Value::Vec2(p)) => p.iter().all(|x| x.is_finite()),
            (ParamType::Enum { options }, Value::String(s)) => options.contains(s),
            (ParamType::String | ParamType::File, Value::String(_)) => true,
            (ParamType::Path, Value::Path(p)) => p
                .points
                .iter()
                .all(|q| q.pos.iter().chain(&q.in_handle).chain(&q.out_handle).all(|x| x.is_finite())),
            _ => false,
        };
        if ok {
            Ok(())
        } else {
            Err(format!("expects {}, got {}", self.describe(), describe_value(v)))
        }
    }
}

fn describe_value(v: &Value) -> String {
    match v {
        Value::Number(n) => format!("{n}"),
        Value::String(s) => format!("{s:?}"),
        Value::Bool(b) => format!("{b}"),
        other => other.shape().to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamSpec {
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(flatten)]
    pub ty: ParamType,
    pub default: Value,
    #[serde(default)]
    pub doc: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PortSpec {
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub doc: String,
    /// What the port carries; most ports take images.
    #[serde(default, rename = "type")]
    pub ty: PortType,
    /// Takes any number of links, as `name.0`, `name.1`, ... (a stack's
    /// layers, lowest index first). Connecting to the bare name appends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub variadic: bool,
}

/// What flows along a connection: a 2D image (the default), or a 3D scene
/// (meshes and lights, chained until a Render 3D node turns it into an image).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PortType {
    #[default]
    Image,
    Scene,
}

impl PortType {
    pub fn describe(self) -> &'static str {
        match self {
            PortType::Image => "an image",
            PortType::Scene => "a 3D scene (from Mesh 3D or Light 3D nodes)",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeKindSpec {
    pub kind: String,
    pub label: String,
    pub category: String,
    #[serde(default)]
    pub doc: String,
    #[serde(default)]
    pub inputs: Vec<PortSpec>,
    #[serde(default)]
    pub params: Vec<ParamSpec>,
    /// What this kind outputs.
    #[serde(default)]
    pub output: PortType,
}

impl NodeKindSpec {
    pub fn param(&self, name: &str) -> Option<&ParamSpec> {
        self.params.iter().find(|p| p.name == name)
    }

    /// The spec for an input port; `layers.3` resolves to a variadic `layers`.
    pub fn input(&self, name: &str) -> Option<&PortSpec> {
        self.inputs.iter().find(|p| p.name == name).or_else(|| {
            let (base, index) = name.rsplit_once('.')?;
            if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            self.inputs.iter().find(|p| p.variadic && p.name == base)
        })
    }

    /// The concrete port a connection to `name` lands on: the bare name of a
    /// variadic port means the next free index after the highest connected.
    pub fn concrete_port<V>(&self, name: &str, connected: &BTreeMap<String, V>) -> String {
        match self.inputs.iter().find(|p| p.name == name && p.variadic) {
            Some(p) => format!("{}.{}", p.name, variadic_indices(&p.name, connected).last().map_or(0, |i| i + 1)),
            None => name.to_string(),
        }
    }

    /// Input ports to evaluate, in order: fixed ports as declared, and for a
    /// variadic port each connected index, lowest first.
    pub fn ports<V>(&self, connected: &BTreeMap<String, V>) -> Vec<String> {
        let mut out = Vec::new();
        for p in &self.inputs {
            if p.variadic {
                out.extend(variadic_indices(&p.name, connected).into_iter().map(|i| format!("{}.{i}", p.name)));
            } else {
                out.push(p.name.clone());
            }
        }
        out
    }

    pub fn param_names(&self) -> String {
        self.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
    }

    pub fn input_names(&self) -> String {
        if self.inputs.is_empty() {
            "(none)".into()
        } else {
            self.inputs.iter().map(|p| if p.variadic { format!("{0} ({0}.0, {0}.1, ...)", p.name) } else { p.name.clone() }).collect::<Vec<_>>().join(", ")
        }
    }
}

/// Connected indices of variadic port `base`, ascending.
fn variadic_indices<V>(base: &str, connected: &BTreeMap<String, V>) -> Vec<usize> {
    let mut v: Vec<usize> = connected
        .keys()
        .filter_map(|k| k.strip_prefix(base)?.strip_prefix('.')?.parse().ok())
        .collect();
    v.sort_unstable();
    v
}

/// All node kinds known to this build.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    kinds: BTreeMap<String, NodeKindSpec>,
}

impl Catalog {
    pub fn new(kinds: impl IntoIterator<Item = NodeKindSpec>) -> Self {
        Self { kinds: kinds.into_iter().map(|k| (k.kind.clone(), k)).collect() }
    }

    pub fn get(&self, kind: &str) -> Option<&NodeKindSpec> {
        self.kinds.get(kind)
    }

    pub fn kinds(&self) -> impl Iterator<Item = &NodeKindSpec> {
        self.kinds.values()
    }

    pub fn kind_names(&self) -> String {
        self.kinds.keys().cloned().collect::<Vec<_>>().join(", ")
    }
}
