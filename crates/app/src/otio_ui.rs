//! OpenTimelineIO in the app: `.otio` files come in through Import and
//! drag-and-drop like media (as a new stack, one undo step), and the
//! palette's "Export timeline (OTIO)" writes the active stack out. What
//! could not be carried over is flashed.

use std::path::{Path, PathBuf};

use gpui::Context;

use crate::workspace::Workspace;

pub fn is_otio(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("otio"))
}

/// "…; not carried over: a, b (and 3 more)".
fn summary(report: &[String]) -> String {
    match report {
        [] => String::new(),
        [a] => format!("; not carried over: {a}"),
        [a, b] => format!("; not carried over: {a}; {b}"),
        [a, b, rest @ ..] => format!("; not carried over: {a}; {b} (and {} more)", rest.len()),
    }
}

impl Workspace {
    pub fn import_timeline(&mut self, path: &Path, cx: &mut Context<Self>) {
        let doc = std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()));
        let doc: serde_json::Value = match doc {
            Ok(d) => d,
            Err(e) => return self.flash(format!("Could not read {}: {e}", path.display()), cx),
        };
        match kompy_core::otio::import(&self.project, &doc, path.parent(), self.dir().as_deref()) {
            Ok(imported) => {
                self.apply(imported.command, None, cx);
                self.selection = [imported.stack].into();
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.flash(format!("Imported {name}{}", summary(&imported.report)), cx);
            }
            Err(e) => self.flash(format!("Could not import {}: {e}", path.display()), cx),
        }
    }

    /// Asks where to save, then writes the active stack as OTIO.
    pub fn export_timeline(&mut self, cx: &mut Context<Self>) {
        let Some(stack) = crate::stack_cards::active_stack(self) else {
            return self.flash("Export timeline: there is no stack to export", cx);
        };
        let name = self.project.nodes.get(&stack).map_or("timeline".into(), |n| n.name.trim_start_matches("Timeline: ").to_string());
        let dir = self.dir().unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()));
        let rx = cx.prompt_for_new_path(&dir, Some(&format!("{name}.otio")));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let _ = this.update(cx, |ws, cx| {
                let msg = match kompy_core::otio::export(&ws.project, &stack, ws.dir().as_deref()) {
                    Ok(out) => match std::fs::write(&path, serde_json::to_string_pretty(&out.doc).unwrap()) {
                        Ok(()) => format!("Exported {}{}", path.display(), summary(&out.report)),
                        Err(e) => format!("Could not write {}: {e}", path.display()),
                    },
                    Err(e) => format!("Export timeline: {e}"),
                };
                ws.flash(msg, cx);
            });
        })
        .detach();
    }
}
