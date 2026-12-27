//! Right panel: parameters of the selected node, or project settings and
//! history when nothing is selected.

use gpui::{AnyElement, Context, MouseButton, MouseDownEvent, Window, div, prelude::*, px};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::switch::Switch;
use kompy_core::{Command, Node, Param, ParamSpec, ParamType, Precision, Rational, Value};

use crate::actions::*;
use crate::theme;
use crate::workspace::{Drag, Field, Workspace, trim_num};

fn heading(title: &str) -> AnyElement {
    div()
        .px_3()
        .pt_4()
        .pb_1()
        .text_size(px(11.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme::gray(9))
        .child(title.to_string())
        .into_any_element()
}

fn row(label: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .min_h(px(30.0))
        .child(div().w(px(88.0)).flex_none().text_color(theme::gray(10)).overflow_hidden().whitespace_nowrap().child(label.into()))
}

/// A Figma-style number field: drag horizontally to scrub (shift = coarse,
/// alt = fine), click to type.
fn number(ws: &Workspace, field: Field, label: Option<&str>, cx: &mut Context<Workspace>) -> AnyElement {
    if let Some((f, input)) = &ws.edit
        && *f == field
    {
        return div().flex_1().min_w_0().child(Input::new(input).small()).into_any_element();
    }
    let value = ws.field_value(&field);
    let step = match (field.min, field.max) {
        _ if field.int => 1.0,
        (Some(a), Some(b)) if b - a <= 2.0 => (b - a) / 200.0,
        _ => 0.5,
    };
    let fraction = match (field.min, field.max) {
        (Some(a), Some(b)) if b > a && !field.int => Some(((value - a) / (b - a)).clamp(0.0, 1.0) as f32),
        _ => None,
    };
    let id = format!("num-{:?}-{}-{}", field.node, field.param, field.comp);
    div()
        .id(gpui::SharedString::from(id))
        .flex_1()
        .min_w_0()
        .relative()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .h(px(26.0))
        .rounded_md()
        .bg(theme::gray(3))
        .border_1()
        .border_color(theme::gray(5))
        .hover(|d| d.border_color(theme::gray(7)))
        .cursor_ew_resize()
        .overflow_hidden()
        // Range params show their position as a subtle fill.
        .children(fraction.map(|t| div().absolute().left_0().top_0().bottom_0().w(gpui::relative(t)).bg(theme::gray(4))))
        .children(label.map(|l| div().relative().text_color(theme::gray(9)).child(l.to_string())))
        .child(div().relative().flex_1().overflow_hidden().whitespace_nowrap().child(trim_num(value)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                window.focus(&ws.focus, cx);
                let key = ws.next_gesture();
                ws.drag = Drag::Scrub { start: ws.field_value(&field), field: field.clone(), start_x: f32::from(ev.position.x), step, key, moved: false };
                cx.notify();
            }),
        )
        .into_any_element()
}

fn key_button(ws: &Workspace, n: &Node, spec: &ParamSpec, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let param = n.params.get(&spec.name);
    let animated = param.is_some_and(Param::is_animated);
    let on_key = param.is_some_and(|p| p.keys().iter().any(|k| k.frame == ws.frame));
    let (node, name) = (n.id.clone(), spec.name.clone());
    let entity = cx.entity();
    Button::new(gpui::SharedString::from(format!("key-{}-{}", n.id, spec.name)))
        .ghost()
        .xsmall()
        .label(if on_key { "\u{25C6}" } else { "\u{25C7}" })
        .toggled(animated)
        .tooltip(if on_key { "Remove keyframe at this frame" } else { "Add keyframe at this frame" })
        .on_click(window.listener_for(&entity, move |ws, _, _, cx| ws.toggle_key(&node, &name, cx)))
        .into_any_element()
}

/// The picker shows and edits sRGB; the param stores linear ACEScg.
fn color_picker(ws: &mut Workspace, n: &Node, spec: &ParamSpec, c: [f64; 4], window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    use kompy_core::color::{Gamut, Transfer, apply, rec709_to_working};
    let srgb = apply(Gamut::Rec709.from_working(), [c[0], c[1], c[2]]).map(|v| Transfer::Srgb.encode(v).unwrap_or(0.0) as f32);
    let key = (n.id.clone(), spec.name.clone());
    let display = gpui::rgb_to_hsla(gpui::Rgba::new(srgb[0], srgb[1], srgb[2], c[3] as f32));
    let state = match ws.color_pickers.get(&key).cloned() {
        Some(s) => {
            let differs = s.read(cx).value().is_none_or(|v| {
                let (a, b) = (gpui::hsla_to_rgba(v), gpui::hsla_to_rgba(display));
                (a.red - b.red).abs() + (a.green - b.green).abs() + (a.blue - b.blue).abs() + (a.alpha - b.alpha).abs() > 0.01
            });
            if differs {
                s.update(cx, |s, cx| s.set_value(display, window, cx));
            }
            s
        }
        None => {
            let s = cx.new(|cx| ColorPickerState::new(window, cx).default_value(display));
            let (node, param) = key.clone();
            cx.subscribe_in(&s, window, move |ws, _, ev: &ColorPickerEvent, _, cx| {
                let ColorPickerEvent::Change(Some(color)) = ev else { return };
                let rgb = gpui::hsla_to_rgba(*color);
                let lin = |v: f32| Transfer::Srgb.decode(v as f64);
                let value = Value::Vec4(rec709_to_working([lin(rgb.red), lin(rgb.green), lin(rgb.blue), rgb.alpha as f64]));
                let animated = ws.project.nodes.get(&node).and_then(|n| n.params.get(&param)).is_some_and(Param::is_animated);
                let cmd = if animated {
                    Command::SetKeyframe { node: node.clone(), param: param.clone(), frame: ws.frame, value, interp: None, ease: None }
                } else {
                    Command::SetParam { node: node.clone(), param: param.clone(), value: Param::Static(value) }
                };
                ws.apply(cmd, Some(format!("color-{node}-{param}")), cx);
            })
            .detach();
            ws.color_pickers.insert(key, s.clone());
            s
        }
    };
    ColorPicker::new(&state).small().into_any_element()
}

fn param_row(ws: &mut Workspace, n: &Node, spec: &ParamSpec, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let label = if spec.label.is_empty() { spec.name.clone() } else { spec.label.clone() };
    let field = |comp: usize, min: Option<f64>, max: Option<f64>, int: bool| Field { node: Some(n.id.clone()), param: spec.name.clone(), comp, min, max, int };
    // What the param is right now (an expression's output, if it has one).
    let value = ws
        .resolved_value(&n.id, &spec.name, ws.frame as f64)
        .ok()
        .or_else(|| n.param_at(&spec.name, ws.frame as f64))
        .unwrap_or(spec.default.clone());
    let entity = cx.entity();
    let r = row(label);
    let keyable = spec.ty.animatable() && !matches!(spec.ty, ParamType::Path);
    let r = match &spec.ty {
        ParamType::Float { min, max } => r.child(number(ws, field(0, *min, *max, false), None, cx)),
        ParamType::Int { min, max } => r.child(number(ws, field(0, *min, *max, true), None, cx)),
        ParamType::Point => r.child(number(ws, field(0, None, None, false), Some("X"), cx)).child(number(ws, field(1, None, None, false), Some("Y"), cx)),
        ParamType::Color => {
            let c = value.as_vec4().unwrap_or_default();
            let picker = color_picker(ws, n, spec, c, window, cx);
            return div()
                .flex()
                .flex_col()
                .child(
                    override_badge(ws, n, spec, r.child(picker).child(div().flex_1()), window, cx)
                        .child(key_button(ws, n, spec, window, cx))
                        .child(expr_button(n, spec, window, cx)),
                )
                .children(expr_editor(ws, n, spec, window, cx))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .pl(px(108.0))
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
            r.child(Switch::new(gpui::SharedString::from(format!("bool-{}-{}", n.id, spec.name))).checked(on).small().on_click(window.listener_for(
                &entity,
                move |ws, checked: &bool, _, cx| {
                    ws.apply(Command::SetParam { node: node.clone(), param: name.clone(), value: Param::Static(Value::Bool(*checked)) }, None, cx);
                },
            )))
        }
        ParamType::Enum { options } => {
            let current = value.as_str().unwrap_or("").to_string();
            let (node, name, opts) = (n.id.clone(), spec.name.clone(), options.clone());
            let ent = entity.clone();
            r.child(
                Button::new(gpui::SharedString::from(format!("enum-{}-{}", n.id, spec.name)))
                    .outline()
                    .small()
                    .flex_1()
                    .label(current.replace('_', " "))
                    .dropdown_caret(true)
                    .dropdown_menu(move |mut menu, window, _| {
                        for o in &opts {
                            let (node, name, opt) = (node.clone(), name.clone(), o.clone());
                            menu = menu.item(PopupMenuItem::new(o.replace('_', " ")).checked(*o == current).on_click(window.listener_for(
                                &ent,
                                move |ws, _, _, cx| {
                                    ws.apply(Command::SetParam { node: node.clone(), param: name.clone(), value: Param::Static(Value::String(opt.clone())) }, None, cx);
                                },
                            )));
                        }
                        menu.max_h(px(360.0))
                    }),
            )
        }
        ParamType::File => {
            let path = value.as_str().unwrap_or("").to_string();
            let (node, name) = (n.id.clone(), spec.name.clone());
            r.child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_color(theme::gray(11)).child(if path.is_empty() { "(none)".into() } else { path }))
                .child(Button::new(gpui::SharedString::from(format!("file-{}-{}", n.id, spec.name))).small().label("Choose").on_click(window.listener_for(
                    &entity,
                    move |_, _, _, cx| choose_file(node.clone(), name.clone(), cx),
                )))
        }
        ParamType::String if n.kind == "character" && character_choices(ws, n, &spec.name).is_some() => {
            // Poses, mouth shapes and parts come from the character sheet.
            let options = character_choices(ws, n, &spec.name).unwrap_or_default();
            let current = value.as_str().unwrap_or("").to_string();
            let (node, name) = (n.id.clone(), spec.name.clone());
            let ent = entity.clone();
            r.child(
                Button::new(gpui::SharedString::from(format!("char-{}-{}", n.id, spec.name)))
                    .outline()
                    .small()
                    .flex_1()
                    .label(if current.is_empty() { "(default)".to_string() } else { current.clone() })
                    .dropdown_caret(true)
                    .dropdown_menu(move |mut menu, window, _| {
                        for o in std::iter::once(String::new()).chain(options.iter().cloned()) {
                            let (node, name, opt) = (node.clone(), name.clone(), o.clone());
                            let label = if o.is_empty() { "(default)".to_string() } else { o.clone() };
                            menu = menu.item(PopupMenuItem::new(label).checked(o == current).on_click(window.listener_for(
                                &ent,
                                move |ws, _, _, cx| {
                                    ws.apply(
                                        Command::SetParam { node: node.clone(), param: name.clone(), value: Param::Static(Value::String(opt.clone())) },
                                        None,
                                        cx,
                                    );
                                },
                            )));
                        }
                        menu.max_h(px(360.0))
                    }),
            )
        }
        ParamType::String => {
            let input = ws.text_input(&n.id, &spec.name, window, cx);
            r.child(div().flex_1().child(Input::new(&input).small()))
        }
        ParamType::Path => r.child(div().text_color(theme::gray(10)).child(format!("{} points", value.as_path().map_or(0, |p| p.points.len())))),
    };
    let r = override_badge(ws, n, spec, r, window, cx);
    if !keyable {
        return r.into_any_element();
    }
    let r = r.child(key_button(ws, n, spec, window, cx)).child(expr_button(n, spec, window, cx));
    match expr_editor(ws, n, spec, window, cx) {
        Some(editor) => div().flex().flex_col().child(r).child(editor).into_any_element(),
        None => r.into_any_element(),
    }
}

/// "=" toggles an expression on the param: on starts with `value` (the
/// param as it is), off keeps the current static or keyframed value.
fn expr_button(n: &Node, spec: &ParamSpec, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let has = n.params.get(&spec.name).and_then(Param::expression).is_some();
    let (node, name) = (n.id.clone(), spec.name.clone());
    let entity = cx.entity();
    Button::new(gpui::SharedString::from(format!("expr-{}-{}", n.id, spec.name)))
        .ghost()
        .xsmall()
        .label("=")
        .toggled(has)
        .tooltip(if has { "Remove the expression (keeps the value)" } else { "Drive with an expression (JavaScript)" })
        .on_click(window.listener_for(&entity, move |ws, _, _, cx| {
            let cmd = if has {
                Command::ClearExpression { node: node.clone(), param: name.clone() }
            } else {
                Command::SetExpression { node: node.clone(), param: name.clone(), expr: "value".into() }
            };
            ws.apply(cmd, None, cx);
        }))
        .into_any_element()
}

/// The expression field under a param row, with the script's error (if
/// any) at the current frame.
fn expr_editor(ws: &mut Workspace, n: &Node, spec: &ParamSpec, window: &mut Window, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    n.params.get(&spec.name)?.expression()?;
    let input = ws.expr_input(&n.id, &spec.name, window, cx);
    let error = ws.resolved_value(&n.id, &spec.name, ws.frame as f64).err();
    Some(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pl(px(108.0))
            .pr_3()
            .pb_1()
            .child(div().flex().items_center().gap_1().child(div().text_color(theme::gray(9)).child("=")).child(div().flex_1().child(Input::new(&input).small())))
            .children(error.map(|e| {
                div()
                    .flex()
                    .gap_1()
                    .text_size(px(11.0))
                    .text_color(theme::gray(11))
                    .child(theme::icon("warning", 12.0, theme::gray(11)))
                    .child(div().flex_1().child(e))
            }))
            .into_any_element(),
    )
}

/// In a layout, an overridden param shows a dot and a reset button.
fn override_badge(ws: &Workspace, n: &Node, spec: &ParamSpec, r: gpui::Div, window: &mut Window, cx: &mut Context<Workspace>) -> gpui::Div {
    let Some(layout) = ws.layout().map(String::from) else { return r };
    if !n.is_overridden(Some(&layout), &spec.name) {
        return r;
    }
    let (node, param) = (n.id.clone(), spec.name.clone());
    let entity = cx.entity();
    r.child(div().size(px(6.0)).flex_none().rounded_full().bg(theme::gray(12)))
        .child(
            Button::new(gpui::SharedString::from(format!("reset-{}-{}", n.id, spec.name)))
                .ghost()
                .xsmall()
                .icon(theme::ricon("undo"))
                .tooltip(format!("Overridden in {layout}; reset to the base value"))
                .on_click(window.listener_for(&entity, move |ws, _, _, cx| {
                    ws.apply(Command::ClearOverride { node: node.clone(), layout: layout.clone(), param: param.clone() }, None, cx);
                })),
        )
}

/// Native file picker; stores the path relative to the project.
fn choose_file(node: String, param: String, cx: &mut Context<Workspace>) {
    let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
    cx.spawn(async move |this, cx| {
        if let Ok(Ok(Some(paths))) = rx.await
            && let Some(path) = paths.into_iter().next()
        {
            let _ = this.update(cx, |ws, cx| {
                let stored = match ws.dir() {
                    Some(dir) => kompy_core::file::relative_to(&path, &dir),
                    None => path,
                };
                ws.apply(Command::SetParam { node, param, value: Param::Static(Value::String(stored.to_string_lossy().into())) }, None, cx);
            });
        }
    })
    .detach();
}

fn node_panel(ws: &mut Workspace, id: &str, window: &mut Window, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    let catalog = ws.session.lock().catalog().clone();
    let Some(n) = ws.project.nodes.get(id).cloned() else { return vec![] };
    let Some(spec) = catalog.get(&n.kind).cloned() else { return vec![] };
    let entity = cx.entity();
    let name_input = ws.text_input(&n.id, "", window, cx);
    let agent = ws.session.lock().last_actor_of(&n.id).is_some_and(|a| a.is_agent());
    let bypass_id = n.id.clone();
    let mut body = vec![
        div()
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme::gray(4))
            .child(theme::icon(theme::kind_icon(&n.kind), 16.0, theme::gray(11)))
            .child(div().flex_1().child(Input::new(&name_input).small()))
            .child(
                Button::new("bypass")
                    .ghost()
                    .small()
                    .icon(theme::ricon(if n.bypass { "eye_off" } else { "eye" }))
                    .toggled(n.bypass)
                    .tooltip("Bypass (Cmd-B)")
                    .on_click(window.listener_for(&entity, move |ws, _, _, cx| {
                        let b = ws.project.nodes.get(&bypass_id).is_some_and(|n| n.bypass);
                        ws.apply(Command::SetBypass { node: bypass_id.clone(), bypass: !b }, None, cx);
                    })),
            )
            .child({
                let lock_id = n.id.clone();
                Button::new("lock")
                    .ghost()
                    .small()
                    .icon(theme::ricon(if n.locked { "lock" } else { "unlock" }))
                    .toggled(n.locked)
                    .tooltip(if n.locked { "Locked: nobody (including agents) can change it. Click to unlock" } else { "Lock so agents and edits cannot change it" })
                    .on_click(window.listener_for(&entity, move |ws, _, _, cx| {
                        let l = ws.project.nodes.get(&lock_id).is_some_and(|n| n.locked);
                        ws.apply(Command::SetLock { node: lock_id.clone(), locked: !l }, None, cx);
                    }))
            })
            .when(n.kind.starts_with("fx."), |d| {
                let kind = n.kind.clone();
                d.child(
                    Button::new("edit-effect")
                        .ghost()
                        .small()
                        .icon(theme::ricon("text"))
                        .tooltip("Edit the effect's code")
                        .on_click(window.listener_for(&entity, move |ws, _, window, cx| ws.open_effect_editor(&kind, window, cx))),
                )
            })
            .child(Button::new("node-menu").ghost().small().icon(theme::ricon("ellipsis")).dropdown_menu(|menu, _, _| {
                menu.menu_with_icon("Connect to viewer", theme::ricon("eye"), Box::new(ConnectViewer))
                    .menu_with_icon("Duplicate", theme::ricon("duplicate"), Box::new(Duplicate))
                    .separator()
                    .menu_with_icon("Delete", theme::ricon("trash"), Box::new(DeleteSelection))
            }))
            .into_any_element(),
        div()
            .px_3()
            .pt_2()
            .flex()
            .gap_2()
            .items_center()
            .child(div().px_2().py(px(1.0)).rounded_md().bg(theme::gray(4)).text_size(px(11.0)).text_color(theme::gray(11)).child(spec.label.clone()))
            .when(agent, |d| {
                d.child(div().flex().items_center().gap_1().text_size(px(11.0)).text_color(theme::gray(11)).child(theme::icon("stars", 11.0, theme::gray(11))).child("Edited by agent"))
            })
            .into_any_element(),
        div().px_3().pt_2().text_color(theme::gray(10)).line_height(px(17.0)).child(spec.doc.clone()).into_any_element(),
    ];
    if n.kind == "tracker" {
        body.push(track_controls(ws, &n.id, window, cx));
    }
    if !spec.params.is_empty() {
        body.push(heading("Parameters"));
    }
    let rows: Vec<AnyElement> = spec.params.iter().map(|p| param_row(ws, &n, p, window, cx)).collect();
    if n.locked {
        // Read-only: dim the fields and block input over them.
        body.push(
            div()
                .relative()
                .child(div().opacity(0.5).children(rows))
                .child(div().id("locked-overlay").absolute().top_0().left_0().size_full().occlude().cursor_not_allowed())
                .into_any_element(),
        );
    } else {
        body.extend(rows);
    }
    if !spec.inputs.is_empty() {
        body.push(heading("Inputs"));
        // Fixed ports by label; a variadic port's layers as "Layers 1", "Layers 2"...
        let mut listed: Vec<(String, String)> = Vec::new();
        for port in &spec.inputs {
            let label = if port.label.is_empty() { port.name.clone() } else { port.label.clone() };
            if port.variadic {
                let prefix = format!("{}.", port.name);
                let layers: Vec<String> = spec.ports(&n.inputs).into_iter().filter(|k| k.starts_with(&prefix)).collect();
                if layers.is_empty() {
                    listed.push((label.clone(), port.name.clone()));
                }
                listed.extend(layers.into_iter().enumerate().map(|(i, k)| (format!("{label} {}", i + 1), k)));
            } else {
                listed.push((label, port.name.clone()));
            }
        }
        for (label, port) in listed {
            let src = n.inputs.get(&port).and_then(|l| ws.project.nodes.get(&l.node)).map(|s| s.name.clone());
            body.push(
                row(label)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(if src.is_some() { theme::gray(12) } else { theme::gray(9) })
                            .child(theme::icon("link", 12.0, theme::gray(9)))
                            .child(src.unwrap_or("Not connected".into())),
                    )
                    .into_any_element(),
            );
        }
    }
    if let Some(t) = n.time {
        body.push(heading("Timing"));
        body.push(row("Range").child(div().text_color(theme::gray(11)).child(format!("{} - {} (offset {})", t.start, t.end, t.offset))).into_any_element());
    }
    body
}

const FRAME_RATES: &[(&str, i64, i64)] =
    &[("23.976", 24000, 1001), ("24", 24, 1), ("25", 25, 1), ("29.97", 30000, 1001), ("30", 30, 1), ("50", 50, 1), ("59.94", 60000, 1001), ("60", 60, 1)];

fn project_panel(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    let entity = cx.entity();
    let s = ws.project.settings.clone();
    let setting = |name: &str| Field { node: None, param: name.into(), comp: 0, min: Some(1.0), max: Some(16384.0), int: true };
    let fps_label = FRAME_RATES.iter().find(|(_, n, d)| Rational::new(*n, *d) == s.frame_rate).map(|f| f.0.to_string()).unwrap_or(s.frame_rate.to_string());
    let ent = entity.clone();
    let settings = s.clone();
    let fps = Button::new("fps").outline().small().flex_1().label(format!("{fps_label} fps")).dropdown_caret(true).dropdown_menu(move |mut menu, window, _| {
        for (label, num, den) in FRAME_RATES {
            let mut next = settings.clone();
            next.frame_rate = Rational::new(*num, *den);
            let checked = settings.frame_rate == next.frame_rate;
            menu = menu.item(PopupMenuItem::new(format!("{label} fps")).checked(checked).on_click(window.listener_for(&ent, move |ws, _, _, cx| {
                ws.apply(Command::SetSettings { settings: next.clone() }, None, cx);
            })));
        }
        menu
    });
    let ent = entity.clone();
    let settings = s.clone();
    let precision = Button::new("precision")
        .outline()
        .small()
        .flex_1()
        .label(match s.precision {
            Precision::F16 => "16-bit float",
            Precision::F32 => "32-bit float",
        })
        .dropdown_caret(true)
        .dropdown_menu(move |mut menu, window, _| {
            for (label, p) in [("16-bit float", Precision::F16), ("32-bit float", Precision::F32)] {
                let mut next = settings.clone();
                next.precision = p;
                menu = menu.item(PopupMenuItem::new(label).checked(settings.precision == p).on_click(window.listener_for(&ent, move |ws, _, _, cx| {
                    ws.apply(Command::SetSettings { settings: next.clone() }, None, cx);
                })));
            }
            menu
        });
    let secs = s.duration as f64 / s.frame_rate.as_f64();
    let mut body = vec![
        heading("Project"),
        row("Size").child(number(ws, setting("width"), Some("W"), cx)).child(number(ws, setting("height"), Some("H"), cx)).into_any_element(),
        row("Frame rate").child(fps).into_any_element(),
        row("Duration")
            .child(number(ws, setting("duration"), Some("F"), cx))
            .child(div().w(px(56.0)).text_color(theme::gray(9)).child(format!("{secs:.2}s")))
            .into_any_element(),
        row("Precision").child(precision).into_any_element(),
        row("Tempo")
            .child(number(ws, Field { node: None, param: "bpm".into(), comp: 0, min: Some(1.0), max: Some(999.0), int: false }, Some("BPM"), cx))
            .child(number(ws, Field { node: None, param: "beats_per_bar".into(), comp: 0, min: Some(1.0), max: Some(32.0), int: true }, Some("/bar"), cx))
            .into_any_element(),
        heading("Versions"),
    ];
    body.extend(crate::comments::versions_section(ws, window, cx));
    body.push(heading("History"));
    let history = ws.session.lock().history();
    for (i, item) in history.iter().enumerate().rev().take(60) {
        let agent = item.actor.is_agent();
        body.push(
            div()
                .px_3()
                .h(px(26.0))
                .flex()
                .items_center()
                .gap_2()
                .when(i + 1 == history.len(), |d| d.bg(theme::gray(3)))
                .child(theme::icon(if agent { "stars" } else { "checkmark" }, 12.0, if agent { theme::gray(12) } else { theme::gray(8) }))
                .child(div().flex_1().overflow_hidden().whitespace_nowrap().child(item.label.clone()))
                .child(div().text_size(px(11.0)).text_color(theme::gray(9)).child(match &item.actor {
                    kompy_core::Actor::User => "You".to_string(),
                    kompy_core::Actor::Agent(n) => n.clone(),
                }))
                .into_any_element(),
        );
    }
    if history.is_empty() {
        body.push(div().px_3().text_color(theme::gray(9)).child("No edits yet").into_any_element());
    }
    body
}

/// Track backward / forward from the playhead, or progress and Stop while
/// a job runs on this tracker.
fn track_controls(ws: &Workspace, id: &str, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let entity = cx.entity();
    let row = div().px_3().pt_2().flex().gap_2().items_center();
    if let Some(job) = ws.running_track(id) {
        let job_id = job.id;
        return row
            .child(div().flex_1().text_color(theme::gray(11)).child(format!("Tracking {} / {} frames", job.frames_done, job.frames_total)))
            .child(Button::new("track-stop").outline().small().icon(theme::ricon("xmark")).label("Stop").on_click(
                window.listener_for(&entity, move |ws, _, _, _| ws.cancel_track(job_id)),
            ))
            .into_any_element();
    }
    let (back, fwd) = (id.to_string(), id.to_string());
    row.child(
        Button::new("track-back").outline().small().flex_1().icon(theme::ricon("rewind")).label("Track back").tooltip("Track from the playhead to the first frame").on_click(
            window.listener_for(&entity, move |ws, _, _, cx| ws.start_track(&back, true, cx)),
        ),
    )
    .child(
        Button::new("track-fwd").outline().small().flex_1().icon(theme::ricon("forward")).label("Track forward").tooltip("Track from the playhead to the last frame").on_click(
            window.listener_for(&entity, move |ws, _, _, cx| ws.start_track(&fwd, false, cx)),
        ),
    )
    .into_any_element()
}

pub fn render(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let body = match ws.selection.len() {
        1 => {
            let id = ws.selection.first().unwrap().clone();
            node_panel(ws, &id, window, cx)
        }
        0 => project_panel(ws, window, cx),
        n => vec![div().p_3().text_color(theme::gray(10)).child(format!("{n} nodes selected")).into_any_element()],
    };
    div().id("inspector").size_full().flex().flex_col().bg(theme::gray(2)).border_l_1().border_color(theme::gray(4)).overflow_y_scroll().pb_4().children(body)
}

/// Choices for a character node's pose, mouth or part params, from its sheet.
fn character_choices(ws: &Workspace, n: &Node, param: &str) -> Option<Vec<String>> {
    let file = n.param_at("file", 0.0)?.as_str()?.to_string();
    if file.is_empty() {
        return None;
    }
    let path = kompy_render::resolve_media(ws.dir().as_deref(), &file);
    let sheet = kompy_render::character::inspect(&std::fs::read_to_string(path).ok()?).ok()?;
    match param {
        "pose" => Some(sheet.poses),
        "mouth" => Some(sheet.mouths),
        p if p.starts_with("part_") => Some(sheet.pivots),
        _ => None,
    }
}
