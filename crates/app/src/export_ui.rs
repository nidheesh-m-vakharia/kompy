//! Export dialog: codec, output, quality, range and alpha, validated live
//! before anything starts; progress and cancel in the title bar.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{Context, ParentElement as _, Styled as _, Window, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, Sizable as _, WindowExt as _};
use kompy_media::encode::{ALL_CODECS, Codec, ExportSettings, JobState, ProjectFormat};

use crate::theme;
use crate::workspace::Workspace;

/// What the person has chosen in the dialog.
#[derive(Clone)]
pub struct ExportForm {
    pub codec: Codec,
    pub output: Option<PathBuf>,
    pub quality: u8,
    pub alpha: bool,
    pub start: i64,
    pub end: i64,
}

fn label(c: Codec) -> &'static str {
    match c {
        Codec::H264 => "H.264",
        Codec::H265 => "H.265 / HEVC",
        Codec::Av1 => "AV1",
        Codec::Vp9 => "VP9",
        Codec::ProRes422 => "ProRes 422",
        Codec::ProRes422Hq => "ProRes 422 HQ",
        Codec::ProRes4444 => "ProRes 4444",
        Codec::DnxhrLb => "DNxHR LB",
        Codec::DnxhrSq => "DNxHR SQ",
        Codec::DnxhrHq => "DNxHR HQ",
        Codec::DnxhrHqx => "DNxHR HQX",
        Codec::Dnxhr444 => "DNxHR 444",
        Codec::Png => "PNG sequence",
        Codec::Jpeg => "JPEG sequence",
        Codec::Tiff => "TIFF sequence",
        Codec::Exr => "OpenEXR sequence",
        Codec::Webp => "WebP sequence",
        Codec::Gif => "Animated GIF",
    }
}

/// Default file name for a codec, next to the project.
fn default_name(c: Codec) -> &'static str {
    match c {
        Codec::H264 | Codec::H265 | Codec::Av1 => "export.mp4",
        Codec::Vp9 => "export.webm",
        Codec::ProRes422 | Codec::ProRes422Hq | Codec::ProRes4444 => "export.mov",
        Codec::DnxhrLb | Codec::DnxhrSq | Codec::DnxhrHq | Codec::DnxhrHqx | Codec::Dnxhr444 => "export.mov",
        Codec::Png => "export_####.png",
        Codec::Jpeg => "export_####.jpg",
        Codec::Tiff => "export_####.tif",
        Codec::Exr => "export_####.exr",
        Codec::Webp => "export_####.webp",
        Codec::Gif => "export.gif",
    }
}

impl Workspace {
    fn export_settings(&self, form: &ExportForm) -> ExportSettings {
        let output = form.output.clone().unwrap_or_else(|| {
            self.dir().unwrap_or_else(|| std::env::temp_dir()).join(default_name(form.codec))
        });
        let mut s: ExportSettings = serde_json::from_value(serde_json::json!({
            "output": output, "codec": form.codec, "start": form.start, "end": form.end
        }))
        .expect("export settings with defaults");
        s.quality = Some(form.quality);
        s.alpha = form.alpha;
        s
    }

    fn format(&self) -> ProjectFormat {
        let st = &self.project.settings;
        ProjectFormat { width: st.width, height: st.height, frame_rate: st.frame_rate, duration: st.duration }
    }

    pub fn open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_form.is_none() {
            self.export_form = Some(ExportForm {
                codec: Codec::H265,
                output: None,
                quality: 70,
                alpha: false,
                start: 0,
                end: self.project.settings.duration as i64,
            });
        }
        let ws = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let ws = ws.clone();
            let (form, settings, problems, encoders) = ws.update(cx, |w, _| {
                let form = w.export_form.clone().unwrap();
                let settings = w.export_settings(&form);
                let (_, problems) = kompy_media::encode::validate(&settings, w.format(), w.exports.encoders());
                (form, settings, problems, w.exports.encoders().summary())
            });
            let set = {
                let ws = ws.clone();
                move |f: Box<dyn Fn(&mut ExportForm)>, cx: &mut gpui::App| {
                    ws.update(cx, |w, cx| {
                        if let Some(form) = &mut w.export_form {
                            f(form);
                        }
                        cx.notify();
                    });
                }
            };
            let set = std::rc::Rc::new(set);
            let codec_menu = {
                let set = set.clone();
                let current = form.codec;
                Button::new("codec").outline().small().w_full().label(label(form.codec)).dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
                    for c in ALL_CODECS {
                        let c = *c;
                        let available = encoders.iter().any(|(k, e)| *k == c && e.is_some());
                        let set = set.clone();
                        menu = menu.item(
                            PopupMenuItem::new(if available { label(c).to_string() } else { format!("{} (no encoder)", label(c)) })
                                .checked(c == current)
                                .on_click(move |_, _, cx| set(Box::new(move |f| f.codec = c), cx)),
                        );
                    }
                    menu.max_h(px(380.0))
                })
            };
            let pick_output = {
                let ws = ws.clone();
                let suggested = settings.output.clone();
                Button::new("out").small().label("Choose...").on_click(move |_, _, cx| {
                    let dir = suggested.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    let name = suggested.file_name().map(|n| n.to_string_lossy().to_string());
                    let rx = cx.prompt_for_new_path(&dir, name.as_deref());
                    let ws = ws.clone();
                    cx.spawn(async move |cx| {
                        if let Ok(Ok(Some(path))) = rx.await {
                            let _ = ws.update(cx, |w, cx| {
                                if let Some(f) = &mut w.export_form {
                                    f.output = Some(path);
                                }
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                })
            };
            let row = |l: &str| div().flex().items_center().gap_3().min_h(px(32.0)).child(div().w(px(96.0)).text_color(theme::gray(10)).child(l.to_string()));
            let q = form.quality;
            let (s0, e0) = (form.start, form.end);
            let set_q = set.clone();
            let set_q2 = set.clone();
            let set_s = set.clone();
            let set_s2 = set.clone();
            let set_e = set.clone();
            let set_e2 = set.clone();
            let set_a = set.clone();
            let ok = problems.is_empty();
            let start_ws = ws.clone();
            dialog
                .title("Export")
                .w(px(520.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(row("Format").child(codec_menu))
                        .child(
                            row("Output")
                                .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_color(theme::gray(11)).child(settings.output.display().to_string()))
                                .child(pick_output),
                        )
                        .child(
                            row("Quality")
                                .child(Button::new("q-").ghost().xsmall().label("-").on_click(move |_, _, cx| set_q(Box::new(|f| f.quality = f.quality.saturating_sub(5)), cx)))
                                .child(div().w(px(40.0)).text_center().child(format!("{q}")))
                                .child(Button::new("q+").ghost().xsmall().label("+").on_click(move |_, _, cx| set_q2(Box::new(|f| f.quality = (f.quality + 5).min(100)), cx)))
                                .child(div().text_color(theme::gray(9)).child("0-100, higher is better")),
                        )
                        .child(
                            row("Frames")
                                .child(Button::new("s-").ghost().xsmall().label("-").on_click(move |_, _, cx| set_s(Box::new(|f| f.start = (f.start - 1).max(0)), cx)))
                                .child(div().w(px(40.0)).text_center().child(format!("{s0}")))
                                .child(Button::new("s+").ghost().xsmall().label("+").on_click(move |_, _, cx| set_s2(Box::new(|f| f.start = (f.start + 1).min(f.end - 1)), cx)))
                                .child(div().text_color(theme::gray(9)).child("to"))
                                .child(Button::new("e-").ghost().xsmall().label("-").on_click(move |_, _, cx| set_e(Box::new(|f| f.end = (f.end - 1).max(f.start + 1)), cx)))
                                .child(div().w(px(40.0)).text_center().child(format!("{e0}")))
                                .child(Button::new("e+").ghost().xsmall().label("+").on_click(move |_, _, cx| set_e2(Box::new(|f| f.end += 1), cx))),
                        )
                        .child(row("Alpha").child(Switch::new("alpha").checked(form.alpha).small().on_click(move |v: &bool, _, cx| {
                            let v = *v;
                            set_a(Box::new(move |f| f.alpha = v), cx)
                        })))
                        .when(!ok, |d| {
                            d.child(div().mt_2().p_2().rounded_md().bg(theme::gray(3)).border_1().border_color(theme::gray(6)).flex().flex_col().gap_1().children(
                                problems.iter().map(|p| {
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(theme::icon("warning", 13.0, theme::gray(12)))
                                        .child(div().flex_1().child(format!("{} {}", p.message, p.fix)))
                                }),
                            ))
                        }),
                )
                .footer(
                    div().flex().justify_end().gap_2().child(Button::new("cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx))).child(
                        Button::new("start").primary().label("Export").disabled(!ok).on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            start_ws.update(cx, |w, cx| w.start_export(cx));
                        }),
                    ),
                )
        });
        let _ = window;
    }

    fn start_export(&mut self, cx: &mut Context<Self>) {
        let (Some(form), Some(render), Some(node)) = (self.export_form.clone(), self.agent_render.clone(), self.viewed_node()) else {
            self.flash("Nothing to export yet: connect a node to the viewer.", cx);
            return;
        };
        let settings = self.export_settings(&form);
        match self.exports.start(self.project.clone(), self.dir(), node, settings, render) {
            Ok(id) => {
                self.flash("Export started", cx);
                self.watch_export(id, cx);
            }
            Err(problems) => self.flash(problems.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(" "), cx),
        }
    }

    /// Polls a job so the title bar shows progress, and reports the result.
    fn watch_export(&mut self, id: u64, cx: &mut Context<Self>) {
        let exports = self.exports.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let Some(info) = exports.info(id) else { break };
                let done = info.state != JobState::Running;
                let _ = this.update(cx, |ws, cx| {
                    ws.export_progress = (!done).then(|| (id, info.frames_done, info.frames_total));
                    if done {
                        let msg = match &info.state {
                            JobState::Done => format!("Exported {}", info.output),
                            JobState::Cancelled => "Export cancelled".into(),
                            JobState::Failed(e) => format!("Export failed: {e}"),
                            JobState::Running => unreachable!(),
                        };
                        ws.flash(msg, cx);
                    }
                    cx.notify();
                });
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn cancel_export(&mut self) {
        if let Some((id, ..)) = self.export_progress {
            self.exports.cancel(id);
        }
    }
}

