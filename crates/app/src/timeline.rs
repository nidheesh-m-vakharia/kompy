//! Docked timeline (After Effects style): transport, a ruler with the
//! playhead, one row per layer with a trimmable bar and its keyframes, and
//! the selected layer expanded into one row per animated parameter.

use gpui::{AnyElement, Bounds, Context, MouseButton, MouseDownEvent, Pixels, canvas, div, point, prelude::*, px, relative, size};
use kompy_core::{Node, TimeRange};

use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};

use crate::actions::*;
use crate::theme;
use crate::workspace::{Drag, TrimEdge, Workspace};

const LABEL_W: f32 = 200.0;
const ROW_H: f32 = 26.0;

pub fn frame_at(ws: &Workspace, x: Pixels) -> i64 {
    let b = ws.ruler_bounds.get();
    let w = f32::from(b.size.width).max(1.0);
    let dur = ws.project.settings.duration.max(1) as i64;
    let t = (f32::from(x - b.origin.x) / w).clamp(0.0, 0.9999);
    ((t * dur as f32).floor() as i64).min(dur - 1)
}

fn timecode(frame: i64, fps: f64) -> String {
    let secs = frame as f64 / fps;
    let whole = secs.floor() as i64;
    let ff = frame - (whole as f64 * fps).round() as i64;
    format!("{:02}:{:02}:{:02}", whole / 60, whole % 60, ff.max(0))
}

fn transport_button(id: &'static str, icon: &str, tip: &'static str) -> Button {
    Button::new(id).ghost().small().icon(theme::ricon(icon)).tooltip(tip)
}

/// Every keyframe frame on a node, across all params.
fn node_keys(n: &Node) -> Vec<i64> {
    let mut v: Vec<i64> = n.params.values().flat_map(|p| p.keys().iter().map(|k| k.frame)).collect();
    v.sort();
    v.dedup();
    v
}

fn diamond(pos: f32, current: bool) -> impl IntoElement {
    div()
        .absolute()
        .left(relative(pos))
        .top(px(ROW_H / 2.0 - 5.0))
        .ml(px(-5.0))
        .size(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.0))
        .text_color(if current { theme::gray(12) } else { theme::gray(10) })
        .child("\u{25C6}")
}

pub fn render(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let dur = ws.project.settings.duration.max(1) as i64;
    let fps = ws.project.settings.frame_rate.as_f64();
    let frame = ws.frame;
    let bounds_cell = ws.ruler_bounds.clone();
    let pos = move |f: i64| (f as f32 / dur as f32).clamp(0.0, 1.0);
    let playing = ws.playing.is_some();

    let ruler = canvas(
        move |b, _, _| bounds_cell.set(b),
        move |b, _, window, _| {
            let w = f32::from(b.size.width);
            let px_per_frame = w / dur as f32;
            let step = [1, 2, 5, 10, 15, 30, 60, 120, 300].into_iter().find(|s| *s as f32 * px_per_frame >= 8.0).unwrap_or(600);
            let mut f = 0;
            while f <= dur {
                let x = b.origin.x + px(pos(f) * w);
                let major = f % (step * 5) == 0;
                let h = if major { 9.0 } else { 4.0 };
                window.paint_quad(
                    gpui::PaintQuad::new(Bounds::new(point(x, b.origin.y + b.size.height - px(h)), size(px(1.0), px(h))))
                        .background(if major { theme::gray(8) } else { theme::gray(6) }),
                );
                f += step;
            }
        },
    )
    .size_full();

    // Ruler labels every major tick.
    let label_step = {
        let w = f32::from(ws.ruler_bounds.get().size.width).max(200.0);
        [5, 10, 15, 30, 60, 120, 300, 600].into_iter().find(|s| *s as f32 * w / dur as f32 >= 60.0).unwrap_or(1200)
    };
    let labels = (0..=dur).step_by(label_step as usize).map(|f| {
        div().absolute().left(relative(pos(f))).top(px(2.0)).ml(px(3.0)).text_size(px(10.0)).text_color(theme::gray(9)).child(f.to_string())
    });

    // Layer rows, top of the graph first (like a layer stack).
    let mut nodes: Vec<&Node> = ws.project.nodes.values().collect();
    nodes.sort_by(|a, b| a.position[1].total_cmp(&b.position[1]).then(a.position[0].total_cmp(&b.position[0])));
    let mut rows: Vec<AnyElement> = Vec::new();
    for n in nodes {
        let selected = ws.selection.contains(&n.id);
        let range = n.time.unwrap_or(TimeRange { start: 0, end: dur, offset: 0 });
        let (a, b) = (pos(range.start), pos(range.end));
        let id = n.id.clone();
        let bar_id = n.id.clone();
        let handle = |edge: TrimEdge, ident: String| {
            let node = n.id.clone();
            div()
                .id(gpui::SharedString::from(ident))
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(6.0))
                .when(edge == TrimEdge::Start, |d| d.left_0().rounded_l_md())
                .when(edge == TrimEdge::End, |d| d.right_0().rounded_r_md())
                .cursor_ew_resize()
                .hover(|d| d.bg(theme::gray(9)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let key = ws.next_gesture();
                        ws.drag = Drag::Trim { node: node.clone(), edge, start_x: f32::from(ev.position.x), orig: range, key };
                    }),
                )
        };
        rows.push(
            div()
                .id(gpui::SharedString::from(format!("tl-{}", n.id)))
                .h(px(ROW_H))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(theme::gray(3))
                .when(selected, |d| d.bg(theme::gray(3)))
                .child(
                    div()
                        .w(px(LABEL_W))
                        .h_full()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .border_r_1()
                        .border_color(theme::gray(4))
                        .cursor_pointer()
                        .child(theme::icon(theme::kind_icon(&n.kind), 13.0, if selected { theme::gray(12) } else { theme::gray(10) }))
                        .child(div().flex_1().overflow_hidden().whitespace_nowrap().text_color(if selected { theme::gray(12) } else { theme::gray(11) }).child(n.name.clone()))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| {
                            ws.selection = [id.clone()].into();
                            ws.request_render();
                            cx.notify();
                        })),
                )
                .child(
                    div().flex_1().h_full().relative().mx_3().child(
                        div()
                            .id(gpui::SharedString::from(format!("bar-{}", n.id)))
                            .absolute()
                            .top(px(4.0))
                            .bottom(px(4.0))
                            .left(relative(a))
                            .w(relative((b - a).max(0.002)))
                            .rounded_md()
                            .bg(if selected { theme::gray(7) } else { theme::gray(5) })
                            .border_1()
                            .border_color(if selected { theme::gray(9) } else { theme::gray(6) })
                            .cursor_grab()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |ws, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    ws.selection = [bar_id.clone()].into();
                                    let key = ws.next_gesture();
                                    ws.drag = Drag::Trim {
                                        node: bar_id.clone(),
                                        edge: TrimEdge::Move,
                                        start_x: f32::from(ev.position.x),
                                        orig: range,
                                        key,
                                    };
                                    ws.request_render();
                                    cx.notify();
                                }),
                            )
                            .child(handle(TrimEdge::Start, format!("trim-s-{}", n.id)))
                            .child(handle(TrimEdge::End, format!("trim-e-{}", n.id))),
                    )
                    .children(node_keys(n).into_iter().map(|k| diamond(pos(k) + 0.5 / dur as f32, k == frame))),
                )
                .into_any_element(),
        );
        // Expanded param rows for the selected layer.
        if selected {
            for (name, p) in &n.params {
                if !p.is_animated() {
                    continue;
                }
                rows.push(
                    div()
                        .h(px(ROW_H - 4.0))
                        .flex()
                        .items_center()
                        .border_b_1()
                        .border_color(theme::gray(3))
                        .child(
                            div()
                                .w(px(LABEL_W))
                                .h_full()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_2()
                                .pl(px(34.0))
                                .border_r_1()
                                .border_color(theme::gray(4))
                                .child(theme::icon("stopwatch", 12.0, theme::gray(10)))
                                .child(div().text_color(theme::gray(10)).child(name.clone())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .relative()
                                .mx_3()
                                .children(p.keys().iter().map(|k| diamond(pos(k.frame) + 0.5 / dur as f32, k.frame == frame))),
                        )
                        .into_any_element(),
                );
            }
        }
    }
    let empty = rows.is_empty();

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme::gray(2))
        .border_t_1()
        .border_color(theme::gray(4))
        // Transport.
        .child(
            div()
                .h(px(34.0))
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .border_b_1()
                .border_color(theme::gray(4))
                .child(transport_button("rewind", "rewind", "First frame (Home)").on_click(|_, w, cx| w.dispatch_action(Box::new(FirstFrame), cx)))
                .child(
                    transport_button("play", if playing { "pause" } else { "play" }, "Play / pause (Space)")
                        .on_click(|_, w, cx| w.dispatch_action(Box::new(TogglePlay), cx)),
                )
                .child(transport_button("end", "forward", "Last frame (End)").on_click(|_, w, cx| w.dispatch_action(Box::new(LastFrame), cx)))
                .child(div().ml_2().font_weight(gpui::FontWeight::MEDIUM).child(timecode(frame, fps)))
                .child(div().ml_2().text_color(theme::gray(10)).child(format!("{} / {}", frame, dur - 1)))
                .child(div().flex_1())
                .child(div().text_color(theme::gray(9)).child(format!("{} fps", ws.project.settings.frame_rate))),
        )
        // Ruler.
        .child(
            div()
                .h(px(24.0))
                .flex_none()
                .flex()
                .border_b_1()
                .border_color(theme::gray(4))
                .child(div().w(px(LABEL_W)).flex_none().border_r_1().border_color(theme::gray(4)))
                .child(
                    div()
                        .id("ruler")
                        .flex_1()
                        .mx_3()
                        .relative()
                        .cursor_pointer()
                        .child(ruler)
                        .children(labels)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|ws, ev: &MouseDownEvent, _, cx| {
                                let f = frame_at(ws, ev.position.x);
                                ws.drag = Drag::Playhead;
                                ws.set_frame(f, cx);
                            }),
                        ),
                ),
        )
        // Rows with the playhead drawn over them.
        .child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(div().id("tl-rows").size_full().overflow_y_scroll().children(rows).when(empty, |d| {
                    d.child(div().p_3().text_color(theme::gray(9)).child("Layers appear here as you add nodes"))
                }))
                .child(
                    // Playhead line, aligned with the ruler's track.
                    div().absolute().top_0().bottom_0().left(px(LABEL_W)).right_0().mx_3().child(
                        div().absolute().top_0().bottom_0().left(relative(pos(frame) + 0.5 / dur as f32)).w(px(1.0)).bg(theme::gray(12)),
                    ),
                ),
        )
}
