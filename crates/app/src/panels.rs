//! Left panel: node library and layer list.

use gpui::{Context, MouseButton, div, prelude::*, px};

use crate::theme;
use crate::workspace::Workspace;

fn section(title: &str) -> gpui::Div {
    div().px_3().pt_3().pb_1().text_size(px(11.0)).text_color(theme::muted()).child(title.to_uppercase())
}

pub fn left(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let catalog = ws.session.lock().catalog().clone();
    let mut categories: Vec<&str> = catalog.kinds().map(|k| k.category.as_str()).collect();
    categories.sort();
    categories.dedup();

    let mut library = div().flex().flex_col();
    for cat in categories {
        library = library.child(div().px_3().pt_2().text_size(px(11.0)).text_color(theme::muted()).child(cat.to_string()));
        for k in catalog.kinds().filter(|k| k.category == cat) {
            let kind = k.kind.clone();
            library = library.child(
                div()
                    .id(gpui::SharedString::from(format!("lib-{}", k.kind)))
                    .mx_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .hover_style(|d| d.bg(theme::raised()))
                    .child(div().size(px(8.0)).rounded_sm().bg(theme::category(&k.category)))
                    .child(k.label.clone())
                    .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| ws.add_node(&kind, cx))),
            );
        }
    }

    let session = ws.session.lock();
    let mut nodes: Vec<_> = ws.project.nodes.values().collect();
    nodes.sort_by(|a, b| a.position[1].total_cmp(&b.position[1]).then(a.position[0].total_cmp(&b.position[0])));
    let layers = nodes.into_iter().map(|n| {
        let id = n.id.clone();
        let selected = ws.selection.contains(&n.id);
        let agent = session.last_actor_of(&n.id).is_some_and(|a| a.is_agent());
        div()
            .id(gpui::SharedString::from(format!("layer-{}", n.id)))
            .mx_1()
            .px_2()
            .py_1()
            .rounded_md()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .when(selected, |d| d.bg(gpui::rgba(0x2f81f733)))
            .when(!selected, |d| d.hover_style(|d| d.bg(theme::raised())))
            .child(div().flex_1().overflow_hidden().whitespace_nowrap().child(n.name.clone()))
            .when(agent, |d| d.child(div().size(px(6.0)).rounded_full().bg(theme::agent())))
            .child(div().text_color(theme::muted()).text_size(px(11.0)).child(n.kind.clone()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |ws, ev: &gpui::MouseDownEvent, _, cx| {
                    if ev.modifiers.shift {
                        if !ws.selection.remove(&id) {
                            ws.selection.insert(id.clone());
                        }
                    } else {
                        ws.selection = [id.clone()].into();
                    }
                    ws.request_render();
                    cx.notify();
                }),
            )
    });
    let layers: Vec<_> = layers.collect();
    drop(session);

    div()
        .id("left-panel")
        .w(px(theme::LEFT_W))
        .flex_none()
        .flex()
        .flex_col()
        .bg(theme::panel())
        .border_r_1()
        .border_color(theme::border())
        .overflow_y_scroll()
        .child(
            div()
                .px_3()
                .py_2()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(theme::border())
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("kompy"))
                .child(div().text_color(theme::muted()).text_size(px(11.0)).child(
                    ws.dir().and_then(|d| d.file_name().map(|f| f.to_string_lossy().to_string())).unwrap_or("Untitled".into()),
                )),
        )
        .child(section("Add"))
        .child(library)
        .child(section("Layers"))
        .children(layers)
}
