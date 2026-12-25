use serde::{Deserialize, Serialize};

use crate::value::Value;

/// How a segment moves from one keyframe to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Interp {
    Hold,
    #[default]
    Linear,
    Bezier,
}

/// A keyframe. `interp` and `ease` describe the segment leaving this key.
/// `ease` is a CSS-style cubic bezier `[x1, y1, x2, y2]` in normalized
/// time/value space, used when `interp` is `bezier`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    pub id: String,
    pub frame: i64,
    pub value: Value,
    #[serde(default)]
    pub interp: Interp,
    #[serde(default = "default_ease", skip_serializing_if = "is_default_ease")]
    pub ease: [f64; 4],
}

pub fn default_ease() -> [f64; 4] {
    [0.33, 0.0, 0.67, 1.0]
}

fn is_default_ease(e: &[f64; 4]) -> bool {
    *e == default_ease()
}

/// A parameter: a fixed value, or keyframes sorted by frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Param {
    Animated { keys: Vec<Keyframe> },
    Static(Value),
}

impl Param {
    pub fn is_animated(&self) -> bool {
        matches!(self, Param::Animated { .. })
    }

    /// The value at a (possibly fractional) frame.
    pub fn value_at(&self, frame: f64) -> Value {
        match self {
            Param::Static(v) => v.clone(),
            Param::Animated { keys } => sample(keys, frame),
        }
    }

    pub fn keys(&self) -> &[Keyframe] {
        match self {
            Param::Animated { keys } => keys,
            Param::Static(_) => &[],
        }
    }
}

fn sample(keys: &[Keyframe], frame: f64) -> Value {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return Value::Number(0.0);
    };
    if frame <= first.frame as f64 {
        return first.value.clone();
    }
    if frame >= last.frame as f64 {
        return last.value.clone();
    }
    let i = keys.partition_point(|k| k.frame as f64 <= frame) - 1;
    let (a, b) = (&keys[i], &keys[i + 1]);
    let t = (frame - a.frame as f64) / (b.frame - a.frame) as f64;
    let t = match a.interp {
        Interp::Hold => 0.0,
        Interp::Linear => t,
        Interp::Bezier => cubic_ease(a.ease, t),
    };
    a.value.lerp(&b.value, t)
}

/// Evaluates a CSS-style `cubic-bezier(x1, y1, x2, y2)` at time `t`:
/// solves x(s) = t for s with Newton steps plus bisection, returns y(s).
pub fn cubic_ease(e: [f64; 4], t: f64) -> f64 {
    let [x1, y1, x2, y2] = e;
    let bez = |a: f64, b: f64, s: f64| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    let dbez = |a: f64, b: f64, s: f64| {
        let u = 1.0 - s;
        3.0 * u * u * a + 6.0 * u * s * (b - a) + 3.0 * s * s * (1.0 - b)
    };
    let mut s = t;
    for _ in 0..8 {
        let err = bez(x1, x2, s) - t;
        if err.abs() < 1e-7 {
            return bez(y1, y2, s);
        }
        let d = dbez(x1, x2, s);
        if d.abs() < 1e-6 {
            break;
        }
        s = (s - err / d).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    s = t;
    for _ in 0..40 {
        if bez(x1, x2, s) < t {
            lo = s;
        } else {
            hi = s;
        }
        s = (lo + hi) / 2.0;
    }
    bez(y1, y2, s)
}

/// Ease presets (CSS names): the segment leaving a key accelerates in,
/// decelerates out, or both.
pub const EASE_IN: [f64; 4] = [0.42, 0.0, 1.0, 1.0];
pub const EASE_OUT: [f64; 4] = [0.0, 0.0, 0.58, 1.0];
pub const EASE_IN_OUT: [f64; 4] = [0.42, 0.0, 0.58, 1.0];

/// Handle positions (frame, value) of a bezier segment from key `(f0, v0)`
/// to key `(f1, v1)` for one value component, for a curve editor.
pub fn ease_handles(ease: [f64; 4], f0: f64, v0: f64, f1: f64, v1: f64) -> [(f64, f64); 2] {
    let df = f1 - f0;
    let dv = v1 - v0;
    [(f0 + ease[0] * df, v0 + ease[1] * dv), (f0 + ease[2] * df, v0 + ease[3] * dv)]
}

/// Inverse of `ease_handles` for one handle: the normalized `(x, y)` for a
/// handle dragged to `(f, v)`. `x` is clamped to [0, 1] (time must not run
/// backwards); `y` to [-2, 3]. A flat segment (`v1 == v0`) has no value
/// scale, so `fallback_range` (the editor's visible value span) is used.
pub fn ease_point_from_handle(f: f64, v: f64, f0: f64, v0: f64, f1: f64, v1: f64, fallback_range: f64) -> (f64, f64) {
    let df = f1 - f0;
    let x = if df.abs() < 1e-9 { 0.0 } else { ((f - f0) / df).clamp(0.0, 1.0) };
    let dv = v1 - v0;
    let scale = if dv.abs() < 1e-9 { fallback_range.max(1e-9) } else { dv };
    let y = ((v - v0) / scale).clamp(-2.0, 3.0);
    (x, y)
}
