//! The viewer: shows the rendered frame straight from the GPU texture, with
//! zoom (fit or a fixed ratio, around the cursor), pan, and the on-canvas
//! tool overlay (see `viewer_tools`).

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
use crate::viewer_tools::{self, Tool, ViewMap};
use crate::workspace::{Drag, Workspace};

/// Project px <-> window px for the current bounds, zoom and pan. Uses the
/// project size (not the texture's), so half-resolution previews during
/// interaction show at the same size.
fn view_map(ws: &Workspace, window: &Window) -> ViewMap {
    let b = ws.viewer_bounds.get();
    let s = &ws.project.settings;
    ViewMap::new(
        [f32::from(b.origin.x) as f64, f32::from(b.origin.y) as f64],
        [f32::from(b.size.width) as f64, f32::from(b.size.height) as f64],
        s.width as f64,
        s.height as f64,
        ws.viewer_zoom,
        window.scale_factor(),
        [ws.viewer_pan.x as f64, ws.viewer_pan.y as f64],
    )
}

fn zoom_at(ws: &mut Workspace, window: &Window, factor: f32, mouse: gpui::Point<gpui::Pixels>) {
    let old = view_map(ws, window);
    let z = (old.scale as f32 * window.scale_factor() * factor).clamp(0.05, 32.0);
    ws.viewer_zoom = Some(z);
    let new = view_map(ws, window);
    // Keep the project point under the cursor fixed.
    let q = [f32::from(mouse.x) as f64, f32::from(mouse.y) as f64];
    let p = old.to_project(q);
    let moved = new.to_screen(p);
    ws.viewer_pan = point(ws.viewer_pan.x + (q[0] - moved[0]) as f32, ws.viewer_pan.y + (q[1] - moved[1]) as f32);
}

pub fn render(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let viewed_name = ws.viewed_node().and_then(|id| ws.project.nodes.get(&id)).map(|n| n.name.clone());
    viewer_tools::apply_pending_focus(ws, window, cx);
    let bounds_cell = ws.viewer_bounds.clone();
    let map = view_map(ws, window);
    ws.tools.map = Some(map);
    let frame = ws.viewer.frame.as_ref().map(|f| (f.texture.clone(), f.width, f.height, f.render_ms, f.nodes_rendered, f.proxy));
    let zoom_label = match ws.viewer_zoom {
        None => format!("Fit {:.0}%", map.scale as f32 * window.scale_factor() * 100.0),
        Some(z) => format!("{:.0}%", z * 100.0),
    };
    let b = ws.viewer_bounds.get();
    let image = frame.as_ref().map(|(tex, w, h, ..)| {
        let texture: Arc<dyn Any + Send + Sync> = tex.clone();
        let source = SurfaceSource::Texture { texture, size: size(gpui::DevicePixels(*w as i32), gpui::DevicePixels(*h as i32)) };
        let (dw, dh) = ((map.width * map.scale) as f32, (map.height * map.scale) as f32);
        div()
            .absolute()
            .left(px(map.origin[0] as f32) - b.origin.x)
            .top(px(map.origin[1] as f32) - b.origin.y)
            .w(px(dw))
            .h(px(dh))
            .border_1()
            .border_color(theme::gray(4))
            .child(surface(source).object_fit(ObjectFit::Fill).size_full())
    });
    let marks = viewer_tools::marks(ws);
    let overlay = canvas(|_, _, _| {}, move |_, _, window, _| viewer_tools::paint(&marks, window)).absolute().size_full();
    let stats = frame.as_ref().map(|(_, w, h, ms, n, proxy)| {
        format!("{w}x{h}   {ms:.1} ms   {n} re-rendered{}", if *proxy { "   proxy" } else { "" })
    });
    let empty = ws.project.nodes.is_empty();
    let error = ws.viewer.error.clone();
    let tool = ws.tools.tool;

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
                .children(viewed_name.map(|name| div().text_color(theme::gray(9)).child(format!("showing {name}"))))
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
                .map(|d| match tool {
                    Tool::Hand => d.cursor_grab(),
                    Tool::Pen | Tool::Rect | Tool::Ellipse => d.cursor_crosshair(),
                    Tool::Text => d.cursor_text(),
                    Tool::Move => d,
                })
                .child(canvas(move |b, _, _| bounds_cell.set(b), |_, _, _, _| {}).absolute().size_full())
                .children(image)
                .child(overlay)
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
                        viewer_tools::mouse_down(ws, ev, cx);
                        cx.notify();
                    }),
                ),
        )
}
