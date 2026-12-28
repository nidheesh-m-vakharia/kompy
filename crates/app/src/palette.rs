//! Command palette (Cmd-K) on the component library's Command dialog.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Action, AppContext as _, Context, ParentElement as _, Styled as _, Window};
use gpui_component::WindowExt;
use gpui_component::command::{Command, CommandGroup, CommandItem, CommandState};

use crate::actions::*;
use crate::theme;
use crate::workspace::Workspace;

/// Palette groups: (heading, [(label, icon, keywords, action)]).
type Entry = (String, &'static str, Vec<String>, Box<dyn Action>);

fn groups(ws: &Workspace) -> Vec<(String, Vec<Entry>)> {
    let catalog = ws.session.lock().catalog().clone();
    let mut add: Vec<Entry> = catalog
        .kinds()
        .map(|k| {
            (
                format!("Add {}", k.label),
                theme::kind_icon(&k.kind),
                vec![k.kind.clone(), k.category.clone(), "node".into()],
                Box::new(AddNode { kind: k.kind.clone() }) as Box<dyn Action>,
            )
        })
        .collect();
    add.sort_by(|a, b| a.0.cmp(&b.0));
    let e = |label: &str, icon: &'static str, action: Box<dyn Action>| (label.to_string(), icon, vec![], action);
    vec![
        ("Nodes".into(), add),
        (
            "Edit".into(),
            vec![
                e("Undo", "undo", Box::new(Undo)),
                e("Redo", "redo", Box::new(Redo)),
                e("Duplicate selection", "duplicate", Box::new(Duplicate)),
                e("Delete selection", "trash", Box::new(DeleteSelection)),
                e("Toggle bypass", "eye_off", Box::new(ToggleBypass)),
                e("Split strip at playhead (S)", "split", Box::new(SplitStrip)),
                e("Ripple delete strip (Shift-Delete)", "trash", Box::new(RippleDelete)),
                e("Reverse strip", "rewind", Box::new(ReverseStrip)),
                e("Freeze frame at playhead", "pause", Box::new(FreezeFrame)),
                e("Export timeline (OTIO)", "export", Box::new(ExportTimeline)),
                e("Select all", "checkmark", Box::new(SelectAll)),
                e("Connect selection to viewer", "eye", Box::new(ConnectViewer)),
            ],
        ),
        (
            "View".into(),
            vec![
                e("Graph", "network", Box::new(ViewGraph)),
                e("Split graph and viewer", "split", Box::new(ViewSplit)),
                e("Viewer", "viewer", Box::new(ViewViewer)),
                e("Frame all nodes", "arrows_expand", Box::new(FrameAll)),
                e("Viewer: fit", "arrows_contract", Box::new(ViewerFit)),
                e("Viewer: 100%", "arrows_expand", Box::new(ViewerActualSize)),
                e("Add marker at playhead", "flag", Box::new(AddMarker)),
                e("Ruler: bars and beats", "music", Box::new(ToggleBeatRuler)),
                e("Play / pause", "play", Box::new(TogglePlay)),
                e("Go to first frame", "rewind", Box::new(FirstFrame)),
                e("Go to last frame", "forward", Box::new(LastFrame)),
            ],
        ),
        (
            "Project".into(),
            vec![e("Save", "save", Box::new(Save)), e("Import images", "upload", Box::new(Import))],
        ),
    ]
}

pub fn open(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let state = cx.new(|cx| CommandState::new(window, cx));
    let groups = Rc::new(groups(ws));
    let workspace = cx.weak_entity();
    let focus_on_mount = Rc::new(Cell::new(true));
    window.open_dialog(cx, move |dialog, _, _| {
        let state = state.clone();
        let groups = groups.clone();
        let workspace = workspace.clone();
        let focus_on_mount = focus_on_mount.clone();
        dialog.close_button(false).p_0().content(move |content, window, cx| {
            if focus_on_mount.replace(false) {
                let state = state.clone();
                window.defer(cx, move |window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
            }
            let mut command = Command::new(&state).bordered(false).placeholder("Search commands and nodes...");
            for (heading, entries) in groups.iter() {
                let mut group = CommandGroup::new().label(heading.clone());
                for (label, icon, keywords, _) in entries {
                    group = group.item(CommandItem::new().label(label.clone()).icon(theme::ricon(icon)).keywords(keywords.clone()));
                }
                command = command.group(group);
            }
            let groups = groups.clone();
            let workspace = workspace.clone();
            content.child(command.max_h(gpui::px(420.0)).on_confirm(move |ix, window, cx| {
                let Some(action) = groups.get(ix.section).and_then(|(_, e)| e.get(ix.row)).map(|e| e.3.boxed_clone()) else {
                    return;
                };
                window.close_dialog(cx);
                if let Some(ws) = workspace.upgrade() {
                    let focus = ws.read(cx).focus.clone();
                    window.focus(&focus, cx);
                    window.dispatch_action(action, cx);
                }
            }))
        })
    });
}
