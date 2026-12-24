//! Floating toolbar over the canvas (Figma-style).

use gpui::{Context, MouseButton, div, prelude::*, px};

use crate::theme;
use crate::workspace::{Palette, ViewMode, Workspace};

fn button(id: &str, label: &str, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(gpui::SharedString::from(id.to_string()))
        .px_2()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .when(active, |d| d.bg(theme::accent()))
        .when(!active, |d| d.hover_style(|d| d.bg(theme::raised())))
        .child(label.to_string())
}

pub fn render(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let mode = ws.mode;
    let modes = [(ViewMode::Graph, "Graph"), (ViewMode::Split, "Split"), (ViewMode::Viewer, "Viewer")];
    div()
        .absolute()
        .bottom(px(14.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .p_1()
                .rounded_lg()
                .bg(theme::panel())
                .border_1()
                .border_color(theme::border())
                .shadow_lg()
                .child(button("tb-add", "+ Node", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, _, cx| {
                        cx.stop_propagation();
                        ws.palette = Some(Palette { query: "add ".into(), index: 0 });
                        cx.notify();
                    }),
                ))
                .child(div().w(px(1.0)).h(px(18.0)).bg(theme::border()))
                .children(modes.into_iter().map(|(m, label)| {
                    button(&format!("tb-{label}"), label, mode == m).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |ws, _, _, cx| {
                            cx.stop_propagation();
                            ws.mode = m;
                            cx.notify();
                        }),
                    )
                }))
                .child(div().w(px(1.0)).h(px(18.0)).bg(theme::border()))
                .child(button("tb-undo", "Undo", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, _, cx| {
                        cx.stop_propagation();
                        ws.undo(cx)
                    }),
                ))
                .child(button("tb-redo", "Redo", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, _, cx| {
                        cx.stop_propagation();
                        ws.redo(cx)
                    }),
                )),
        )
}
