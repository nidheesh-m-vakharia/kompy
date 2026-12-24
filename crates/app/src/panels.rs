//! Title bar and left panel (assets, node library, layers).

use gpui::{Context, MouseButton, div, prelude::*, px};

use crate::theme;
use crate::workspace::Workspace;

fn section(title: &str) -> gpui::Div {
    div()
        .px_3()
        .pt_4()
        .pb_1()
        .text_size(px(11.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme::gray(10))
        .child(title.to_string())
}

fn list_row(id: String, selected: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(gpui::SharedString::from(id))
        .mx_2()
        .px_2()
        .h(px(26.0))
        .rounded_md()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .when(selected, |d| d.bg(theme::gray(5)))
        .when(!selected, |d| d.hover_style(|d| d.bg(theme::gray(3))))
}

/// Draggable title bar with room for the traffic lights.
pub fn titlebar(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let name = ws.dir().and_then(|d| d.file_name().map(|f| f.to_string_lossy().to_string())).unwrap_or("Untitled".into());
    let dirty = ws.session.lock().is_dirty();
    div()
        .id("titlebar")
        .h(px(38.0))
        .flex_none()
        .flex()
        .items_center()
        .pl(px(84.0))
        .pr_2()
        .gap_2()
        .bg(theme::gray(1))
        .border_b_1()
        .border_color(theme::gray(4))
        .on_mouse_down(MouseButton::Left, |ev, window, _| {
            if ev.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        })
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Kompy"))
        .child(div().text_color(theme::gray(8)).child("/"))
        .child(div().text_color(theme::gray(11)).child(name))
        .when(dirty, |d| d.child(div().size(px(6.0)).rounded_full().bg(theme::gray(10))))
        .child(div().flex_1())
        .child(
            div()
                .id("tb-save")
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .h(px(26.0))
                .rounded_md()
                .cursor_pointer()
                .hover_style(|d| d.bg(theme::gray(4)))
                .text_color(theme::gray(11))
                .child("Save")
                .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, cx| {
                    cx.stop_propagation();
                    ws.save(cx)
                })),
        )
}

pub fn left(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let catalog = ws.session.lock().catalog().clone();
    let mut categories: Vec<&str> = catalog.kinds().map(|k| k.category.as_str()).collect();
    categories.sort();
    categories.dedup();

    // Assets: media files the project references.
    let mut assets: Vec<(String, String)> = ws
        .project
        .nodes
        .values()
        .filter_map(|n| n.param_at("file", 0.0).and_then(|v| v.as_str().map(|s| (s.to_string(), n.kind.clone()))))
        .filter(|(f, _)| !f.is_empty())
        .collect();
    assets.sort();
    assets.dedup();
    let asset_rows = assets.into_iter().map(|(file, kind)| {
        let name = std::path::Path::new(&file).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or(file.clone());
        list_row(format!("asset-{file}"), false)
            .child(theme::icon(theme::kind_icon(&kind), 14.0, theme::gray(10)))
            .child(div().flex_1().overflow_hidden().whitespace_nowrap().text_color(theme::gray(11)).child(name))
    });

    let mut library = div().flex().flex_col();
    for cat in categories {
        library = library.child(div().px_4().pt_2().pb(px(2.0)).text_size(px(11.0)).text_color(theme::gray(9)).child(cat.to_string()));
        for k in catalog.kinds().filter(|k| k.category == cat) {
            let kind = k.kind.clone();
            library = library.child(
                list_row(format!("lib-{}", k.kind), false)
                    .child(theme::icon(theme::kind_icon(&k.kind), 14.0, theme::gray(11)))
                    .child(k.label.clone())
                    .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| ws.add_node(&kind, cx))),
            );
        }
    }

    let session = ws.session.lock();
    let mut nodes: Vec<_> = ws.project.nodes.values().collect();
    nodes.sort_by(|a, b| a.position[1].total_cmp(&b.position[1]).then(a.position[0].total_cmp(&b.position[0])));
    let layers: Vec<_> = nodes
        .into_iter()
        .map(|n| {
            let id = n.id.clone();
            let selected = ws.selection.contains(&n.id);
            let agent = session.last_actor_of(&n.id).is_some_and(|a| a.is_agent());
            list_row(format!("layer-{}", n.id), selected)
                .child(theme::icon(theme::kind_icon(&n.kind), 14.0, if selected { theme::gray(12) } else { theme::gray(10) }))
                .child(div().flex_1().overflow_hidden().whitespace_nowrap().child(n.name.clone()))
                .when(agent, |d| d.child(theme::icon("stars", 12.0, theme::gray(11))))
                .when(n.bypass, |d| d.child(theme::icon("eye_off", 12.0, theme::gray(9))))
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
        })
        .collect();
    drop(session);

    div()
        .id("left-panel")
        .w(px(theme::LEFT_W))
        .flex_none()
        .flex()
        .flex_col()
        .bg(theme::gray(2))
        .border_r_1()
        .border_color(theme::gray(4))
        .overflow_y_scroll()
        .pb_4()
        .child(
            div().flex().items_center().justify_between().pr_3().child(section("Assets")).child(
                div()
                    .id("import")
                    .mt_3()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .h(px(22.0))
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(theme::gray(11))
                    .hover_style(|d| d.bg(theme::gray(4)))
                    .child(theme::icon("upload", 12.0, theme::gray(11)))
                    .child("Import")
                    .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, cx| ws.import_dialog(cx))),
            ),
        )
        .children(asset_rows)
        .when(ws.project.nodes.values().all(|n| n.param_at("file", 0.0).is_none_or(|v| v.as_str() == Some(""))), |d| {
            d.child(div().px_4().py_1().text_color(theme::gray(9)).child("Drop images anywhere, or Import"))
        })
        .child(section("Add node"))
        .child(library)
        .child(section("Layers"))
        .children(layers)
}
