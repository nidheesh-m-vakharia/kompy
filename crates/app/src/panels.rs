//! Title bar and left panel (layers, node library, assets).

use gpui::{Context, MouseButton, Window, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::DropdownMenu as _;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{Sizable as _, TitleBar};

use crate::actions::*;
use crate::theme;
use crate::workspace::{ViewMode, Workspace};

fn list_row(id: String, selected: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(gpui::SharedString::from(id))
        .mx_2()
        .px_2()
        .h(px(28.0))
        .rounded_md()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .when(selected, |d| d.bg(theme::gray(5)))
        .when(!selected, |d| d.hover(|d| d.bg(theme::gray(3))))
}

fn group_label(title: &str) -> gpui::Div {
    div().px_4().pt_3().pb_1().text_size(px(11.0)).font_weight(gpui::FontWeight::MEDIUM).text_color(theme::gray(9)).child(title.to_string())
}

pub fn titlebar(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let name = ws.dir().and_then(|d| d.file_name().map(|f| f.to_string_lossy().to_string())).unwrap_or("Untitled".into());
    let dirty = ws.session.lock().is_dirty();
    let entity = cx.entity();
    let mode = ws.mode;
    let agent_sock = ws.agent.as_ref().map(|a| a.socket.display().to_string());
    let progress = ws.export_progress.map(|(_, d, t)| (d, t));
    let layouts = layout_menu(ws, cx);
    let mode_button = |id: &'static str, icon: &str, m: ViewMode, tip: &'static str| {
        Button::new(id)
            .ghost()
            .small()
            .icon(theme::ricon(icon))
            .toggled(mode == m)
            .tooltip(tip)
            .on_click(window.listener_for(&entity, move |ws, _, _, cx| ws.set_mode(m, cx)))
    };
    TitleBar::new()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(gpui::img("brand/logo.svg").size(px(18.0)).flex_none())
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Kompy"))
                .child(
                    Button::new("file-menu").ghost().small().label("File").dropdown_menu(move |menu, _, _| {
                        menu.menu_with_icon("Save", theme::ricon("save"), Box::new(Save))
                            .menu_with_icon("Import media...", theme::ricon("upload"), Box::new(Import))
                            .menu_with_icon("Export...", theme::ricon("download"), Box::new(Export))
                            .separator()
                            .menu_with_icon("Command palette", theme::ricon("command"), Box::new(OpenPalette))
                    }),
                )
                .child(
                    Button::new("edit-menu").ghost().small().label("Edit").dropdown_menu(move |menu, _, _| {
                        menu.menu_with_icon("Undo", theme::ricon("undo"), Box::new(Undo))
                            .menu_with_icon("Redo", theme::ricon("redo"), Box::new(Redo))
                            .separator()
                            .menu_with_icon("Duplicate", theme::ricon("duplicate"), Box::new(Duplicate))
                            .menu_with_icon("Delete", theme::ricon("trash"), Box::new(DeleteSelection))
                            .menu_with_icon("Toggle bypass", theme::ricon("eye_off"), Box::new(ToggleBypass))
                            .menu("Select all", Box::new(SelectAll))
                    }),
                )
                .child(div().text_color(theme::gray(8)).child("/"))
                .child(div().text_color(theme::gray(11)).child(name))
                .child(layouts)
                .when(dirty, |d| d.child(div().size(px(6.0)).rounded_full().bg(theme::gray(10)))),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .pr_2()
                .child(mode_button("mode-graph", "network", ViewMode::Graph, "Graph (Cmd-1)"))
                .child(mode_button("mode-split", "split", ViewMode::Split, "Split (Cmd-2)"))
                .child(mode_button("mode-viewer", "viewer", ViewMode::Viewer, "Viewer (Cmd-3)"))
                .child(div().w(px(1.0)).h(px(16.0)).mx_1().bg(theme::gray(5)))
                .when_some(agent_sock, |d, sock| {
                    d.child(
                        div()
                            .id("agent-pill")
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .h(px(22.0))
                            .rounded_full()
                            .border_1()
                            .border_color(theme::gray(6))
                            .text_size(px(11.0))
                            .text_color(theme::gray(11))
                            .child(theme::icon("stars", 11.0, theme::gray(11)))
                            .child("Agent ready")
                            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(format!("MCP: run `kompy mcp` (socket {sock})")).build(window, cx)),
                    )
                })
                .when_some(progress, |d, (done, total)| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(80.0)).h(px(4.0)).rounded_full().bg(theme::gray(5)).child(
                                div().h_full().rounded_full().bg(theme::gray(12)).w(gpui::relative(if total > 0 { done as f32 / total as f32 } else { 0.0 })),
                            ))
                            .child(div().text_size(px(11.0)).text_color(theme::gray(11)).child(format!("{done}/{total}")))
                            .child(Button::new("cancel-export").ghost().xsmall().icon(theme::ricon("xmark")).tooltip("Cancel export").on_click(
                                window.listener_for(&entity, |ws, _, _, cx| {
                                    ws.cancel_export();
                                    cx.notify();
                                }),
                            )),
                    )
                })
                .child(
                    Button::new("export")
                        .small()
                        .ghost()
                        .label("Export")
                        .icon(theme::ricon("download"))
                        .tooltip("Export (Cmd-E)")
                        .on_click(window.listener_for(&entity, |ws, _, window, cx| ws.open_export(window, cx))),
                )
                .child(
                    Button::new("save")
                        .small()
                        .label("Save")
                        .icon(theme::ricon("save"))
                        .tooltip("Save (Cmd-S)")
                        .on_click(window.listener_for(&entity, |ws, _, _, cx| ws.save(cx))),
                ),
        )
}

/// Layout switcher: base format, extra layouts (e.g. 9:16), add vertical.
fn layout_menu(ws: &mut Workspace, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let entity = cx.entity();
    let p = &ws.project;
    let base = ws.session.lock().project().settings.clone();
    let active = ws.layout().map(String::from);
    let label = match &active {
        Some(n) => format!("{n} {}x{}", p.settings.width, p.settings.height),
        None => format!("base {}x{}", base.width, base.height),
    };
    let layouts: Vec<(String, u32, u32)> = p.layouts.iter().map(|l| (l.name.clone(), l.width, l.height)).collect();
    Button::new("layout-menu")
        .ghost()
        .small()
        .label(label)
        .dropdown_caret(true)
        .tooltip("Layouts: one project, a format per platform; edits in a layout only change that layout")
        .dropdown_menu(move |mut menu, window, _| {
        let ent = entity.clone();
        menu = menu.item(
            gpui_component::menu::PopupMenuItem::new(format!("base {}x{}", base.width, base.height))
                .checked(active.is_none())
                .on_click(window.listener_for(&ent, |ws, _, _, cx| ws.set_layout(None, cx))),
        );
        for (name, w, h) in &layouts {
            let n = name.clone();
            menu = menu.item(
                gpui_component::menu::PopupMenuItem::new(format!("{name} {w}x{h}"))
                    .checked(active.as_deref() == Some(name.as_str()))
                    .on_click(window.listener_for(&ent, move |ws, _, _, cx| ws.set_layout(Some(n.clone()), cx))),
            );
        }
        menu.separator().item(
            gpui_component::menu::PopupMenuItem::new("Add vertical 9:16 layout").on_click(window.listener_for(&ent, |ws, _, _, cx| ws.add_vertical_layout(cx))),
        )
    })
    .into_any_element()
}

pub fn left(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let entity = cx.entity();
    let tab = ws.left_tab;
    let body = match tab {
        0 => layers(ws, cx).into_any_element(),
        1 => library(ws, cx).into_any_element(),
        2 => assets(ws, window, cx).into_any_element(),
        _ => crate::effects_panel::list(ws, window, cx).into_any_element(),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme::gray(2))
        .border_r_1()
        .border_color(theme::gray(4))
        .child(
            div().p_2().border_b_1().border_color(theme::gray(4)).child(
                TabBar::new("left-tabs")
                    .segmented()
                    .small()
                    .selected_index(tab)
                    .child(Tab::new().label("Layers"))
                    .child(Tab::new().label("Nodes"))
                    .child(Tab::new().label("Assets"))
                    .child(Tab::new().label("Effects"))
                    .on_click(window.listener_for(&entity, |ws, ix: &usize, _, cx| {
                        ws.left_tab = *ix;
                        cx.notify();
                    })),
            ),
        )
        .child(div().id("left-body").flex_1().overflow_y_scroll().track_scroll(&ws.left_scroll).pb_4().child(body))
}

fn layers(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let session = ws.session.lock();
    let mut nodes: Vec<_> = ws.project.nodes.values().collect();
    nodes.sort_by(|a, b| a.position[1].total_cmp(&b.position[1]).then(a.position[0].total_cmp(&b.position[0])));
    let empty = nodes.is_empty();
    // Rows are 28px plus the 2px top padding; only visible ones are built.
    let vis = crate::virtual_rows::visible(&vec![28.0; nodes.len()], &ws.left_scroll, 6);
    let (top, bottom) = (vis.top, vis.bottom);
    let rows: Vec<_> = nodes[vis.range]
        .iter()
        .map(|n| {
            let id = n.id.clone();
            let selected = ws.selection.contains(&n.id);
            let agent = session.last_actor_of(&n.id).is_some_and(|a| a.is_agent());
            list_row(format!("layer-{}", n.id), selected)
                .child(theme::icon(theme::kind_icon(&n.kind), 14.0, if selected { theme::gray(12) } else { theme::gray(10) }))
                .child(div().flex_1().overflow_hidden().whitespace_nowrap().child(n.name.clone()))
                .when(agent, |d| d.child(theme::icon("stars", 12.0, theme::gray(11))))
                .when(n.bypass, |d| d.child(theme::icon("eye_off", 12.0, theme::gray(9))))
                .child({
                    let (lock_id, locked) = (n.id.clone(), n.locked);
                    div()
                        .id(gpui::SharedString::from(format!("lock-{}", n.id)))
                        .when(!locked, |d| d.opacity(0.0).hover(|d| d.opacity(1.0)))
                        .child(theme::icon(if locked { "lock" } else { "unlock" }, 12.0, if locked { theme::gray(12) } else { theme::gray(9) }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |ws, _, _, cx| {
                                cx.stop_propagation();
                                ws.apply(kompy_core::Command::SetLock { node: lock_id.clone(), locked: !locked }, None, cx);
                            }),
                        )
                })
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
        .pt_2()
        .flex()
        .flex_col()
        .child(crate::virtual_rows::spacer(top))
        .children(rows)
        .child(crate::virtual_rows::spacer(bottom))
        .when(empty, |d| d.child(div().px_4().py_2().text_color(theme::gray(9)).child("No layers yet. Add a node or import media.")))
}

fn library(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let catalog = ws.session.lock().catalog().clone();
    let mut categories: Vec<&str> = catalog.kinds().map(|k| k.category.as_str()).collect();
    categories.sort();
    categories.dedup();
    let mut col = div().flex().flex_col();
    for cat in categories {
        col = col.child(group_label(cat));
        for k in catalog.kinds().filter(|k| k.category == cat) {
            let kind = k.kind.clone();
            col = col.child(
                list_row(format!("lib-{}", k.kind), false)
                    .child(theme::icon(theme::kind_icon(&k.kind), 14.0, theme::gray(11)))
                    .child(div().flex_1().child(k.label.clone()))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| ws.add_node(&kind, cx))),
            );
        }
    }
    col
}

fn assets(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let entity = cx.entity();
    let mut files: Vec<(String, String)> = ws
        .project
        .nodes
        .values()
        .filter_map(|n| n.param_at("file", 0.0).and_then(|v| v.as_str().map(|s| (s.to_string(), n.kind.clone()))))
        .filter(|(f, _)| !f.is_empty())
        .collect();
    files.sort();
    files.dedup();
    let empty = files.is_empty();
    div()
        .p_2()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            Button::new("import")
                .w_full()
                .icon(theme::ricon("upload"))
                .label("Import media")
                .on_click(window.listener_for(&entity, |ws, _, _, cx| ws.import_dialog(cx))),
        )
        .children(files.into_iter().map(|(file, kind)| {
            let name = std::path::Path::new(&file).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or(file.clone());
            div()
                .px_2()
                .h(px(28.0))
                .flex()
                .items_center()
                .gap_2()
                .child(theme::icon(theme::kind_icon(&kind), 14.0, theme::gray(10)))
                .child(div().flex_1().overflow_hidden().whitespace_nowrap().text_color(theme::gray(11)).child(name))
        }))
        .when(empty, |d| d.child(div().px_2().py_2().text_color(theme::gray(9)).child("Drop image files anywhere in the window")))
}
