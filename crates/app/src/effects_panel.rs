//! Script-driven effects in the app: the Effects list (built-in, library,
//! project), New Effect, a code editor with inline compile errors, and
//! picking up edits to effect files.

use std::sync::Arc;
use std::time::Duration;

use gpui::{AppContext as _, Context, Entity, MouseButton, Window, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Editor, EditorState};
use gpui_component::{Sizable as _, WindowExt as _};
use kompy_render::fx::{self, Origin};

use crate::theme;
use crate::workspace::Workspace;

/// The effect open in the editor.
pub struct EffectEditor {
    pub stem: String,
    pub origin: Origin,
    pub state: Entity<EditorState>,
    pub errors: Vec<fx::FxError>,
}

impl Workspace {
    /// Re-reads the node kinds after effect files changed and re-renders.
    pub fn effects_changed(&mut self, cx: &mut Context<Self>) {
        if let Ok(kinds) = kompy_render::kinds::load_kinds() {
            self.session.lock().set_catalog(Arc::new(kompy_render::kinds::catalog_of(&kinds)));
        }
        // The render key does not change with effect sources: force a render.
        self.force_render();
        cx.notify();
    }

    /// Polls the effect folders (cheap: file names and times) once a second.
    pub fn watch_effects(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let changed = cx.background_executor().spawn(async { fx::registry().poll() }).await;
                if changed && this.update(cx, |ws, cx| ws.effects_changed(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Writes a template effect into the project's effects/ folder and opens it.
    pub fn new_effect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dir().is_none() {
            self.flash("Save the project first: effects live in its effects/ folder", cx);
            return;
        }
        let existing: Vec<String> = fx::registry().effects().iter().map(|e| e.stem.clone()).collect();
        let stem = (1..).map(|i| if i == 1 { "my_effect".to_string() } else { format!("my_effect_{i}") }).find(|s| !existing.contains(s)).unwrap();
        match fx::registry().write(&stem, &fx::template("My Effect"), Origin::Project) {
            Ok(_) => {
                self.effects_changed(cx);
                self.open_effect_editor(&format!("fx.{stem}"), window, cx);
            }
            Err(e) => self.flash(e, cx),
        }
    }

    /// Opens an effect's code. Built-ins open as a copy to save into the project.
    pub fn open_effect_editor(&mut self, kind: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = fx::registry().get(kind) else {
            self.flash(format!("no effect {kind}"), cx);
            return;
        };
        let language = if e.lang == fx::Lang::Wgsl { "rust" } else { "c" };
        let state = cx.new(|cx| EditorState::new(window, cx).language(language).line_number(true).default_value(e.source.clone()));
        let errors = fx::compile(&e).err().unwrap_or_default();
        let origin = if e.origin == Origin::BuiltIn { Origin::Project } else { e.origin };
        self.effect_editor = Some(EffectEditor { stem: e.stem.clone(), origin, state, errors });
        let ws = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let ws = ws.clone();
            let (title, state, errors) = ws.update(cx, |w, _| {
                let ed = w.effect_editor.as_ref().unwrap();
                let title = format!("fx.{}  ({})", ed.stem, match ed.origin {
                    Origin::Project => "project effects/",
                    Origin::Library => "your library",
                    Origin::BuiltIn => "built-in",
                });
                (title, ed.state.clone(), ed.errors.clone())
            });
            let save_ws = ws.clone();
            dialog
                .title(title)
                .w(px(860.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().h(px(460.0)).font_family("Menlo").text_size(px(12.0)).child(Editor::new(&state).h(px(460.0))))
                        .child(if errors.is_empty() {
                            div().flex().items_center().gap_2().text_color(theme::gray(10)).child(theme::icon("checkmark", 12.0, theme::gray(10))).child("Compiles")
                        } else {
                            div().flex().flex_col().gap_1().p_2().rounded_md().bg(theme::gray(3)).border_1().border_color(theme::gray(6)).children(
                                errors.iter().map(|er| {
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(theme::icon("warning", 12.0, theme::gray(12)))
                                        .child(div().font_family("Menlo").text_size(px(11.0)).child(er.to_string()))
                                }),
                            )
                        })
                        .child(div().text_size(px(11.0)).text_color(theme::gray(9)).child(
                            "GLSL: void mainImage(out vec4 fragColor, in vec2 fragCoord), ShaderToy uniforms (iTime, iResolution, iChannel0..). Header: // @param float name = 1 [0, 2]",
                        )),
                )
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(Button::new("fx-close").label("Close").on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("fx-save").primary().label("Save").on_click(move |_, _, cx| {
                            save_ws.update(cx, |w, cx| w.save_effect(cx));
                        })),
                )
        });
    }

    /// Saves the editor's code (atomically), reloads, and shows any errors.
    fn save_effect(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = &self.effect_editor else { return };
        let code = ed.state.read(cx).value().to_string();
        match fx::registry().write(&ed.stem, &code, ed.origin) {
            Ok((_, errors)) => {
                let ok = errors.is_empty();
                if let Some(ed) = &mut self.effect_editor {
                    ed.errors = errors;
                }
                self.effects_changed(cx);
                self.flash(if ok { "Effect saved".to_string() } else { "Saved, but the effect does not compile; see the errors".to_string() }, cx);
            }
            Err(e) => self.flash(e, cx),
        }
    }
}

/// The Effects tab of the left panel.
pub fn list(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let entity = cx.entity();
    let effects = fx::registry().effects();
    let failed = fx::registry().errors();
    let mut col = div().p_2().flex().flex_col().gap_1().child(
        Button::new("fx-new")
            .w_full()
            .icon(theme::ricon("plus"))
            .label("New effect")
            .on_click(window.listener_for(&entity, |ws, _, window, cx| ws.new_effect(window, cx))),
    );
    for (origin, title) in [(Origin::Project, "Project"), (Origin::Library, "Library"), (Origin::BuiltIn, "Built-in")] {
        let group: Vec<_> = effects.iter().filter(|e| e.origin == origin).collect();
        if group.is_empty() {
            continue;
        }
        col = col.child(div().px_2().pt_3().pb_1().text_size(px(11.0)).font_weight(gpui::FontWeight::MEDIUM).text_color(theme::gray(9)).child(title));
        for e in group {
            let (add_kind, edit_kind) = (e.kind.clone(), e.kind.clone());
            let filter = !e.inputs.is_empty();
            col = col.child(
                div()
                    .id(gpui::SharedString::from(format!("fx-{}", e.kind)))
                    .px_2()
                    .h(px(28.0))
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::gray(3)))
                    .child(theme::icon(if filter { "wand" } else { "swatch" }, 14.0, theme::gray(11)))
                    .child(div().flex_1().overflow_hidden().whitespace_nowrap().child(e.label.clone()))
                    .child(
                        Button::new(gpui::SharedString::from(format!("fx-edit-{}", e.kind)))
                            .ghost()
                            .xsmall()
                            .icon(theme::ricon("text"))
                            .tooltip(if e.origin == Origin::BuiltIn { "View code (save a copy to edit)" } else { "Edit code" })
                            .on_click(window.listener_for(&entity, move |ws, _, window, cx| ws.open_effect_editor(&edit_kind, window, cx))),
                    )
                    .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| ws.add_node(&add_kind, cx))),
            );
        }
    }
    for f in failed {
        col = col.child(
            div()
                .mt_2()
                .p_2()
                .rounded_md()
                .bg(theme::gray(3))
                .text_size(px(11.0))
                .flex()
                .flex_col()
                .gap_1()
                .child(div().flex().gap_1().child(theme::icon("warning", 12.0, theme::gray(12))).child(f.file.clone()))
                .children(f.errors.iter().map(|e| div().text_color(theme::gray(10)).child(e.to_string()))),
        );
    }
    let _ = ws;
    col
}
