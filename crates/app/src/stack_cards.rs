//! Canvas cards for the timeline kinds. A strip card shows its window on its
//! stack's clock; a stack card shows its own clock and one row per layer
//! (grip, name, time track), top row in front. Bars drag to move or trim;
//! grips drag to reorder. The docked timeline follows the active stack.

use gpui::{AnyElement, Bounds, Context, MouseButton, MouseDownEvent, PathBuilder, Pixels, canvas, div, point, prelude::*, px, size};
use kompy_core::{Command, Node, NodeId, NodeKindSpec, Project, TimeRange};

use crate::graph::{Card, PortRow, port_rows};
use crate::theme::{self, HEADER_H};
use crate::workspace::{Drag, TrimEdge, Workspace};

const STRIP_W: f32 = 212.0;
const STACK_W: f32 = 296.0;
/// Clock line under a stack's header.
const SUB_H: f32 = 18.0;
const ROW_H: f32 = 22.0;
const GRIP_W: f32 = 16.0;
const LABEL_W: f32 = 80.0;
const PAD: f32 = 10.0;
const TRACK_H: f32 = 14.0;

pub fn is_timeline(kind: &str) -> bool {
    matches!(kind, "strip" | "stack")
}

/// Card geometry for the timeline kinds (`None` for every other kind).
pub fn card(n: &Node, rows: usize) -> Option<Card> {
    match n.kind.as_str() {
        "strip" => Some(Card { w: STRIP_W, h: HEADER_H + TRACK_H + PAD, port_y: vec![HEADER_H / 2.0; rows] }),
        "stack" => {
            let top = HEADER_H + SUB_H;
            let port_y = (0..rows).map(|i| top + 3.0 + (i as f32 + 0.5) * ROW_H).collect();
            Some(Card { w: STACK_W, h: top + 3.0 + rows as f32 * ROW_H + 6.0, port_y })
        }
        _ => None,
    }
}

fn fps(project: &Project) -> f64 {
    project.settings.frame_rate.as_f64().max(1.0)
}

fn secs(frames: i64, fps: f64) -> String {
    format!("{:.1}", frames as f64 / fps)
}

/// Right side of the header: a strip's window in seconds, a stack's layer count.
pub fn header_note(ws: &Workspace, n: &Node) -> Option<String> {
    let f = fps(&ws.project);
    match n.kind.as_str() {
        "strip" => Some(n.time.map_or("always".into(), |t| format!("{}–{}", secs(t.start, f), secs(t.end, f)))),
        "stack" => {
            let count = n.inputs.keys().filter(|k| k.starts_with("layers.")).count();
            Some(format!("{count} layer{}", if count == 1 { "" } else { "s" }))
        }
        _ => None,
    }
}

/// What one track draws: a window `[a, b)` on a clock `len` frames long.
#[derive(Clone)]
struct Track {
    len: i64,
    a: i64,
    b: i64,
    /// Fade ramps in frames.
    fade: (f32, f32),
    /// This clock's playhead, while the clock is running.
    head: Option<i64>,
    selected: bool,
    /// A stack held by this strip: its whole clock on this one (dashed;
    /// the parts outside the window are trimmed off) and its layers' windows.
    ghost: Option<(i64, i64)>,
    marks: Vec<(i64, i64)>,
    fps: f64,
}

impl Track {
    fn live(&self) -> bool {
        self.head.is_some_and(|h| h >= self.a && h < self.b)
    }
}

fn layer_window(layer: &Node, len: i64) -> (i64, i64) {
    if layer.kind == "strip" { layer.time.map_or((0, len), |t| (t.start, t.end)) } else { (0, len) }
}

/// A strip's track on the clock of `stack` (its parent), whose playhead is `head`.
fn strip_track(project: &Project, strip: &Node, len: i64, head: Option<i64>, selected: bool) -> Track {
    let f = fps(project);
    let (a, b) = layer_window(strip, len);
    let num = |k: &str| strip.param_at(k, 0.0).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let (mut ghost, mut marks) = (None, Vec::new());
    if let Some(child) = strip.inputs.get("source").and_then(|l| project.nodes.get(&l.node)).filter(|c| c.kind == "stack") {
        let at = strip.time.map_or(0, |t| t.offset);
        let clen = project.stack_length(child);
        ghost = Some((at, at + clen));
        for port in child.inputs.keys().filter(|k| k.starts_with("layers.")) {
            if let Some(l) = project.nodes.get(&child.inputs[port].node) {
                let (la, lb) = layer_window(l, clen);
                let (x0, x1) = ((at + la).max(a), (at + lb).min(b));
                if x1 > x0 {
                    marks.push((x0, x1));
                }
            }
        }
    }
    let fade = if strip.kind == "strip" { ((num("fade_in") * f) as f32, (num("fade_out") * f) as f32) } else { (0.0, 0.0) };
    Track { len, a, b, fade, head, selected, ghost, marks, fps: f }
}

fn paint_track(t: &Track, bounds: Bounds<Pixels>, z: f32, window: &mut gpui::Window) {
    let (x0, y0) = (bounds.origin.x, bounds.origin.y);
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let x = |f: i64| x0 + px((f.clamp(0, t.len) as f32 / t.len.max(1) as f32) * w);
    let r = px(3.0 * z);
    window.paint_quad(gpui::PaintQuad::new(bounds).background(theme::gray(2)).corner_radii(r));
    // A faint line every second, when seconds are at least 8 px apart.
    let per_sec = w * t.fps as f32 / t.len.max(1) as f32;
    if per_sec >= 8.0 {
        let mut s = 1.0;
        while s * per_sec < w {
            window.paint_quad(
                gpui::PaintQuad::new(Bounds::new(point(x0 + px(s * per_sec), y0), size(px(1.0), bounds.size.height))).background(gpui::rgba(0xffffff0a)),
            );
            s += 1.0;
        }
    }
    let inset = px(2.0 * z);
    if let Some((ga, gb)) = t.ghost {
        let g = Bounds::from_corners(point(x(ga), y0 + inset * 1.5), point(x(gb), y0 + px(h) - inset * 1.5));
        window.paint_quad(
            gpui::PaintQuad::new(g).corner_radii(r).border_widths(px(1.0)).border_color(theme::gray(6)).border_style(gpui::BorderStyle::Dashed),
        );
    }
    let bar = Bounds::from_corners(point(x(t.a), y0 + inset), point(x(t.b).max(x(t.a) + px(2.0)), y0 + px(h) - inset));
    let clip = t.ghost.is_some();
    let (bg, border) = match (t.live(), clip) {
        (true, false) => (theme::gray(8), theme::gray(9)),
        (false, false) => (theme::gray(6), theme::gray(7)),
        (true, true) => (theme::gray(7), theme::gray(9)),
        (false, true) => (theme::gray(5), theme::gray(7)),
    };
    window.paint_quad(
        gpui::PaintQuad::new(bar)
            .background(bg)
            .corner_radii(r)
            .border_widths(px(1.0))
            .border_color(if t.selected { theme::gray(12) } else { border }),
    );
    // Fade ramps: darker triangles rising from the bar's ends.
    let bw = f32::from(bar.size.width);
    let (by0, by1) = (bar.origin.y, bar.origin.y + bar.size.height);
    for (len, left) in [(t.fade.0, true), (t.fade.1, false)] {
        let fw = (len / t.len.max(1) as f32 * w).min(bw / 2.0);
        if fw < 1.0 {
            continue;
        }
        let ex = if left { bar.origin.x } else { bar.origin.x + bar.size.width };
        let tip = if left { ex + px(fw) } else { ex - px(fw) };
        let mut p = PathBuilder::fill();
        p.move_to(point(ex, by0));
        p.line_to(point(ex, by1));
        p.line_to(point(tip, by1));
        p.close();
        if let Ok(p) = p.build() {
            window.paint_path(p, gpui::rgba(0x1111118c));
        }
    }
    // A held stack's layers, as hairlines inside the bar.
    let n = t.marks.len().max(1) as f32;
    for (i, (ma, mb)) in t.marks.iter().enumerate() {
        let y = by0 + px(2.0 + i as f32 * (f32::from(bar.size.height) - 4.0) / n);
        window.paint_quad(gpui::PaintQuad::new(Bounds::from_corners(point(x(*ma), y), point(x(*mb), y + px(1.0)))).background(theme::gray(9)));
    }
    if let Some(hd) = t.head.filter(|h| *h >= 0 && *h < t.len) {
        window.paint_quad(
            gpui::PaintQuad::new(Bounds::new(point(x(hd), y0 - px(2.0)), size(px(1.0), px(h + 4.0)))).background(theme::gray(12)),
        );
    }
}

/// A track element: painted by `paint_track`, with drag targets on the bar
/// when `strip` names the strip whose time range it edits.
fn track_view(id: String, t: Track, w: f32, z: f32, strip: Option<NodeId>, cx: &mut Context<Workspace>) -> AnyElement {
    let paint = t.clone();
    let mut el = div()
        .id(gpui::SharedString::from(id.clone()))
        .relative()
        .flex_none()
        .w(px(w * z))
        .h(px(TRACK_H * z))
        .child(canvas(|_, _, _| {}, move |b, _, window, _| paint_track(&paint, b, z, window)).absolute().size_full());
    if let Some(node) = strip {
        let frames_per_px = t.len as f32 / (w * z).max(1.0);
        let range = TimeRange { start: t.a, end: t.b, offset: 0 };
        let x = |f: i64| (f.clamp(0, t.len) as f32 / t.len.max(1) as f32) * w * z;
        let target = |edge: TrimEdge, suffix: &str, left: f32, width: f32, cursor_ew: bool, cx: &mut Context<Workspace>| {
            let node = node.clone();
            div()
                .id(gpui::SharedString::from(format!("{id}-{suffix}")))
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(left))
                .w(px(width.max(2.0)))
                .when(cursor_ew, |d| d.cursor_ew_resize())
                .when(!cursor_ew, |d| d.cursor_grab())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let Some(n) = ws.project.nodes.get(&node) else { return };
                        let orig = n.time.unwrap_or(range);
                        ws.selection = [node.clone()].into();
                        let key = ws.next_gesture();
                        ws.drag = Drag::Trim { node: node.clone(), edge: edge.with(&ev.modifiers), start_x: f32::from(ev.position.x), orig, key, frames_per_px, applied: 0 };
                        ws.request_render();
                        cx.notify();
                    }),
                )
        };
        let (bx0, bx1) = (x(t.a), x(t.b));
        let handle = (6.0 * z).min((bx1 - bx0) / 3.0);
        el = el
            .child(target(TrimEdge::Move, "move", bx0, bx1 - bx0, false, cx))
            .child(target(TrimEdge::Start, "start", bx0 - 2.0, handle + 2.0, true, cx))
            .child(target(TrimEdge::End, "end", bx1 - handle, handle + 2.0, true, cx));
    }
    el.into_any_element()
}

/// The card body under the header: ports, clock line, rows and tracks.
pub fn body(ws: &Workspace, n: &Node, spec: &NodeKindSpec, card: &Card, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    let z = ws.zoom;
    let show_text = z > 0.35;
    let project = &ws.project;
    let rows = port_rows(spec, n, project);
    let mut out = Vec::new();
    match n.kind.as_str() {
        "strip" => {
            for (i, row) in rows.into_iter().enumerate() {
                out.push(port_at(&n.id, row, i, card.port_y[i], z, cx));
            }
            let parent = project.parent_stack(&n.id);
            let len = parent.map_or(project.settings.duration as i64, |p| project.stack_length(p));
            let head = match parent {
                Some(p) => project.stack_frame(&p.id, ws.frame),
                None => Some(ws.frame),
            };
            let t = strip_track(project, n, len, head, ws.selection.contains(&n.id));
            let w = card.w - PAD * 2.0;
            out.push(
                div()
                    .absolute()
                    .left(px(PAD * z))
                    .top(px(HEADER_H * z))
                    .child(track_view(format!("strip-track-{}", n.id), t, w, z, Some(n.id.clone()), cx))
                    .into_any_element(),
            );
        }
        "stack" => {
            let len = project.stack_length(n);
            let head = project.stack_frame(&n.id, ws.frame);
            let f = fps(project);
            if show_text {
                out.push(
                    div()
                        .absolute()
                        .left(px(PAD * z))
                        .top(px((HEADER_H - 4.0) * z))
                        .h(px(SUB_H * z))
                        .text_size(px(10.0 * z))
                        .font_family("Menlo")
                        .text_color(theme::gray(9))
                        .whitespace_nowrap()
                        .child(clock_line(project, n, len, f))
                        .into_any_element(),
                );
            }
            out.push(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px((HEADER_H + SUB_H) * z))
                    .h(px(1.0))
                    .bg(theme::gray(5))
                    .into_any_element(),
            );
            let track_w = card.w - GRIP_W - LABEL_W - PAD;
            let layers = rows.iter().filter(|r| r.link.is_some()).count();
            for (i, row) in rows.into_iter().enumerate() {
                let y = card.port_y[i] - ROW_H / 2.0;
                let link = row.link.clone().and_then(|l| project.nodes.get(&l).cloned());
                let label = match &link {
                    // A strip row is named for what it holds.
                    Some(l) if l.kind == "strip" => {
                        l.inputs.get("source").and_then(|s| project.nodes.get(&s.node)).map_or(l.name.clone(), |s| s.name.clone())
                    }
                    Some(l) => l.name.clone(),
                    None => "Add layer".into(),
                };
                let selected = link.as_ref().is_some_and(|l| ws.selection.contains(&l.id));
                let port = port_at(&n.id, row, i, card.port_y[i], z, cx);
                let mut r = div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(y * z))
                    .h(px(ROW_H * z))
                    .flex()
                    .items_center()
                    .when(selected, |d| d.bg(theme::gray(4)));
                match &link {
                    Some(l) => {
                        let (stack_id, layer_id) = (n.id.clone(), l.id.clone());
                        r = r.child(
                            div()
                                .id(gpui::SharedString::from(format!("grip-{}-{}", n.id, l.id)))
                                .w(px(GRIP_W * z))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0 * z))
                                .text_color(theme::gray(7))
                                .hover(|d| d.text_color(theme::gray(11)))
                                .cursor_ns_resize()
                                .child("⋮⋮")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |ws, ev: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        let Some(index0) = layer_index(&ws.project, &stack_id, &layer_id) else { return };
                                        let key = ws.next_gesture();
                                        ws.drag = Drag::Reorder {
                                            stack: stack_id.clone(),
                                            layer: layer_id.clone(),
                                            start_y: f32::from(ev.position.y),
                                            row_h: ROW_H * ws.zoom,
                                            index0,
                                            key,
                                        };
                                        cx.notify();
                                    }),
                                ),
                        );
                        let select_id = l.id.clone();
                        r = r.child(
                            div()
                                .id(gpui::SharedString::from(format!("rl-{}-{}", n.id, l.id)))
                                .w(px(LABEL_W * z))
                                .pr(px(6.0 * z))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.0 * z))
                                .text_color(if selected { theme::gray(12) } else { theme::gray(10) })
                                .cursor_pointer()
                                .when(show_text, |d| d.child(label))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |ws, _, _, cx| {
                                        cx.stop_propagation();
                                        ws.selection = [select_id.clone()].into();
                                        ws.request_render();
                                        cx.notify();
                                    }),
                                ),
                        );
                        let t = strip_track(project, l, len, head, selected);
                        let edit = (l.kind == "strip").then(|| l.id.clone());
                        r = r.child(track_view(format!("row-{}-{}", n.id, l.id), t, track_w, z, edit, cx));
                    }
                    None => {
                        r = r.child(div().w(px(GRIP_W * z))).child(
                            div()
                                .text_size(px(11.0 * z))
                                .text_color(theme::gray(8))
                                .when(show_text, |d| d.child(if layers == 0 { "Connect a strip to add a layer".to_string() } else { format!("+ {label}") })),
                        );
                    }
                }
                out.push(r.into_any_element());
                out.push(port);
            }
        }
        _ => {}
    }
    out
}

/// "clock 0–2.9s · plays at 2.6s in Main", or "· project time" at the top.
fn clock_line(project: &Project, n: &Node, len: i64, f: f64) -> String {
    let base = format!("clock 0–{}s", secs(len, f));
    let Some(strip) = project.holder_strip(&n.id) else { return format!("{base} · project time") };
    let parent = project.parent_stack(&strip.id).map_or("the graph".to_string(), |p| p.name.clone());
    let Some(t) = strip.time else { return format!("{base} · in {parent}") };
    let (a, b) = (t.start - t.offset, t.end - t.offset);
    let trimmed = if a > 0 || b < len { format!(" · trimmed {}–{}", secs(a.max(0), f), secs(b.min(len), f)) } else { String::new() };
    format!("{base} · plays at {}s in {parent}{trimmed}", secs(t.start, f))
}

/// An input port dot centered at `y` on the card's left edge.
fn port_at(node: &str, row: PortRow, i: usize, y: f32, z: f32, cx: &mut Context<Workspace>) -> AnyElement {
    div()
        .absolute()
        .left(px(-5.0 * z))
        .top(px((y - 5.0) * z))
        .child(crate::graph::port_dot(node, row, i, 10.0, z, cx))
        .into_any_element()
}

fn layer_ports(stack: &Node) -> Vec<String> {
    let mut v: Vec<(usize, String)> =
        stack.inputs.keys().filter_map(|k| k.strip_prefix("layers.")?.parse().ok().map(|i: usize| (i, k.clone()))).collect();
    v.sort();
    v.into_iter().map(|(_, k)| k).collect()
}

/// Layer nodes of a stack, front first.
pub fn layers<'a>(project: &'a Project, stack: &Node) -> Vec<&'a Node> {
    layer_ports(stack).iter().filter_map(|k| project.nodes.get(&stack.inputs[k].node)).collect()
}

fn layer_index(project: &Project, stack: &str, layer: &str) -> Option<usize> {
    let s = project.nodes.get(stack)?;
    layer_ports(s).iter().position(|k| s.inputs[k].node == layer)
}

/// Moves `layer` to position `target` (clamped) in `stack`, renumbering the
/// layers `layers.0..n` in the new order. `None` when nothing would change.
pub fn reorder_command(project: &Project, stack: &str, layer: &str, target: i64) -> Option<Command> {
    let s = project.nodes.get(stack)?;
    let ports = layer_ports(s);
    let from = ports.iter().position(|k| s.inputs[k].node == layer)?;
    let to = target.clamp(0, ports.len() as i64 - 1) as usize;
    if from == to {
        return None;
    }
    let mut order: Vec<NodeId> = ports.iter().map(|k| s.inputs[k].node.clone()).collect();
    let moved = order.remove(from);
    order.insert(to, moved);
    let mut commands: Vec<Command> = ports.iter().map(|k| Command::Disconnect { node: stack.into(), port: k.clone() }).collect();
    commands.extend(order.into_iter().enumerate().map(|(i, from)| Command::Connect { from, to: stack.into(), port: format!("layers.{i}") }));
    Some(Command::Batch { commands })
}

/// The clock the docked timeline shows: the active stack's (its layers as
/// rows, its own frame numbers), or the whole project when there are none.
pub struct Clock {
    pub stack: Option<NodeId>,
    pub len: i64,
    /// Project frame where this clock reads 0.
    pub offset: i64,
    /// Stack names from the top-level stack down to this one.
    pub path: Vec<String>,
}

/// The stack the timeline follows: the selected stack, the stack a selected
/// strip (or a strip's source) sits in, else the last one, else a top-level stack.
pub fn active_stack(ws: &Workspace) -> Option<NodeId> {
    let p = &ws.project;
    let picked = ws.last_selected.as_ref().filter(|id| ws.selection.contains(*id)).and_then(|id| p.nodes.get(id));
    let from_selection = picked.and_then(|n| match n.kind.as_str() {
        "stack" => Some(n.id.clone()),
        _ => p
            .parent_stack(&n.id)
            .or_else(|| p.nodes.values().find(|s| s.kind == "strip" && s.inputs.get("source").is_some_and(|l| l.node == n.id)).and_then(|s| p.parent_stack(&s.id)))
            .map(|s| s.id.clone()),
    });
    from_selection
        .or_else(|| ws.active_stack.clone().filter(|id| p.nodes.get(id).is_some_and(|n| n.kind == "stack")))
        .or_else(|| p.nodes.values().find(|n| n.kind == "stack" && p.holder_strip(&n.id).is_none()).map(|n| n.id.clone()))
}

pub fn timeline_clock(ws: &Workspace) -> Clock {
    let p = &ws.project;
    let Some(stack) = ws.active_stack.clone().and_then(|id| p.nodes.get(&id)) else {
        return Clock { stack: None, len: p.settings.duration.max(1) as i64, offset: 0, path: Vec::new() };
    };
    let mut path = vec![stack.name.clone()];
    let mut cur = stack.id.clone();
    while let Some(parent) = p.holder_strip(&cur).and_then(|s| p.parent_stack(&s.id)) {
        path.insert(0, parent.name.clone());
        cur = parent.id.clone();
    }
    Clock { stack: Some(stack.id.clone()), len: p.stack_length(stack).max(1), offset: p.stack_offset(&stack.id), path }
}
