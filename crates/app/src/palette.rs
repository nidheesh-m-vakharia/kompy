//! Command palette (Cmd-K): fuzzy-ish search over actions and node kinds.

use gpui::{Context, KeyDownEvent, MouseButton, Window, div, prelude::*, px};

use crate::theme;
use crate::workspace::{ViewMode, Workspace};

#[derive(Clone)]
enum Action {
    Add(String),
    Undo,
    Redo,
    Save,
    Delete,
    Duplicate,
    FrameAll,
    Play,
    View(ViewMode),
    ConnectViewer,
}

fn entries(ws: &Workspace) -> Vec<(String, Action)> {
    let mut v: Vec<(String, Action)> = ws
        .session
        .lock()
        .catalog()
        .kinds()
        .map(|k| (format!("Add {} ({})", k.label, k.category), Action::Add(k.kind.clone())))
        .collect();
    v.extend([
        ("Undo".into(), Action::Undo),
        ("Redo".into(), Action::Redo),
        ("Save project".into(), Action::Save),
        ("Delete selection".into(), Action::Delete),
        ("Duplicate selection".into(), Action::Duplicate),
        ("Frame all nodes".into(), Action::FrameAll),
        ("Play / pause".into(), Action::Play),
        ("View: graph".into(), Action::View(ViewMode::Graph)),
        ("View: split".into(), Action::View(ViewMode::Split)),
        ("View: viewer".into(), Action::View(ViewMode::Viewer)),
        ("Connect selection to viewer".into(), Action::ConnectViewer),
    ]);
    v
}

/// Every query word must appear in the entry (case-insensitive).
fn matches(ws: &Workspace) -> Vec<(String, Action)> {
    let q = ws.palette.as_ref().map(|p| p.query.to_lowercase()).unwrap_or_default();
    entries(ws).into_iter().filter(|(label, _)| q.split_whitespace().all(|w| label.to_lowercase().contains(w))).collect()
}

fn run(ws: &mut Workspace, action: Action, cx: &mut Context<Workspace>) {
    ws.palette = None;
    match action {
        Action::Add(kind) => ws.add_node(&kind, cx),
        Action::Undo => ws.undo(cx),
        Action::Redo => ws.redo(cx),
        Action::Save => ws.save(cx),
        Action::Delete => ws.delete_selection(cx),
        Action::Duplicate => ws.duplicate_selection(cx),
        Action::FrameAll => ws.fit_pending = true,
        Action::Play => ws.toggle_play(cx),
        Action::View(m) => ws.mode = m,
        Action::ConnectViewer => ws.view_selected(cx),
    }
    cx.notify();
}

pub fn on_key(ws: &mut Workspace, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Workspace>) {
    let found = matches(ws);
    let p = ws.palette.as_mut().unwrap();
    match ev.keystroke.key.as_str() {
        "escape" => ws.palette = None,
        "down" => p.index = (p.index + 1).min(found.len().saturating_sub(1)),
        "up" => p.index = p.index.saturating_sub(1),
        "backspace" => {
            p.query.pop();
            p.index = 0;
        }
        "enter" => {
            if let Some((_, a)) = found.get(p.index).cloned() {
                run(ws, a, cx);
            }
        }
        _ => {
            if let Some(c) = &ev.keystroke.key_char
                && !ev.keystroke.modifiers.platform
            {
                p.query.push_str(c);
                p.index = 0;
            }
        }
    }
    cx.notify();
}

pub fn render(ws: &mut Workspace, cx: &mut Context<Workspace>) -> Option<impl IntoElement> {
    let p = ws.palette.clone()?;
    let found = matches(ws);
    let items = found.into_iter().take(12).enumerate().map(|(i, (label, action))| {
        div()
            .id(("pal", i))
            .px_3()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .when(i == p.index, |d| d.bg(theme::gray(5)))
            .child(label)
            .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| run(ws, action.clone(), cx)))
    });
    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .pt(px(90.0))
            .bg(gpui::rgba(0x00000080))
            .child(
                div()
                    .w(px(520.0))
                    .h_auto()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_lg()
                    .bg(theme::gray(2))
                    .border_1()
                    .border_color(theme::gray(6))
                    .shadow_lg()
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .border_b_1()
                            .border_color(theme::gray(5))
                            .mb_1()
                            .child(theme::icon("search", 14.0, theme::gray(10)))
                            .child(if p.query.is_empty() {
                                div().text_color(theme::gray(9)).child("Search commands and nodes")
                            } else {
                                div().child(format!("{}|", p.query))
                            }),
                    )
                    .children(items),
            ),
    )
}
