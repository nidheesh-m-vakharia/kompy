//! Editorial operations (kompy_core::edit) rendered: the source frame each
//! strip shows at the cut points after split, ripple delete and trim, slip,
//! roll, speed, reverse and freeze, each as one undo step.
//!
//! Every strip plays a "clock" source: a solid whose red channel is its own
//! frame number / 1000, so a rendered pixel says which source frame shows.

use std::collections::BTreeMap;

use kompy_core::edit::{self, Edge};
use kompy_core::*;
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
    // f32 so a frame number reads back exactly.
    let settings = Settings { width: 8, height: 8, duration: 200, precision: Precision::F32, ..Default::default() };
    s.apply(Command::SetSettings { settings }, Actor::User).unwrap();
    let key = |frame: i64| Keyframe { id: String::new(), frame, value: Value::Vec4([frame as f64 / 1000.0, 0.0, 0.0, 1.0]), interp: Interp::Linear, ease: anim::default_ease(), marker: None };
    let clock = Param::Animated { keys: vec![key(0), key(1000)] };
    let mut c = Ctx { r, rb, gpu, s };
    c.add("clock", "solid", BTreeMap::from([("color".to_string(), clock)]), &[]);
    c.add("edit", "stack", BTreeMap::new(), &[]);
    c
}

impl Ctx {
    fn add(&mut self, id: &str, kind: &str, params: BTreeMap<String, Param>, inputs: &[(&str, &str)]) {
        let inputs = inputs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        self.s.apply(Command::AddNode { kind: kind.into(), id: Some(id.into()), name: None, position: None, params, inputs }, Actor::User).unwrap();
    }
    /// A strip of the clock on the stack, showing source frame `src` at `start`.
    fn strip(&mut self, id: &str, start: i64, end: i64, src: i64) {
        self.add(id, "strip", BTreeMap::new(), &[("source", "clock")]);
        self.s.apply(Command::SetTimeRange { node: id.into(), time: Some(TimeRange { start, end, offset: start - src }) }, Actor::User).unwrap();
        self.s.apply(Command::Connect { from: id.into(), to: "edit".into(), port: "layers".into() }, Actor::User).unwrap();
    }
    /// The source frame showing at `frame`, or None when nothing shows.
    fn src(&mut self, frame: i64) -> Option<i64> {
        let out = self.r.render(&RenderRequest { project: self.s.project(), dir: None, node: "edit", frame, scale: 1.0 }).unwrap();
        let px = self.rb.read(&self.gpu, &out.tex, Encoding::LinearPremultiplied).unwrap().pixel(4, 4);
        (px[3] > 0.5).then(|| (px[0] * 1000.0).round() as i64)
    }
    fn srcs(&mut self, frames: &[i64]) -> Vec<Option<i64>> {
        frames.iter().map(|f| self.src(*f)).collect()
    }
    /// Applies an edit as one undo step.
    fn edit(&mut self, cmd: Result<Command, String>) {
        let before = self.s.history().len();
        self.s.apply(cmd.unwrap(), Actor::User).unwrap();
        assert_eq!(self.s.history().len(), before + 1, "one undo step");
    }
    fn time(&self, id: &str) -> TimeRange {
        self.s.project().nodes[id].time.unwrap()
    }
}

#[test]
fn split_keeps_every_frame_and_undoes_in_one_step() {
    let mut c = ctx();
    c.strip("a", 10, 60, 0);
    let frames = [10, 29, 30, 31, 59, 60];
    let before = c.srcs(&frames);
    assert_eq!(before, vec![Some(0), Some(19), Some(20), Some(21), Some(49), None]);
    c.edit(edit::split(c.s.project(), "a", 30));
    assert_eq!(c.srcs(&frames), before, "the picture is unchanged");
    assert_eq!(c.time("a").end, 30);
    assert_eq!(c.s.project().parent_stack("a").unwrap().inputs.len(), 2, "two strips now");
    c.s.undo(Actor::User);
    assert_eq!(c.s.project().nodes.values().filter(|n| n.kind == "strip").count(), 1);
    assert_eq!(c.time("a").end, 60);
    // Off the strip, or on its first frame, is refused with a reason.
    assert!(edit::split(c.s.project(), "a", 10).unwrap_err().contains("not inside"));
}

#[test]
fn speed_reverse_and_freeze_show_the_expected_source_frames() {
    let mut c = ctx();
    c.strip("a", 10, 60, 0);
    // 50%: two frames per source frame.
    c.edit(edit::set_speed(c.s.project(), "a", 0.5, None));
    assert_eq!(c.srcs(&[10, 11, 12, 30, 59]), vec![Some(0), Some(0), Some(1), Some(10), Some(24)]);
    // 200%: every other source frame.
    c.edit(edit::set_speed(c.s.project(), "a", 2.0, None));
    assert_eq!(c.srcs(&[10, 11, 30, 59]), vec![Some(0), Some(2), Some(40), Some(98)]);
    // A split under a non-1 speed still keeps every frame.
    let before = c.srcs(&[29, 30, 31, 45]);
    c.edit(edit::split(c.s.project(), "a", 30));
    assert_eq!(c.srcs(&[29, 30, 31, 45]), before);
    c.s.undo(Actor::User);
    // -100% over the same frames: starts on the old last frame.
    c.edit(edit::set_speed(c.s.project(), "a", 1.0, None));
    c.edit(edit::reverse(c.s.project(), "a"));
    assert_eq!(c.srcs(&[10, 11, 58, 59]), vec![Some(49), Some(48), Some(1), Some(0)]);
    c.s.undo(Actor::User);
    // Freeze at 30: frames before play on, frames after hold source 20.
    c.edit(edit::freeze(c.s.project(), "a", 30));
    assert_eq!(c.srcs(&[29, 30, 31, 59]), vec![Some(19), Some(20), Some(20), Some(20)]);
}

#[test]
fn keyframed_speed_ramps_sum_frame_by_frame() {
    let mut c = ctx();
    c.strip("a", 0, 40, 0);
    let key = |frame, v: f64| Keyframe { id: String::new(), frame, value: Value::Number(v), interp: Interp::Hold, ease: anim::default_ease(), marker: None };
    // 1x for 10 frames, then 3x.
    c.s.apply(Command::SetParam { node: "a".into(), param: "speed".into(), value: Param::Animated { keys: vec![key(0, 1.0), key(10, 3.0)] } }, Actor::User).unwrap();
    assert_eq!(c.srcs(&[5, 10, 11, 12, 20]), vec![Some(5), Some(10), Some(13), Some(16), Some(40)]);
}

#[test]
fn ripple_delete_and_trim_close_the_gap() {
    let mut c = ctx();
    c.strip("a", 0, 20, 100);
    c.strip("b", 20, 50, 200);
    c.strip("c", 50, 80, 300);
    c.s.apply(Command::SetMarker { name: "beat".into(), frame: 60, note: None }, Actor::User).unwrap();
    c.edit(edit::ripple_delete(c.s.project(), "b"));
    assert!(!c.s.project().nodes.contains_key("b"));
    assert_eq!(c.srcs(&[19, 20, 49, 50]), vec![Some(119), Some(300), Some(329), None], "c moved up to 20 with the same content");
    assert_eq!(c.s.project().markers["beat"].frame, 30, "markers after the cut move with it");
    c.s.undo(Actor::User);
    assert_eq!(c.srcs(&[20, 50]), vec![Some(200), Some(300)]);

    // Ripple trim the end of a to 15: b and c follow.
    c.edit(edit::ripple_trim(c.s.project(), "a", Edge::End, 15));
    assert_eq!((c.time("a").end, c.time("b").start, c.time("c").start), (15, 15, 45));
    assert_eq!(c.srcs(&[14, 15, 45]), vec![Some(114), Some(200), Some(300)]);
    c.s.undo(Actor::User);
    // Ripple trim the start of b to 25: b stays at 20 but begins 5 frames in.
    c.edit(edit::ripple_trim(c.s.project(), "b", Edge::Start, 25));
    assert_eq!((c.time("b").start, c.time("b").end, c.time("c").start), (20, 45, 45));
    assert_eq!(c.srcs(&[20, 44, 45]), vec![Some(205), Some(229), Some(300)]);
}

#[test]
fn slip_and_roll_move_source_and_cut() {
    let mut c = ctx();
    c.strip("a", 0, 20, 100);
    c.strip("b", 20, 50, 200);
    c.edit(edit::slip(c.s.project(), "b", 5));
    assert_eq!(c.time("b").start, 20, "the window stays");
    assert_eq!(c.srcs(&[20, 49]), vec![Some(205), Some(234)]);
    c.s.undo(Actor::User);
    // Roll the a|b cut from 20 to 25: both keep their source per frame.
    c.edit(edit::roll(c.s.project(), "a", 25));
    assert_eq!((c.time("a").end, c.time("b").start), (25, 25));
    assert_eq!(c.srcs(&[19, 24, 25, 30]), vec![Some(119), Some(124), Some(205), Some(210)]);
    assert!(edit::roll(c.s.project(), "b", 30).unwrap_err().contains("no strip"), "b has no neighbour after it");
}
