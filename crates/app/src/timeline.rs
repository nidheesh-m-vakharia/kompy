//! Docked timeline: transport, ruler with playhead, and keyframes of the
//! selected node's animated params. (Layer bars, dope sheet and curve editor
//! arrive with milestone 5.)

use gpui::{Bounds, Context, MouseButton, MouseDownEvent, Pixels, canvas, div, point, prelude::*, px, size};

use crate::theme;
use crate::workspace::{Drag, Workspace};

const LABEL_W: f32 = 140.0;

pub fn frame_at(ws: &Workspace, x: Pixels) -> i64 {
    let b = ws.ruler_bounds.get();
    let w = f32::from(b.size.width).max(1.0);
    let t = (f32::from(x - b.origin.x) / w).clamp(0.0, 1.0);
    (t * (ws.project.settings.duration.max(1) - 1) as f32).round() as i64
}

fn timecode(frame: i64, fps: f64) -> String {
    let secs = frame as f64 / fps;
    let whole = secs.floor() as i64;
    let ff = frame - (whole as f64 * fps).round() as i64;
    format!("{:02}:{:02}:{:02}", whole / 60, whole % 60, ff.max(0))
}

pub fn render(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let dur = ws.project.settings.duration.max(1) as i64;
    let fps = ws.project.settings.frame_rate.as_f64();
    let frame = ws.frame;
    let bounds_cell = ws.ruler_bounds.clone();
    let pos = move |f: i64| f as f32 / (dur - 1).max(1) as f32;

    // Rows: each animated param of the selected node.
    let mut rows: Vec<(String, Vec<i64>)> = Vec::new();
    if let Some(n) = ws.selection.first().and_then(|id| ws.project.nodes.get(id)) {
        for (name, p) in &n.params {
            if p.is_animated() {
                rows.push((format!("{}.{}", n.name, name), p.keys().iter().map(|k| k.frame).collect()));
            }
        }
    }

    let playing = ws.playing.is_some();
    let ruler = canvas(
        move |b, _, _| bounds_cell.set(b),
        move |b, _, window, _| {
            let w = f32::from(b.size.width);
            let step = if dur > 300 { 30 } else if dur > 60 { 10 } else { 5 };
            let mut f = 0;
            while f < dur {
                let x = b.origin.x + px(pos(f) * w);
                let h = if f % (step * 2) == 0 { 10.0 } else { 5.0 };
                window.paint_quad(gpui::PaintQuad::new(Bounds::new(point(x, b.origin.y + b.size.height - px(h)), size(px(1.0), px(h)))).background(theme::border()));
                f += step;
            }
            let x = b.origin.x + px(pos(frame) * w);
            window.paint_quad(gpui::PaintQuad::new(Bounds::new(point(x - px(1.0), b.origin.y), size(px(2.0), b.size.height))).background(theme::accent()));
        },
    )
    .size_full();

    let key_rows = rows.into_iter().map(|(label, keys)| {
        div()
            .h(px(20.0))
            .flex()
            .items_center()
            .child(div().w(px(LABEL_W)).flex_none().px_2().text_color(theme::muted()).overflow_hidden().whitespace_nowrap().child(label))
            .child(div().flex_1().relative().h_full().children(keys.into_iter().map(|k| {
                div()
                    .absolute()
                    .left(gpui::relative(pos(k)))
                    .top(px(3.0))
                    .ml(px(-6.0))
                    .text_color(if k == frame { theme::text() } else { theme::key() })
                    .child("\u{25C6}")
            })))
    });

    div()
        .h(px(theme::TIMELINE_H))
        .flex_none()
        .flex()
        .flex_col()
        .bg(theme::panel())
        .border_t_1()
        .border_color(theme::border())
        .child(
            div()
                .h(px(32.0))
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .border_b_1()
                .border_color(theme::border())
                .child(
                    div()
                        .id("play")
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(theme::raised())
                        .cursor_pointer()
                        .child(if playing { "Pause" } else { "Play" })
                        .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, cx| ws.toggle_play(cx))),
                )
                .child(format!("{}  frame {} / {}", timecode(frame, fps), frame, dur - 1))
                .child(div().text_color(theme::muted()).child(format!("{} fps", ws.project.settings.frame_rate))),
        )
        .child(
            div()
                .flex()
                .h(px(26.0))
                .child(div().w(px(LABEL_W)).flex_none())
                .child(
                    div()
                        .id("ruler")
                        .flex_1()
                        .mr_3()
                        .cursor_pointer()
                        .child(ruler)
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
        .child(div().id("keyrows").flex_1().overflow_y_scroll().pr_3().children(key_rows))
}
