//! Audio lanes under the timeline's layer rows: one lane per clip with its
//! waveform, name, role and mute; drag a clip to move it, drag its edges to
//! trim. A header row holds the record button.

use gpui::{
    AnyElement, Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, PathBuilder, Pixels, canvas, div, point,
    prelude::*, px, relative,
};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use kompy_core::{AudioPatch, AudioRole, Command};
use kompy_media::audio;

use crate::audio_playback::{self, LaneDrag, PEAKS_PER_SEC};
use crate::theme;
use crate::timeline::LABEL_W;
use crate::workspace::Workspace;

const LANE_H: f32 = 30.0;

fn role_icon(role: AudioRole) -> &'static str {
    match role {
        AudioRole::Voice => "mic",
        AudioRole::Music => "music",
        AudioRole::Sfx => "waveform",
    }
}

/// Frames per pixel of the lanes' track area.
fn frames_per_px(ws: &Workspace) -> f64 {
    let w = f32::from(ws.audio.track.get().size.width).max(1.0) as f64;
    ws.project.settings.duration.max(1) as f64 / w
}

fn on_move(ws: &mut Workspace, ev: &MouseMoveEvent, cx: &mut Context<Workspace>) {
    let Some(drag) = ws.audio.drag.clone() else { return };
    let fps = ws.project.settings.frame_rate.as_f64();
    let fpp = frames_per_px(ws);
    let df = |start_x: f32| ((f32::from(ev.position.x) - start_x) as f64 * fpp).round() as i64;
    match drag {
        LaneDrag::Move { clip, start_x, start, key } => {
            let marker = ws.project.find_audio(&clip).and_then(|i| ws.project.audio[i].marker.clone());
            ws.apply(Command::MoveAudio { clip, start: start + df(start_x), marker }, Some(key), cx);
        }
        LaneDrag::TrimIn { clip, start_x, start, source_in, key } => {
            // Keep the audio where it is in time: shift start with the trim.
            let d = df(start_x).max((-source_in * fps).ceil() as i64);
            let patch = AudioPatch { start: Some(start + d), source_in: Some((source_in + d as f64 / fps).max(0.0)), ..Default::default() };
            ws.apply(Command::SetAudio { clip, patch }, Some(key), cx);
        }
        LaneDrag::TrimOut { clip, start_x, source_out, key } => {
            let patch = AudioPatch { source_out: Some(Some(source_out + df(start_x) as f64 / fps)), ..Default::default() };
            ws.apply(Command::SetAudio { clip, patch }, Some(key), cx);
        }
    }
    cx.notify();
}

pub fn render(ws: &mut Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let dur = ws.project.settings.duration.max(1) as f64;
    let fps = ws.project.settings.frame_rate.as_f64();
    let dir = ws.dir();
    let recording = ws.audio.is_recording();
    let track_cell = ws.audio.track.clone();
    let project = ws.project.clone();

    let lanes: Vec<AnyElement> = project
        .audio
        .iter()
        .map(|c| {
            let path = audio::resolve(dir.as_deref(), c);
            let file_len = ws.audio.lengths.get(&path).copied();
            let len = file_len.map(|l| c.source_out.unwrap_or(l).min(l) - c.source_in).unwrap_or(1.0).max(0.01);
            let start = c.start_frame(&project).unwrap_or(c.start) as f64;
            let (a, w) = ((start / dur) as f32, (len * fps / dur) as f32);
            let peaks = ws.audio.peaks.get(&path).cloned();
            let (s_in, s_out) = (c.source_in, c.source_in + len);
            let id = c.id.clone();
            let muted = c.muted;
            let grab = |kind: u8| {
                let (id, c) = (id.clone(), c.clone());
                move |ws: &mut Workspace, ev: &MouseDownEvent, _: &mut gpui::Window, cx: &mut Context<Workspace>| {
                    cx.stop_propagation();
                    let key = ws.next_gesture();
                    let start_x = f32::from(ev.position.x);
                    ws.audio.drag = Some(match kind {
                        0 => LaneDrag::Move { clip: id.clone(), start_x, start: c.start, key },
                        1 => LaneDrag::TrimIn { clip: id.clone(), start_x, start: c.start, source_in: c.source_in, key },
                        _ => LaneDrag::TrimOut { clip: id.clone(), start_x, source_out: s_out, key },
                    });
                }
            };
            let edge = |kind: u8, ident: String| {
                div()
                    .id(gpui::SharedString::from(ident))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .w(px(5.0))
                    .when(kind == 1, |d| d.left_0())
                    .when(kind == 2, |d| d.right_0())
                    .cursor_ew_resize()
                    .hover(|d| d.bg(theme::gray(9)))
                    .on_mouse_down(MouseButton::Left, cx.listener(grab(kind)))
            };
            let wave = canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let Some(peaks) = &peaks else { return };
                    let (x0, w, mid, half) = (f32::from(b.origin.x), f32::from(b.size.width), f32::from(b.origin.y + b.size.height / 2.0), f32::from(b.size.height) / 2.0 - 2.0);
                    let first = (s_in * PEAKS_PER_SEC as f64) as usize;
                    let last = ((s_out * PEAKS_PER_SEC as f64) as usize).min(peaks.len());
                    if last <= first || w < 2.0 {
                        return;
                    }
                    let mut path = PathBuilder::fill();
                    let n = (w as usize).max(1);
                    let mut top = Vec::with_capacity(n);
                    let mut bottom = Vec::with_capacity(n);
                    for x in 0..n {
                        let i0 = first + (x * (last - first)) / n;
                        let i1 = (first + ((x + 1) * (last - first)) / n).max(i0 + 1).min(last);
                        let (lo, hi) = peaks[i0..i1].iter().fold((0.0f32, 0.0f32), |(l, h), (a, b)| (l.min(*a), h.max(*b)));
                        top.push(point(px(x0 + x as f32), px(mid - hi.clamp(0.0, 1.0) * half - 0.5)));
                        bottom.push(point(px(x0 + x as f32), px(mid - lo.clamp(-1.0, 0.0) * half + 0.5)));
                    }
                    path.move_to(top[0]);
                    for p in &top[1..] {
                        path.line_to(*p);
                    }
                    for p in bottom.iter().rev() {
                        path.line_to(*p);
                    }
                    path.close();
                    if let Ok(p) = path.build() {
                        window.paint_path(p, if muted { theme::gray(7) } else { theme::gray(11) });
                    }
                },
            )
            .absolute()
            .size_full();
            let (mute_id, name) = (c.id.clone(), c.name.clone());
            div()
                .id(gpui::SharedString::from(format!("al-{}", c.id)))
                .h(px(LANE_H))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(theme::gray(3))
                .child(
                    div()
                        .w(px(LABEL_W))
                        .h_full()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .border_r_1()
                        .border_color(theme::gray(4))
                        .child(theme::icon(role_icon(c.role), 13.0, theme::gray(10)))
                        .child(div().flex_1().overflow_hidden().whitespace_nowrap().text_color(theme::gray(11)).child(name))
                        .when_some(c.marker.clone(), |d, m| d.child(div().text_size(px(10.0)).text_color(theme::gray(9)).child(format!("@{m}"))))
                        .child(
                            Button::new(gpui::SharedString::from(format!("mute-{}", c.id)))
                                .ghost()
                                .xsmall()
                                .icon(theme::ricon(if muted { "speaker_off" } else { "speaker" }))
                                .toggled(muted)
                                .tooltip(if muted { "Unmute" } else { "Mute" })
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    let patch = AudioPatch { muted: Some(!muted), ..Default::default() };
                                    ws.apply(Command::SetAudio { clip: mute_id.clone(), patch }, None, cx);
                                })),
                        ),
                )
                .child(
                    div().flex_1().h_full().relative().mx_3().child(
                        div()
                            .id(gpui::SharedString::from(format!("ab-{}", c.id)))
                            .absolute()
                            .top(px(3.0))
                            .bottom(px(3.0))
                            .left(relative(a))
                            .w(relative(w.max(0.002)))
                            .rounded_md()
                            .bg(theme::gray(if muted { 3 } else { 4 }))
                            .border_1()
                            .border_color(theme::gray(6))
                            .overflow_hidden()
                            .cursor_grab()
                            .child(wave)
                            .child(edge(1, format!("ati-{}", c.id)))
                            .child(edge(2, format!("ato-{}", c.id)))
                            .on_mouse_down(MouseButton::Left, cx.listener(grab(0))),
                    ),
                )
                .into_any_element()
        })
        .collect();

    div()
        .id("audio-lanes")
        .flex_none()
        .max_h(px(220.0))
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(theme::gray(4))
        .on_mouse_move(cx.listener(|ws, ev: &MouseMoveEvent, _, cx| on_move(ws, ev, cx)))
        .on_mouse_up(MouseButton::Left, cx.listener(|ws, _, _, cx| {
            ws.audio.drag = None;
            cx.notify();
        }))
        .on_mouse_up_out(MouseButton::Left, cx.listener(|ws, _, _, _| ws.audio.drag = None))
        .child(
            div()
                .h(px(28.0))
                .flex_none()
                .flex()
                .items_center()
                .child(
                    div()
                        .w(px(LABEL_W))
                        .h_full()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .border_r_1()
                        .border_color(theme::gray(4))
                        .child(theme::icon("waveform", 13.0, theme::gray(10)))
                        .child(div().flex_1().text_color(theme::gray(10)).child("Audio"))
                        .child(
                            Button::new("add-audio")
                                .ghost()
                                .xsmall()
                                .icon(theme::ricon("plus"))
                                .tooltip("Add audio files at the playhead")
                                .on_click(cx.listener(|ws, _, _, cx| add_files_dialog(ws, cx))),
                        )
                        .child(
                            Button::new("record")
                                .ghost()
                                .xsmall()
                                .icon(theme::ricon("mic"))
                                .label(if recording { "Stop" } else { "Rec" })
                                .toggled(recording)
                                .tooltip("Record a line from the default microphone (picture plays from 1 s before the playhead)")
                                .on_click(cx.listener(|ws, _, _, cx| audio_playback::toggle_recording(ws, cx))),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .mx_3()
                        .relative()
                        .child(canvas(move |b: Bounds<Pixels>, _, _| track_cell.set(b), |_, _, _, _| {}).absolute().size_full())
                        .when_some(ws.audio.error.clone(), |d, e| {
                            d.flex().items_center().child(div().text_size(px(11.0)).text_color(theme::gray(11)).overflow_hidden().whitespace_nowrap().child(e))
                        })
                        .when(project.audio.is_empty() && ws.audio.error.is_none(), |d| {
                            d.flex().items_center().child(div().text_size(px(11.0)).text_color(theme::gray(9)).child("Add an audio file, record a line, or add clips over MCP (add_audio)"))
                        }),
                ),
        )
        .child(div().id("audio-lane-rows").flex().flex_col().overflow_y_scroll().children(lanes))
        .into_any_element()
}

/// File picker: adds the chosen audio (or video-with-audio) files at the
/// playhead, as voice clips (music if the name says so), one undo step.
fn add_files_dialog(_ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Add audio".into()) });
    cx.spawn(async move |this, cx| {
        let Ok(Ok(Some(paths))) = rx.await else { return };
        let _ = this.update(cx, |ws, cx| {
            let dir = ws.dir();
            let frame = ws.frame;
            let commands: Vec<Command> = paths
                .iter()
                .map(|p| {
                    let stored = match &dir {
                        Some(d) => kompy_core::file::relative_to(p, d),
                        None => p.clone(),
                    };
                    let lower = p.to_string_lossy().to_lowercase();
                    let role = if ["music", "score", "song", "bed"].iter().any(|w| lower.contains(w)) { AudioRole::Music } else { AudioRole::Voice };
                    Command::AddAudio {
                        clip: kompy_core::AudioClip {
                            id: String::new(),
                            name: String::new(),
                            file: stored.to_string_lossy().into_owned(),
                            role,
                            start: frame,
                            marker: None,
                            source_in: 0.0,
                            source_out: None,
                            gain_db: 0.0,
                            fade_in: 0.0,
                            fade_out: 0.0,
                            muted: false,
                        },
                    }
                })
                .collect();
            ws.apply(Command::Batch { commands }, None, cx);
        });
    })
    .detach();
}
