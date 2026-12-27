//! On-canvas tools in the viewer (Figma-style): move with handles and
//! gizmos, hand, pen, rectangle, ellipse and text, plus bezier path editing.
//!
//! Positions and path points are project pixels relative to the frame
//! centre (gradient start/end are relative to the top-left corner, as the
//! gradient shader reads them). Every edit goes through `Workspace::apply`
//! with one merge key per gesture, so each drag is one undo step.

use std::collections::BTreeMap;

use gpui::{Bounds, Context, KeyDownEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Window, point, px, size};
use kompy_core::{BezierPath, Command, Node, NodeId, Param, PathPoint, Value, new_id};

use crate::theme;
use crate::workspace::{Drag, Workspace};

// ---- geometry -----------------------------------------------------------------

pub type V2 = [f64; 2];

fn add(a: V2, b: V2) -> V2 {
    [a[0] + b[0], a[1] + b[1]]
}
fn sub(a: V2, b: V2) -> V2 {
    [a[0] - b[0], a[1] - b[1]]
}
fn mul(a: V2, k: f64) -> V2 {
    [a[0] * k, a[1] * k]
}
fn len(a: V2) -> f64 {
    (a[0] * a[0] + a[1] * a[1]).sqrt()
}
fn lerp(a: V2, b: V2, t: f64) -> V2 {
    add(a, mul(sub(b, a), t))
}

/// Rotates by `deg` degrees the way the shaders do (y down, so positive is
/// clockwise on screen).
pub fn rot(v: V2, deg: f64) -> V2 {
    let (s, c) = deg.to_radians().sin_cos();
    [c * v[0] - s * v[1], s * v[0] + c * v[1]]
}

/// Project pixels (centre-relative) <-> window pixels for the viewer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewMap {
    /// Window position of the frame's top-left corner.
    pub origin: V2,
    /// Window pixels per project pixel.
    pub scale: f64,
    pub width: f64,
    pub height: f64,
}

impl ViewMap {
    /// `zoom` is device pixels per project pixel (None = fit with a margin);
    /// `scale_factor` converts device to window pixels.
    pub fn new(bounds_origin: V2, bounds_size: V2, width: f64, height: f64, zoom: Option<f32>, scale_factor: f32, pan: V2) -> Self {
        let scale = match zoom {
            Some(z) => z as f64 / scale_factor as f64,
            None => ((bounds_size[0] - 32.0) / width).min((bounds_size[1] - 32.0) / height),
        }
        .max(0.01);
        let origin = [
            bounds_origin[0] + (bounds_size[0] - width * scale) / 2.0 + pan[0],
            bounds_origin[1] + (bounds_size[1] - height * scale) / 2.0 + pan[1],
        ];
        Self { origin, scale, width, height }
    }

    pub fn to_screen(&self, p: V2) -> V2 {
        [self.origin[0] + (p[0] + self.width / 2.0) * self.scale, self.origin[1] + (p[1] + self.height / 2.0) * self.scale]
    }

    pub fn to_project(&self, q: V2) -> V2 {
        [(q[0] - self.origin[0]) / self.scale - self.width / 2.0, (q[1] - self.origin[1]) / self.scale - self.height / 2.0]
    }

    /// Snaps a project point to the frame centre or edges when within
    /// `tol` window pixels, per axis.
    pub fn snap(&self, p: V2, tol: f64) -> V2 {
        let t = tol / self.scale;
        let snap1 = |v: f64, half: f64| [0.0, -half, half].into_iter().find(|s| (v - s).abs() <= t).unwrap_or(v);
        [snap1(p[0], self.width / 2.0), snap1(p[1], self.height / 2.0)]
    }
}

fn cubic(p0: V2, p1: V2, p2: V2, p3: V2, t: f64) -> V2 {
    let a = lerp(p0, p1, t);
    let b = lerp(p1, p2, t);
    let c = lerp(p2, p3, t);
    lerp(lerp(a, b, t), lerp(b, c, t), t)
}

/// Control points of segment `i` (from point i to point i+1, wrapping).
fn segment(path: &BezierPath, i: usize) -> (V2, V2, V2, V2) {
    let a = &path.points[i];
    let b = &path.points[(i + 1) % path.points.len()];
    (a.pos, add(a.pos, a.out_handle), add(b.pos, b.in_handle), b.pos)
}

fn segment_count(path: &BezierPath) -> usize {
    match path.points.len() {
        0 | 1 => 0,
        n if path.closed => n,
        n => n - 1,
    }
}

/// Splits segment `i` at `t` (de Casteljau), inserting a point that keeps
/// the curve's shape. Returns the new point's index.
pub fn insert_point(path: &mut BezierPath, i: usize, t: f64, id: String) -> usize {
    let n = path.points.len();
    let j = (i + 1) % n;
    let (p0, p1, p2, p3) = segment(path, i);
    let q0 = lerp(p0, p1, t);
    let q1 = lerp(p1, p2, t);
    let q2 = lerp(p2, p3, t);
    let r0 = lerp(q0, q1, t);
    let r1 = lerp(q1, q2, t);
    let s = lerp(r0, r1, t);
    path.points[i].out_handle = sub(q0, p0);
    path.points[j].in_handle = sub(q2, p3);
    let new = PathPoint { id, pos: s, in_handle: sub(r0, s), out_handle: sub(r1, s) };
    path.points.insert(i + 1, new);
    i + 1
}

/// Nearest point on the path to `q` (window px): (segment, t, distance px).
pub fn nearest_on_path(path: &BezierPath, map: &ViewMap, q: V2) -> Option<(usize, f64, f64)> {
    let mut best: Option<(usize, f64, f64)> = None;
    for i in 0..segment_count(path) {
        let (p0, p1, p2, p3) = segment(path, i);
        for k in 1..64 {
            let t = k as f64 / 64.0;
            let d = len(sub(map.to_screen(cubic(p0, p1, p2, p3, t)), q));
            if best.is_none_or(|b| d < b.2) {
                best = Some((i, t, d));
            }
        }
    }
    best
}

/// A box (position, size, rotation): its four corners, clockwise from
/// top-left, in project px.
pub fn box_corners(center: V2, dims: V2, deg: f64) -> [V2; 4] {
    let h = [dims[0] / 2.0, dims[1] / 2.0];
    [[-h[0], -h[1]], [h[0], -h[1]], [h[0], h[1]], [-h[0], h[1]]].map(|c| add(center, rot(c, deg)))
}

/// Resizes a rotated box by dragging corner `k` to `m`, keeping the opposite
/// corner fixed. `uniform` keeps the aspect ratio. Returns (center, dims).
pub fn resize_box(center: V2, dims: V2, deg: f64, k: usize, m: V2, uniform: bool) -> (V2, V2) {
    let fixed = box_corners(center, dims, deg)[(k + 2) % 4];
    let mut v = rot(sub(m, fixed), -deg);
    if uniform && dims[0].abs() > 1e-9 && dims[1].abs() > 1e-9 {
        let f = (v[0].abs() / dims[0].abs()).max(v[1].abs() / dims[1].abs());
        v = [dims[0].abs() * f * v[0].signum(), dims[1].abs() * f * v[1].signum()];
    }
    (add(fixed, rot(mul(v, 0.5), deg)), [v[0].abs().max(1.0), v[1].abs().max(1.0)])
}

/// The transform node's forward map: anchor + translate + R * S * (p - anchor).
pub fn transform_point(p: V2, translate: V2, deg: f64, scale: V2, anchor: V2) -> V2 {
    let d = sub(p, anchor);
    add(add(anchor, translate), rot([d[0] * scale[0], d[1] * scale[1]], deg))
}

/// New `scale_xy` when a transformed frame corner `corner` is dragged to `m`.
pub fn scale_from_drag(corner: V2, m: V2, translate: V2, deg: f64, scale0: V2, anchor: V2, uniform: bool) -> V2 {
    let local = rot(sub(m, add(anchor, translate)), -deg);
    let base = sub(corner, anchor);
    let ax = |l: f64, b: f64, s0: f64| if b.abs() < 1e-9 { s0 } else { l / b };
    let s = [ax(local[0], base[0], scale0[0]), ax(local[1], base[1], scale0[1])];
    if uniform {
        let k = len(s) / len(scale0).max(1e-9);
        [scale0[0] * k, scale0[1] * k]
    } else {
        s
    }
}

/// Angle (degrees, screen convention) from `pivot` to `p`.
pub fn angle(pivot: V2, p: V2) -> f64 {
    (p[1] - pivot[1]).atan2(p[0] - pivot[0]).to_degrees()
}

pub fn snap_angle(deg: f64, step: f64) -> f64 {
    (deg / step).round() * step
}

// ---- state --------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Move,
    Hand,
    Pen,
    Rect,
    Ellipse,
    Text,
}

impl Tool {
    pub const ALL: [(Tool, &'static str, &'static str, &'static str); 6] = [
        (Tool::Move, "cursor", "Move (V)", "v"),
        (Tool::Hand, "hand", "Hand (H)", "h"),
        (Tool::Pen, "pen", "Pen (P)", "p"),
        (Tool::Rect, "square", "Rectangle (R), Alt for a mask", "r"),
        (Tool::Ellipse, "circle", "Ellipse (O), Alt for a mask", "o"),
        (Tool::Text, "text", "Text (T)", "t"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Point,
    In,
    Out,
}

#[derive(Clone, Debug, Default)]
enum Gesture {
    #[default]
    None,
    /// A point param handle.
    Point { node: NodeId, param: String, topleft: bool, key: String },
    /// Box gizmo (position/dimensions/rotation kinds).
    BoxMove { node: NodeId, grab: V2, center0: V2, key: String },
    BoxResize { node: NodeId, corner: usize, center0: V2, dims0: V2, deg: f64, key: String },
    BoxRotate { node: NodeId, center: V2, start: f64, deg0: f64, key: String },
    /// Transform node gizmo.
    XfMove { node: NodeId, grab: V2, t0: V2, key: String },
    XfScale { node: NodeId, corner: V2, t: V2, deg: f64, s0: V2, anchor: V2, key: String },
    XfRotate { node: NodeId, pivot: V2, start: f64, deg0: f64, key: String },
    /// Path point or handle.
    PathEdit { node: NodeId, param: String, index: usize, part: Part, key: String },
    /// Rectangle / ellipse tool drag.
    Box { start: V2, now: V2 },
    /// Pen: pulling the handles of the point just placed.
    PenDrag,
}

#[derive(Default)]
pub struct Tools {
    pub tool: Tool,
    /// Mapping from the last viewer render (events use it).
    pub map: Option<ViewMap>,
    gesture: Gesture,
    /// Pen points being placed (project px).
    pen: Vec<PathPoint>,
    /// Selected path point: (node, index).
    selected_point: Option<(NodeId, usize)>,
    /// Last mouse position over the viewer (window px), for the pen preview.
    hover: Option<V2>,
    /// A text node whose text field should take focus on the next render.
    pub focus_text: Option<NodeId>,
}

fn v2(p: gpui::Point<Pixels>) -> V2 {
    [f32::from(p.x) as f64, f32::from(p.y) as f64]
}

const HANDLE_PX: f64 = 7.0;

// ---- param access -------------------------------------------------------------

fn param_v2(n: &Node, name: &str, frame: f64) -> Option<V2> {
    n.param_at(name, frame).and_then(|v| v.as_vec2())
}
fn param_f(n: &Node, name: &str, frame: f64) -> Option<f64> {
    n.param_at(name, frame).and_then(|v| v.as_f64())
}

/// Sets a param from a gesture: a keyframe at the current frame when the
/// param is animated, else its static value.
fn set_value(ws: &mut Workspace, node: &str, param: &str, value: Value, key: &str, cx: &mut Context<Workspace>) {
    let animated = ws.project.nodes.get(node).and_then(|n| n.params.get(param)).is_some_and(Param::is_animated);
    let cmd = if animated {
        Command::SetKeyframe { node: node.into(), param: param.into(), frame: ws.frame, value, interp: None, ease: None }
    } else {
        Command::SetParam { node: node.into(), param: param.into(), value: Param::Static(value) }
    };
    ws.apply(cmd, Some(key.to_string()), cx);
}

fn set_values(ws: &mut Workspace, node: &str, values: Vec<(&str, Value)>, key: &str, cx: &mut Context<Workspace>) {
    let frame = ws.frame;
    let commands = {
        let Some(n) = ws.project.nodes.get(node) else { return };
        values
            .into_iter()
            .map(|(param, value)| {
                if n.params.get(param).is_some_and(Param::is_animated) {
                    Command::SetKeyframe { node: node.into(), param: param.into(), frame, value, interp: None, ease: None }
                } else {
                    Command::SetParam { node: node.into(), param: param.into(), value: Param::Static(value) }
                }
            })
            .collect()
    };
    ws.apply(Command::Batch { commands }, Some(key.to_string()), cx);
}

/// What the move tool edits on a node.
enum Editable {
    Transform,
    Box { rotation: Option<&'static str> },
    Path(&'static str),
    Points(Vec<(String, bool)>),
}

fn editable(n: &Node) -> Editable {
    let shape_kind = n.param_at("shape", 0.0).and_then(|v| v.as_str().map(String::from));
    match n.kind.as_str() {
        "transform" => Editable::Transform,
        "bezier_mask" => Editable::Path("path"),
        "shape" if shape_kind.as_deref() == Some("path") => Editable::Path("path"),
        "shape" | "rect_mask" | "ellipse_mask" => Editable::Box { rotation: Some("rotation") },
        "tracker" => Editable::Points(tracker_points(n).into_iter().map(|p| (p, false)).collect()),
        _ => {
            let topleft = n.kind == "gradient";
            let mut v: Vec<(String, bool)> = n
                .params
                .iter()
                .filter(|(name, p)| {
                    matches!(p.value_at(0.0), Value::Vec2(_)) && !matches!(name.as_str(), "scale_xy" | "anchor" | "dimensions")
                })
                .map(|(name, _)| (name.clone(), topleft))
                .collect();
            v.sort();
            Editable::Points(v)
        }
    }
}

fn to_centre(p: V2, topleft: bool, map: &ViewMap) -> V2 {
    if topleft { [p[0] - map.width / 2.0, p[1] - map.height / 2.0] } else { p }
}
fn from_centre(p: V2, topleft: bool, map: &ViewMap) -> V2 {
    if topleft { [p[0] + map.width / 2.0, p[1] + map.height / 2.0] } else { p }
}

fn selected(ws: &Workspace) -> Option<Node> {
    (ws.selection.len() == 1).then(|| ws.selection.first().and_then(|id| ws.project.nodes.get(id).cloned())).flatten()
}

/// Transform gizmo geometry: frame corners (transformed) and the pivot.
fn xf_geometry(n: &Node, frame: f64, map: &ViewMap) -> ([V2; 4], V2, V2, f64, V2, V2) {
    let t = param_v2(n, "translate", frame).unwrap_or([0.0, 0.0]);
    let deg = param_f(n, "rotate", frame).unwrap_or(0.0);
    let s = param_v2(n, "scale_xy", frame).unwrap_or([1.0, 1.0]);
    let a = param_v2(n, "anchor", frame).unwrap_or([0.0, 0.0]);
    let base = box_corners([0.0, 0.0], [map.width, map.height], 0.0);
    (base.map(|c| transform_point(c, t, deg, s, a)), add(a, t), t, deg, s, a)
}

fn rotation_handle(corners: &[V2; 4], map: &ViewMap) -> V2 {
    // Above the top edge's midpoint, 28 window px out.
    let mid = lerp(corners[0], corners[1], 0.5);
    let centre = lerp(corners[0], corners[2], 0.5);
    let dir = sub(mid, centre);
    let d = len(dir).max(1e-9);
    add(mid, mul(dir, 28.0 / map.scale / d))
}

fn inside_quad(q: V2, c: &[V2; 4]) -> bool {
    let mut sign = 0.0;
    for i in 0..4 {
        let a = c[i];
        let b = c[(i + 1) % 4];
        let cross = (b[0] - a[0]) * (q[1] - a[1]) - (b[1] - a[1]) * (q[0] - a[0]);
        if cross.abs() < 1e-12 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    true
}

// ---- events -------------------------------------------------------------------

/// Viewer mouse-down. Returns true when a tool handled it.
pub fn mouse_down(ws: &mut Workspace, ev: &MouseDownEvent, cx: &mut Context<Workspace>) -> bool {
    let Some(map) = ws.tools.map else { return false };
    let q = v2(ev.position);
    let p = map.to_project(q);
    let frame = ws.frame as f64;
    let key = ws.next_gesture();
    if ws.tools.tool == Tool::Hand || ws.space_pan() {
        ws.drag = Drag::ViewerPan { start: ev.position, pan0: ws.viewer_pan };
        return true;
    }
    match ws.tools.tool {
        Tool::Hand => unreachable!(),
        Tool::Pen => {
            if ws.tools.pen.len() >= 3 && len(sub(map.to_screen(ws.tools.pen[0].pos), q)) <= HANDLE_PX {
                finish_pen(ws, true, cx);
                return true;
            }
            ws.tools.pen.push(PathPoint { id: new_id("p"), pos: p, in_handle: [0.0, 0.0], out_handle: [0.0, 0.0] });
            ws.tools.gesture = Gesture::PenDrag;
            cx.notify();
            true
        }
        Tool::Rect | Tool::Ellipse => {
            ws.tools.gesture = Gesture::Box { start: p, now: p };
            true
        }
        Tool::Text => {
            create_layer(ws, "text", [("position".to_string(), Value::Vec2(p))].into(), cx);
            if let Some(id) = ws.selection.first().cloned() {
                ws.tools.focus_text = Some(id);
            }
            ws.tools.tool = Tool::Move;
            true
        }
        Tool::Move => {
            let Some(n) = selected(ws) else { return false };
            let hit = |a: V2| len(sub(map.to_screen(a), q)) <= HANDLE_PX;
            match editable(&n) {
                Editable::Transform => {
                    let (corners, pivot, t, deg, s, a) = xf_geometry(&n, frame, &map);
                    if hit(rotation_handle(&corners, &map)) {
                        ws.tools.gesture = Gesture::XfRotate { node: n.id.clone(), pivot, start: angle(pivot, p), deg0: deg, key };
                        return true;
                    }
                    let base = box_corners([0.0, 0.0], [map.width, map.height], 0.0);
                    if let Some(k) = (0..4).find(|k| hit(corners[*k])) {
                        ws.tools.gesture = Gesture::XfScale { node: n.id.clone(), corner: base[k], t, deg, s0: s, anchor: a, key };
                        return true;
                    }
                    if inside_quad(p, &corners) {
                        ws.tools.gesture = Gesture::XfMove { node: n.id.clone(), grab: p, t0: t, key };
                        return true;
                    }
                    false
                }
                Editable::Box { rotation } => {
                    let c = param_v2(&n, "position", frame).unwrap_or([0.0, 0.0]);
                    let d = param_v2(&n, "dimensions", frame).unwrap_or([100.0, 100.0]);
                    let deg = rotation.and_then(|r| param_f(&n, r, frame)).unwrap_or(0.0);
                    let corners = box_corners(c, d, deg);
                    if rotation.is_some() && hit(rotation_handle(&corners, &map)) {
                        ws.tools.gesture = Gesture::BoxRotate { node: n.id.clone(), center: c, start: angle(c, p), deg0: deg, key };
                        return true;
                    }
                    if let Some(k) = (0..4).find(|k| hit(corners[*k])) {
                        ws.tools.gesture = Gesture::BoxResize { node: n.id.clone(), corner: k, center0: c, dims0: d, deg, key };
                        return true;
                    }
                    if inside_quad(p, &corners) {
                        ws.tools.gesture = Gesture::BoxMove { node: n.id.clone(), grab: p, center0: c, key };
                        return true;
                    }
                    false
                }
                Editable::Path(param) => {
                    let Some(path) = n.param_at(param, frame).and_then(|v| v.as_path().cloned()) else { return false };
                    // Handles of the selected point first, then points.
                    if let Some((sn, i)) = &ws.tools.selected_point
                        && *sn == n.id
                        && let Some(pt) = path.points.get(*i)
                    {
                        for (part, off) in [(Part::In, pt.in_handle), (Part::Out, pt.out_handle)] {
                            if len(off) > 1e-9 && hit(add(pt.pos, off)) {
                                ws.tools.gesture = Gesture::PathEdit { node: n.id.clone(), param: param.into(), index: *i, part, key };
                                return true;
                            }
                        }
                    }
                    if let Some(i) = path.points.iter().position(|pt| hit(pt.pos)) {
                        ws.tools.selected_point = Some((n.id.clone(), i));
                        ws.tools.gesture = Gesture::PathEdit { node: n.id.clone(), param: param.into(), index: i, part: Part::Point, key };
                        cx.notify();
                        return true;
                    }
                    if let Some((seg, t, d)) = nearest_on_path(&path, &map, q)
                        && d <= HANDLE_PX
                    {
                        let mut path = path;
                        let i = insert_point(&mut path, seg, t, new_id("p"));
                        set_value(ws, &n.id, param, Value::Path(path), &key, cx);
                        ws.tools.selected_point = Some((n.id.clone(), i));
                        ws.tools.gesture = Gesture::PathEdit { node: n.id.clone(), param: param.into(), index: i, part: Part::Point, key };
                        return true;
                    }
                    false
                }
                Editable::Points(params) => {
                    for (name, topleft) in params {
                        if let Some(v) = param_v2(&n, &name, frame)
                            && hit(to_centre(v, topleft, &map))
                        {
                            ws.tools.gesture = Gesture::Point { node: n.id.clone(), param: name, topleft, key };
                            return true;
                        }
                    }
                    false
                }
            }
        }
    }
}

/// Called first from the workspace's mouse-move. True = consumed.
pub fn mouse_move(ws: &mut Workspace, ev: &MouseMoveEvent, cx: &mut Context<Workspace>) -> bool {
    let Some(map) = ws.tools.map else { return false };
    let q = v2(ev.position);
    if ws.tools.tool == Tool::Pen {
        ws.tools.hover = Some(q);
        if matches!(ws.tools.gesture, Gesture::None) {
            cx.notify();
            return false;
        }
    }
    let gesture = ws.tools.gesture.clone();
    if matches!(gesture, Gesture::None) {
        return false;
    }
    let p = map.to_project(q);
    let frame = ws.frame as f64;
    let shift = ev.modifiers.shift;
    ws.interacting = true;
    match gesture {
        Gesture::None => {}
        Gesture::Point { node, param, topleft, key } => {
            let v = from_centre(map.snap(p, 6.0), topleft, &map);
            set_value(ws, &node, &param, Value::Vec2(v), &key, cx);
        }
        Gesture::BoxMove { node, grab, center0, key } => {
            let c = map.snap(add(center0, sub(p, grab)), 6.0);
            set_value(ws, &node, "position", Value::Vec2(c), &key, cx);
        }
        Gesture::BoxResize { node, corner, center0, dims0, deg, key } => {
            let (c, d) = resize_box(center0, dims0, deg, corner, p, shift);
            set_values(ws, &node, vec![("position", Value::Vec2(c)), ("dimensions", Value::Vec2(d))], &key, cx);
        }
        Gesture::BoxRotate { node, center, start, deg0, key } => {
            let mut deg = deg0 + angle(center, p) - start;
            if shift {
                deg = snap_angle(deg, 15.0);
            }
            set_value(ws, &node, "rotation", Value::Number(deg), &key, cx);
        }
        Gesture::XfMove { node, grab, t0, key } => {
            let t = add(t0, sub(p, grab));
            set_value(ws, &node, "translate", Value::Vec2(t), &key, cx);
        }
        Gesture::XfScale { node, corner, t, deg, s0, anchor, key } => {
            let s = scale_from_drag(corner, p, t, deg, s0, anchor, shift);
            set_value(ws, &node, "scale_xy", Value::Vec2(s), &key, cx);
        }
        Gesture::XfRotate { node, pivot, start, deg0, key } => {
            let mut deg = deg0 + angle(pivot, p) - start;
            if shift {
                deg = snap_angle(deg, 15.0);
            }
            set_value(ws, &node, "rotate", Value::Number(deg), &key, cx);
        }
        Gesture::PathEdit { node, param, index, part, key } => {
            let Some(mut path) = ws.project.nodes.get(&node).and_then(|n| n.param_at(&param, frame)).and_then(|v| v.as_path().cloned())
            else {
                return true;
            };
            let Some(pt) = path.points.get_mut(index) else { return true };
            match part {
                Part::Point => pt.pos = p,
                Part::Out | Part::In => {
                    let off = sub(p, pt.pos);
                    let (this, other) = if part == Part::Out { (&mut pt.out_handle, &mut pt.in_handle) } else { (&mut pt.in_handle, &mut pt.out_handle) };
                    *this = off;
                    // Mirrored by default; Alt breaks the symmetry.
                    if !ev.modifiers.alt {
                        *other = mul(off, -1.0);
                    }
                }
            }
            set_value(ws, &node, &param, Value::Path(path), &key, cx);
        }
        Gesture::Box { start, .. } => {
            ws.tools.gesture = Gesture::Box { start, now: p };
            cx.notify();
        }
        Gesture::PenDrag => {
            if let Some(last) = ws.tools.pen.last_mut() {
                let off = sub(p, last.pos);
                last.out_handle = off;
                last.in_handle = mul(off, -1.0);
            }
            cx.notify();
        }
    }
    true
}

/// Called first from the workspace's mouse-up. True = consumed.
pub fn mouse_up(ws: &mut Workspace, ev: &MouseUpEvent, cx: &mut Context<Workspace>) -> bool {
    let gesture = std::mem::take(&mut ws.tools.gesture);
    if matches!(gesture, Gesture::None) {
        return false;
    }
    if let Gesture::Box { start, now } = gesture {
        let alt = ev.modifiers.alt;
        let Some(map) = ws.tools.map else { return true };
        let ellipse = ws.tools.tool == Tool::Ellipse;
        let small = len(sub(map.to_screen(now), map.to_screen(start))) < 4.0;
        let (center, dims) = if small {
            (start, [map.width / 4.0, if ellipse { map.width / 4.0 } else { map.height / 4.0 }])
        } else {
            let mut d = sub(now, start);
            if ev.modifiers.shift {
                let m = d[0].abs().max(d[1].abs());
                d = [m * d[0].signum(), m * d[1].signum()];
            }
            (add(start, mul(d, 0.5)), [d[0].abs(), d[1].abs()])
        };
        let mut params: BTreeMap<String, Value> = [("position".into(), Value::Vec2(center)), ("dimensions".into(), Value::Vec2(dims))].into();
        let kind = match (ellipse, alt) {
            (false, true) => "rect_mask",
            (true, true) => "ellipse_mask",
            (e, false) => {
                params.insert("shape".into(), Value::String(if e { "ellipse" } else { "rectangle" }.into()));
                "shape"
            }
        };
        create_layer(ws, kind, params, cx);
        ws.tools.tool = Tool::Move;
    }
    if ws.interacting {
        ws.interacting = false;
        ws.request_render();
    }
    cx.notify();
    true
}

/// Bare-key shortcuts while the workspace has focus. True = consumed.
pub fn key_down(ws: &mut Workspace, ev: &KeyDownEvent, cx: &mut Context<Workspace>) -> bool {
    let key = ev.keystroke.key.as_str();
    if ev.keystroke.modifiers.shift {
        return false;
    }
    if let Some((tool, ..)) = Tool::ALL.iter().find(|t| t.3 == key) {
        set_tool(ws, *tool, cx);
        return true;
    }
    match key {
        "escape" | "enter" if !ws.tools.pen.is_empty() => {
            finish_pen(ws, false, cx);
            true
        }
        "escape" if ws.tools.tool != Tool::Move => {
            set_tool(ws, Tool::Move, cx);
            true
        }
        "backspace" | "delete" => delete_selected_point(ws, cx),
        _ => false,
    }
}

pub fn set_tool(ws: &mut Workspace, tool: Tool, cx: &mut Context<Workspace>) {
    if tool != Tool::Pen && !ws.tools.pen.is_empty() {
        finish_pen(ws, false, cx);
    }
    ws.tools.tool = tool;
    cx.notify();
}

fn delete_selected_point(ws: &mut Workspace, cx: &mut Context<Workspace>) -> bool {
    let Some((node, i)) = ws.tools.selected_point.clone() else { return false };
    let Some(n) = selected(ws).filter(|n| n.id == node) else { return false };
    let Editable::Path(param) = editable(&n) else { return false };
    let Some(mut path) = n.param_at(param, ws.frame as f64).and_then(|v| v.as_path().cloned()) else { return false };
    if path.points.len() <= 3 || i >= path.points.len() {
        ws.flash("A path needs at least 3 points", cx);
        return true;
    }
    path.points.remove(i);
    let key = ws.next_gesture();
    set_value(ws, &node, param, Value::Path(path), &key, cx);
    ws.tools.selected_point = None;
    true
}

/// Ends the pen: with 3+ points creates a bezier mask with the path (closed
/// when `close`, or always for masks, which are filled regions).
fn finish_pen(ws: &mut Workspace, close: bool, cx: &mut Context<Workspace>) {
    let points = std::mem::take(&mut ws.tools.pen);
    let _ = close;
    if points.len() < 3 {
        if !points.is_empty() {
            ws.flash("The pen needs at least 3 points for a mask", cx);
        }
        cx.notify();
        return;
    }
    let path = BezierPath { points, closed: true };
    create_layer(ws, "bezier_mask", [("path".to_string(), Value::Path(path))].into(), cx);
    ws.tools.tool = Tool::Move;
}

/// Adds a node and connects it so it shows up: a mask goes into the selected
/// node's mask input when it has one; anything else is merged over what the
/// viewer shows (creating a viewer if none). One undo step.
fn create_layer(ws: &mut Workspace, kind: &str, params: BTreeMap<String, Value>, cx: &mut Context<Workspace>) {
    let catalog = ws.session.lock().catalog().clone();
    let params: BTreeMap<String, Param> = params.into_iter().map(|(k, v)| (k, Param::Static(v))).collect();
    let id = new_id("n");
    let is_mask = kind.ends_with("_mask");
    let sel = selected(ws);
    let viewer = ws.project.nodes.values().find(|n| n.kind == "viewer").cloned();
    let shown = viewer.as_ref().and_then(|v| v.inputs.get("source").map(|l| l.node.clone())).or_else(|| ws.viewed_node());
    let anchor_pos = shown.as_ref().and_then(|s| ws.project.nodes.get(s)).map(|n| n.position).unwrap_or([0.0, 0.0]);
    let mut commands = vec![];
    let add_node = |id: &str, kind: &str, pos: [f32; 2], params: BTreeMap<String, Param>, inputs: BTreeMap<String, String>| Command::AddNode {
        kind: kind.into(),
        id: Some(id.into()),
        name: None,
        position: Some(pos),
        params,
        inputs,
    };

    let maskable_sel = sel.as_ref().filter(|n| is_mask && catalog.get(&n.kind).is_some_and(|s| s.input("mask").is_some()) && n.kind != kind);
    if let Some(target) = maskable_sel {
        commands.push(add_node(&id, kind, [target.position[0] - 220.0, target.position[1]], params, BTreeMap::new()));
        commands.push(Command::Connect { from: id.clone(), to: target.id.clone(), port: "mask".into() });
    } else {
        commands.push(add_node(&id, kind, [anchor_pos[0] + 220.0, anchor_pos[1] - 140.0], params, BTreeMap::new()));
        let shown_is_viewer = shown.as_ref().is_some_and(|s| ws.project.nodes.get(s).is_some_and(|n| n.kind == "viewer"));
        let top = match shown.filter(|_| !shown_is_viewer) {
            Some(below) => {
                let merge = new_id("n");
                commands.push(add_node(
                    &merge,
                    "merge",
                    [anchor_pos[0] + 110.0, anchor_pos[1] + 140.0],
                    BTreeMap::new(),
                    [("background".to_string(), below), ("foreground".to_string(), id.clone())].into(),
                ));
                merge
            }
            None => id.clone(),
        };
        match &viewer {
            Some(v) => commands.push(Command::Connect { from: top, to: v.id.clone(), port: "source".into() }),
            None => commands.push(add_node(&new_id("n"), "viewer", [anchor_pos[0] + 110.0, anchor_pos[1] + 280.0], BTreeMap::new(), [("source".to_string(), top)].into())),
        }
    }
    if ws.apply(Command::Batch { commands }, None, cx).is_some() {
        ws.selection = [id].into();
        ws.request_render();
    }
}

// ---- drawing ------------------------------------------------------------------

/// A primitive of the overlay, in window px.
#[derive(Clone, Debug)]
pub enum Mark {
    Line(V2, V2),
    Curve(V2, V2, V2, V2),
    Poly(Vec<V2>),
    /// Square handle; filled when true.
    Square(V2, bool),
    /// Round handle; filled when true.
    Dot(V2, bool),
    Dashed(Vec<V2>),
}

/// Overlay marks for the current tool, selection and gesture.
pub fn marks(ws: &Workspace) -> Vec<Mark> {
    let Some(map) = ws.tools.map else { return vec![] };
    let s = |p: V2| map.to_screen(p);
    let frame = ws.frame as f64;
    let mut out = vec![];
    if let Gesture::Box { start, now } = ws.tools.gesture {
        let c = [start, [now[0], start[1]], now, [start[0], now[1]]];
        out.push(Mark::Dashed(c.iter().map(|p| s(*p)).collect()));
    }
    if !ws.tools.pen.is_empty() {
        let path = BezierPath { points: ws.tools.pen.clone(), closed: false };
        for i in 0..segment_count(&path) {
            let (a, b, c, d) = segment(&path, i);
            out.push(Mark::Curve(s(a), s(b), s(c), s(d)));
        }
        if let (Some(last), Some(h)) = (ws.tools.pen.last(), ws.tools.hover) {
            out.push(Mark::Dashed(vec![s(last.pos), h]));
        }
        for (i, pt) in ws.tools.pen.iter().enumerate() {
            if len(pt.out_handle) > 1e-9 {
                out.push(Mark::Line(s(add(pt.pos, pt.in_handle)), s(add(pt.pos, pt.out_handle))));
                out.push(Mark::Dot(s(add(pt.pos, pt.out_handle)), true));
                out.push(Mark::Dot(s(add(pt.pos, pt.in_handle)), true));
            }
            out.push(Mark::Square(s(pt.pos), i == 0));
        }
        return out;
    }
    if ws.tools.tool != Tool::Move {
        return out;
    }
    let Some(n) = selected(ws) else { return out };
    match editable(&n) {
        Editable::Transform => {
            let (corners, pivot, ..) = xf_geometry(&n, frame, &map);
            out.push(Mark::Poly(corners.iter().map(|c| s(*c)).collect()));
            let rh = rotation_handle(&corners, &map);
            out.push(Mark::Line(s(lerp(corners[0], corners[1], 0.5)), s(rh)));
            out.push(Mark::Dot(s(rh), false));
            out.extend(corners.iter().map(|c| Mark::Square(s(*c), false)));
            let pv = s(pivot);
            out.push(Mark::Line([pv[0] - 6.0, pv[1]], [pv[0] + 6.0, pv[1]]));
            out.push(Mark::Line([pv[0], pv[1] - 6.0], [pv[0], pv[1] + 6.0]));
        }
        Editable::Box { rotation } => {
            let c = param_v2(&n, "position", frame).unwrap_or([0.0, 0.0]);
            let d = param_v2(&n, "dimensions", frame).unwrap_or([100.0, 100.0]);
            let deg = rotation.and_then(|r| param_f(&n, r, frame)).unwrap_or(0.0);
            let corners = box_corners(c, d, deg);
            out.push(Mark::Poly(corners.iter().map(|p| s(*p)).collect()));
            if rotation.is_some() {
                let rh = rotation_handle(&corners, &map);
                out.push(Mark::Line(s(lerp(corners[0], corners[1], 0.5)), s(rh)));
                out.push(Mark::Dot(s(rh), false));
            }
            out.extend(corners.iter().map(|p| Mark::Square(s(*p), false)));
        }
        Editable::Path(param) => {
            if let Some(path) = n.param_at(param, frame).and_then(|v| v.as_path().cloned()) {
                for i in 0..segment_count(&path) {
                    let (a, b, c, d) = segment(&path, i);
                    out.push(Mark::Curve(s(a), s(b), s(c), s(d)));
                }
                let sel = ws.tools.selected_point.as_ref().filter(|(id, _)| *id == n.id).map(|(_, i)| *i);
                for (i, pt) in path.points.iter().enumerate() {
                    if Some(i) == sel {
                        for off in [pt.in_handle, pt.out_handle] {
                            if len(off) > 1e-9 {
                                out.push(Mark::Line(s(pt.pos), s(add(pt.pos, off))));
                                out.push(Mark::Dot(s(add(pt.pos, off)), true));
                            }
                        }
                    }
                    out.push(Mark::Square(s(pt.pos), Some(i) == sel));
                }
            }
        }
        Editable::Points(params) => {
            for (name, topleft) in params {
                if let Some(v) = param_v2(&n, &name, frame) {
                    out.push(Mark::Dot(s(to_centre(v, topleft, &map)), false));
                }
            }
        }
    }
    if n.kind == "tracker" {
        tracker_marks(&n, frame, &s, &mut out);
    }
    out
}

/// The track params of a tracker node that are in use (`tracks` of four).
fn tracker_points(n: &Node) -> Vec<String> {
    let count = param_f(n, "tracks", 0.0).unwrap_or(1.0).clamp(1.0, 4.0) as usize;
    (1..=count).map(|i| format!("track_{i}")).collect()
}

/// Each track's path through its keyframes, and the pattern (solid) and
/// search (dashed) boxes around where it is now.
fn tracker_marks(n: &Node, frame: f64, s: &impl Fn(V2) -> V2, out: &mut Vec<Mark>) {
    let pattern = param_v2(n, "pattern", frame).unwrap_or([31.0, 31.0]);
    let search = param_v2(n, "search", frame).unwrap_or([91.0, 91.0]);
    for name in tracker_points(n) {
        let Some(param) = n.params.get(&name) else { continue };
        let path: Vec<V2> = param.keys().iter().filter_map(|k| k.value.as_vec2()).collect();
        out.extend(path.windows(2).map(|w| Mark::Line(s(w[0]), s(w[1]))));
        let Some(at) = param_v2(n, &name, frame) else { continue };
        out.push(Mark::Poly(box_corners(at, pattern, 0.0).iter().map(|c| s(*c)).collect()));
        let mut outer: Vec<V2> = box_corners(at, search, 0.0).iter().map(|c| s(*c)).collect();
        outer.push(outer[0]);
        out.push(Mark::Dashed(outer));
    }
}

/// Paints overlay marks (grayscale: light strokes with a dark outline so
/// they read on any image).
pub fn paint(marks: &[Mark], window: &mut Window) {
    let p = |v: V2| point(px(v[0] as f32), px(v[1] as f32));
    let light = theme::gray(12);
    let dark = theme::gray(1);
    let stroke = |window: &mut Window, build: &dyn Fn(&mut PathBuilder), w: f32, color: gpui::Rgba| {
        let mut b = PathBuilder::stroke(px(w));
        build(&mut b);
        if let Ok(path) = b.build() {
            window.paint_path(path, color);
        }
    };
    for m in marks {
        match m {
            Mark::Line(a, b) => {
                for (w, c) in [(3.0, dark), (1.0, light)] {
                    stroke(window, &|pb| {
                        pb.move_to(p(*a));
                        pb.line_to(p(*b));
                    }, w, c);
                }
            }
            Mark::Curve(a, b, c, d) => {
                for (w, col) in [(3.0, dark), (1.25, light)] {
                    stroke(window, &|pb| {
                        pb.move_to(p(*a));
                        pb.cubic_bezier_to(p(*d), p(*b), p(*c));
                    }, w, col);
                }
            }
            Mark::Poly(pts) | Mark::Dashed(pts) => {
                let closed = matches!(m, Mark::Poly(_)) || pts.len() > 2;
                let dashed = matches!(m, Mark::Dashed(_));
                for (w, col) in [(3.0, dark), (1.0, light)] {
                    let mut b = PathBuilder::stroke(px(w));
                    if dashed {
                        b = b.dash_array(&[px(4.0), px(3.0)]);
                    }
                    b.add_polygon(&pts.iter().map(|v| p(*v)).collect::<Vec<_>>(), closed);
                    if let Ok(path) = b.build() {
                        window.paint_path(path, col);
                    }
                }
            }
            Mark::Square(c, filled) => {
                let r = 4.0;
                let outer = Bounds::new(p([c[0] - r - 1.0, c[1] - r - 1.0]), size(px(2.0 * r as f32 + 2.0), px(2.0 * r as f32 + 2.0)));
                window.paint_quad(gpui::PaintQuad::new(outer).background(dark));
                let inner = Bounds::new(p([c[0] - r, c[1] - r]), size(px(2.0 * r as f32), px(2.0 * r as f32)));
                window.paint_quad(gpui::PaintQuad::new(inner).background(if *filled { light } else { dark }).border_widths(px(1.0)).border_color(light));
            }
            Mark::Dot(c, filled) => {
                let r = 4.5;
                let circle = |rad: f64| -> Vec<gpui::Point<Pixels>> {
                    (0..20).map(|i| {
                        let a = i as f64 / 20.0 * std::f64::consts::TAU;
                        p([c[0] + rad * a.cos(), c[1] + rad * a.sin()])
                    }).collect()
                };
                let mut b = PathBuilder::fill();
                b.add_polygon(&circle(r + 1.0), true);
                if let Ok(path) = b.build() {
                    window.paint_path(path, dark);
                }
                let mut b = PathBuilder::fill();
                b.add_polygon(&circle(r), true);
                if let Ok(path) = b.build() {
                    window.paint_path(path, light);
                }
                if !filled {
                    let mut b = PathBuilder::fill();
                    b.add_polygon(&circle(r - 1.5), true);
                    if let Ok(path) = b.build() {
                        window.paint_path(path, dark);
                    }
                }
            }
        }
    }
}

/// Focuses a just-created text node's text field (needs the window).
pub fn apply_pending_focus(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(id) = ws.tools.focus_text.take()
        && ws.project.nodes.contains_key(&id)
    {
        let input = ws.text_input(&id, "text", window, cx);
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: V2, b: V2) -> bool {
        (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6
    }

    #[test]
    fn tracker_handles_are_its_points_in_use_with_boxes_and_paths() {
        let key = |frame, x: f64| kompy_core::Keyframe {
            id: new_id("k"),
            frame,
            value: Value::Vec2([x, 0.0]),
            interp: Default::default(),
            ease: kompy_core::anim::default_ease(),
            marker: None,
        };
        let mut n = Node {
            id: "t".into(),
            kind: "tracker".into(),
            name: "T".into(),
            position: [0.0, 0.0],
            params: BTreeMap::from([
                ("tracks".to_string(), Param::Static(Value::Number(2.0))),
                ("track_1".to_string(), Param::Animated { keys: vec![key(0, 0.0), key(1, 4.0), key(2, 9.0)] }),
                ("track_2".to_string(), Param::Static(Value::Vec2([50.0, 0.0]))),
                ("pattern".to_string(), Param::Static(Value::Vec2([10.0, 10.0]))),
            ]),
            inputs: Default::default(),
            time: None,
            bypass: false,
            overrides: Default::default(),
            locked: false,
        };
        let Editable::Points(points) = editable(&n) else { panic!("tracker points are handles") };
        assert_eq!(points, vec![("track_1".to_string(), false), ("track_2".to_string(), false)], "pattern and search sizes are not handles");
        let mut marks = vec![];
        tracker_marks(&n, 1.0, &|p| p, &mut marks);
        assert_eq!(marks.iter().filter(|m| matches!(m, Mark::Line(..))).count(), 2, "track 1's path through its three keys");
        assert!(marks.iter().any(|m| matches!(m, Mark::Poly(c) if close(c[0], [-1.0, -5.0]))), "pattern box around track 1 at frame 1");
        n.params.insert("tracks".into(), Param::Static(Value::Number(1.0)));
        assert_eq!(tracker_points(&n), vec!["track_1".to_string()]);
    }

    #[test]
    fn view_map_round_trips_under_fit_zoom_pan_and_hidpi() {
        // Fit: 1920x1080 into a 1000x600 area with a 16 px margin each side.
        let m = ViewMap::new([100.0, 50.0], [1000.0, 600.0], 1920.0, 1080.0, None, 2.0, [0.0, 0.0]);
        assert!((m.scale - (968.0 / 1920.0)).abs() < 1e-9);
        // The frame centre lands in the middle of the area.
        assert!(close(m.to_screen([0.0, 0.0]), [600.0, 350.0]));
        // Zoom 100% on a 2x display: 1 project px = 0.5 window px; pan shifts.
        let z = ViewMap::new([0.0, 0.0], [800.0, 600.0], 1920.0, 1080.0, Some(1.0), 2.0, [10.0, -20.0]);
        assert!((z.scale - 0.5).abs() < 1e-9);
        assert!(close(z.to_screen([0.0, 0.0]), [410.0, 280.0]));
        for p in [[0.0, 0.0], [-960.0, -540.0], [123.5, -77.25]] {
            assert!(close(z.to_project(z.to_screen(p)), p));
            assert!(close(m.to_project(m.to_screen(p)), p));
        }
        // Top-left corner of the frame.
        assert!(close(z.to_screen([-960.0, -540.0]), z.origin));
    }

    #[test]
    fn snapping_pulls_to_centre_and_edges() {
        let m = ViewMap::new([0.0, 0.0], [1000.0, 600.0], 1000.0, 500.0, Some(1.0), 1.0, [0.0, 0.0]);
        assert_eq!(m.snap([3.0, 498.0], 6.0), [0.0, 498.0]);
        assert_eq!(m.snap([-497.0, 252.0], 6.0), [-500.0, 250.0]);
    }

    #[test]
    fn inserting_a_point_preserves_the_curve() {
        let mut path = BezierPath {
            points: vec![
                PathPoint { id: "a".into(), pos: [0.0, 0.0], in_handle: [0.0, 0.0], out_handle: [50.0, -80.0] },
                PathPoint { id: "b".into(), pos: [200.0, 0.0], in_handle: [-30.0, 90.0], out_handle: [0.0, 0.0] },
                PathPoint { id: "c".into(), pos: [100.0, 150.0], in_handle: [0.0, 0.0], out_handle: [0.0, 0.0] },
            ],
            closed: true,
        };
        let before: Vec<V2> = (0..=10).map(|k| {
            let (a, b, c, d) = segment(&path, 0);
            cubic(a, b, c, d, k as f64 / 10.0)
        }).collect();
        let t = 0.3;
        let i = insert_point(&mut path, 0, t, "n".into());
        assert_eq!(i, 1);
        assert_eq!(path.points.len(), 4);
        // Points of the original segment before t lie on the new first half,
        // after t on the second half.
        for (k, want) in before.iter().enumerate() {
            let u = k as f64 / 10.0;
            let got = if u <= t {
                let (a, b, c, d) = segment(&path, 0);
                cubic(a, b, c, d, u / t)
            } else {
                let (a, b, c, d) = segment(&path, 1);
                cubic(a, b, c, d, (u - t) / (1.0 - t))
            };
            assert!((got[0] - want[0]).abs() < 1e-9 && (got[1] - want[1]).abs() < 1e-9, "{k}: {got:?} vs {want:?}");
        }
    }

    #[test]
    fn nearest_point_finds_the_segment_under_the_cursor() {
        let path = BezierPath {
            points: vec![
                PathPoint { id: "a".into(), pos: [-100.0, 0.0], in_handle: [0.0, 0.0], out_handle: [0.0, 0.0] },
                PathPoint { id: "b".into(), pos: [100.0, 0.0], in_handle: [0.0, 0.0], out_handle: [0.0, 0.0] },
                PathPoint { id: "c".into(), pos: [0.0, 100.0], in_handle: [0.0, 0.0], out_handle: [0.0, 0.0] },
            ],
            closed: true,
        };
        let m = ViewMap::new([0.0, 0.0], [1000.0, 1000.0], 1000.0, 1000.0, Some(1.0), 1.0, [0.0, 0.0]);
        let (seg, t, d) = nearest_on_path(&path, &m, m.to_screen([0.0, 2.0])).unwrap();
        assert_eq!(seg, 0);
        assert!((t - 0.5).abs() < 0.02 && d < 2.5);
    }

    #[test]
    fn rotation_matches_the_shaders() {
        // Positive degrees turn +x towards +y (clockwise on screen, y down).
        assert!(close(rot([1.0, 0.0], 90.0), [0.0, 1.0]));
        assert!((angle([0.0, 0.0], [0.0, 10.0]) - 90.0).abs() < 1e-9);
        assert_eq!(snap_angle(37.0, 15.0), 30.0);
        assert_eq!(snap_angle(38.0, 15.0), 45.0);
    }

    #[test]
    fn box_resize_keeps_the_opposite_corner() {
        let (c0, d0, deg) = ([10.0, 20.0], [100.0, 50.0], 30.0);
        let corners = box_corners(c0, d0, deg);
        let target = add(corners[2], rot([40.0, 10.0], deg));
        let (c, d) = resize_box(c0, d0, deg, 2, target, false);
        assert!(close(box_corners(c, d, deg)[0], corners[0]), "opposite corner moved");
        assert!(close(d, [140.0, 60.0]));
        let (_, du) = resize_box(c0, d0, deg, 2, target, true);
        assert!((du[0] / du[1] - 2.0).abs() < 1e-9, "uniform keeps aspect");
    }

    #[test]
    fn transform_scale_drag_inverts_the_forward_map() {
        let (t, deg, a) = ([30.0, -10.0], 20.0, [5.0, 5.0]);
        let corner = [960.0, 540.0];
        let want = [1.5, 0.75];
        let m = transform_point(corner, t, deg, want, a);
        let s = scale_from_drag(corner, m, t, deg, [1.0, 1.0], a, false);
        assert!(close(s, want), "{s:?}");
        let u = scale_from_drag(corner, transform_point(corner, t, deg, [2.0, 2.0], a), t, deg, [1.0, 1.0], a, true);
        assert!((u[0] - u[1]).abs() < 1e-9 && (u[0] - 2.0).abs() < 1e-9);
    }
}
