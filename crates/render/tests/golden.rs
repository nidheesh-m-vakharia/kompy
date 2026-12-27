//! Golden-image tests for the effects library, plus mask/mix math.
//!
//! Each case renders one effect on a small deterministic input and compares
//! the 8-bit sRGB result to `tests/golden/<case>.png`. Run with
//! `KOMPY_BLESS=1` to (re)write the goldens after an intended change, and
//! look at the images before committing them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use kompy_core::*;
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};

/// Scene colors are authored as linear Rec.709 (how the goldens were made)
/// and converted to the working space, as a migrated project would be.
fn rec709(c: [f64; 4]) -> Value {
    Value::Vec4(kompy_core::color::rec709_to_working(c))
}

const W: u32 = 64;
const H: u32 = 48;
/// Max per-channel difference (out of 255) before a golden fails.
const TOLERANCE: i32 = 3;

struct Ctx {
    r: Renderer,
    rb: Readback,
    s: Session,
}

fn ctx() -> Ctx {
    let gpu = Gpu::headless().expect("GPU");
    let r = Renderer::new(gpu.clone()).unwrap();
    let rb = Readback::new(&gpu);
    let mut s = Session::new(r.catalog().clone());
    s.apply(Command::SetSettings { settings: Settings { width: W, height: H, ..Default::default() } }, Actor::User).unwrap();
    let mut c = Ctx { r, rb, s };
    // "bg": diagonal gradient. "card": an opaque warm rectangle on
    // transparency with soft edges. "base": card over bg. "matte": a
    // horizontal black-to-white ramp, half transparent on the right.
    c.add("bg", "gradient", &[
        ("color_a", rec709([0.8, 0.1, 0.05, 1.0])),
        ("color_b", rec709([0.05, 0.15, 0.7, 1.0])),
        ("end", Value::Vec2([W as f64, H as f64])),
    ], &[]);
    c.add("fill", "solid", &[("color", rec709([1.0, 0.75, 0.2, 1.0]))], &[]);
    c.add("card", "crop", &[
        ("left", Value::Number(18.0)),
        ("right", Value::Number(18.0)),
        ("top", Value::Number(12.0)),
        ("bottom", Value::Number(12.0)),
        ("softness", Value::Number(2.0)),
    ], &[("source", "fill")]);
    c.add("base", "merge", &[], &[("background", "bg"), ("foreground", "card")]);
    c.add("matte", "gradient", &[
        ("color_a", rec709([0.0, 0.0, 0.0, 1.0])),
        ("color_b", rec709([1.0, 1.0, 1.0, 0.5])),
        ("end", Value::Vec2([W as f64, 0.0])),
    ], &[]);
    c
}

impl Ctx {
    fn add(&mut self, id: &str, kind: &str, params: &[(&str, Value)], inputs: &[(&str, &str)]) {
        self.s
            .apply(
                Command::AddNode {
                    kind: kind.into(),
                    id: Some(id.into()),
                    name: None,
                    position: None,
                    params: params.iter().map(|(k, v)| (k.to_string(), Param::Static(v.clone()))).collect(),
                    inputs: inputs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>(),
                },
                Actor::User,
            )
            .unwrap_or_else(|e| panic!("adding {id} ({kind}): {e}"));
    }

    fn pixels(&mut self, node: &str, frame: i64, enc: Encoding) -> kompy_media::Pixels {
        let out = self
            .r
            .render(&RenderRequest { project: self.s.project(), dir: None, node, frame, scale: 1.0 })
            .unwrap_or_else(|e| panic!("rendering {node}: {e:#}"));
        self.rb.read(self.r.gpu(), &out.tex, enc).unwrap()
    }
}

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

/// (case name, kind, params, inputs). Inputs name nodes from `ctx()`.
#[allow(clippy::type_complexity)]
fn cases() -> Vec<(&'static str, &'static str, Vec<(&'static str, Value)>, Vec<(&'static str, &'static str)>)> {
    let n = Value::Number;
    let s = |x: &str| Value::String(x.into());
    let p = |x: f64, y: f64| Value::Vec2([x, y]);
    let c = |r: f64, g: f64, b: f64, a: f64| rec709([r, g, b, a]);
    let src = vec![("source", "base")];
    vec![
        ("blur", "blur", vec![("radius", n(6.0))], src.clone()),
        ("transform", "transform", vec![("translate", p(6.0, -4.0)), ("rotate", n(20.0)), ("scale_xy", p(0.8, 0.8))], src.clone()),
        ("transform_nearest", "transform", vec![("scale_xy", p(2.0, 2.0)), ("filtering", s("nearest"))], src.clone()),
        ("crop", "crop", vec![("left", n(8.0)), ("top", n(6.0)), ("right", n(16.0)), ("bottom", n(4.0)), ("softness", n(4.0))], src.clone()),
        ("premultiply", "premultiply", vec![], vec![("source", "matte")]),
        ("unpremultiply", "unpremultiply", vec![], vec![("source", "matte")]),
        ("shuffle", "shuffle", vec![("red", s("b")), ("blue", s("r")), ("alpha", s("one"))], src.clone()),
        ("matte_alpha", "matte", vec![("mode", s("alpha"))], vec![("source", "bg"), ("matte", "card")]),
        ("matte_luma", "matte", vec![("mode", s("luma"))], vec![("source", "bg"), ("matte", "matte")]),
        ("matte_luma_inverted", "matte", vec![("mode", s("luma_inverted"))], vec![("source", "bg"), ("matte", "matte")]),
        ("invert", "invert", vec![], src.clone()),
        ("invert_alpha", "invert", vec![("channels", s("alpha"))], vec![("source", "card")]),
        ("sharpen", "sharpen", vec![("amount", n(2.0)), ("radius", n(2.0))], src.clone()),
        ("glow", "glow", vec![("threshold", n(0.5)), ("radius", n(10.0)), ("intensity", n(1.5))], src.clone()),
        ("drop_shadow", "drop_shadow", vec![("offset", p(4.0, 4.0)), ("blur", n(4.0)), ("opacity", n(0.8))], vec![("source", "card")]),
        ("levels", "levels", vec![("in_black", n(0.05)), ("in_white", n(0.8)), ("gamma", n(1.4))], src.clone()),
        ("levels_red", "levels", vec![("channel", s("red")), ("out_white", n(0.3))], src.clone()),
        ("curves", "curves", vec![("master_1", p(0.333, 0.2)), ("master_2", p(0.667, 0.8)), ("blue_3", p(1.0, 0.5))], src.clone()),
        ("hue_saturation", "hue_saturation", vec![("hue", n(90.0)), ("saturation", n(1.5)), ("lightness", n(0.1))], src.clone()),
        ("desaturate", "hue_saturation", vec![("saturation", n(0.0))], src.clone()),
        ("exposure", "exposure", vec![("exposure", n(1.0)), ("contrast", n(1.3))], src.clone()),
        ("chroma_key", "chroma_key", vec![("key", c(0.05, 0.15, 0.7, 1.0)), ("tolerance", n(0.2)), ("softness", n(0.3))], src.clone()),
        ("noise", "noise", vec![("amount", n(0.4)), ("seed", n(3.0))], src.clone()),
        ("noise_color_grain", "noise", vec![("amount", n(0.4)), ("grain", n(4.0)), ("monochrome", Value::Bool(false))], src.clone()),
        ("distort_wave", "distort", vec![("mode", s("wave")), ("amount", n(3.0)), ("frequency", n(2.0))], src.clone()),
        ("distort_twirl", "distort", vec![("mode", s("twirl")), ("amount", n(120.0)), ("radius", n(24.0))], src.clone()),
        ("distort_bulge", "distort", vec![("mode", s("bulge")), ("amount", n(0.6)), ("radius", n(20.0))], src.clone()),
        ("distort_ripple", "distort", vec![("mode", s("ripple")), ("amount", n(2.0)), ("radius", n(30.0)), ("frequency", n(3.0))], src.clone()),
        ("gradient_linear", "gradient", vec![("start", p(8.0, 0.0)), ("end", p(56.0, 0.0)), ("color_b", c(1.0, 1.0, 1.0, 0.0))], vec![]),
        ("gradient_radial", "gradient", vec![("mode", s("radial")), ("start", p(32.0, 24.0)), ("end", p(56.0, 24.0))], vec![]),
        ("merge_screen", "merge", vec![("mode", s("screen"))], vec![("background", "bg"), ("foreground", "matte")]),
        ("masked_blur", "blur", vec![("radius", n(8.0))], vec![("source", "base"), ("mask", "matte")]),
    ]
}

#[test]
fn effects_match_goldens() {
    let bless = std::env::var("KOMPY_BLESS").is_ok();
    let dir = golden_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let mut c = ctx();
    let mut failures = Vec::new();
    for (name, kind, params, inputs) in cases() {
        let id = format!("case_{name}");
        c.add(&id, kind, &params, &inputs);
        let img = c.pixels(&id, 7, Encoding::SrgbStraight).to_rgba8();
        let path = dir.join(format!("{name}.png"));
        if bless {
            img.save(&path).unwrap();
            continue;
        }
        let Ok(want) = image::open(&path).map(|i| i.to_rgba8()) else {
            failures.push(format!("{name}: missing golden {} (run with KOMPY_BLESS=1)", path.display()));
            continue;
        };
        let worst = img.as_raw().iter().zip(want.as_raw()).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap_or(0);
        if img.dimensions() != want.dimensions() || worst > TOLERANCE {
            let actual = std::env::temp_dir().join(format!("kompy-golden-{name}.png"));
            img.save(&actual).unwrap();
            failures.push(format!("{name}: differs by up to {worst}/255; actual written to {}", actual.display()));
        }
    }
    assert!(failures.is_empty(), "golden mismatches:\n{}", failures.join("\n"));
}

/// Every kind compiles and renders with its default params.
#[test]
fn every_kind_renders_with_defaults() {
    let mut c = ctx();
    // Kinds that read a file (image, video, svg, image_sequence) need one to
    // render; source_tests and render_tests cover them.
    let needs_file = |k: &kompy_core::NodeKindSpec| {
        k.params.iter().any(|p| matches!(p.ty, kompy_core::ParamType::File))
    };
    let kinds: Vec<_> = c
        .r
        .catalog()
        .kinds()
        .filter(|k| !needs_file(k))
        // Scene kinds output 3D scenes, not images (scene3d_tests covers them).
        .filter(|k| k.output == kompy_core::PortType::Image)
        .map(|k| (k.kind.clone(), k.inputs.iter().map(|p| p.name.clone()).collect::<Vec<_>>()))
        .collect();
    for (kind, ports) in kinds {
        let id = format!("default_{}", kind.replace('.', "_"));
        let inputs: Vec<(&str, &str)> = ports.iter().filter(|p| *p != "mask" && *p != "scene").map(|p| (p.as_str(), "base")).collect();
        c.add(&id, &kind, &[], &inputs);
        let px = c.pixels(&id, 0, Encoding::LinearPremultiplied);
        assert!(px.data.iter().all(|v| v.is_finite()), "{kind} produced non-finite pixels");
    }
}

fn close(a: [f32; 4], b: [f32; 4], tol: f32) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < tol)
}

#[test]
fn mix_blends_between_input_and_effect() {
    let mut c = ctx();
    c.add("grey", "solid", &[("color", rec709([0.2, 0.2, 0.2, 1.0]))], &[]);
    // +1 stop doubles linear values.
    c.add("full", "exposure", &[("exposure", Value::Number(1.0))], &[("source", "grey")]);
    c.add("none", "exposure", &[("exposure", Value::Number(1.0)), ("mix", Value::Number(0.0))], &[("source", "grey")]);
    c.add("half", "exposure", &[("exposure", Value::Number(1.0)), ("mix", Value::Number(0.5))], &[("source", "grey")]);
    let at = |c: &mut Ctx, n: &str| c.pixels(n, 0, Encoding::LinearPremultiplied).pixel(5, 5);
    assert!(close(at(&mut c, "full"), [0.4, 0.4, 0.4, 1.0], 2e-3));
    assert!(close(at(&mut c, "none"), [0.2, 0.2, 0.2, 1.0], 2e-3));
    assert!(close(at(&mut c, "half"), [0.3, 0.3, 0.3, 1.0], 2e-3));
}

#[test]
fn mask_limits_effect_to_mask_alpha() {
    let mut c = ctx();
    c.add("grey", "solid", &[("color", rec709([0.2, 0.2, 0.2, 1.0]))], &[]);
    // Mask: opaque inside the card rectangle, transparent outside.
    c.add("masked", "exposure", &[("exposure", Value::Number(1.0))], &[("source", "grey"), ("mask", "card")]);
    c.add("masked_half", "exposure", &[("exposure", Value::Number(1.0)), ("mix", Value::Number(0.5))], &[("source", "grey"), ("mask", "card")]);
    let px = c.pixels("masked", 0, Encoding::LinearPremultiplied);
    assert!(close(px.pixel(32, 24), [0.4, 0.4, 0.4, 1.0], 2e-3), "inside mask: {:?}", px.pixel(32, 24));
    assert!(close(px.pixel(2, 2), [0.2, 0.2, 0.2, 1.0], 2e-3), "outside mask: {:?}", px.pixel(2, 2));
    let px = c.pixels("masked_half", 0, Encoding::LinearPremultiplied);
    assert!(close(px.pixel(32, 24), [0.3, 0.3, 0.3, 1.0], 2e-3), "mix * mask: {:?}", px.pixel(32, 24));
    // Generators mix against transparency.
    c.add("g", "gradient", &[("mix", Value::Number(0.5)), ("color_a", rec709([1.0, 1.0, 1.0, 1.0]))], &[]);
    let px = c.pixels("g", 0, Encoding::LinearPremultiplied).pixel(0, 0);
    assert!(close(px, [0.5, 0.5, 0.5, 0.5], 2e-2), "{px:?}");
}

#[test]
fn bypassed_maskable_node_passes_main_input_not_mask() {
    let mut c = ctx();
    c.add("b", "blur", &[], &[("source", "bg"), ("mask", "card")]);
    c.s.apply(Command::SetBypass { node: "b".into(), bypass: true }, Actor::User).unwrap();
    let a = c.pixels("b", 0, Encoding::LinearPremultiplied);
    let b = c.pixels("bg", 0, Encoding::LinearPremultiplied);
    assert_eq!(a.data, b.data);
}

#[test]
fn manifests_get_mask_and_mix() {
    let c = ctx();
    let blur = c.r.catalog().get("blur").unwrap();
    assert!(blur.input("mask").is_some() && blur.param("mix").is_some());
    let pm = c.r.catalog().get("premultiply").unwrap();
    assert!(pm.input("mask").is_none());
}
