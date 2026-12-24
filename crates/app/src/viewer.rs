//! The viewer: shows the rendered frame straight from the GPU texture.

use std::any::Any;
use std::sync::Arc;

use gpui::{Context, ObjectFit, SurfaceSource, div, prelude::*, px, size, surface};

use crate::theme;
use crate::workspace::Workspace;

pub fn render(ws: &mut Workspace, _cx: &mut Context<Workspace>) -> impl IntoElement {
    let info = ws.viewer.frame.as_ref().map(|f| {
        format!("{}x{}  {:.1} ms  {} node(s) rendered", f.width, f.height, f.render_ms, f.nodes_rendered)
    });
    let image = ws.viewer.frame.as_ref().map(|f| {
        let texture: Arc<dyn Any + Send + Sync> = f.texture.clone();
        let source = SurfaceSource::Texture {
            texture,
            size: size(gpui::DevicePixels(f.width as i32), gpui::DevicePixels(f.height as i32)),
        };
        surface(source).object_fit(ObjectFit::Contain).size_full()
    });
    let empty = ws.project.nodes.is_empty();
    div()
        .relative()
        .flex_1()
        .overflow_hidden()
        .bg(theme::gray(1))
        .p_4()
        .children(image)
        .when(empty, |d| {
            d.flex().items_center().justify_center().child(
                div().flex().flex_col().items_center().gap_2().text_color(theme::gray(10)).child(theme::icon("image", 28.0, theme::gray(8))).child("Drop images here, or press Cmd-K to add a node"),
            )
        })
        .child(
            div()
                .absolute()
                .top(px(8.0))
                .left(px(10.0))
                .text_color(theme::muted())
                .text_size(px(11.0))
                .children(info),
        )
        .children(ws.viewer.error.clone().map(|e| {
            div()
                .absolute()
                .bottom(px(10.0))
                .left(px(10.0))
                .right(px(10.0))
                .p_2()
                .rounded_md()
                .flex()
                .gap_2()
                .bg(theme::gray(3))
                .border_1()
                .border_color(theme::gray(7))
                .child(theme::icon("warning", 14.0, theme::gray(12)))
                .child(e)
        }))
}
