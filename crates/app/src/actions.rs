//! Editor actions. Keyboard shortcuts, menus and the command palette all
//! dispatch these, so every entry point behaves the same.

use gpui::{App, KeyBinding, actions};
use schemars::JsonSchema;
use serde::Deserialize;

actions!(
    kompy,
    [
        Undo,
        Redo,
        Save,
        Import,
        DeleteSelection,
        Duplicate,
        SelectAll,
        FrameAll,
        TogglePlay,
        ViewGraph,
        ViewSplit,
        ViewViewer,
        ConnectViewer,
        OpenPalette,
        ToggleBypass,
        FirstFrame,
        LastFrame,
        ViewerFit,
        ViewerActualSize,
        AddMarker,
        ToggleBeatRuler,
        Export,
        SplitStrip,
        RippleDelete,
        ReverseStrip,
        FreezeFrame,
        ExportTimeline,
    ]
);

/// Adds a node of the given kind (palette, library, menus).
#[derive(Clone, PartialEq, Debug, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = kompy)]
pub struct AddNode {
    pub kind: String,
}

pub const CONTEXT: &str = "Workspace";

/// Modifier shortcuts. Bare-key shortcuts (space, delete, F, 1, arrows) are
/// handled by the workspace only while it, not a text field, has focus.
pub fn bind(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
        KeyBinding::new("cmd-s", Save, c),
        KeyBinding::new("cmd-i", Import, c),
        KeyBinding::new("cmd-d", Duplicate, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-k", OpenPalette, c),
        KeyBinding::new("cmd-shift-p", OpenPalette, c),
        KeyBinding::new("cmd-1", ViewGraph, c),
        KeyBinding::new("cmd-2", ViewSplit, c),
        KeyBinding::new("cmd-3", ViewViewer, c),
        KeyBinding::new("cmd-b", ToggleBypass, c),
        KeyBinding::new("cmd-0", ViewerFit, c),
        KeyBinding::new("cmd-e", Export, c),
    ]);
}
