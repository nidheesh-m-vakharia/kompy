//! Expressions drive rendered params, and the cache follows their output.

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

/// Mean x of bright pixels.
fn centroid_x(px: &kompy_media::Pixels) -> f64 {
    let (mut sum, mut n) = (0.0f64, 0.0f64);
    for y in 0..px.height {
        for x in 0..px.width {
            if px.pixel(x, y)[0] > 0.5 {
                sum += x as f64;
                n += 1.0;
            }
        }
    }
    sum / n.max(1.0)
}

#[test]
fn expression_moves_a_shape_and_the_cache_follows_its_output() {
    let gpu = Gpu::headless().expect("GPU");
    let mut r = Renderer::new(gpu.clone()).unwrap();
    let rb = Readback::new(&gpu);
    let mut s = Session::new(r.catalog().clone());
    s.apply(Command::SetSettings { settings: Settings { width: 320, height: 180, ..Default::default() } }, Actor::User).unwrap();
    add(&mut s, "shape", "box", &[("dimensions", Value::Vec2([40.0, 40.0]))], &[]);
    // Steps 50 px right every half second (15 frames at 30 fps).
    s.apply(
        Command::SetExpression { node: "box".into(), param: "position".into(), expr: "[Math.floor(time * 2) * 50 - 100, value[1]]".into() },
        Actor::User,
    )
    .unwrap();

    let at = |r: &mut Renderer, frame| {
        let out = r.render(&RenderRequest { project: s.project(), dir: None, node: "box", frame, scale: 1.0 }).unwrap();
        (rb.read(&gpu, &out.tex, Encoding::LinearPremultiplied).unwrap(), r.stats.nodes_rendered)
    };
    let (f0, n0) = at(&mut r, 0);
    assert_eq!(n0, 1);
    // Same output value (frame 1 is still in the first half second): cached.
    let (_, n1) = at(&mut r, 1);
    assert_eq!(n1, 0, "unchanged expression output reuses the cached image");
    // The output changes at frame 15: re-rendered, 50 px further right.
    let (f15, n15) = at(&mut r, 15);
    assert_eq!(n15, 1, "a new expression output re-renders");
    let moved = centroid_x(&f15) - centroid_x(&f0);
    assert!((moved - 50.0).abs() < 1.0, "moved {moved} px");

    // Errors name the node, the param and the script problem.
    s.apply(Command::SetExpression { node: "box".into(), param: "position".into(), expr: "nope + 1".into() }, Actor::User).unwrap();
    let e = r.render(&RenderRequest { project: s.project(), dir: None, node: "box", frame: 0, scale: 1.0 }).err().unwrap();
    let msg = format!("{e:#}");
    assert!(msg.contains("box") && msg.contains("position") && msg.contains("nope"), "{msg}");
}
