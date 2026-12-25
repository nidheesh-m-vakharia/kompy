//! Review comments (timeline Comments tab) and named versions (project
//! inspector). Comments pin a note to a frame and optionally a node; agents
//! read them as data with `list_comments`.

use gpui::{AnyElement, Context, MouseButton, Window, div, prelude::*, px};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use kompy_core::{Command, NodeId, versions};

use crate::theme;
use crate::workspace::Workspace;

/// Moves the playhead to a comment and selects its node.
pub fn jump(ws: &mut Workspace, frame: i64, node: Option<NodeId>, cx: &mut Context<Workspace>) {
    if let Some(n) = node.filter(|n| ws.project.nodes.contains_key(n)) {
        ws.selection = [n].into();
    }
    ws.set_frame(frame, cx);
}

fn comment_input(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> gpui::Entity<InputState> {
    if let Some(i) = &ws.tl.comment_input {
        return i.clone();
    }
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("Comment at the playhead (on the selected node)..."));
    cx.subscribe_in(&input, window, |ws, input, ev: &InputEvent, window, cx| {
        if let InputEvent::PressEnter { .. } = ev {
            post_comment(ws, input, window, cx);
        }
    })
    .detach();
    ws.tl.comment_input = Some(input.clone());
    input
}

fn post_comment(ws: &mut Workspace, input: &gpui::Entity<InputState>, window: &mut Window, cx: &mut Context<Workspace>) {
    let text = input.read(cx).value().trim().to_string();
    if text.is_empty() {
        return;
    }
    let node = (ws.selection.len() == 1).then(|| ws.selection.first().cloned()).flatten();
    let cmd = Command::AddComment { id: None, frame: ws.frame, node, text, author: String::new() };
    if ws.apply(cmd, None, cx).is_some() {
        input.update(cx, |i, cx| i.set_value("", window, cx));
    }
}

fn timecode(ws: &Workspace, frame: i64) -> String {
    let secs = ws.project.settings.seconds(frame as f64);
    format!("{}:{:05.2}", (secs / 60.0).floor() as i64, secs % 60.0)
}

pub fn render(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let input = comment_input(ws, window, cx);
    let mut comments = ws.project.comments.clone();
    // Open first, then by time.
    comments.sort_by_key(|c| (c.resolved, c.frame));
    let rows: Vec<AnyElement> = comments
        .into_iter()
        .map(|c| {
            let node_name = c.node.as_ref().and_then(|n| ws.project.nodes.get(n)).map(|n| n.name.clone());
            let (frame, node) = (c.frame, c.node.clone());
            let id_resolve = c.id.clone();
            let id_delete = c.id.clone();
            let resolved = c.resolved;
            div()
                .id(gpui::SharedString::from(format!("comment-{}", c.id)))
                .px_3()
                .py_1()
                .flex()
                .items_start()
                .gap_2()
                .border_b_1()
                .border_color(theme::gray(3))
                .cursor_pointer()
                .hover(|d| d.bg(theme::gray(3)))
                .when(resolved, |d| d.opacity(0.55))
                .child(theme::icon("comment", 13.0, theme::gray(11)))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .text_size(px(11.0))
                                .text_color(theme::gray(9))
                                .child(timecode(ws, frame))
                                .child(format!("frame {frame}"))
                                .children(node_name.map(|n| div().text_color(theme::gray(11)).child(n)))
                                .child(c.author.clone()),
                        )
                        .child(div().text_color(theme::gray(12)).child(c.text.clone()))
                        .children(c.replies.iter().map(|r| {
                            div().pl_3().text_color(theme::gray(10)).child(format!("{}: {}", r.author, r.text))
                        })),
                )
                .child(
                    Button::new(gpui::SharedString::from(format!("resolve-{id_resolve}")))
                        .ghost()
                        .xsmall()
                        .icon(theme::ricon("checkmark"))
                        .toggled(resolved)
                        .tooltip(if resolved { "Reopen" } else { "Resolve" })
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.apply(Command::ResolveComment { id: id_resolve.clone(), resolved: !resolved }, None, cx);
                        })),
                )
                .child(
                    Button::new(gpui::SharedString::from(format!("delete-{id_delete}")))
                        .ghost()
                        .xsmall()
                        .icon(theme::ricon("trash"))
                        .tooltip("Delete comment")
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.apply(Command::DeleteComment { id: id_delete.clone() }, None, cx);
                        })),
                )
                .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| jump(ws, frame, node.clone(), cx)))
                .into_any_element()
        })
        .collect();
    let empty = rows.is_empty();
    let post = input.clone();
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .p_2()
                .flex()
                .gap_2()
                .border_b_1()
                .border_color(theme::gray(4))
                .child(div().flex_1().child(Input::new(&input).small()))
                .child(Button::new("post-comment").small().label("Comment").on_click(cx.listener(move |ws, _, window, cx| {
                    post_comment(ws, &post, window, cx)
                }))),
        )
        .child(div().id("comment-rows").flex_1().overflow_y_scroll().children(rows).when(empty, |d| {
            d.child(div().p_3().text_color(theme::gray(9)).child("No comments. Notes pinned to a time reach the agent as data."))
        }))
}

/// The Versions section of the project inspector: save the current project
/// under a name, restore one (undoable), see how each differs.
pub fn versions_section(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    let Some(dir) = ws.dir() else {
        return vec![div().px_3().text_color(theme::gray(9)).child("Save the project to keep versions.").into_any_element()];
    };
    let input = match &ws.tl.version_input {
        Some(i) => i.clone(),
        None => {
            let i = cx.new(|cx| InputState::new(window, cx).placeholder("Version name, e.g. music-b"));
            ws.tl.version_input = Some(i.clone());
            i
        }
    };
    let save_input = input.clone();
    let save_dir = dir.clone();
    let mut out = vec![
        div()
            .px_3()
            .py_1()
            .flex()
            .gap_2()
            .child(div().flex_1().child(Input::new(&input).small()))
            .child(Button::new("save-version").small().label("Save").on_click(cx.listener(move |ws, _, window, cx| {
                let name = save_input.read(cx).value().trim().to_string();
                let saved = versions::save(&save_dir, &name, "", ws.session.lock().project());
                match saved {
                    Ok(_) => {
                        save_input.update(cx, |i, cx| i.set_value("", window, cx));
                        ws.flash(format!("Saved version {name}"), cx);
                    }
                    Err(e) => ws.flash(e.to_string(), cx),
                }
            })))
            .into_any_element(),
    ];
    let current = ws.project.as_ref().clone();
    for v in versions::list(&dir).unwrap_or_default() {
        let summary = versions::load(&dir, &v.name)
            .map(|full| {
                let d = versions::diff(&current, &full.project);
                if d.added.is_empty() && d.removed.is_empty() && d.changed.is_empty() && !d.project_changed {
                    "same as now".to_string()
                } else {
                    format!("+{} -{} ~{}{}", d.added.len(), d.removed.len(), d.changed.len(), if d.project_changed { " project" } else { "" })
                }
            })
            .unwrap_or_default();
        let (name, rdir) = (v.name.clone(), dir.clone());
        out.push(
            div()
                .px_3()
                .h(px(28.0))
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().overflow_hidden().whitespace_nowrap().child(v.name.clone()))
                .child(div().text_size(px(11.0)).text_color(theme::gray(9)).child(summary))
                .child(Button::new(gpui::SharedString::from(format!("restore-{}", v.name))).ghost().xsmall().label("Restore").on_click(cx.listener(
                    move |ws, _, _, cx| match versions::load(&rdir, &name) {
                        Ok(v) => {
                            ws.apply(Command::ReplaceProject { label: format!("Restore version {name}"), project: Box::new(v.project) }, None, cx);
                        }
                        Err(e) => ws.flash(e.to_string(), cx),
                    },
                )))
                .into_any_element(),
        );
    }
    out
}
