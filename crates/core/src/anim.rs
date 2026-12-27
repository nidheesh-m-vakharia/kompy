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
    /// A damped spring toward the next key: overshoots and settles exactly
    /// on it. `ease[0]` is the bounce, 0 (no overshoot) to 1 (springy).
    Spring,
}

/// A keyframe. `interp` and `ease` describe the segment leaving this key.
/// `ease` is a CSS-style cubic bezier `[x1, y1, x2, y2]` in normalized
/// time/value space, used when `interp` is `bezier`; for `spring`,
/// `ease[0]` is the bounce. `marker` attaches the key to a named marker:
/// moving the marker moves the key. `id` may be omitted in commands; one
/// is generated when the key is applied.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    #[serde(default)]
    pub id: String,
    pub frame: i64,
    pub value: Value,
    #[serde(default)]
    pub interp: Interp,
    #[serde(default = "default_ease", skip_serializing_if = "is_default_ease")]
    pub ease: [f64; 4],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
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
    /// A script (JavaScript, like After Effects expressions) that computes
    /// the value each frame. `base` is the static or keyframed value the
    /// expression reads as `value`. Evaluated by the `kompy-script` crate;
    /// core only stores it. In project.json: {"expr": "...", "base": ...}.
    Expression { expr: String, base: Box<Param> },
    Static(Value),
}

impl Param {
    /// Whether the base value has keyframes (an expression over keyframes
    /// counts; its keys are edited as usual).
    pub fn is_animated(&self) -> bool {
        matches!(self.base(), Param::Animated { .. })
    }

    /// The expression text, when this param is script-driven.
    pub fn expression(&self) -> Option<&str> {
        match self {
            Param::Expression { expr, .. } => Some(expr),
            _ => None,
        }
    }

    /// Whether the value can change over time (keyframes or an expression).
    pub fn varies(&self) -> bool {
        self.expression().is_some() || self.is_animated()
    }

    /// The static or keyframed value under an expression (itself otherwise).
    pub fn base(&self) -> &Param {
        match self {
            Param::Expression { base, .. } => base.base(),
            p => p,
        }
    }

    pub fn base_mut(&mut self) -> &mut Param {
        match self {
            Param::Expression { base, .. } => base.base_mut(),
            p => p,
        }
    }

    /// This param with `base` as its new base, keeping any expression.
    pub fn with_base(&self, base: Param) -> Param {
        match self {
            Param::Expression { expr, .. } => Param::Expression { expr: expr.clone(), base: Box::new(base) },
            _ => base,
        }
    }

    /// The base value at a (possibly fractional) frame. Expressions are not
    /// run here (core has no script engine): the renderer and other
    /// consumers resolve them through `kompy-script`.
    pub fn value_at(&self, frame: f64) -> Value {
        match self.base() {
            Param::Static(v) => v.clone(),
            Param::Animated { keys } => sample(keys, frame),
            Param::Expression { .. } => unreachable!("base() never returns an expression"),
        }
    }

    pub fn keys(&self) -> &[Keyframe] {
        match self.base() {
            Param::Animated { keys } => keys,
            _ => &[],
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
        Interp::Spring => spring_ease(a.ease[0], t),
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

/// Damped harmonic oscillator from 0 to 1 over t in [0, 1]. `bounce` 0 is
/// critically damped (no overshoot); higher values overshoot and ring.
/// Tuned to settle by t = 1, then corrected so it lands exactly on 1.
pub fn spring_ease(bounce: f64, t: f64) -> f64 {
    let raw = |t: f64| {
        let zeta = 1.0 - bounce.clamp(0.0, 0.95);
        // Envelope e^(-zeta * omega * t) is about 0.001 at t = 1.
        let omega = 6.9 / zeta;
        if zeta >= 1.0 {
            1.0 - (-omega * t).exp() * (1.0 + omega * t)
        } else {
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let k = zeta / (1.0 - zeta * zeta).sqrt();
            1.0 - (-zeta * omega * t).exp() * ((wd * t).cos() + k * (wd * t).sin())
        }
    };
    let t = t.clamp(0.0, 1.0);
    raw(t) + (1.0 - raw(1.0)) * t * t * t
}

/// Overshoot ("back") bezier presets: past the target, then back.
pub const EASE_BACK_OUT: [f64; 4] = [0.34, 1.56, 0.64, 1.0];
pub const EASE_BACK_IN_OUT: [f64; 4] = [0.68, -0.6, 0.32, 1.6];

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

#[cfg(test)]
mod spring_tests {
    use super::*;

    #[test]
    fn spring_starts_overshoots_and_settles_exactly() {
        for bounce in [0.0, 0.3, 0.7] {
            assert!(spring_ease(bounce, 0.0).abs() < 1e-12);
            assert!((spring_ease(bounce, 1.0) - 1.0).abs() < 1e-12, "lands on the next key");
        }
        let peak = (0..=1000).map(|i| spring_ease(0.6, i as f64 / 1000.0)).fold(f64::MIN, f64::max);
        assert!(peak > 1.05, "a bouncy spring overshoots ({peak})");
        let peak0 = (0..=1000).map(|i| spring_ease(0.0, i as f64 / 1000.0)).fold(f64::MIN, f64::max);
        assert!(peak0 <= 1.0 + 1e-9, "a critically damped spring does not overshoot ({peak0})");
        // Back-out bezier overshoots too.
        let back = (0..=100).map(|i| cubic_ease(EASE_BACK_OUT, i as f64 / 100.0)).fold(f64::MIN, f64::max);
        assert!(back > 1.05);
    }
}
