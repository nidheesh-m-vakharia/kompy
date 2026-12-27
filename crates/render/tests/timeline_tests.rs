//! Strips and stacks: layer order, fades, and nested stacks playing as
//! footage (moving or trimming the strip that holds a stack never changes
//! the stack's inside timing).

use std::collections::BTreeMap;

use kompy_core::*;
use kompy_media::Pixels;
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};

struct Ctx {
    r: Renderer,
    rb: Readback,
    gpu: Gpu,
    s: Session,
}

fn ctx() -> Ctx {
    let gpu = Gpu::headless().expect("GPU");
    let r = Renderer::new(gpu.clone()).unwrap();
    let rb = Readback::new(&gpu);
    let mut s = Session::new(r.catalog().clone());
    s.apply(Command::SetSettings { settings: Settings { width: 64, height: 32, duration: 120, ..Default::default() } }, Actor::User).unwrap();
    Ctx { r, rb, gpu, s }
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
    fn time(&mut self, id: &str, start: i64, end: i64, offset: i64) {
        self.s.apply(Command::SetTimeRange { node: id.into(), time: Some(TimeRange { start, end, offset }) }, Actor::User).unwrap();
    }
    fn connect(&mut self, from: &str, to: &str, port: &str) {
        self.s.apply(Command::Connect { from: from.into(), to: to.into(), port: port.into() }, Actor::User).unwrap();
    }
    fn px(&mut self, node: &str, frame: i64) -> Pixels {
        let out = self.r.render(&RenderRequest { project: self.s.project(), dir: None, node, frame, scale: 1.0 }).unwrap();
        self.rb.read(&self.gpu, &out.tex, Encoding::LinearPremultiplied).unwrap()
    }
}

fn close(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01)
}
const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const CLEAR: [f32; 4] = [0.0; 4];
fn rgba(c: [f32; 4]) -> [f64; 4] {
    c.map(f64::from)
}

/// A shot stack: red for its whole clock, a green box from local frame 5.
fn shot(c: &mut Ctx) {
    c.add("red", "solid", &[("color", Value::Vec4(rgba(RED)))], &[]);
    c.add("box", "shape", &[("dimensions", Value::Vec2([16.0, 16.0])), ("fill_color", Value::Vec4(rgba(GREEN)))], &[]);
    c.add("red_strip", "strip", &[], &[("source", "red")]);
    c.add("box_strip", "strip", &[], &[("source", "box")]);
    c.time("box_strip", 5, 10, 0);
    c.add("shot", "stack", &[("length", Value::Number(10.0))], &[]);
    c.connect("box_strip", "shot", "layers");
    c.connect("red_strip", "shot", "layers");
}

#[test]
fn layers_stack_front_to_back_and_strips_time_them() {
    let mut c = ctx();
    shot(&mut c);
    let p = c.s.project().nodes["shot"].inputs.keys().cloned().collect::<Vec<_>>();
    assert_eq!(p, ["layers.0", "layers.1"], "connecting to \"layers\" appends");
    let before = c.px("shot", 2);
    assert!(close(before.pixel(32, 16), RED), "box not on yet: {:?}", before.pixel(32, 16));
    let during = c.px("shot", 6);
    assert!(close(during.pixel(32, 16), GREEN), "layers.0 is in front: {:?}", during.pixel(32, 16));
    assert!(close(during.pixel(2, 2), RED));
    // Past its length the stack is empty.
    assert!(close(c.px("shot", 10).pixel(32, 16), CLEAR));
}

#[test]
fn a_stack_in_a_strip_plays_as_footage_and_keeps_its_inside_timing() {
    let mut c = ctx();
    shot(&mut c);
    c.add("shot_strip", "strip", &[], &[("source", "shot")]);
    c.time("shot_strip", 20, 30, 20);
    c.add("main", "stack", &[], &[("layers.0", "shot_strip")]);
    assert!(close(c.px("main", 19).pixel(32, 16), CLEAR), "before the strip");
    assert!(close(c.px("main", 22).pixel(32, 16), RED), "local frame 2");
    let at26 = c.px("main", 26);
    assert!(close(at26.pixel(32, 16), GREEN), "local frame 6");

    // Move: start, end and offset together. Same pictures, later.
    c.time("shot_strip", 40, 50, 40);
    assert_eq!(c.px("main", 46).data, at26.data, "moved shot renders the same frame");
    assert!(close(c.px("main", 26).pixel(32, 16), CLEAR), "nothing left at the old time");
    assert_eq!(c.s.project().nodes["box_strip"].time, Some(TimeRange { start: 5, end: 10, offset: 0 }), "inside untouched");

    // Trim: start alone. The trimmed part disappears; the rest is unchanged.
    c.time("shot_strip", 45, 50, 40);
    assert!(close(c.px("main", 42).pixel(32, 16), CLEAR), "trimmed off");
    assert_eq!(c.px("main", 46).data, at26.data, "trim keeps the inside in place");

    // Extending the window past the stack's length shows nothing there.
    c.time("shot_strip", 40, 60, 40);
    assert!(close(c.px("main", 51).pixel(32, 16), CLEAR), "past the shot's length");
}

#[test]
fn strip_fades_scale_its_source() {
    let mut c = ctx();
    c.add("red", "solid", &[("color", Value::Vec4(rgba(RED)))], &[]);
    c.add("s", "strip", &[("fade_in", Value::Number(1.0)), ("fade_out", Value::Number(0.5))], &[("source", "red")]);
    c.time("s", 0, 60, 0);
    let half_in = c.px("s", 15).pixel(1, 1)[3];
    assert!((half_in - 0.5).abs() < 0.02, "halfway through a 1 s fade-in: {half_in}");
    assert!((c.px("s", 30).pixel(1, 1)[3] - 1.0).abs() < 0.01);
    let fading = c.px("s", 55).pixel(1, 1)[3];
    assert!((fading - 5.0 / 15.0).abs() < 0.02, "5 frames before the end of a 15-frame fade-out: {fading}");
    assert!(close(c.px("s", 60).pixel(1, 1), CLEAR), "outside the window");
}
