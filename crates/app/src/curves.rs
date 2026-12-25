//! Curve editor (the timeline's Curves tab): the selected node's animated
//! numeric params, one curve per component, sampled with `Param::value_at`
//! so they match the renderer. Keys drag in time (whole frames) and value;
//! bezier segments show two handles mapped to the key's CSS-style ease.

use gpui::{
    AnyElement, Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, PathBuilder, Pixels, Point, ScrollDelta, ScrollWheelEvent,
    Window, canvas, div, point, prelude::*, px, size,
};
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use kompy_core::anim::{EASE_IN, EASE_IN_OUT, EASE_OUT, ease_handles, ease_point_from_handle};
use kompy_core::{Command, Interp, Node, NodeId, Param, Value};

use crate::theme;
use crate::timeline::{KeyDrag, KeyRef, LABEL_W};
use crate::workspace::Workspace;

const HIT: f32 = 7.0;

#[derive(Clone, Debug)]
pub struct CurveDrag {
    node: NodeId,
    param: String,
    comp: usize,
    start: Point<f32>,
    /// (original frame, starting component value) of each dragged key.
    keys: Vec<(i64, f64)>,
    applied_df: i64,
    view: View,
    key: String,
    moved: bool,
}

#[derive(Clone, Debug)]
pub struct HandleDrag {
    node: NodeId,
    param: String,
    comp: usize,
    /// The key whose outgoing segment the handle shapes, and the next key.
    frame: i64,
    next: i64,
    /// 0 = first handle (x1, y1), 1 = second (x2, y2).
    which: usize,
    view: View,
    key: String,
}

/// One plotted curve: a component of an animated param.
#[derive(Clone, Debug)]
struct Curve {
    param: String,
    comp: usize,
    label: String,
}

/// Maps frames and values to the canvas.
#[derive(Clone, Copy, Debug)]
struct View {
    b: Bounds<Pixels>,
    t0: f64,
    t1: f64,
    v0: f64,
    v1: f64,
}

impl View {
    fn w(&self) -> f64 {
        (f32::from(self.b.size.width) as f64).max(1.0)
    }
    fn h(&self) -> f64 {
        (f32::from(self.b.size.height) as f64).max(1.0)
    }
    fn x(&self, f: f64) -> f32 {
        f32::from(self.b.origin.x) + ((f - self.t0) / (self.t1 - self.t0) * self.w()) as f32
    }
    fn y(&self, v: f64) -> f32 {
        f32::from(self.b.origin.y) + ((1.0 - (v - self.v0) / (self.v1 - self.v0)) * self.h()) as f32
    }
    fn f_at(&self, x: f32) -> f64 {
        self.t0 + (x - f32::from(self.b.origin.x)) as f64 / self.w() * (self.t1 - self.t0)
    }
    fn v_at(&self, y: f32) -> f64 {
        self.v0 + (1.0 - (y - f32::from(self.b.origin.y)) as f64 / self.h()) * (self.v1 - self.v0)
    }
}

fn component(v: &Value, comp: usize) -> Option<f64> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Vec2(a) => a.get(comp).copied(),
        Value::Vec4(a) => a.get(comp).copied(),
        _ => None,
    }
}

fn with_component(v: &Value, comp: usize, x: f64) -> Value {
    match v {
        Value::Number(_) => Value::Number(x),
        Value::Vec2(a) => {
            let mut a = *a;
            a[comp.min(1)] = x;
            Value::Vec2(a)
        }
        Value::Vec4(a) => {
            let mut a = *a;
            a[comp.min(3)] = x;
            Value::Vec4(a)
        }
        other => other.clone(),
    }
}

fn curves_of(n: &Node) -> Vec<Curve> {
    let mut out = Vec::new();
    for (name, p) in &n.params {
        // Keyframed params, and expression-driven ones (plotted from the
        // expression's output; their keys, if any, stay editable).
        let shape = match (p.expression(), p.base()) {
            (Some(_), _) => p.value_at(0.0),
            (None, Param::Animated { keys }) if !keys.is_empty() => keys[0].value.clone(),
            _ => continue,
        };
        let comps: &[&str] = match shape {
            Value::Number(_) => &[""],
            Value::Vec2(_) => &["x", "y"],
            Value::Vec4(_) => &["r", "g", "b", "a"],
            _ => continue,
        };
        for (i, c) in comps.iter().enumerate() {
            let label = if c.is_empty() { name.clone() } else { format!("{name}.{c}") };
            out.push(Curve { param: name.clone(), comp: i, label });
        }
    }
    out
}

fn selected_node(ws: &Workspace) -> Option<&Node> {
    if ws.selection.len() != 1 {
        return None;
    }
    ws.project.nodes.get(ws.selection.first()?)
}

/// "Nice" grid step (1, 2 or 5 times a power of ten) for about `target` lines.
fn nice_step(span: f64, target: f64) -> f64 {
    let raw = (span / target).max(1e-9);
    let mag = 10f64.powf(raw.log10().floor());
    let n = raw / mag;
    mag * if n < 1.5 { 1.0 } else if n < 3.5 { 2.0 } else if n < 7.5 { 5.0 } else { 10.0 }
}

/// The current view: time window, and a value range fitted to the visible
/// curves (frozen while a drag is in progress so points don't swim).
fn view_of(ws: &Workspace, n: Option<&Node>) -> View {
    let b = ws.tl.curve_bounds.get();
    match &ws.tl.drag {
        Some(KeyDrag::Curve(d)) => return View { b, ..d.view },
        Some(KeyDrag::Handle(d)) => return View { b, ..d.view },
        _ => {}
    }
    let dur = ws.project.settings.duration.max(1) as f64;
    let (t0, t1) = ws.tl.curve_window.unwrap_or((0.0, dur));
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    if let Some(n) = n {
        for c in curves_of(n) {
            let p = &n.params[&c.param];
            for k in p.keys() {
                if let Some(v) = component(&k.value, c.comp) {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
            for i in 0..=64 {
                let f = t0 + (t1 - t0) * i as f64 / 64.0;
                if let Some(v) = ws.sample_value(&n.id, &c.param, f).and_then(|v| component(&v, c.comp)) {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
        }
    }
    if !lo.is_finite() {
        (lo, hi) = (0.0, 1.0);
    }
    if hi - lo < 1e-6 {
        let pad = lo.abs() * 0.1 + 0.5;
        (lo, hi) = (lo - pad, hi + pad);
    }
    let m = (hi - lo) * 0.12;
    View { b, t0, t1, v0: lo - m, v1: hi + m }
}

/// Whether the handles of the segment leaving `frame` are shown.
fn shows_handles(ws: &Workspace, node: &str, param: &str, comp: usize, frame: i64) -> bool {
    ws.tl.active_curve.as_ref().is_some_and(|(p, c)| p == param && *c == comp)
        || ws.tl.selected.contains(&KeyRef { node: node.to_string(), param: param.to_string(), frame })
}

enum Hit {
    Key { param: String, comp: usize, frame: i64 },
    Handle { param: String, comp: usize, frame: i64, next: i64, which: usize },
}

fn hit_test(ws: &Workspace, n: &Node, v: &View, m: Point<Pixels>) -> Option<Hit> {
    let (mx, my) = (f32::from(m.x), f32::from(m.y));
    let near = |x: f32, y: f32| (x - mx).abs() <= HIT && (y - my).abs() <= HIT;
    // Handles first: they sit on top of keys.
    for c in curves_of(n) {
        let keys = n.params[&c.param].keys();
        for w in keys.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            if a.interp != Interp::Bezier || !shows_handles(ws, &n.id, &c.param, c.comp, a.frame) {
                continue;
            }
            let (Some(va), Some(vb)) = (component(&a.value, c.comp), component(&b.value, c.comp)) else { continue };
            for (which, (hf, hv)) in ease_handles(a.ease, a.frame as f64, va, b.frame as f64, vb).into_iter().enumerate() {
                if near(v.x(hf), v.y(hv)) {
                    return Some(Hit::Handle { param: c.param.clone(), comp: c.comp, frame: a.frame, next: b.frame, which });
                }
            }
        }
    }
    for c in curves_of(n) {
        for k in n.params[&c.param].keys() {
            if let Some(val) = component(&k.value, c.comp)
                && near(v.x(k.frame as f64), v.y(val))
            {
                return Some(Hit::Key { param: c.param.clone(), comp: c.comp, frame: k.frame });
            }
        }
    }
    None
}

fn on_down(ws: &mut Workspace, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Workspace>) {
    window.focus(&ws.tl.focus, cx);
    let project = ws.project.clone();
    let Some(n) = selected_node(ws).map(|n| n.id.clone()).and_then(|id| project.nodes.get(&id)) else { return };
    let view = view_of(ws, Some(n));
    let start = point(f32::from(ev.position.x), f32::from(ev.position.y));
    match hit_test(ws, n, &view, ev.position) {
        Some(Hit::Handle { param, comp, frame, next, which }) => {
            ws.tl.active_curve = Some((param.clone(), comp));
            let key = ws.next_gesture();
            ws.tl.drag = Some(KeyDrag::Handle(HandleDrag { node: n.id.clone(), param, comp, frame, next, which, view, key }));
        }
        Some(Hit::Key { param, comp, frame }) => {
            ws.tl.active_curve = Some((param.clone(), comp));
            if ev.click_count == 2 {
                ws.set_frame(frame, cx);
                return;
            }
            let r = KeyRef { node: n.id.clone(), param: param.clone(), frame };
            if ev.modifiers.shift {
                if !ws.tl.selected.remove(&r) {
                    ws.tl.selected.insert(r);
                }
            } else if !ws.tl.selected.contains(&r) {
                ws.tl.selected = [r].into();
            }
            let p = &n.params[&param];
            let keys: Vec<(i64, f64)> = ws
                .tl
                .selected
                .iter()
                .filter(|k| k.node == n.id && k.param == param)
                .filter_map(|k| p.keys().iter().find(|x| x.frame == k.frame).and_then(|x| component(&x.value, comp)).map(|v| (k.frame, v)))
                .collect();
            let key = ws.next_gesture();
            ws.tl.drag = Some(KeyDrag::Curve(CurveDrag { node: n.id.clone(), param, comp, start, keys, applied_df: 0, view, key, moved: false }));
        }
        None => {
            if !ev.modifiers.shift {
                ws.tl.selected.clear();
            }
            ws.tl.drag = Some(KeyDrag::Pan { start_x: start.x, t0: view.t0, t1: view.t1 });
        }
    }
    cx.notify();
}

/// Drag of keys in the curve editor: time (whole frames) and value.
pub fn drag_keys(ws: &mut Workspace, mut d: CurveDrag, ev: &MouseMoveEvent, cx: &mut Context<Workspace>) {
    let (mx, my) = (f32::from(ev.position.x), f32::from(ev.position.y));
    if !d.moved && (mx - d.start.x).abs() + (my - d.start.y).abs() < 3.0 {
        ws.tl.drag = Some(KeyDrag::Curve(d));
        return;
    }
    d.moved = true;
    let v = d.view;
    // Shift constrains to value only.
    let df = if ev.modifiers.shift { 0 } else { ((mx - d.start.x) as f64 / v.w() * (v.t1 - v.t0)).round() as i64 };
    let dv = -((my - d.start.y) as f64) / v.h() * (v.v1 - v.v0);
    if df != d.applied_df && ws.move_selected_keys(df - d.applied_df, Some(d.key.clone()), cx) {
        d.applied_df = df;
    }
    let Some(p) = ws.project.nodes.get(&d.node).and_then(|n| n.params.get(&d.param)).cloned() else {
        ws.tl.drag = Some(KeyDrag::Curve(d));
        return;
    };
    let commands: Vec<Command> = d
        .keys
        .iter()
        .filter_map(|(orig, start)| {
            let frame = orig + d.applied_df;
            let k = p.keys().iter().find(|k| k.frame == frame)?;
            Some(Command::SetKeyframe {
                node: d.node.clone(),
                param: d.param.clone(),
                frame,
                value: with_component(&k.value, d.comp, start + dv),
                interp: None,
                ease: None,
            })
        })
        .collect();
    if !commands.is_empty() {
        ws.apply(Command::Batch { commands }, Some(d.key.clone()), cx);
    }
    ws.tl.drag = Some(KeyDrag::Curve(d));
}

/// Drag of a bezier handle: updates the key's ease (x clamped to [0, 1]).
pub fn drag_handle(ws: &mut Workspace, d: HandleDrag, ev: &MouseMoveEvent, cx: &mut Context<Workspace>) {
    let Some(p) = ws.project.nodes.get(&d.node).and_then(|n| n.params.get(&d.param)).cloned() else { return };
    let (Some(a), Some(b)) = (p.keys().iter().find(|k| k.frame == d.frame), p.keys().iter().find(|k| k.frame == d.next)) else { return };
    let (Some(va), Some(vb)) = (component(&a.value, d.comp), component(&b.value, d.comp)) else { return };
    let v = d.view;
    let (f, val) = (v.f_at(f32::from(ev.position.x)), v.v_at(f32::from(ev.position.y)));
    let (x, y) = ease_point_from_handle(f, val, a.frame as f64, va, b.frame as f64, vb, v.v1 - v.v0);
    let mut ease = a.ease;
    ease[d.which * 2] = x;
    ease[d.which * 2 + 1] = y;
    let cmd = Command::SetKeyframe {
        node: d.node.clone(),
        param: d.param.clone(),
        frame: d.frame,
        value: a.value.clone(),
        interp: Some(Interp::Bezier),
        ease: Some(ease),
    };
    ws.apply(cmd, Some(d.key.clone()), cx);
    ws.tl.drag = Some(KeyDrag::Handle(d));
}

fn on_scroll(ws: &mut Workspace, ev: &ScrollWheelEvent, cx: &mut Context<Workspace>) {
    let view = view_of(ws, None);
    let (dx, dy) = match ev.delta {
        ScrollDelta::Pixels(d) => (f32::from(d.x) as f64, f32::from(d.y) as f64),
        ScrollDelta::Lines(d) => (d.x as f64 * 20.0, d.y as f64 * 20.0),
    };
    let span = view.t1 - view.t0;
    if dx.abs() > dy.abs() {
        // Horizontal scroll pans.
        let df = -dx / view.w() * span;
        ws.tl.curve_window = Some((view.t0 + df, view.t1 + df));
    } else {
        zoom_time(ws, &view, (dy * 0.01).exp(), ev.position.x);
    }
    cx.notify();
}

fn zoom_time(ws: &mut Workspace, view: &View, factor: f64, at: Pixels) {
    let f = view.f_at(f32::from(at));
    let span = ((view.t1 - view.t0) * factor).clamp(4.0, 100_000.0);
    let t = (f - view.t0) / (view.t1 - view.t0);
    ws.tl.curve_window = Some((f - t * span, f - t * span + span));
}

fn key_menu(cx: &mut Context<Workspace>) -> impl Fn(gpui_component::menu::PopupMenu, &mut Window, &mut Context<gpui_component::menu::PopupMenu>) -> gpui_component::menu::PopupMenu + 'static {
    let entity = cx.entity();
    move |menu, window, _| {
        let item = |label: &'static str, interp: Interp, ease: Option<[f64; 4]>| {
            PopupMenuItem::new(label).on_click(window.listener_for(&entity, move |ws, _, _, cx| ws.set_selected_interp(interp, ease, cx)))
        };
        menu.item(item("Hold", Interp::Hold, None))
            .item(item("Linear", Interp::Linear, None))
            .item(item("Bezier", Interp::Bezier, None))
            .separator()
            .item(item("Ease in", Interp::Bezier, Some(EASE_IN)))
            .item(item("Ease out", Interp::Bezier, Some(EASE_OUT)))
            .item(item("Ease in-out", Interp::Bezier, Some(EASE_IN_OUT)))
            .item(item("Overshoot", Interp::Bezier, Some(kompy_core::anim::EASE_BACK_OUT)))
            .item(item("Spring", Interp::Spring, Some([0.5, 0.0, 0.0, 0.0])))
            .item(item("Spring (bouncy)", Interp::Spring, Some([0.8, 0.0, 0.0, 0.0])))
            .separator()
            .item(PopupMenuItem::new("Fit view").on_click(window.listener_for(&entity, |ws, _, _, cx| {
                ws.tl.curve_window = None;
                cx.notify();
            })))
            .item(PopupMenuItem::new("Delete keys").icon(theme::ricon("trash")).on_click(window.listener_for(&entity, |ws, _, _, cx| ws.delete_selected_keys(cx))))
    }
}

/// Polygon helper for diamond markers.
fn diamond(c: Point<Pixels>, r: f32) -> Option<gpui::Path<Pixels>> {
    let mut b = PathBuilder::fill();
    b.move_to(point(c.x, c.y - px(r)));
    b.line_to(point(c.x + px(r), c.y));
    b.line_to(point(c.x, c.y + px(r)));
    b.line_to(point(c.x - px(r), c.y));
    b.close();
    b.build().ok()
}

pub fn render(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let project = ws.project.clone();
    let node = selected_node(ws).map(|n| n.id.clone()).and_then(|id| project.nodes.get(&id));
    let Some(n) = node else {
        return div().flex_1().p_3().text_color(theme::gray(9)).child("Select one node with keyframes to edit its curves").into_any_element();
    };
    let curves = curves_of(n);
    if curves.is_empty() {
        return div()
            .flex_1()
            .p_3()
            .text_color(theme::gray(9))
            .child(format!("{} has no animated number, point or color params. Add keyframes in the inspector.", n.name))
            .into_any_element();
    }
    let view = view_of(ws, Some(n));
    let active = ws.tl.active_curve.clone();
    let frame = ws.frame as f64;

    // Precompute everything the paint closure draws, in canvas-relative
    // terms (fractions), so it can be laid out against the painted bounds.
    struct Line {
        pts: Vec<(f64, f64)>,
        strong: bool,
    }
    struct Mark {
        f: f64,
        v: f64,
        interp: Interp,
        selected: bool,
    }
    struct HandleLine {
        key: (f64, f64),
        handle: (f64, f64),
    }
    let mut lines = Vec::new();
    let mut marks = Vec::new();
    let mut handles = Vec::new();
    let steps = 240;
    for c in &curves {
        let p = &n.params[&c.param];
        let strong = active.as_ref().is_some_and(|(pp, cc)| *pp == c.param && *cc == c.comp);
        let pts = (0..=steps)
            .filter_map(|i| {
                let f = view.t0 + (view.t1 - view.t0) * i as f64 / steps as f64;
                ws.sample_value(&n.id, &c.param, f).and_then(|v| component(&v, c.comp)).map(|v| (f, v))
            })
            .collect();
        lines.push(Line { pts, strong });
        let keys = p.keys();
        for (i, k) in keys.iter().enumerate() {
            let Some(v) = component(&k.value, c.comp) else { continue };
            let selected = ws.tl.selected.contains(&KeyRef { node: n.id.clone(), param: c.param.clone(), frame: k.frame });
            marks.push(Mark { f: k.frame as f64, v, interp: k.interp, selected });
            if k.interp == Interp::Bezier
                && let Some(next) = keys.get(i + 1)
                && let Some(vn) = component(&next.value, c.comp)
                && shows_handles(ws, &n.id, &c.param, c.comp, k.frame)
            {
                let [h1, h2] = ease_handles(k.ease, k.frame as f64, v, next.frame as f64, vn);
                handles.push(HandleLine { key: (k.frame as f64, v), handle: h1 });
                handles.push(HandleLine { key: (next.frame as f64, vn), handle: h2 });
            }
        }
    }
    // Draw strong curves last so they sit on top.
    lines.sort_by_key(|l| l.strong);

    let vstep = nice_step(view.v1 - view.v0, 5.0);
    let fstep = nice_step(view.t1 - view.t0, 8.0).max(1.0);
    let value_labels: Vec<AnyElement> = {
        let mut out = Vec::new();
        let mut v = (view.v0 / vstep).ceil() * vstep;
        while v <= view.v1 {
            let t = ((view.v1 - v) / (view.v1 - view.v0)) as f32;
            out.push(
                div()
                    .absolute()
                    .top(gpui::relative(t))
                    .left(px(4.0))
                    .mt(px(-14.0))
                    .text_size(px(10.0))
                    .text_color(theme::gray(9))
                    .child(crate::workspace::trim_num(v))
                    .into_any_element(),
            );
            v += vstep;
        }
        out
    };
    let frame_labels: Vec<AnyElement> = {
        let mut out = Vec::new();
        let mut f = (view.t0 / fstep).ceil() * fstep;
        while f <= view.t1 {
            let t = ((f - view.t0) / (view.t1 - view.t0)) as f32;
            out.push(
                div().absolute().bottom(px(2.0)).left(gpui::relative(t)).ml(px(3.0)).text_size(px(10.0)).text_color(theme::gray(9)).child(format!("{}", f as i64)).into_any_element(),
            );
            f += fstep;
        }
        out
    };

    let bounds_cell = ws.tl.curve_bounds.clone();
    let (t0, t1, v0, v1) = (view.t0, view.t1, view.v0, view.v1);
    let plot = canvas(
        move |b, _, _| bounds_cell.set(b),
        move |b, _, window, _| {
            let v = View { b, t0, t1, v0, v1 };
            let o = b.origin;
            let (w, h) = (b.size.width, b.size.height);
            // Grid.
            let mut gv = (v0 / vstep).ceil() * vstep;
            while gv <= v1 {
                let y = px(v.y(gv));
                let zero = gv.abs() < vstep * 1e-6;
                window.paint_quad(gpui::PaintQuad::new(Bounds::new(point(o.x, y), size(w, px(1.0)))).background(if zero { theme::gray(6) } else { theme::gray(4) }));
                gv += vstep;
            }
            let mut gf = (t0 / fstep).ceil() * fstep;
            while gf <= t1 {
                let x = px(v.x(gf));
                window.paint_quad(gpui::PaintQuad::new(Bounds::new(point(x, o.y), size(px(1.0), h))).background(theme::gray(3)));
                gf += fstep;
            }
            // Curves.
            for line in &lines {
                let mut pb = PathBuilder::stroke(px(if line.strong { 2.0 } else { 1.25 }));
                for (i, (f, val)) in line.pts.iter().enumerate() {
                    let p = point(px(v.x(*f)), px(v.y(*val)));
                    if i == 0 { pb.move_to(p) } else { pb.line_to(p) }
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, if line.strong { theme::gray(12) } else { theme::gray(8) });
                }
            }
            // Handles.
            for hl in &handles {
                let a = point(px(v.x(hl.key.0)), px(v.y(hl.key.1)));
                let c = point(px(v.x(hl.handle.0)), px(v.y(hl.handle.1)));
                let mut pb = PathBuilder::stroke(px(1.0));
                pb.move_to(a);
                pb.line_to(c);
                if let Ok(path) = pb.build() {
                    window.paint_path(path, theme::gray(9));
                }
                window.paint_quad(
                    gpui::PaintQuad::new(Bounds::new(point(c.x - px(4.0), c.y - px(4.0)), size(px(8.0), px(8.0))))
                        .corner_radii(px(4.0))
                        .background(theme::gray(2))
                        .border_widths(px(1.5))
                        .border_color(theme::gray(12)),
                );
            }
            // Keys: hold = square, linear = diamond, bezier = circle.
            for m in &marks {
                let c = point(px(v.x(m.f)), px(v.y(m.v)));
                let fill = if m.selected { theme::gray(12) } else { theme::gray(10) };
                match m.interp {
                    Interp::Linear => {
                        if let Some(p) = diamond(c, 6.0) {
                            window.paint_path(p, theme::gray(1));
                        }
                        if let Some(p) = diamond(c, 4.5) {
                            window.paint_path(p, fill);
                        }
                    }
                    Interp::Spring => {
                        window.paint_quad(
                            gpui::PaintQuad::new(Bounds::new(point(c.x - px(5.0), c.y - px(5.0)), size(px(10.0), px(10.0))))
                                .corner_radii(px(5.0))
                                .background(theme::gray(2))
                                .border_widths(px(2.0))
                                .border_color(fill),
                        );
                    }
                    Interp::Hold | Interp::Bezier => {
                        let r = if m.interp == Interp::Bezier { px(5.0) } else { px(1.0) };
                        window.paint_quad(
                            gpui::PaintQuad::new(Bounds::new(point(c.x - px(5.0), c.y - px(5.0)), size(px(10.0), px(10.0))))
                                .corner_radii(r)
                                .background(fill)
                                .border_widths(px(1.0))
                                .border_color(theme::gray(1)),
                        );
                    }
                }
            }
            // Playhead.
            if frame >= t0 && frame <= t1 {
                let x = px(v.x(frame + 0.5));
                window.paint_quad(gpui::PaintQuad::new(Bounds::new(point(x, o.y), size(px(1.0), h))).background(theme::gray(12)));
            }
        },
    )
    .absolute()
    .size_full();

    let legend: Vec<AnyElement> = curves
        .iter()
        .map(|c| {
            let is_active = active.as_ref().is_some_and(|(p, cc)| *p == c.param && *cc == c.comp);
            let key = (c.param.clone(), c.comp);
            div()
                .id(gpui::SharedString::from(format!("curve-{}-{}", c.param, c.comp)))
                .h(px(24.0))
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .when(is_active, |d| d.bg(theme::gray(4)))
                .hover(|d| d.bg(theme::gray(3)))
                .child(div().w(px(12.0)).h(px(2.0)).bg(if is_active { theme::gray(12) } else { theme::gray(8) }))
                .child(div().text_color(if is_active { theme::gray(12) } else { theme::gray(10) }).child(c.label.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, _, _, cx| {
                        ws.tl.active_curve = Some(key.clone());
                        cx.notify();
                    }),
                )
                .into_any_element()
        })
        .collect();

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .child(
            div()
                .id("curve-legend")
                .w(px(LABEL_W))
                .flex_none()
                .border_r_1()
                .border_color(theme::gray(4))
                .overflow_y_scroll()
                .py_1()
                .child(div().px_3().pb_1().text_size(px(11.0)).text_color(theme::gray(9)).child(n.name.clone()))
                .children(legend),
        )
        .child(
            div()
                .id("curve-plot")
                .flex_1()
                .relative()
                .mx_3()
                .my_2()
                .overflow_hidden()
                .cursor_crosshair()
                .child(plot)
                .children(value_labels)
                .children(frame_labels)
                .on_mouse_down(MouseButton::Left, cx.listener(|ws, ev: &MouseDownEvent, window, cx| on_down(ws, ev, window, cx)))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|ws, ev: &MouseDownEvent, window, cx| {
                        window.focus(&ws.tl.focus, cx);
                        let project = ws.project.clone();
                        let Some(n) = selected_node(ws).map(|n| n.id.clone()).and_then(|id| project.nodes.get(&id)) else { return };
                        let view = view_of(ws, Some(n));
                        if let Some(Hit::Key { param, frame, .. }) = hit_test(ws, n, &view, ev.position) {
                            let r = KeyRef { node: n.id.clone(), param, frame };
                            if !ws.tl.selected.contains(&r) {
                                ws.tl.selected = [r].into();
                            }
                            cx.notify();
                        }
                    }),
                )
                .on_scroll_wheel(cx.listener(|ws, ev: &ScrollWheelEvent, _, cx| on_scroll(ws, ev, cx)))
                .on_pinch(cx.listener(|ws, ev: &gpui::PinchEvent, _, cx| {
                    let view = view_of(ws, None);
                    zoom_time(ws, &view, (1.0 - ev.delta as f64).max(0.2), ev.position.x);
                    cx.notify();
                }))
                .context_menu(key_menu(cx)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View { b: Bounds::new(point(px(100.0), px(50.0)), size(px(200.0), px(100.0))), t0: 0.0, t1: 20.0, v0: -1.0, v1: 1.0 }
    }

    #[test]
    fn view_maps_round_trip() {
        let v = view();
        assert_eq!(v.x(0.0), 100.0);
        assert_eq!(v.x(20.0), 300.0);
        assert_eq!(v.y(1.0), 50.0);
        assert_eq!(v.y(-1.0), 150.0);
        assert!((v.f_at(v.x(7.5)) - 7.5).abs() < 1e-6);
        assert!((v.v_at(v.y(0.3)) - 0.3).abs() < 1e-6);
    }

    #[test]
    fn nice_steps() {
        assert_eq!(nice_step(10.0, 5.0), 2.0);
        assert_eq!(nice_step(1.0, 5.0), 0.2);
        assert_eq!(nice_step(300.0, 8.0), 50.0);
    }

    #[test]
    fn component_edit() {
        let v = Value::Vec4([0.1, 0.2, 0.3, 1.0]);
        assert_eq!(component(&v, 2), Some(0.3));
        assert_eq!(with_component(&v, 1, 0.9), Value::Vec4([0.1, 0.9, 0.3, 1.0]));
        assert_eq!(with_component(&Value::Number(1.0), 0, 2.0), Value::Number(2.0));
    }
}
