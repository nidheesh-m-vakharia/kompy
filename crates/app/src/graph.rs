//! The node graph canvas: an infinite, zoomable surface. Nodes are laid out
//! in world coordinates; screen = canvas origin + pan + world * zoom.

use gpui::{
    Bounds, Context, MouseButton, MouseDownEvent, PathBuilder, Pixels, Point, ScrollDelta, ScrollWheelEvent,
    Window, canvas, div, point, prelude::*, px, size,
};
use kompy_core::{Command, Node, NodeKindSpec};

use gpui_component::menu::ContextMenuExt as _;

use crate::actions::*;
use crate::theme::{self, HEADER_H, NODE_W, PORT_ROW};
use crate::workspace::{Drag, Workspace};

pub fn node_height(spec: Option<&NodeKindSpec>) -> f32 {
    let rows = spec.map_or(0, |s| s.inputs.len()).max(1);
    HEADER_H + rows as f32 * PORT_ROW + 6.0
}

/// Canvas-relative screen position of a world point.
fn to_screen(ws: &Workspace, p: [f32; 2]) -> Point<f32> {
    point(ws.pan.x + p[0] * ws.zoom, ws.pan.y + p[1] * ws.zoom)
}

fn input_port_pos(ws: &Workspace, n: &Node, index: usize) -> Point<f32> {
    to_screen(ws, [n.position[0], n.position[1] + HEADER_H + (index as f32 + 0.5) * PORT_ROW])
}

fn output_port_pos(ws: &Workspace, n: &Node) -> Point<f32> {
    to_screen(ws, [n.position[0] + NODE_W, n.position[1] + HEADER_H / 2.0])
}

pub fn zoom_at(ws: &mut Workspace, factor: f32, mouse: Point<Pixels>) {
    let origin = ws.canvas_bounds.get().origin;
    let m = point(f32::from(mouse.x - origin.x), f32::from(mouse.y - origin.y));
    let world = point((m.x - ws.pan.x) / ws.zoom, (m.y - ws.pan.y) / ws.zoom);
    ws.zoom = (ws.zoom * factor).clamp(0.1, 4.0);
    ws.pan = point(m.x - world.x * ws.zoom, m.y - world.y * ws.zoom);
}

/// Fits every node into the canvas.
fn fit_all(ws: &mut Workspace) {
    let b = ws.canvas_bounds.get();
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    if w < 10.0 || ws.project.nodes.is_empty() {
        return;
    }
    let catalog = ws.session.lock().catalog().clone();
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for n in ws.project.nodes.values() {
        x0 = x0.min(n.position[0]);
        y0 = y0.min(n.position[1]);
        x1 = x1.max(n.position[0] + NODE_W);
        y1 = y1.max(n.position[1] + node_height(catalog.get(&n.kind)));
    }
    let margin = 60.0;
    ws.zoom = ((w - margin * 2.0) / (x1 - x0)).min((h - margin * 2.0) / (y1 - y0)).clamp(0.1, 1.5);
    ws.pan = point((w - (x1 - x0) * ws.zoom) / 2.0 - x0 * ws.zoom, (h - (y1 - y0) * ws.zoom) / 2.0 - y0 * ws.zoom);
}

pub fn finish_marquee(ws: &mut Workspace, start: Point<Pixels>, now: Point<Pixels>, additive: bool) {
    let origin = ws.canvas_bounds.get().origin;
    let a = point(f32::from(start.x.min(now.x) - origin.x), f32::from(start.y.min(now.y) - origin.y));
    let b = point(f32::from(start.x.max(now.x) - origin.x), f32::from(start.y.max(now.y) - origin.y));
    if !additive {
        ws.selection.clear();
    }
    if (b.x - a.x) + (b.y - a.y) < 3.0 {
        return; // a click on empty canvas just clears the selection
    }
    let catalog = ws.session.lock().catalog().clone();
    let hits: Vec<_> = ws
        .project
        .nodes
        .values()
        .filter(|n| {
            let p = to_screen(ws, n.position);
            let q = to_screen(ws, [n.position[0] + NODE_W, n.position[1] + node_height(catalog.get(&n.kind))]);
            p.x < b.x && q.x > a.x && p.y < b.y && q.y > a.y
        })
        .map(|n| n.id.clone())
        .collect();
    ws.selection.extend(hits);
}

/// Appends one wire (a horizontal-tangent cubic) as a subpath.
fn add_wire(b: &mut PathBuilder, from: Point<f32>, to: Point<f32>, origin: Point<Pixels>) {
    let o = |p: Point<f32>| point(origin.x + px(p.x), origin.y + px(p.y));
    let dx = ((to.x - from.x).abs() * 0.5).max(40.0);
    b.move_to(o(from));
    b.cubic_bezier_to(o(to), o(point(from.x + dx, from.y)), o(point(to.x - dx, to.y)));
}

fn wire(from: Point<f32>, to: Point<f32>, origin: Point<Pixels>, width: f32) -> Option<gpui::Path<Pixels>> {
    let o = |p: Point<f32>| point(origin.x + px(p.x), origin.y + px(p.y));
    let dx = ((to.x - from.x).abs() * 0.5).max(40.0);
    let mut b = PathBuilder::stroke(px(width));
    b.move_to(o(from));
    b.cubic_bezier_to(o(to), o(point(from.x + dx, from.y)), o(point(to.x - dx, to.y)));
    b.build().ok()
}

pub fn render(ws: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    if ws.fit_pending && f32::from(ws.canvas_bounds.get().size.width) > 10.0 {
        ws.fit_pending = false;
        fit_all(ws);
    }
    let catalog = ws.session.lock().catalog().clone();
    let bounds_cell = ws.canvas_bounds.clone();
    let b = bounds_cell.get();
    let (cw, ch) = (f32::from(b.size.width), f32::from(b.size.height));

    // Wires (and the in-progress connection / marquee), painted beneath nodes.
    let mut wires: Vec<(Point<f32>, Point<f32>, bool)> = Vec::new();
    for n in ws.project.nodes.values() {
        let Some(spec) = catalog.get(&n.kind) else { continue };
        for (i, port) in spec.inputs.iter().enumerate() {
            if let Some(src) = n.inputs.get(&port.name).and_then(|l| ws.project.nodes.get(&l.node)) {
                let selected = ws.selection.contains(&n.id) || ws.selection.contains(&src.id);
                let (a, c) = (output_port_pos(ws, src), input_port_pos(ws, n, i));
                // Cull wires whose bounding box misses the canvas.
                let (x0, x1) = (a.x.min(c.x) - 80.0, a.x.max(c.x) + 80.0);
                let (y0, y1) = (a.y.min(c.y), a.y.max(c.y));
                if x1 < 0.0 || y1 < 0.0 || x0 > cw || y0 > ch {
                    continue;
                }
                wires.push((a, c, selected));
            }
        }
    }
    let pending = match &ws.drag {
        Drag::Connect { from, mouse } => ws.project.nodes.get(from).map(|n| {
            (output_port_pos(ws, n), point(f32::from(mouse.x - b.origin.x), f32::from(mouse.y - b.origin.y)))
        }),
        _ => None,
    };
    let marquee = match &ws.drag {
        Drag::Marquee { start, now, .. } => Some((*start, *now)),
        _ => None,
    };
    let zoom = ws.zoom;
    let pan = ws.pan;
    let layer = canvas(
        move |bounds, _, _| bounds_cell.set(bounds),
        move |bounds, _, window, _| {
            // Dot grid that scales with zoom.
            let step = 24.0 * zoom;
            if step > 8.0 {
                let ox = pan.x.rem_euclid(step);
                let oy = pan.y.rem_euclid(step);
                let mut y = oy;
                while y < f32::from(bounds.size.height) {
                    let mut x = ox;
                    while x < f32::from(bounds.size.width) {
                        window.paint_quad(gpui::PaintQuad::new(Bounds::new(point(bounds.origin.x + px(x), bounds.origin.y + px(y)), size(px(1.5), px(1.5)))).background(theme::gray(4)));
                        x += step;
                    }
                    y += step;
                }
            }
            // Two paths in total (unselected, selected): one tessellation and
            // draw each instead of one per wire.
            for selected in [false, true] {
                let mut b = PathBuilder::stroke(px(if selected { 2.0 } else { 1.5 }));
                let mut any = false;
                for (a, c, _) in wires.iter().filter(|w| w.2 == selected) {
                    add_wire(&mut b, *a, *c, bounds.origin);
                    any = true;
                }
                if any && let Ok(p) = b.build() {
                    window.paint_path(p, if selected { theme::gray(11) } else { theme::wire() });
                }
            }
            if let Some((a, c)) = pending
                && let Some(p) = wire(a, c, bounds.origin, 2.0)
            {
                window.paint_path(p, theme::text());
            }
            if let Some((s, n)) = marquee {
                let r = Bounds::from_corners(point(s.x.min(n.x), s.y.min(n.y)), point(s.x.max(n.x), s.y.max(n.y)));
                window.paint_quad(gpui::PaintQuad::new(r).background(gpui::rgba(0xeeeeee14)).border_widths(px(1.0)).border_color(theme::text()));
            }
        },
    )
    .absolute()
    .size_full();

    // Nodes, culled to the visible area.
    let mut nodes = Vec::new();
    for n in ws.project.nodes.values() {
        let spec = catalog.get(&n.kind);
        let h = node_height(spec);
        let p = to_screen(ws, n.position);
        if p.x > cw || p.y > ch || p.x + NODE_W * zoom < 0.0 || p.y + h * zoom < 0.0 {
            continue;
        }
        nodes.push(node_view(ws, n, spec, p, h, cx));
    }

    div()
        .id("graph")
        .relative()
        .flex_1()
        .overflow_hidden()
        .bg(theme::app_bg())
        .child(layer)
        .children(nodes)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|ws, ev: &MouseDownEvent, window, cx| {
                window.focus(&ws.focus, cx);
                ws.edit = None;
                ws.drag = if ws.space_pan() {
                    Drag::Pan { start: ev.position, pan0: ws.pan }
                } else {
                    Drag::Marquee { start: ev.position, now: ev.position, additive: ev.modifiers.shift }
                };
                cx.notify();
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(|ws, ev: &MouseDownEvent, _, cx| {
                ws.drag = Drag::Pan { start: ev.position, pan0: ws.pan };
                cx.notify();
            }),
        )
        .on_scroll_wheel(cx.listener(|ws, ev: &ScrollWheelEvent, _, cx| {
            match ev.delta {
                // Trackpad: two-finger scroll pans; with cmd/ctrl it zooms.
                ScrollDelta::Pixels(d) if !(ev.modifiers.platform || ev.modifiers.control) => {
                    ws.pan = point(ws.pan.x + f32::from(d.x), ws.pan.y + f32::from(d.y));
                }
                ScrollDelta::Pixels(d) => zoom_at(ws, (f32::from(d.y) * 0.01).exp(), ev.position),
                // Mouse wheel zooms around the cursor.
                ScrollDelta::Lines(d) => zoom_at(ws, (d.y * 0.15).exp(), ev.position),
            }
            cx.notify();
        }))
        .on_pinch(cx.listener(|ws, ev: &gpui::PinchEvent, _, cx| {
            zoom_at(ws, 1.0 + ev.delta, ev.position);
            cx.notify();
        }))
}

/// Press on a node: select it (shift toggles) and start moving the selection.
fn press_node(ws: &mut Workspace, id: &str, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Workspace>) {
    cx.stop_propagation();
    window.focus(&ws.focus, cx);
    ws.edit = None;
    if ev.modifiers.shift {
        if !ws.selection.remove(id) {
            ws.selection.insert(id.to_string());
        }
    } else if !ws.selection.contains(id) {
        ws.selection = [id.to_string()].into();
    }
    let origins = ws.selection.iter().filter_map(|s| ws.project.nodes.get(s).map(|n| (s.clone(), n.position))).collect();
    let key = ws.next_gesture();
    ws.drag = Drag::MoveNodes { start: ev.position, origins, key, moved: false };
    ws.request_render();
    cx.notify();
}

fn node_view(
    ws: &Workspace,
    n: &Node,
    spec: Option<&NodeKindSpec>,
    p: Point<f32>,
    h: f32,
    cx: &mut Context<Workspace>,
) -> gpui::AnyElement {
    let z = ws.zoom;
    let selected = ws.selection.contains(&n.id);
    let agent = ws.session.lock().last_actor_of(&n.id).is_some_and(|a| a.is_agent());
    let icon_name = theme::kind_icon(&n.kind);
    let kind_label = spec.map(|s| s.label.clone()).unwrap_or_else(|| n.kind.clone());
    let id = n.id.clone();
    let show_text = z > 0.35;
    let scene_out = spec.is_some_and(|s| s.output == kompy_core::PortType::Scene);

    // Zoomed out: one card per node (no ports, labels or shadow) keeps a
    // 500-node overview cheap to lay out and paint.
    if z < 0.45 {
        return div()
            .id(gpui::SharedString::from(format!("node-{}", n.id)))
            .absolute()
            .left(px(p.x))
            .top(px(p.y))
            .w(px(NODE_W * z))
            .h(px(h * z))
            .rounded(px(8.0 * z))
            .bg(theme::gray(3))
            .border_1()
            .border_color(if selected { theme::gray(12) } else { theme::gray(6) })
            .when(n.bypass, |d| d.opacity(0.45))
            .child(div().h(px(HEADER_H * z)).border_b_1().border_color(theme::gray(5)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |ws, ev: &MouseDownEvent, window, cx| press_node(ws, &id, ev, window, cx)))
            .into_any_element();
    }

    let mut ports = Vec::new();
    if let Some(spec) = spec {
        for (i, port) in spec.inputs.iter().enumerate() {
            let node_id = n.id.clone();
            let port_name = port.name.clone();
            let connected = n.inputs.get(&port.name).map(|l| l.node.clone());
            ports.push(
                div()
                    .id(gpui::SharedString::from(format!("in-{}-{}", n.id, port.name)))
                    .absolute()
                    .left(px(-6.0 * z))
                    .top(px((HEADER_H + i as f32 * PORT_ROW) * z))
                    .h(px(PORT_ROW * z))
                    .flex()
                    .items_center()
                    .gap(px(6.0 * z))
                    .child(
                        div()
                            .size(px(12.0 * z))
                            // Scene ports are square, image ports round.
                            .when(port.ty == kompy_core::PortType::Scene, |d| d.rounded(px(2.0 * z)))
                            .when(port.ty == kompy_core::PortType::Image, |d| d.rounded_full())
                            .border(px(1.5 * z))
                            .border_color(if connected.is_some() { theme::gray(11) } else { theme::gray(8) })
                            .bg(if connected.is_some() { theme::gray(11) } else { theme::gray(2) }),
                    )
                    .when(show_text, |d| d.child(div().text_color(theme::muted()).child(port.label.clone())))
                    // Dragging off a connected input detaches the wire and carries it.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener({
                            let node_id = node_id.clone();
                            let port_name = port_name.clone();
                            move |ws, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                if let Some(from) = connected.clone() {
                                    ws.apply(Command::Disconnect { node: node_id.clone(), port: port_name.clone() }, None, cx);
                                    ws.drag = Drag::Connect { from, mouse: ev.position };
                                }
                            }
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |ws, _, _, cx| {
                            if let Drag::Connect { from, .. } = std::mem::take(&mut ws.drag) {
                                cx.stop_propagation();
                                ws.apply(Command::Connect { from, to: node_id.clone(), port: port_name.clone() }, None, cx);
                            }
                        }),
                    ),
            );
        }
    }

    let out_id = n.id.clone();
    let drop_id = n.id.clone();
    div()
        .id(gpui::SharedString::from(format!("node-{}", n.id)))
        .absolute()
        .left(px(p.x))
        .top(px(p.y))
        .w(px(NODE_W * z))
        .h(px(h * z))
        .rounded(px(8.0 * z))
        .bg(theme::gray(3))
        .border(px(if selected { 1.5 } else { 1.0 }))
        .border_color(if selected { theme::gray(12) } else { theme::gray(6) })
        .when(n.bypass, |d| d.opacity(0.45))
        .text_size(px(12.0 * z))
        .when(z >= 0.7, |d| d.shadow_lg())
        .child(
            div()
                .h(px(HEADER_H * z))
                .px(px(10.0 * z))
                .flex()
                .items_center()
                .gap(px(7.0 * z))
                .rounded_t(px(7.0 * z))
                .border_b_1()
                .border_color(theme::gray(5))
                .cursor_grab()
                .child(theme::icon(icon_name, 14.0 * z, theme::gray(11)))
                .when(show_text, |d| {
                    d.child(div().flex_1().overflow_hidden().whitespace_nowrap().font_weight(gpui::FontWeight::MEDIUM).child(n.name.clone()))
                        .when(agent, |d| d.child(theme::icon("stars", 13.0 * z, theme::gray(12))))
                })
                .when(!show_text, |d| d.child(div().flex_1()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| press_node(ws, &id, ev, window, cx)),
                ),
        )
        .children(ports)
        .when(show_text && spec.is_none_or(|s| s.inputs.is_empty()), |d| {
            d.child(
                div()
                    .absolute()
                    .left(px(10.0 * z))
                    .top(px((HEADER_H + 3.0) * z))
                    .text_color(theme::gray(10))
                    .child(kind_label.clone()),
            )
        })
        .child(
            // Output port.
            div()
                .id(gpui::SharedString::from(format!("out-{}", n.id)))
                .absolute()
                .right(px(-6.0 * z))
                .top(px((HEADER_H / 2.0 - 6.0) * z))
                .size(px(12.0 * z))
                .when(scene_out, |d| d.rounded(px(2.0 * z)))
                .when(!scene_out, |d| d.rounded_full())
                .bg(theme::gray(12))
                .border(px(2.0 * z))
                .border_color(theme::gray(3))
                .cursor_crosshair()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        ws.drag = Drag::Connect { from: out_id.clone(), mouse: ev.position };
                        cx.notify();
                    }),
                ),
        )
        // Dropping a wire on a node body connects its first free input.
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |ws, _, _, cx| {
                if let Drag::Connect { from, .. } = &ws.drag {
                    let from = from.clone();
                    let catalog = ws.session.lock().catalog().clone();
                    let Some(n) = ws.project.nodes.get(&drop_id) else { return };
                    let free = catalog
                        .get(&n.kind)
                        .and_then(|s| s.inputs.iter().find(|p| !n.inputs.contains_key(&p.name)).map(|p| p.name.clone()));
                    ws.drag = Drag::None;
                    cx.stop_propagation();
                    if let Some(port) = free {
                        ws.apply(Command::Connect { from, to: drop_id.clone(), port }, None, cx);
                    }
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener({
                let id = n.id.clone();
                move |ws, _, window, cx| {
                    window.focus(&ws.focus, cx);
                    if !ws.selection.contains(&id) {
                        ws.selection = [id.clone()].into();
                        cx.notify();
                    }
                }
            }),
        )
        .context_menu(|menu, _, _| {
            menu.menu_with_icon("Connect to viewer", theme::ricon("eye"), Box::new(ConnectViewer))
                .menu_with_icon("Duplicate", theme::ricon("duplicate"), Box::new(Duplicate))
                .menu_with_icon("Toggle bypass", theme::ricon("eye_off"), Box::new(ToggleBypass))
                .separator()
                .menu_with_icon("Delete", theme::ricon("trash"), Box::new(DeleteSelection))
        })
        .into_any_element()
}
