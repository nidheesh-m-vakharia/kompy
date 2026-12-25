//! The viewer: shows the rendered frame straight from the GPU texture, with
//! zoom (fit or a fixed ratio, around the cursor) and pan.

use std::any::Any;
use std::sync::Arc;

use gpui::{
    Context, MouseButton, MouseDownEvent, ObjectFit, ScrollDelta, ScrollWheelEvent, SurfaceSource, Window, canvas, div,
    point, prelude::*, px, size, surface,
};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};

use crate::actions::*;
use crate::theme;
use crate::workspace::{Drag, Workspace};

/// Displayed size (logical px) of the frame for the current zoom.
fn display_scale(ws: &Workspace, window: &Window, w: f32, h: f32) -> f32 {
    let b = ws.viewer_bounds.get();
    match ws.viewer_zoom {
        Some(z) => z / window.scale_factor(),
        None => {
            let (aw, ah) = (f32::from(b.size.width) - 32.0, f32::from(b.size.height) - 32.0);
            (aw / w).min(ah / h).max(0.01)
        }
    }
}

fn zoom_at(ws: &mut Workspace, window: &Window, factor: f32, mouse: gpui::Point<gpui::Pixels>) {
    let Some(f) = &ws.viewer.frame else { return };
    let (w, h) = (f.width as f32, f.height as f32);
    let old = display_scale(ws, window, w, h);
    let z = (old * window.scale_factor() * factor).clamp(0.05, 32.0);
    ws.viewer_zoom = Some(z);
    let new = display_scale(ws, window, w, h);
    // Keep the image point under the cursor fixed.
    let b = ws.viewer_bounds.get();
    let c = point(f32::from(b.origin.x) + f32::from(b.size.width) / 2.0, f32::from(b.origin.y) + f32::from(b.size.height) / 2.0);
    let m = point(f32::from(mouse.x) - c.x - ws.viewer_pan.x, f32::from(mouse.y) - c.y - ws.viewer_pan.y);
    let k = new / old;
    ws.viewer_pan = point(ws.viewer_pan.x - m.x * (k - 1.0), ws.viewer_pan.y - m.y * (k - 1.0));
}

pub fn render(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let bounds_cell = ws.viewer_bounds.clone();
    let frame = ws.viewer.frame.as_ref().map(|f| (f.texture.clone(), f.width, f.height, f.render_ms, f.nodes_rendered));
    let zoom_label = match (ws.viewer_zoom, &frame) {
        (None, Some((_, w, h, ..))) => format!("Fit {:.0}%", display_scale(ws, window, *w as f32, *h as f32) * window.scale_factor() * 100.0),
        (Some(z), _) => format!("{:.0}%", z * 100.0),
        _ => "Fit".into(),
    };
    let image = frame.as_ref().map(|(tex, w, h, ..)| {
        let s = display_scale(ws, window, *w as f32, *h as f32);
        let texture: Arc<dyn Any + Send + Sync> = tex.clone();
        let source = SurfaceSource::Texture { texture, size: size(gpui::DevicePixels(*w as i32), gpui::DevicePixels(*h as i32)) };
        let (dw, dh) = (*w as f32 * s, *h as f32 * s);
        let b = ws.viewer_bounds.get();
        let (cw, ch) = (f32::from(b.size.width), f32::from(b.size.height));
        div()
            .absolute()
            .left(px((cw - dw) / 2.0 + ws.viewer_pan.x))
            .top(px((ch - dh) / 2.0 + ws.viewer_pan.y))
            .w(px(dw))
            .h(px(dh))
            .border_1()
            .border_color(theme::gray(4))
            .child(surface(source).object_fit(ObjectFit::Fill).size_full())
    });
    let stats = frame.as_ref().map(|(_, w, h, ms, n)| format!("{w}x{h}   {ms:.1} ms   {n} re-rendered"));
    let empty = ws.project.nodes.is_empty();
    let error = ws.viewer.error.clone();

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme::gray(1))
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
                .child(theme::icon("viewer", 14.0, theme::gray(10)))
                .child(div().text_color(theme::gray(11)).child("Viewer"))
                .child(div().flex_1())
                .children(stats.map(|s| div().text_size(px(11.0)).text_color(theme::gray(9)).mr_2().child(s)))
                .child(Button::new("vz-out").ghost().xsmall().icon(theme::ricon("arrows_contract")).tooltip("Fit (Cmd-0)").on_click(|_, w, cx| {
                    w.dispatch_action(Box::new(ViewerFit), cx)
                }))
                .child(Button::new("vz-100").ghost().xsmall().label(zoom_label).tooltip("Actual size").on_click(|_, w, cx| {
                    w.dispatch_action(Box::new(ViewerActualSize), cx)
                })),
        )
        .child(
            div()
                .id("viewer-area")
                .flex_1()
                .relative()
                .overflow_hidden()
                .child(canvas(move |b, _, _| bounds_cell.set(b), |_, _, _, _| {}).absolute().size_full())
                .children(image)
                .when(empty, |d| {
                    d.flex().items_center().justify_center().child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_2()
                            .text_color(theme::gray(10))
                            .child(theme::icon("image", 28.0, theme::gray(8)))
                            .child("Drop images here, or press Cmd-K to add a node"),
                    )
                })
                .children(error.map(|e| {
                    div()
                        .absolute()
                        .bottom(px(12.0))
                        .left(px(12.0))
                        .right(px(12.0))
                        .p_2()
                        .flex()
                        .gap_2()
                        .rounded_md()
                        .bg(theme::gray(3))
                        .border_1()
                        .border_color(theme::gray(7))
                        .child(theme::icon("warning", 14.0, theme::gray(12)))
                        .child(e)
                }))
                .on_scroll_wheel(cx.listener(|ws, ev: &ScrollWheelEvent, window, cx| {
                    match ev.delta {
                        ScrollDelta::Pixels(d) if !(ev.modifiers.platform || ev.modifiers.control) => {
                            ws.viewer_pan = point(ws.viewer_pan.x + f32::from(d.x), ws.viewer_pan.y + f32::from(d.y));
                        }
                        ScrollDelta::Pixels(d) => zoom_at(ws, window, (f32::from(d.y) * 0.01).exp(), ev.position),
                        ScrollDelta::Lines(d) => zoom_at(ws, window, (d.y * 0.15).exp(), ev.position),
                    }
                    cx.notify();
                }))
                .on_pinch(cx.listener(|ws, ev: &gpui::PinchEvent, window, cx| {
                    zoom_at(ws, window, 1.0 + ev.delta, ev.position);
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|ws, ev: &MouseDownEvent, _, cx| {
                        ws.drag = Drag::ViewerPan { start: ev.position, pan0: ws.viewer_pan };
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, ev: &MouseDownEvent, window, cx| {
                        window.focus(&ws.focus, cx);
                        if ws.space_pan() {
                            ws.drag = Drag::ViewerPan { start: ev.position, pan0: ws.viewer_pan };
                        }
                        cx.notify();
                    }),
                ),
        )
}
