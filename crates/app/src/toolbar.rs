//! Floating toolbar over the canvas (Figma-style): icon buttons.

use gpui::{Context, MouseButton, div, prelude::*, px};

use crate::theme;
use crate::workspace::{Palette, ViewMode, Workspace};

fn button(id: &str, icon: &str, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(gpui::SharedString::from(id.to_string()))
        .size(px(30.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .cursor_pointer()
        .when(active, |d| d.bg(theme::gray(5)))
        .when(!active, |d| d.hover_style(|d| d.bg(theme::gray(4))))
        .child(theme::icon(icon, 16.0, if active { theme::gray(12) } else { theme::gray(11) }))
}

fn sep() -> gpui::Div {
    div().w(px(1.0)).h(px(18.0)).mx_1().bg(theme::gray(5))
}

pub fn render(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let mode = ws.mode;
    let modes = [(ViewMode::Graph, "network"), (ViewMode::Split, "split"), (ViewMode::Viewer, "viewer")];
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
                .gap(px(2.0))
                .p(px(4.0))
                .rounded_xl()
                .bg(theme::gray(2))
                .border_1()
                .border_color(theme::gray(6))
                .shadow_lg()
                .child(button("tb-add", "plus", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, _, cx| {
                        cx.stop_propagation();
                        ws.palette = Some(Palette { query: "add ".into(), index: 0 });
                        cx.notify();
                    }),
                ))
                .child(button("tb-import", "upload", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, _, cx| {
                        cx.stop_propagation();
                        ws.import_dialog(cx);
                    }),
                ))
                .child(sep())
                .children(modes.into_iter().map(|(m, icon)| {
                    button(&format!("tb-{icon}"), icon, mode == m).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |ws, _, _, cx| {
                            cx.stop_propagation();
                            ws.mode = m;
                            cx.notify();
                        }),
                    )
                }))
                .child(sep())
                .child(button("tb-undo", "undo", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, _, cx| {
                        cx.stop_propagation();
                        ws.undo(cx)
                    }),
                ))
                .child(button("tb-redo", "redo", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, _, cx| {
                        cx.stop_propagation();
                        ws.redo(cx)
                    }),
                ))
                .child(button("tb-palette", "command", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, _, cx| {
                        cx.stop_propagation();
                        ws.palette = Some(Palette::default());
                        cx.notify();
                    }),
                )),
        )
}
