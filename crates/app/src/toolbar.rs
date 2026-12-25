//! Floating toolbar over the canvas (Figma-style).

use gpui::{Context, div, prelude::*, px};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};

use crate::actions::*;
use crate::theme;
use crate::viewer_tools::{self, Tool};
use crate::workspace::Workspace;

fn tool_id(t: Tool) -> &'static str {
    match t {
        Tool::Move => "tool-move",
        Tool::Hand => "tool-hand",
        Tool::Pen => "tool-pen",
        Tool::Rect => "tool-rect",
        Tool::Ellipse => "tool-ellipse",
        Tool::Text => "tool-text",
    }
}

fn tool(id: &'static str, icon: &str, tip: &'static str) -> Button {
    Button::new(id).ghost().icon(theme::ricon(icon)).tooltip(tip)
}

pub fn render(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let sep = || div().w(px(1.0)).h(px(18.0)).mx_1().bg(theme::gray(5));
    let current = ws.tools.tool;
    let tools: Vec<_> = Tool::ALL
        .iter()
        .map(|(t, icon, tip, _)| {
            let t = *t;
            tool(tool_id(t), icon, tip).toggled(current == t).on_click(cx.listener(move |ws, _, _, cx| viewer_tools::set_tool(ws, t, cx)))
        })
        .collect();
    div().absolute().bottom(px(14.0)).left_0().right_0().flex().justify_center().child(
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
            .children(tools)
            .child(sep())
            .child(tool("tb-add", "plus", "Add node (Cmd-K)").on_click(|_, window, cx| window.dispatch_action(Box::new(OpenPalette), cx)))
            .child(tool("tb-import", "upload", "Import media (Cmd-I)").on_click(|_, window, cx| window.dispatch_action(Box::new(Import), cx)))
            .child(sep())
            .child(tool("tb-fit", "arrows_expand", "Frame all (F)").on_click(|_, window, cx| window.dispatch_action(Box::new(FrameAll), cx)))
            .child(tool("tb-viewer", "eye", "Connect selection to viewer (1)").on_click(|_, window, cx| window.dispatch_action(Box::new(ConnectViewer), cx)))
            .child(sep())
            .child(tool("tb-undo", "undo", "Undo (Cmd-Z)").on_click(|_, window, cx| window.dispatch_action(Box::new(Undo), cx)))
            .child(tool("tb-redo", "redo", "Redo (Shift-Cmd-Z)").on_click(|_, window, cx| window.dispatch_action(Box::new(Redo), cx)))
            .child(sep())
            .child(tool("tb-palette", "command", "Command palette (Cmd-K)").small().on_click(|_, window, cx| window.dispatch_action(Box::new(OpenPalette), cx))),
    )
}
