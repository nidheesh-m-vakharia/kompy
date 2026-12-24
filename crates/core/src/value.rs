use serde::{Deserialize, Serialize};

/// An exact rational number, used for frame rates (24000/1001, never 23.976).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rational {
    pub num: i64,
    pub den: i64,
}

impl Rational {
    pub const fn new(num: i64, den: i64) -> Self {
        Self { num, den }
    }

    pub fn as_f64(self) -> f64 {
        self.num as f64 / self.den as f64
    }

    pub fn is_valid(self) -> bool {
        self.num > 0 && self.den > 0
    }
}

impl std::fmt::Display for Rational {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
}

/// A point on a bezier path, in project pixels. Handles are relative to `pos`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PathPoint {
    pub id: String,
    pub pos: [f64; 2],
    #[serde(default, skip_serializing_if = "is_zero2")]
    pub in_handle: [f64; 2],
    #[serde(default, skip_serializing_if = "is_zero2")]
    pub out_handle: [f64; 2],
}

fn is_zero2(v: &[f64; 2]) -> bool {
    v[0] == 0.0 && v[1] == 0.0
}

/// A closed or open cubic bezier path.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BezierPath {
    pub points: Vec<PathPoint>,
    #[serde(default = "yes")]
    pub closed: bool,
}

fn yes() -> bool {
    true
}

/// A parameter value. Serialized without tags so project.json stays readable:
/// numbers, booleans, strings, `[x, y]` points, `[r, g, b, a]` colors and path
/// objects. The node kind's spec says which one a parameter holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Number(f64),
    String(String),
    Vec2([f64; 2]),
    Vec4([f64; 4]),
    Path(BezierPath),
}

impl Value {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            Value::Bool(b) => Some(*b as i32 as f64),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_vec2(&self) -> Option<[f64; 2]> {
        match self {
            Value::Vec2(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_vec4(&self) -> Option<[f64; 4]> {
        match self {
            Value::Vec4(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_path(&self) -> Option<&BezierPath> {
        match self {
            Value::Path(p) => Some(p),
            _ => None,
        }
    }

    /// Short description of the value's shape, for error messages.
    pub fn shape(&self) -> &'static str {
        match self {
            Value::Bool(_) => "a boolean",
            Value::Number(_) => "a number",
            Value::String(_) => "a string",
            Value::Vec2(_) => "a 2-element array",
            Value::Vec4(_) => "a 4-element array",
            Value::Path(_) => "a path object",
        }
    }

    /// Interpolates between two values of the same shape. Non-numeric values
    /// (and paths with different point counts) hold `self` until `t == 1`.
    pub fn lerp(&self, other: &Value, t: f64) -> Value {
        let mix = |a: f64, b: f64| a + (b - a) * t;
        match (self, other) {
            (Value::Number(a), Value::Number(b)) => Value::Number(mix(*a, *b)),
            (Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([mix(a[0], b[0]), mix(a[1], b[1])]),
            (Value::Vec4(a), Value::Vec4(b)) => {
                Value::Vec4([mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2]), mix(a[3], b[3])])
            }
            (Value::Path(a), Value::Path(b)) if a.points.len() == b.points.len() => {
                let lerp2 = |p: [f64; 2], q: [f64; 2]| [mix(p[0], q[0]), mix(p[1], q[1])];
                Value::Path(BezierPath {
                    closed: a.closed,
                    points: a
                        .points
                        .iter()
                        .zip(&b.points)
                        .map(|(p, q)| PathPoint {
                            id: p.id.clone(),
                            pos: lerp2(p.pos, q.pos),
                            in_handle: lerp2(p.in_handle, q.in_handle),
                            out_handle: lerp2(p.out_handle, q.out_handle),
                        })
                        .collect(),
                })
            }
            _ if t >= 1.0 => other.clone(),
            _ => self.clone(),
        }
    }
}
