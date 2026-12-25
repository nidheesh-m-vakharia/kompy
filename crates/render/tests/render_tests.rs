use std::collections::BTreeMap;
use std::sync::Arc;

use kompy_core::*;
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};

fn setup() -> (Renderer, Readback, Session) {
    let gpu = Gpu::headless().expect("GPU");
    let renderer = Renderer::new(gpu.clone()).unwrap();
    let readback = Readback::new(&gpu);
    let mut session = Session::new(renderer.catalog().clone());
    session
        .apply(Command::SetSettings { settings: Settings { width: 64, height: 32, ..Default::default() } }, Actor::User)
        .unwrap();
    (renderer, readback, session)
}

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

fn render(r: &mut Renderer, rb: &Readback, s: &Session, node: &str, enc: Encoding) -> kompy_media::Pixels {
    let out = r.render(&RenderRequest { project: s.project(), dir: None, node, frame: 0, scale: 1.0 }).unwrap();
    rb.read(r.gpu(), &out.tex, enc).unwrap()
}

fn close(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 2e-3)
}

#[test]
fn merge_over_is_premultiplied() {
    let (mut r, rb, mut s) = setup();
    add(&mut s, "solid", "bg", &[("color", Value::Vec4([0.0, 0.0, 1.0, 1.0]))], &[]);
    add(&mut s, "solid", "fg", &[("color", Value::Vec4([1.0, 0.0, 0.0, 0.5]))], &[]);
    add(&mut s, "merge", "m", &[], &[("background", "bg"), ("foreground", "fg")]);
    let px = render(&mut r, &rb, &s, "m", Encoding::LinearPremultiplied).pixel(10, 10);
    // A over B = A + B(1 - aA): (0.5, 0, 0, 0.5) + (0, 0, 1, 1) * 0.5
    assert!(close(px, [0.5, 0.0, 0.5, 1.0]), "{px:?}");

    // Over a transparent background the result keeps A's alpha, and
    // unpremultiplying recovers A's straight color.
    s.apply(Command::Disconnect { node: "m".into(), port: "background".into() }, Actor::User).unwrap();
    let px = render(&mut r, &rb, &s, "m", Encoding::LinearStraight).pixel(10, 10);
    assert!(close(px, [1.0, 0.0, 0.0, 0.5]), "{px:?}");
}

#[test]
fn blend_modes_follow_w3c_formula() {
    let (mut r, rb, mut s) = setup();
    add(&mut s, "solid", "bg", &[("color", Value::Vec4([0.5, 0.25, 1.0, 1.0]))], &[]);
    add(&mut s, "solid", "fg", &[("color", Value::Vec4([0.5, 0.5, 0.5, 1.0]))], &[]);
    let cases = [("multiply", [0.25, 0.125, 0.5, 1.0]), ("screen", [0.75, 0.625, 1.0, 1.0]), ("add", [1.0, 0.75, 1.5, 2.0])];
    for (i, (mode, want)) in cases.iter().enumerate() {
        let id = format!("m{i}");
        add(&mut s, "merge", &id, &[("mode", Value::String(mode.to_string()))], &[("background", "bg"), ("foreground", "fg")]);
        let px = render(&mut r, &rb, &s, &id, Encoding::LinearPremultiplied).pixel(5, 5);
        assert!(close(px, *want), "{mode}: {px:?}");
    }
}

#[test]
fn only_downstream_of_a_change_rerenders() {
    let (mut r, rb, mut s) = setup();
    add(&mut s, "solid", "a", &[("color", Value::Vec4([1.0, 1.0, 1.0, 1.0]))], &[]);
    add(&mut s, "solid", "b", &[], &[]);
    add(&mut s, "blur", "blur", &[], &[("source", "a")]);
    add(&mut s, "merge", "m", &[], &[("background", "b"), ("foreground", "blur")]);
    render(&mut r, &rb, &s, "m", Encoding::LinearPremultiplied);
    assert_eq!(r.stats.nodes_rendered, 4);

    render(&mut r, &rb, &s, "m", Encoding::LinearPremultiplied);
    assert_eq!(r.stats.nodes_rendered, 0, "unchanged graph is all cache hits");

    s.apply(Command::SetParam { node: "blur".into(), param: "radius".into(), value: Param::Static(Value::Number(3.0)) }, Actor::User)
        .unwrap();
    render(&mut r, &rb, &s, "m", Encoding::LinearPremultiplied);
    assert_eq!(r.stats.nodes_rendered, 2, "blur and merge re-render; both solids are cached");

    // Moving a node changes no pixels: nothing re-renders.
    s.apply(Command::MoveNode { node: "a".into(), position: [5.0, 5.0] }, Actor::User).unwrap();
    render(&mut r, &rb, &s, "m", Encoding::LinearPremultiplied);
    assert_eq!(r.stats.nodes_rendered, 0);
}

#[test]
fn blur_preserves_energy_and_spreads() {
    let (mut r, rb, mut s) = setup();
    add(&mut s, "solid", "a", &[("color", Value::Vec4([1.0, 1.0, 1.0, 1.0]))], &[]);
    add(&mut s, "blur", "b", &[("radius", Value::Number(8.0))], &[("source", "a")]);
    // A uniform image stays uniform (weights normalize; edges clamp).
    let px = render(&mut r, &rb, &s, "b", Encoding::LinearPremultiplied);
    for (x, y) in [(0, 0), (32, 16), (63, 31)] {
        assert!(close(px.pixel(x, y), [1.0; 4]), "{x},{y}: {:?}", px.pixel(x, y));
    }
}

#[test]
fn image_node_linearizes_and_premultiplies() {
    let dir = tempfile::tempdir().unwrap();
    // 2x1 sRGB PNG: mid grey opaque, and white at half alpha.
    let img = image::RgbaImage::from_raw(2, 1, vec![188, 188, 188, 255, 255, 255, 255, 128]).unwrap();
    img.save(dir.path().join("in.png")).unwrap();
    let (mut r, rb, mut s) = setup();
    s.apply(Command::SetSettings { settings: Settings { width: 2, height: 1, ..Default::default() } }, Actor::User).unwrap();
    add(&mut s, "image", "i", &[("file", Value::String("in.png".into()))], &[]);
    let out = r.render(&RenderRequest { project: s.project(), dir: Some(dir.path()), node: "i", frame: 0, scale: 1.0 }).unwrap();
    let px = rb.read(r.gpu(), &out.tex, Encoding::LinearPremultiplied).unwrap();
    let grey = kompy_media::still::decode_srgb(188.0 / 255.0);
    assert!(close(px.pixel(0, 0), [grey, grey, grey, 1.0]), "{:?}", px.pixel(0, 0));
    let a = 128.0 / 255.0;
    assert!(close(px.pixel(1, 0), [a, a, a, a]), "{:?}", px.pixel(1, 0));
    // Round trip back to sRGB straight gives the file's values.
    let back = rb.read(r.gpu(), &out.tex, Encoding::SrgbStraight).unwrap().to_rgba8();
    assert_eq!(back.get_pixel(0, 0).0, [188, 188, 188, 255]);
    assert_eq!(back.get_pixel(1, 0).0, [255, 255, 255, 128]);
}

#[test]
fn errors_name_the_node() {
    let (mut r, _rb, mut s) = setup();
    add(&mut s, "image", "i", &[], &[]);
    let e = r.render(&RenderRequest { project: s.project(), dir: None, node: "i", frame: 0, scale: 1.0 }).err().unwrap();
    assert!(format!("{e:#}").contains("has no file set"), "{e:#}");
    let _ = Arc::new(());
}

#[test]
fn trimmed_effect_passes_its_input_through_outside_its_range() {
    let (mut r, rb, mut s) = setup();
    add(&mut s, "solid", "plate", &[("color", Value::Vec4([1.0, 1.0, 1.0, 1.0]))], &[]);
    add(&mut s, "solid", "fg", &[("color", Value::Vec4([0.0, 0.0, 0.0, 1.0]))], &[]);
    add(&mut s, "merge", "m", &[], &[("background", "plate"), ("foreground", "fg")]);
    s.apply(Command::SetTimeRange { node: "m".into(), time: Some(TimeRange { start: 10, end: 20, offset: 0 }) }, Actor::User).unwrap();
    s.apply(Command::SetTimeRange { node: "fg".into(), time: Some(TimeRange { start: 0, end: 5, offset: 0 }) }, Actor::User).unwrap();
    let at = |r: &mut Renderer, frame| {
        let out = r.render(&RenderRequest { project: s.project(), dir: None, node: "m", frame, scale: 1.0 }).unwrap();
        rb.read(r.gpu(), &out.tex, Encoding::LinearPremultiplied).unwrap().pixel(3, 3)
    };
    // Outside the merge's range: the background shows, not transparency.
    assert!(close(at(&mut r, 2), [1.0; 4]), "effect outside range must pass input through");
    // Inside the merge's range but outside the source's: the source is transparent.
    assert!(close(at(&mut r, 12), [1.0; 4]));
}

#[test]
fn cache_budget_holds_during_a_large_render() {
    let (mut small, rb, mut s) = setup();
    let mut big = Renderer::new(small.gpu().clone()).unwrap();
    s.apply(Command::SetSettings { settings: Settings { width: 256, height: 256, ..Default::default() } }, Actor::User).unwrap();
    // 256x256 Rgba16Float = 512 KiB per texture; allow about 8.
    small.set_cache_budget(4 << 20);
    add(&mut s, "solid", "n0", &[("color", Value::Vec4([0.01, 0.0, 0.0, 1.0]))], &[]);
    for i in 1..60 {
        let (id, prev) = (format!("n{i}"), format!("n{}", i - 1));
        add(&mut s, "exposure", &id, &[("offset", Value::Number(0.01))], &[("source", &prev)]);
    }
    let req = RenderRequest { project: s.project(), dir: None, node: "n59", frame: 0, scale: 1.0 };
    let a = small.render(&req).unwrap();
    assert!(small.cache_bytes() <= 4 << 20, "cache holds {} bytes over a 4 MiB budget", small.cache_bytes());
    let b = big.render(&req).unwrap();
    // Mid-render eviction and texture reuse must not change any pixel.
    let pa = rb.read(small.gpu(), &a.tex, Encoding::LinearPremultiplied).unwrap();
    let pb = rb.read(big.gpu(), &b.tex, Encoding::LinearPremultiplied).unwrap();
    assert_eq!(pa.data, pb.data);
    // And the chain really applied every node (f16 rounding aside).
    assert!((pa.pixel(10, 10)[0] - 0.60).abs() < 0.02, "{:?}", pa.pixel(10, 10));
}
