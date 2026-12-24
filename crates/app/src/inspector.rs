//! Right panel: parameters of the selected node, or project settings and
//! history when nothing is selected.

use gpui::{AnyElement, Context, MouseButton, MouseDownEvent, div, prelude::*, px};
use kompy_core::{Command, Node, ParamSpec, ParamType, Param, Value};

use crate::theme;
use crate::workspace::{Drag, EditTarget, Field, Workspace, trim_num};

fn row(label: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py(px(3.0))
        .child(div().w(px(84.0)).flex_none().text_color(theme::gray(10)).overflow_hidden().whitespace_nowrap().child(label.into()))
}

/// A Figma-style number field: drag horizontally to scrub (shift = coarse,
/// alt = fine), click to type.
fn number(ws: &Workspace, field: Field, label: Option<&str>, cx: &mut Context<Workspace>) -> AnyElement {
    let editing = matches!(&ws.edit, Some(e) if matches!(&e.target, EditTarget::Number(f) if *f == field));
    let value = ws.field_value(&field);
    let text = if editing { format!("{}|", ws.edit.as_ref().unwrap().buffer) } else { trim_num(value) };
    let step = match (field.min, field.max) {
        _ if field.int => 1.0,
        (Some(a), Some(b)) if b - a <= 2.0 => (b - a) / 200.0,
        _ => 0.5,
    };
    let id = format!("num-{:?}-{}-{}", field.node, field.param, field.comp);
    div()
        .id(gpui::SharedString::from(id))
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .h(px(24.0))
        .rounded_md()
        .bg(theme::gray(3))
        .border_1()
        .border_color(if editing { theme::gray(8) } else { theme::gray(3) })
        .cursor_ew_resize()
        .children(label.map(|l| div().text_color(theme::muted()).child(l.to_string())))
        .child(div().flex_1().overflow_hidden().whitespace_nowrap().child(text))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                window.focus(&ws.focus, cx);
                ws.edit = None;
                let key = ws.next_gesture();
                ws.drag = Drag::Scrub {
                    start: ws.field_value(&field),
                    field: field.clone(),
                    start_x: f32::from(ev.position.x),
                    step,
                    key,
                    moved: false,
                };
                cx.notify();
            }),
        )
        .into_any_element()
}

fn key_button(ws: &Workspace, n: &Node, spec: &ParamSpec, cx: &mut Context<Workspace>) -> AnyElement {
    let param = n.params.get(&spec.name);
    let animated = param.is_some_and(Param::is_animated);
    let on_key = param.is_some_and(|p| p.keys().iter().any(|k| k.frame == ws.frame));
    let (node, name) = (n.id.clone(), spec.name.clone());
    div()
        .id(gpui::SharedString::from(format!("key-{}-{}", n.id, spec.name)))
        .w(px(18.0))
        .flex_none()
        .text_center()
        .cursor_pointer()
        .text_color(if animated { theme::gray(12) } else { theme::gray(7) })
        .hover_style(|d| d.text_color(theme::gray(11)))
        .child(if on_key { "\u{25C6}" } else { "\u{25C7}" })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, _, _, cx| {
                cx.stop_propagation();
                ws.toggle_key(&node, &name, cx);
            }),
        )
        .into_any_element()
}

fn param_row(ws: &Workspace, n: &Node, spec: &ParamSpec, cx: &mut Context<Workspace>) -> AnyElement {
    let label = if spec.label.is_empty() { spec.name.clone() } else { spec.label.clone() };
    let field = |comp: usize, min: Option<f64>, max: Option<f64>, int: bool| Field {
        node: Some(n.id.clone()),
        param: spec.name.clone(),
        comp,
        min,
        max,
        int,
    };
    let value = n.param_at(&spec.name, ws.frame as f64).unwrap_or(spec.default.clone());
    let r = row(label);
    let animatable = spec.ty.animatable() && !matches!(spec.ty, ParamType::Path);
    let r = match &spec.ty {
        ParamType::Float { min, max } => r.child(number(ws, field(0, *min, *max, false), None, cx)),
        ParamType::Int { min, max } => r.child(number(ws, field(0, *min, *max, true), None, cx)),
        ParamType::Point => r
            .child(number(ws, field(0, None, None, false), Some("X"), cx))
            .child(number(ws, field(1, None, None, false), Some("Y"), cx)),
        ParamType::Color => {
            let c = value.as_vec4().unwrap_or_default();
            let enc = |x: f64| (kompy_encode(x) * 255.0).round().clamp(0.0, 255.0) as u32;
            let swatch = (enc(c[0]) << 24) | (enc(c[1]) << 16) | (enc(c[2]) << 8) | (c[3].clamp(0.0, 1.0) * 255.0) as u32;
            return div()
                .flex()
                .flex_col()
                .child(r.child(div().size(px(20.0)).rounded_sm().border_1().border_color(theme::gray(4)).bg(gpui::rgba(swatch))).child(div().flex_1()).child(key_button(ws, n, spec, cx)))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .pl(px(100.0))
                        .pr_3()
                        .pb_1()
                        .child(number(ws, field(0, Some(0.0), None, false), Some("R"), cx))
                        .child(number(ws, field(1, Some(0.0), None, false), Some("G"), cx))
                        .child(number(ws, field(2, Some(0.0), None, false), Some("B"), cx))
                        .child(number(ws, field(3, Some(0.0), Some(1.0), false), Some("A"), cx)),
                )
                .into_any_element();
        }
        ParamType::Bool => {
            let on = matches!(value, Value::Bool(true));
            let (node, name) = (n.id.clone(), spec.name.clone());
            r.child(
                div()
                    .id(gpui::SharedString::from(format!("bool-{}-{}", n.id, spec.name)))
                    .w(px(32.0))
                    .h(px(18.0))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if on { theme::gray(11) } else { theme::gray(5) })
                    .child(div().size(px(14.0)).m(px(2.0)).rounded_full().bg(if on { theme::gray(1) } else { theme::gray(11) }).when(on, |d| d.ml(px(16.0))))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |ws, _, _, cx| {
                            ws.apply(Command::SetParam { node: node.clone(), param: name.clone(), value: Param::Static(Value::Bool(!on)) }, None, cx);
                        }),
                    ),
            )
        }
        ParamType::Enum { options } => {
            let current = value.as_str().unwrap_or("").to_string();
            let chips = options.iter().map(|o| {
                let (node, name, opt) = (n.id.clone(), spec.name.clone(), o.clone());
                let active = *o == current;
                div()
                    .id(gpui::SharedString::from(format!("enum-{}-{}-{}", n.id, spec.name, o)))
                    .px_2()
                    .py(px(2.0))
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if active { theme::gray(6) } else { theme::gray(3) })
                    .child(o.replace('_', " "))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |ws, _, _, cx| {
                            ws.apply(Command::SetParam { node: node.clone(), param: name.clone(), value: Param::Static(Value::String(opt.clone())) }, None, cx);
                        }),
                    )
            });
            r.child(div().flex_1().flex().flex_wrap().gap_1().children(chips))
        }
        ParamType::File => {
            let path = value.as_str().unwrap_or("").to_string();
            let (node, name) = (n.id.clone(), spec.name.clone());
            r.child(div().flex_1().overflow_hidden().whitespace_nowrap().text_color(theme::muted()).child(if path.is_empty() { "(none)".into() } else { path }))
                .child(
                    div()
                        .id(gpui::SharedString::from(format!("file-{}-{}", n.id, spec.name)))
                        .px_2()
                        .py(px(2.0))
                        .rounded_md()
                        .bg(theme::gray(3))
                        .cursor_pointer()
                        .child("Choose")
                        .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| choose_file(ws, node.clone(), name.clone(), cx))),
                )
        }
        ParamType::String => {
            let editing = matches!(&ws.edit, Some(e) if matches!(&e.target, EditTarget::Text { node, param } if *node == n.id && *param == spec.name));
            let text = if editing { format!("{}|", ws.edit.as_ref().unwrap().buffer) } else { value.as_str().unwrap_or("").to_string() };
            let (node, name) = (n.id.clone(), spec.name.clone());
            r.child(
                div()
                    .id(gpui::SharedString::from(format!("str-{}-{}", n.id, spec.name)))
                    .flex_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme::gray(3))
                    .border_1()
                    .border_color(if editing { theme::gray(8) } else { theme::gray(3) })
                    .cursor_text()
                    .child(text)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |ws, _, _, cx| {
                            cx.stop_propagation();
                            ws.begin_edit(EditTarget::Text { node: node.clone(), param: name.clone() }, cx);
                        }),
                    ),
            )
        }
        ParamType::Path => r.child(div().text_color(theme::muted()).child(format!(
            "{} points (edit in viewer)",
            value.as_path().map_or(0, |p| p.points.len())
        ))),
    };
    if animatable { r.child(key_button(ws, n, spec, cx)).into_any_element() } else { r.into_any_element() }
}

fn kompy_encode(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

/// Native file picker; stores the path relative to the project when inside it.
fn choose_file(_ws: &mut Workspace, node: String, param: String, cx: &mut Context<Workspace>) {
    let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
    cx.spawn(async move |this, cx| {
        if let Ok(Ok(Some(paths))) = rx.await
            && let Some(path) = paths.into_iter().next()
        {
            let _ = this.update(cx, |ws, cx| {
                let stored = match ws.dir() {
                    Some(dir) => path.strip_prefix(&dir).map(|p| p.to_path_buf()).unwrap_or(path),
                    None => path,
                };
                ws.apply(
                    Command::SetParam { node, param, value: Param::Static(Value::String(stored.to_string_lossy().into())) },
                    None,
                    cx,
                );
            });
        }
    })
    .detach();
}

pub fn render(ws: &mut Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let catalog = ws.session.lock().catalog().clone();
    let mut body: Vec<AnyElement> = Vec::new();
    let heading = |s: &str| {
        div()
            .px_3()
            .pt_4()
            .pb_1()
            .text_size(px(11.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(theme::gray(10))
            .child(s.to_string())
            .into_any_element()
    };

    match ws.selection.len() {
        1 => {
            let id = ws.selection.first().unwrap().clone();
            if let Some(n) = ws.project.nodes.get(&id).cloned()
                && let Some(spec) = catalog.get(&n.kind)
            {
                let renaming = matches!(&ws.edit, Some(e) if matches!(&e.target, EditTarget::Rename(x) if *x == id));
                let title = if renaming { format!("{}|", ws.edit.as_ref().unwrap().buffer) } else { n.name.clone() };
                let rename_id = id.clone();
                let bypass_id = id.clone();
                body.push(
                    div()
                        .px_3()
                        .py_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .border_b_1()
                        .border_color(theme::gray(4))
                        .child(theme::icon(theme::kind_icon(&n.kind), 16.0, theme::gray(11)))
                        .child(
                            div()
                                .id("rename")
                                .flex_1()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .cursor_text()
                                .child(title)
                                .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| {
                                    cx.stop_propagation();
                                    ws.begin_edit(EditTarget::Rename(rename_id.clone()), cx)
                                })),
                        )
                        .child(
                            div()
                                .id("bypass")
                                .px_2()
                                .rounded_md()
                                .cursor_pointer()
                                .bg(if n.bypass { theme::gray(7) } else { theme::gray(3) })
                                .child("Bypass")
                                .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| {
                                    let b = ws.project.nodes.get(&bypass_id).is_some_and(|n| n.bypass);
                                    ws.apply(Command::SetBypass { node: bypass_id.clone(), bypass: !b }, None, cx);
                                })),
                        )
                        .into_any_element(),
                );
                body.push(div().px_3().pt_2().text_color(theme::gray(10)).line_height(px(17.0)).child(spec.doc.clone()).into_any_element());
                if !spec.params.is_empty() {
                    body.push(heading("Parameters"));
                }
                for p in &spec.params {
                    body.push(param_row(ws, &n, p, cx));
                }
                if !spec.inputs.is_empty() {
                    body.push(heading("Inputs"));
                    for port in &spec.inputs {
                        let src = n.inputs.get(&port.name).and_then(|l| ws.project.nodes.get(&l.node)).map(|s| s.name.clone());
                        body.push(row(port.label.clone()).child(div().text_color(theme::muted()).child(src.unwrap_or("(not connected)".into()))).into_any_element());
                    }
                }
            }
        }
        0 => {
            body.push(heading("Project"));
            let s = &ws.project.settings;
            let setting = |name: &str| Field { node: None, param: name.into(), comp: 0, min: Some(1.0), max: Some(16384.0), int: true };
            body.push(row("Width").child(number(ws, setting("width"), None, cx)).into_any_element());
            body.push(row("Height").child(number(ws, setting("height"), None, cx)).into_any_element());
            body.push(row("Duration").child(number(ws, setting("duration"), None, cx)).into_any_element());
            body.push(row("Frame rate").child(format!("{} ({:.3} fps)", s.frame_rate, s.frame_rate.as_f64())).into_any_element());
            body.push(heading("History"));
            let history = ws.session.lock().history();
            for item in history.iter().rev().take(40) {
                let agent = item.actor.is_agent();
                body.push(
                    div()
                        .px_3()
                        .py(px(2.0))
                        .flex()
                        .gap_2()
                        .child(div().w(px(44.0)).text_color(if agent { theme::gray(12) } else { theme::gray(9) }).child(match &item.actor {
                            kompy_core::Actor::User => "You".to_string(),
                            kompy_core::Actor::Agent(n) => n.clone(),
                        }))
                        .child(item.label.clone())
                        .into_any_element(),
                );
            }
            if history.is_empty() {
                body.push(div().px_3().text_color(theme::muted()).child("No edits yet").into_any_element());
            }
        }
        n => body.push(div().p_3().text_color(theme::muted()).child(format!("{n} nodes selected")).into_any_element()),
    }

    div()
        .id("inspector")
        .w(px(theme::RIGHT_W))
        .flex_none()
        .flex()
        .flex_col()
        .bg(theme::gray(2))
        .border_l_1()
        .border_color(theme::gray(4))
        .overflow_y_scroll()
        .pb_4()
        .children(body)
}
