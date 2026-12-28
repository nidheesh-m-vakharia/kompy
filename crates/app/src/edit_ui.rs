//! Editorial actions in the app: split at the playhead (S), ripple delete
//! (Shift-Delete), reverse and freeze frame (palette). Each applies a
//! `kompy_core::edit` operation as one undo step; a reason is flashed when
//! it cannot apply. Slip, roll and ripple trims are bar drags with Alt or
//! Shift (see `TrimEdge::with`).

use gpui::Context;
use kompy_core::edit::{self, EditResult};

use crate::workspace::Workspace;

impl Workspace {
    /// The strip to edit and where the playhead is on its stack's clock:
    /// the selected strip, else the top strip of a selected stack (or the
    /// stack the timeline follows) that shows at the playhead.
    fn edit_target(&self) -> Option<(String, i64)> {
        let p = &self.project;
        let on_clock = |strip: &str| {
            let stack = p.parent_stack(strip)?;
            p.stack_frame(&stack.id, self.frame).map(|f| (strip.to_string(), f))
        };
        if let [id] = self.selection.iter().collect::<Vec<_>>().as_slice() {
            match p.nodes.get(*id).map(|n| n.kind.as_str()) {
                Some("strip") => return on_clock(id),
                Some("stack") => {
                    let f = p.stack_frame(id, self.frame)?;
                    let mut layers: Vec<(usize, &String)> = p.nodes[*id]
                        .inputs
                        .iter()
                        .filter_map(|(k, l)| k.strip_prefix("layers.")?.parse().ok().map(|i| (i, &l.node)))
                        .collect();
                    layers.sort();
                    return layers
                        .into_iter()
                        .filter_map(|(_, l)| p.nodes.get(l))
                        .find(|n| n.kind == "strip" && n.visible_at(f))
                        .map(|n| (n.id.clone(), f));
                }
                _ => {}
            }
        }
        None
    }

    fn apply_edit(&mut self, what: &str, edit: impl FnOnce(&kompy_core::Project, &str, i64) -> EditResult, cx: &mut Context<Self>) {
        let Some((strip, frame)) = self.edit_target() else {
            self.flash(format!("{what}: select a strip (or a stack with a strip under the playhead)"), cx);
            return;
        };
        match edit(&self.project, &strip, frame) {
            Ok(cmd) => {
                self.apply(cmd, None, cx);
            }
            Err(e) => self.flash(format!("{what}: {e}"), cx),
        }
    }

    pub fn split_at_playhead(&mut self, cx: &mut Context<Self>) {
        self.apply_edit("Split", |p, s, f| edit::split(p, s, f), cx);
    }

    pub fn ripple_delete_strip(&mut self, cx: &mut Context<Self>) {
        self.apply_edit("Ripple delete", |p, s, _| edit::ripple_delete(p, s), cx);
    }

    pub fn reverse_strip(&mut self, cx: &mut Context<Self>) {
        self.apply_edit("Reverse", |p, s, _| edit::reverse(p, s), cx);
    }

    pub fn freeze_at_playhead(&mut self, cx: &mut Context<Self>) {
        self.apply_edit("Freeze frame", |p, s, f| edit::freeze(p, s, f), cx);
    }
}
