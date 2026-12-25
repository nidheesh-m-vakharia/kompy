use std::collections::BTreeMap;

use kompy_core::*;
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};

fn add(s: &mut Session, kind: &str, id: &str, params: &[(&str, Value)], inputs: &[(&str, &str)]) {
    s.apply(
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
    .unwrap();
}

fn key(s: &mut Session, node: &str, param: &str, frame: i64, v: Value) {
    s.apply(Command::SetKeyframe { node: node.into(), param: param.into(), frame, value: v, interp: Some(Interp::Linear), ease: None }, Actor::User)
        .unwrap();
}

fn setup(w: u32, h: u32) -> (Renderer, Readback, Session) {
    let gpu = Gpu::headless().expect("GPU");
    let r = Renderer::new(gpu.clone()).unwrap();
    let rb = Readback::new(&gpu);
    let mut s = Session::new(r.catalog().clone());
    s.apply(Command::SetSettings { settings: Settings { width: w, height: h, duration: 20, ..Default::default() } }, Actor::User).unwrap();
    (r, rb, s)
}

/// Alpha along the middle row.
fn row_alpha(r: &mut Renderer, rb: &Readback, s: &Session, node: &str, frame: i64, blur: bool) -> Vec<f32> {
    let req = RenderRequest { project: s.project(), dir: None, node, frame, scale: 1.0 };
    let out = if blur { r.render_blurred(&req).unwrap() } else { r.render(&req).unwrap() };
    let px = rb.read(r.gpu(), &out.tex, Encoding::LinearPremultiplied).unwrap();
    (0..px.width).map(|x| px.pixel(x, px.height / 2)[3]).collect()
}

#[test]
fn motion_blur_smears_a_moving_shape_over_the_shutter() {
    let (mut r, rb, mut s) = setup(640, 64);
    add(&mut s, "shape", "box", &[("dimensions", Value::Vec2([20.0, 40.0]))], &[]);
    // 100 px per frame to the right; at frame 5 the box is centred.
    key(&mut s, "box", "position", 0, Value::Vec2([-500.0, 0.0]));
    key(&mut s, "box", "position", 10, Value::Vec2([500.0, 0.0]));

    let sharp = row_alpha(&mut r, &rb, &s, "box", 5, true);
    let covered = |row: &[f32]| row.iter().filter(|a| **a > 0.01).count();
    assert!((19..=22).contains(&covered(&sharp)), "blur off: box is 20 px wide, got {}", covered(&sharp));

    let mut st = s.project().settings.clone();
    st.motion_blur = MotionBlur { samples: 8, shutter: 0.5 };
    s.apply(Command::SetSettings { settings: st }, Actor::User).unwrap();
    let blurred = row_alpha(&mut r, &rb, &s, "box", 5, true);
    // 8 samples over half a frame span 43.75 px of travel: 20 + 43.75 px.
    let w = covered(&blurred);
    assert!((60..=68).contains(&w), "blurred box should smear about 64 px, got {w}");
    let total = |row: &[f32]| row.iter().sum::<f32>();
    assert!((total(&blurred) - total(&sharp)).abs() < 1.0, "blur keeps total coverage");
    assert!(blurred.iter().cloned().fold(0.0, f32::max) < 0.9, "no sample covers the whole shutter");
}

#[test]
fn same_frame_renders_identically_and_animated_noise_changes_per_frame() {
    let (mut r, rb, mut s) = setup(96, 48);
    add(&mut s, "solid", "grey", &[("color", Value::Vec4([0.3, 0.3, 0.3, 1.0]))], &[]);
    add(&mut s, "noise", "grain", &[("amount", Value::Number(0.3))], &[("source", "grey")]);
    add(&mut s, "shape", "box", &[("dimensions", Value::Vec2([20.0, 20.0]))], &[]);
    key(&mut s, "box", "position", 0, Value::Vec2([-40.0, 0.0]));
    key(&mut s, "box", "position", 10, Value::Vec2([40.0, 0.0]));
    add(&mut s, "merge", "comp", &[], &[("background", "grain"), ("foreground", "box")]);
    let read = |r: &mut Renderer, frame| {
        let out = r.render(&RenderRequest { project: s.project(), dir: None, node: "comp", frame, scale: 1.0 }).unwrap();
        rb.read(r.gpu(), &out.tex, Encoding::SrgbStraight).unwrap().data
    };
    let a = read(&mut r, 3);
    let _ = read(&mut r, 7);
    let _ = read(&mut r, 12);
    let b = read(&mut r, 3);
    assert_eq!(a, b, "render(t) must not depend on what was rendered before");
    // A fresh renderer (empty cache) gives the same bytes too.
    let mut fresh = Renderer::new(r.gpu().clone()).unwrap();
    assert_eq!(a, read(&mut fresh, 3));
    // Animated noise must not be served from the previous frame's cache.
    let n3 = {
        let out = r.render(&RenderRequest { project: s.project(), dir: None, node: "grain", frame: 3, scale: 1.0 }).unwrap();
        rb.read(r.gpu(), &out.tex, Encoding::LinearPremultiplied).unwrap().data
    };
    let n4 = {
        let out = r.render(&RenderRequest { project: s.project(), dir: None, node: "grain", frame: 4, scale: 1.0 }).unwrap();
        rb.read(r.gpu(), &out.tex, Encoding::LinearPremultiplied).unwrap().data
    };
    assert_ne!(n3, n4, "animated noise differs between frames");
}
