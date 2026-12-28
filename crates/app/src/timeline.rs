//! Docked timeline (After Effects style): transport, a ruler with the
//! playhead, one row per layer with a trimmable bar and its keyframes, and
//! the selected layer expanded into one row per animated parameter. Keys can
//! be selected, dragged in time, retimed or eased from a context menu; the
//! Curves tab (curves.rs) edits values and bezier handles.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Window, canvas, div, point, prelude::*, px, relative, size,
};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_component::tab::{Tab, TabBar};
use kompy_core::anim::{EASE_IN, EASE_IN_OUT, EASE_OUT, default_ease};
use kompy_core::{Command, Interp, Node, NodeId, TimeRange};

use crate::actions::*;
use crate::theme;
use crate::workspace::{Drag, TrimEdge, Workspace};

pub const LABEL_W: f32 = 200.0;
const ROW_H: f32 = 26.0;

/// One keyframe, identified by where it is.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyRef {
    pub node: NodeId,
    pub param: String,
    pub frame: i64,
}

/// A keyframe gesture in progress (layer rows or the curve editor).
#[derive(Clone, Debug)]
pub enum KeyDrag {
    /// Selected keys move in time; `applied` frames already committed.
    Time { start_x: f32, track_w: f32, frames_per_track: f64, applied: i64, key: String, moved: bool },
    /// Curve editor: selected keys of one param move in time, and the
    /// dragged component's values shift by the vertical delta.
    Curve(crate::curves::CurveDrag),
    /// Curve editor: one bezier handle of the segment leaving `key`.
    Handle(crate::curves::HandleDrag),
    /// Curve editor: pan the visible time window.
    Pan { start_x: f32, t0: f64, t1: f64 },
    /// A marker flag moves (attached keys follow), snapping to beats.
    Marker { name: String, start_x: f32, frame0: i64, key: String },
}

/// Timeline-local state; one field on the workspace.
pub struct TimelineState {
    /// 0 = Layers, 1 = Curves.
    pub tab: usize,
    pub selected: BTreeSet<KeyRef>,
    pub drag: Option<KeyDrag>,
    /// Focused when keys are clicked, so Delete removes keys (not nodes).
    pub focus: FocusHandle,
    /// Curve editor view: visible time window (None = whole duration) and
    /// the canvas bounds from the last paint.
    pub curve_window: Option<(f64, f64)>,
    pub curve_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The curve the person last touched (param, component), drawn on top.
    pub active_curve: Option<(String, usize)>,
    /// Scroll position of the layer rows (they are windowed).
    pub rows_scroll: gpui::ScrollHandle,
    /// Ruler shows bars and beats (project tempo) instead of frames.
    pub beats: bool,
    /// Marker being renamed, with its input.
    pub renaming: Option<(String, gpui::Entity<gpui_component::input::InputState>)>,
    /// New-comment input (Comments tab).
    pub comment_input: Option<gpui::Entity<gpui_component::input::InputState>>,
    /// New-version name input (project inspector).
    pub version_input: Option<gpui::Entity<gpui_component::input::InputState>>,
}

impl TimelineState {
    pub fn new(cx: &mut gpui::App) -> Self {
        Self {
            tab: 0,
            selected: BTreeSet::new(),
            drag: None,
            focus: cx.focus_handle(),
            curve_window: None,
            curve_bounds: Rc::new(Cell::new(Bounds::default())),
            active_curve: None,
            rows_scroll: gpui::ScrollHandle::new(),
            beats: false,
            renaming: None,
            comment_input: None,
            version_input: None,
        }
    }
}

/// The project frame under `x` on the ruler, which shows the active stack's clock.
pub fn frame_at(ws: &Workspace, x: Pixels) -> i64 {
    let b = ws.ruler_bounds.get();
    let w = f32::from(b.size.width).max(1.0);
    let clock = crate::stack_cards::timeline_clock(ws);
    let t = (f32::from(x - b.origin.x) / w).clamp(0.0, 0.9999);
    ((t * clock.len as f32).floor() as i64).min(clock.len - 1) + clock.offset
}

fn timecode(frame: i64, fps: f64) -> String {
    let secs = frame as f64 / fps;
    let whole = secs.floor() as i64;
    let ff = frame - (whole as f64 * fps).round() as i64;
    format!("{:02}:{:02}:{:02}", whole / 60, whole % 60, ff.max(0))
}

fn transport_button(id: &'static str, icon: &str, tip: &'static str) -> Button {
    Button::new(id).ghost().small().icon(theme::ricon(icon)).tooltip(tip)
}

/// Every keyframe frame on a node, across all params.
fn node_keys(n: &Node) -> Vec<i64> {
    let mut v: Vec<i64> = n.params.values().flat_map(|p| p.keys().iter().map(|k| k.frame)).collect();
    v.sort();
    v.dedup();
    v
}

/// All keys of `node` at `frame` (one per animated param).
fn keys_at(n: &Node, frame: i64) -> Vec<KeyRef> {
    n.params
        .iter()
        .filter(|(_, p)| p.keys().iter().any(|k| k.frame == frame))
        .map(|(name, _)| KeyRef { node: n.id.clone(), param: name.clone(), frame })
        .collect()
}

fn interp_of(n: &Node, param: &str, frame: i64) -> Interp {
    n.params.get(param).and_then(|p| p.keys().iter().find(|k| k.frame == frame).map(|k| k.interp)).unwrap_or_default()
}

/// A keyframe marker: hold = square, linear = diamond, bezier = circle.
pub fn key_shape(interp: Interp, selected: bool) -> AnyElement {
    let color = if selected { theme::gray(12) } else { theme::gray(10) };
    let base = div().flex_none().border_1().border_color(if selected { theme::gray(1) } else { theme::gray(2) }).bg(color);
    match interp {
        Interp::Hold => base.size(px(8.0)).into_any_element(),
        Interp::Bezier => base.size(px(9.0)).rounded_full().into_any_element(),
        Interp::Linear => div().text_size(px(11.0)).text_color(color).child("\u{25C6}").into_any_element(),
        // Spring: a ring.
        Interp::Spring => base.size(px(9.0)).rounded_full().bg(theme::gray(2)).border_2().border_color(color).into_any_element(),
    }
}

impl Workspace {
    /// Selected keys, grouped by (node, param) with their current frames.
    fn selected_groups(&self) -> Vec<((NodeId, String), Vec<i64>)> {
        let mut groups: Vec<((NodeId, String), Vec<i64>)> = Vec::new();
        for k in &self.tl.selected {
            match groups.iter_mut().find(|(g, _)| g.0 == k.node && g.1 == k.param) {
                Some((_, v)) => v.push(k.frame),
                None => groups.push(((k.node.clone(), k.param.clone()), vec![k.frame])),
            }
        }
        groups
    }

    /// Drops selected keys that no longer exist (after undo, agent edits).
    fn prune_key_selection(&mut self) {
        let project = self.project.clone();
        self.tl.selected.retain(|k| {
            project.nodes.get(&k.node).and_then(|n| n.params.get(&k.param)).is_some_and(|p| p.keys().iter().any(|x| x.frame == k.frame))
        });
    }

    /// Moves every selected key by `delta` frames as one command. On success
    /// the selection follows the keys.
    pub fn move_selected_keys(&mut self, delta: i64, merge: Option<String>, cx: &mut Context<Self>) -> bool {
        if delta == 0 || self.tl.selected.is_empty() {
            return delta == 0;
        }
        let commands = self
            .selected_groups()
            .into_iter()
            .map(|((node, param), frames)| Command::MoveKeyframes { node, param, frames, delta })
            .collect();
        let result = self.session.lock().apply_merging(Command::Batch { commands }, kompy_core::Actor::User, merge);
        match result {
            Ok(_) => {
                self.tl.selected = std::mem::take(&mut self.tl.selected).into_iter().map(|mut k| {
                    k.frame += delta;
                    k
                }).collect();
                self.refresh(cx);
                true
            }
            // A collision mid-drag just stops the keys there.
            Err(_) => false,
        }
    }

    /// Sets interpolation (and ease) on every selected key.
    pub fn set_selected_interp(&mut self, interp: Interp, ease: Option<[f64; 4]>, cx: &mut Context<Self>) {
        let mut commands = Vec::new();
        for k in &self.tl.selected {
            let Some(key) = self.project.nodes.get(&k.node).and_then(|n| n.params.get(&k.param)).and_then(|p| p.keys().iter().find(|x| x.frame == k.frame))
            else {
                continue;
            };
            commands.push(Command::SetKeyframe {
                node: k.node.clone(),
                param: k.param.clone(),
                frame: k.frame,
                value: key.value.clone(),
                interp: Some(interp),
                ease: Some(ease.unwrap_or(if interp == Interp::Bezier { key.ease } else { default_ease() })),
            });
        }
        if !commands.is_empty() {
            self.apply(Command::Batch { commands }, None, cx);
        }
    }

    pub fn delete_selected_keys(&mut self, cx: &mut Context<Self>) {
        let commands: Vec<_> = self
            .tl
            .selected
            .iter()
            .map(|k| Command::DeleteKeyframe { node: k.node.clone(), param: k.param.clone(), frame: k.frame })
            .collect();
        if !commands.is_empty() {
            self.apply(Command::Batch { commands }, None, cx);
        }
        self.tl.selected.clear();
    }

    /// Mouse down on a key marker (layer rows): select, then start a drag.
    fn press_keys(&mut self, keys: Vec<KeyRef>, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.tl.focus, cx);
        if ev.click_count == 2 {
            if let Some(k) = keys.first() {
                self.set_frame(k.frame, cx);
            }
            return;
        }
        let all_selected = keys.iter().all(|k| self.tl.selected.contains(k));
        if ev.modifiers.shift {
            if all_selected {
                for k in &keys {
                    self.tl.selected.remove(k);
                }
            } else {
                self.tl.selected.extend(keys);
            }
        } else if !all_selected {
            self.tl.selected = keys.into_iter().collect();
        }
        let track = self.ruler_bounds.get();
        let key = self.next_gesture();
        self.tl.drag = Some(KeyDrag::Time {
            start_x: f32::from(ev.position.x),
            track_w: f32::from(track.size.width).max(1.0),
            frames_per_track: self.project.settings.duration.max(1) as f64,
            applied: 0,
            key,
            moved: false,
        });
        cx.notify();
    }

    fn on_timeline_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tl.focus.is_focused(window) {
            return;
        }
        let m = &ev.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        match ev.keystroke.key.as_str() {
            "backspace" | "delete" => {
                if self.tl.selected.is_empty() {
                    self.delete_selection(cx);
                } else {
                    self.delete_selected_keys(cx);
                }
            }
            "space" => self.toggle_play(cx),
            "left" => self.set_frame(self.frame - if m.shift { 10 } else { 1 }, cx),
            "right" => self.set_frame(self.frame + if m.shift { 10 } else { 1 }, cx),
            "escape" => {
                self.tl.selected.clear();
                window.focus(&self.focus, cx);
                cx.notify();
            }
            _ => {}
        }
    }
}

/// Workspace mouse-move hook. Returns true if a key gesture handled it.
pub fn on_mouse_move(ws: &mut Workspace, ev: &MouseMoveEvent, cx: &mut Context<Workspace>) -> bool {
    let Some(drag) = ws.tl.drag.clone() else { return false };
    match drag {
        KeyDrag::Time { start_x, track_w, frames_per_track, applied, key, moved } => {
            let dx = f32::from(ev.position.x) - start_x;
            if !moved && dx.abs() < 3.0 {
                return true;
            }
            let mut target = (dx as f64 / track_w as f64 * frames_per_track).round() as i64;
            // Snap the earliest selected key to markers (and beats in beat mode).
            if let Some(cur_min) = ws.tl.selected.iter().map(|k| k.frame).min() {
                let anchor = cur_min - applied;
                let tol = 6.0 * frames_per_track / track_w.max(1.0) as f64;
                target = snap_frame(ws, anchor + target, tol, None) - anchor;
            }
            let mut applied_now = applied;
            if target != applied && ws.move_selected_keys(target - applied, Some(key.clone()), cx) {
                applied_now = target;
            }
            ws.tl.drag = Some(KeyDrag::Time { start_x, track_w, frames_per_track, applied: applied_now, key, moved: true });
        }
        KeyDrag::Curve(d) => crate::curves::drag_keys(ws, d, ev, cx),
        KeyDrag::Handle(d) => crate::curves::drag_handle(ws, d, ev, cx),
        KeyDrag::Pan { start_x, t0, t1 } => {
            let w = f32::from(ws.tl.curve_bounds.get().size.width).max(1.0) as f64;
            let df = (f32::from(ev.position.x) - start_x) as f64 / w * (t1 - t0);
            ws.tl.curve_window = Some((t0 - df, t1 - df));
        }
        KeyDrag::Marker { name, start_x, frame0, key } => {
            let track_w = f32::from(ws.ruler_bounds.get().size.width).max(1.0) as f64;
            let dur = ws.project.settings.duration.max(1) as f64;
            let raw = frame0 + ((f32::from(ev.position.x) - start_x) as f64 / track_w * dur).round() as i64;
            let f = snap_frame(ws, raw, 6.0 * dur / track_w, Some(&name)).clamp(0, dur as i64 - 1);
            if ws.project.marker_frame(&name) != Some(f) {
                ws.apply(Command::SetMarker { name, frame: f, note: None }, Some(key), cx);
            }
        }
    }
    cx.notify();
    true
}

/// Snaps `frame` to the nearest marker (except `exclude`), or to a beat when
/// the ruler shows beats, if one is within `tol` frames.
pub fn snap_frame(ws: &Workspace, frame: i64, tol: f64, exclude: Option<&str>) -> i64 {
    let mut candidates: Vec<f64> =
        ws.project.markers.iter().filter(|(n, _)| Some(n.as_str()) != exclude).map(|(_, m)| m.frame as f64).collect();
    if ws.tl.beats {
        let st = &ws.project.settings;
        let fpb = st.frames_per_beat();
        let beat = ((frame - st.tempo.offset) as f64 / fpb).round();
        candidates.push(st.tempo.offset as f64 + beat * fpb);
    }
    nearest_within(&candidates, frame, tol)
}

/// The candidate closest to `frame` if within `tol`, else `frame`.
fn nearest_within(candidates: &[f64], frame: i64, tol: f64) -> i64 {
    candidates
        .iter()
        .filter(|c| (*c - frame as f64).abs() <= tol)
        .min_by(|a, b| (*a - frame as f64).abs().total_cmp(&(*b - frame as f64).abs()))
        .map_or(frame, |c| c.round() as i64)
}

#[cfg(test)]
mod snap_tests {
    #[test]
    fn snaps_to_the_nearest_candidate_within_tolerance() {
        assert_eq!(super::nearest_within(&[10.0, 30.0], 12, 3.0), 10);
        assert_eq!(super::nearest_within(&[10.0, 30.0], 20, 3.0), 20, "nothing close: unchanged");
        assert_eq!(super::nearest_within(&[10.0, 13.0], 12, 3.0), 13, "closest wins");
        assert_eq!(super::nearest_within(&[], 7, 3.0), 7);
    }
}

/// Adds a marker at the playhead with the next free name (marker_1, ...).
pub fn add_marker_at_playhead(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let name = (1..).map(|i| format!("marker_{i}")).find(|n| !ws.project.markers.contains_key(n)).unwrap();
    let frame = ws.frame;
    ws.apply(Command::SetMarker { name: name.clone(), frame, note: None }, None, cx);
    ws.flash(format!("Added marker {name} at frame {frame}; double-click it to rename"), cx);
}

/// Workspace mouse-up hook. Returns true if a key gesture ended.
pub fn on_mouse_up(ws: &mut Workspace, _ev: &MouseUpEvent, cx: &mut Context<Workspace>) -> bool {
    if ws.tl.drag.take().is_none() {
        return false;
    }
    cx.notify();
    true
}

fn key_menu(ws: &Workspace, cx: &mut Context<Workspace>) -> impl Fn(gpui_component::menu::PopupMenu, &mut Window, &mut Context<gpui_component::menu::PopupMenu>) -> gpui_component::menu::PopupMenu + 'static {
    let entity = cx.entity();
    let _ = ws;
    move |menu, window, _| {
        let item = |label: &'static str, interp: Interp, ease: Option<[f64; 4]>| {
            PopupMenuItem::new(label).on_click(window.listener_for(&entity, move |ws, _, _, cx| ws.set_selected_interp(interp, ease, cx)))
        };
        menu.item(item("Hold", Interp::Hold, None))
            .item(item("Linear", Interp::Linear, None))
            .item(item("Bezier", Interp::Bezier, None))
            .separator()
            .item(item("Ease in", Interp::Bezier, Some(EASE_IN)))
            .item(item("Ease out", Interp::Bezier, Some(EASE_OUT)))
            .item(item("Ease in-out", Interp::Bezier, Some(EASE_IN_OUT)))
            .item(item("Overshoot", Interp::Bezier, Some(kompy_core::anim::EASE_BACK_OUT)))
            .item(item("Spring", Interp::Spring, Some([0.5, 0.0, 0.0, 0.0])))
            .item(item("Spring (bouncy)", Interp::Spring, Some([0.8, 0.0, 0.0, 0.0])))
            .separator()
            .item(PopupMenuItem::new("Delete").icon(theme::ricon("trash")).on_click(window.listener_for(&entity, |ws, _, _, cx| ws.delete_selected_keys(cx))))
    }
}

/// A clickable key marker in a layer row.
fn key_marker(ws: &Workspace, id: String, pos: f32, keys: Vec<KeyRef>, interp: Interp, cx: &mut Context<Workspace>) -> AnyElement {
    let selected = !keys.is_empty() && keys.iter().all(|k| ws.tl.selected.contains(k));
    let press = keys.clone();
    let right = keys;
    div()
        .id(gpui::SharedString::from(id))
        .absolute()
        .left(relative(pos))
        .top(px(ROW_H / 2.0 - 7.0))
        .ml(px(-7.0))
        .size(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(key_shape(interp, selected))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                ws.press_keys(press.clone(), ev, window, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |ws, _, window, cx| {
                window.focus(&ws.tl.focus, cx);
                if !right.iter().all(|k| ws.tl.selected.contains(k)) {
                    ws.tl.selected = right.iter().cloned().collect();
                    cx.notify();
                }
            }),
        )
        .context_menu(key_menu(ws, cx))
        .into_any_element()
}

pub fn render(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    ws.prune_key_selection();
    // The ruler and rows show the active stack's own clock (or the project's).
    ws.active_stack = crate::stack_cards::active_stack(ws);
    let clock = crate::stack_cards::timeline_clock(ws);
    let dur = clock.len;
    let fps = ws.project.settings.frame_rate.as_f64();
    let frame = ws.frame - clock.offset;
    let bounds_cell = ws.ruler_bounds.clone();
    let pos = move |f: i64| (f as f32 / dur as f32).clamp(0.0, 1.0);
    let playing = ws.playing.is_some();
    let tab = ws.tl.tab;
    let entity = cx.entity();

    let beats = ws.tl.beats;
    let st = ws.project.settings.clone();
    let (fpb, beat0, per_bar) = (st.frames_per_beat(), st.tempo.offset as f64, st.tempo.beats_per_bar.max(1) as i64);
    let ruler = canvas(
        move |b, _, _| bounds_cell.set(b),
        move |b, _, window, _| {
            let w = f32::from(b.size.width);
            let px_per_frame = w / dur as f32;
            if beats {
                // A tick per beat (bars taller), when beats are at least 4 px apart.
                let skip = if (fpb as f32 * px_per_frame) < 4.0 { per_bar } else { 1 };
                let first = ((0.0 - beat0) / fpb).ceil() as i64;
                let mut i = first;
                loop {
                    let f = beat0 + i as f64 * fpb;
                    if f > dur as f64 {
                        break;
                    }
                    if i.rem_euclid(skip) == 0 {
                        let bar = i.rem_euclid(per_bar) == 0;
                        let x = b.origin.x + px((f as f32 / dur as f32) * w);
                        let h = if bar { 9.0 } else { 4.0 };
                        window.paint_quad(
                            gpui::PaintQuad::new(Bounds::new(point(x, b.origin.y + b.size.height - px(h)), size(px(1.0), px(h))))
                                .background(if bar { theme::gray(8) } else { theme::gray(6) }),
                        );
                    }
                    i += 1;
                }
                return;
            }
            let step = [1, 2, 5, 10, 15, 30, 60, 120, 300].into_iter().find(|s| *s as f32 * px_per_frame >= 8.0).unwrap_or(600);
            let mut f = 0;
            while f <= dur {
                let x = b.origin.x + px(pos(f) * w);
                let major = f % (step * 5) == 0;
                let h = if major { 9.0 } else { 4.0 };
                window.paint_quad(
                    gpui::PaintQuad::new(Bounds::new(point(x, b.origin.y + b.size.height - px(h)), size(px(1.0), px(h))))
                        .background(if major { theme::gray(8) } else { theme::gray(6) }),
                );
                f += step;
            }
        },
    )
    .size_full();

    // Ruler labels every major tick.
    let label_step = {
        let w = f32::from(ws.ruler_bounds.get().size.width).max(200.0);
        [5, 10, 15, 30, 60, 120, 300, 600].into_iter().find(|s| *s as f32 * w / dur as f32 >= 60.0).unwrap_or(1200)
    };
    let label = |f: i64, text: String| {
        div().absolute().left(relative(pos(f))).top(px(2.0)).ml(px(3.0)).text_size(px(10.0)).text_color(theme::gray(9)).child(text)
    };
    let labels: Vec<_> = if beats {
        // Label every Nth bar so labels stay at least 60 px apart.
        let w = f32::from(ws.ruler_bounds.get().size.width).max(200.0) as f64;
        let bar_px = fpb * per_bar as f64 * w / dur as f64;
        let every = [1, 2, 4, 8, 16, 32, 64].into_iter().find(|n| *n as f64 * bar_px >= 60.0).unwrap_or(128);
        (0..)
            .map(|bar| (bar, beat0 + (bar * per_bar) as f64 * fpb))
            .take_while(|(_, f)| *f <= dur as f64)
            .filter(|(bar, f)| bar % every == 0 && *f >= 0.0)
            .map(|(bar, f)| label(f.round() as i64, format!("{}", bar + 1)))
            .collect()
    } else {
        (0..=dur).step_by(label_step as usize).map(|f| label(f, f.to_string())).collect()
    };
    // Markers are project times: shown on a top-level clock only.
    let marks = if clock.offset == 0 && clock.path.len() <= 1 { marker_lane(ws, dur, cx) } else { Vec::new() };

    let body = match tab {
        1 => crate::curves::render(ws, cx).into_any_element(),
        2 => crate::comments::render(ws, window, cx).into_any_element(),
        _ => layer_rows(ws, dur, frame, clock.stack.clone(), cx).into_any_element(),
    };

    div()
        .id("timeline")
        .track_focus(&ws.tl.focus)
        .on_key_down(cx.listener(Workspace::on_timeline_key))
        .size_full()
        .flex()
        .flex_col()
        .bg(theme::gray(2))
        .border_t_1()
        .border_color(theme::gray(4))
        // Transport.
        .child(
            div()
                .h(px(34.0))
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .border_b_1()
                .border_color(theme::gray(4))
                .child(transport_button("rewind", "rewind", "First frame (Home)").on_click(|_, w, cx| w.dispatch_action(Box::new(FirstFrame), cx)))
                .child(
                    transport_button("play", if playing { "pause" } else { "play" }, "Play / pause (Space)")
                        .on_click(|_, w, cx| w.dispatch_action(Box::new(TogglePlay), cx)),
                )
                .child(transport_button("end", "forward", "Last frame (End)").on_click(|_, w, cx| w.dispatch_action(Box::new(LastFrame), cx)))
                .child(div().ml_2().font_weight(gpui::FontWeight::MEDIUM).child(timecode(frame, fps)))
                .child(div().ml_2().text_color(theme::gray(10)).child(format!("{} / {}", frame, dur - 1)))
                .child(div().ml_2().text_color(theme::gray(10)).child({
                    let (bar, beat, _) = st.bars_beats(frame as f64);
                    format!("bar {bar}.{beat}  {} bpm", trim(st.tempo.bpm))
                }))
                .child(
                    Button::new("ruler-beats")
                        .ghost()
                        .xsmall()
                        .icon(theme::ricon("music"))
                        .toggled(beats)
                        .tooltip("Ruler in bars and beats (snaps to beats)")
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.tl.beats = !ws.tl.beats;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("add-marker")
                        .ghost()
                        .xsmall()
                        .icon(theme::ricon("flag"))
                        .tooltip("Add marker at playhead (M)")
                        .on_click(cx.listener(|ws, _, _, cx| add_marker_at_playhead(ws, cx))),
                )
                .child(div().flex_1())
                .when(!ws.tl.selected.is_empty(), |d| {
                    d.child(div().mr_2().text_size(px(11.0)).text_color(theme::gray(10)).child(format!("{} key(s) selected", ws.tl.selected.len())))
                })
                .child(
                    TabBar::new("timeline-tabs")
                        .segmented()
                        .xsmall()
                        .selected_index(tab)
                        .child(Tab::new().label("Layers"))
                        .child(Tab::new().label("Curves"))
                        .child(Tab::new().label(open_comments_label(ws)))
                        .on_click(move |ix: &usize, _, cx| {
                            entity.update(cx, |ws, cx| {
                                ws.tl.tab = *ix;
                                cx.notify();
                            })
                        }),
                )
                .child(div().ml_2().text_color(theme::gray(9)).child(format!("{} fps", ws.project.settings.frame_rate))),
        )
        // Ruler.
        .child(
            div()
                .h(px(24.0))
                .flex_none()
                .flex()
                .border_b_1()
                .border_color(theme::gray(4))
                .child(
                    div()
                        .w(px(LABEL_W))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_3()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(11.0))
                        .text_color(theme::gray(10))
                        .border_r_1()
                        .border_color(theme::gray(4))
                        .when(!clock.path.is_empty(), |d| d.child(theme::icon("stack", 12.0, theme::gray(10))).child(clock.path.join(" › "))),
                )
                .child(
                    div()
                        .id("ruler")
                        .flex_1()
                        .mx_3()
                        .relative()
                        .cursor_pointer()
                        .child(ruler)
                        .children(labels)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|ws, ev: &MouseDownEvent, _, cx| {
                                let f = frame_at(ws, ev.position.x);
                                ws.drag = Drag::Playhead;
                                ws.set_frame(f, cx);
                            }),
                        ),
                ),
        )
        // Markers and comment pins.
        .child(
            div()
                .h(px(20.0))
                .flex_none()
                .flex()
                .border_b_1()
                .border_color(theme::gray(4))
                .child(
                    div()
                        .w(px(LABEL_W))
                        .flex_none()
                        .px_3()
                        .flex()
                        .items_center()
                        .text_size(px(10.0))
                        .text_color(theme::gray(9))
                        .border_r_1()
                        .border_color(theme::gray(4))
                        .child("Markers"),
                )
                .child(div().flex_1().mx_3().relative().children(marks)),
        )
        .child(body)
        .child(crate::audio_lanes::render(ws, cx))
}

fn trim(x: f64) -> String {
    crate::workspace::trim_num(x)
}

fn open_comments_label(ws: &Workspace) -> String {
    let open = ws.project.comments.iter().filter(|c| !c.resolved).count();
    if open > 0 { format!("Comments {open}") } else { "Comments".into() }
}

/// Marker flags (drag to move with attachments, double-click to rename,
/// right-click to delete) and comment pins (click to jump).
fn marker_lane(ws: &mut Workspace, dur: i64, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    let pos = move |f: i64| ((f as f32 + 0.5) / dur as f32).clamp(0.0, 1.0);
    let mut out = Vec::new();
    let markers: Vec<(String, i64)> = ws.project.markers.iter().map(|(n, m)| (n.clone(), m.frame)).collect();
    for (name, frame) in markers {
        if let Some((renaming, input)) = &ws.tl.renaming
            && *renaming == name
        {
            out.push(
                div()
                    .absolute()
                    .left(relative(pos(frame)))
                    .top_0()
                    .w(px(140.0))
                    .child(gpui_component::input::Input::new(input).xsmall())
                    .into_any_element(),
            );
            continue;
        }
        let (n_drag, n_menu) = (name.clone(), name.clone());
        out.push(
            div()
                .id(gpui::SharedString::from(format!("marker-{name}")))
                .absolute()
                .left(relative(pos(frame)))
                .top(px(2.0))
                .flex()
                .items_center()
                .gap_1()
                .pl(px(2.0))
                .pr_1()
                .h(px(15.0))
                .border_l_2()
                .border_color(theme::gray(12))
                .bg(theme::gray(4))
                .rounded_r_sm()
                .cursor_grab()
                .text_size(px(10.0))
                .text_color(theme::gray(12))
                .child(name.clone())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        if ev.click_count == 2 {
                            begin_rename(ws, &n_drag, window, cx);
                            return;
                        }
                        let frame0 = ws.project.marker_frame(&n_drag).unwrap_or(0);
                        let key = ws.next_gesture();
                        ws.tl.drag = Some(KeyDrag::Marker { name: n_drag.clone(), start_x: f32::from(ev.position.x), frame0, key });
                        ws.set_frame(frame0, cx);
                    }),
                )
                .context_menu({
                    let entity = cx.entity();
                    move |menu, window, _| {
                        let n = n_menu.clone();
                        menu.item(PopupMenuItem::new("Delete marker").icon(theme::ricon("trash")).on_click(window.listener_for(
                            &entity,
                            move |ws, _, _, cx| {
                                ws.apply(Command::DeleteMarker { name: n.clone() }, None, cx);
                            },
                        )))
                    }
                })
                .into_any_element(),
        );
    }
    let comments: Vec<(String, i64, Option<NodeId>, bool)> =
        ws.project.comments.iter().map(|c| (c.id.clone(), c.frame, c.node.clone(), c.resolved)).collect();
    for (id, frame, node, resolved) in comments {
        out.push(
            div()
                .id(gpui::SharedString::from(format!("pin-{id}")))
                .absolute()
                .left(relative(pos(frame)))
                .ml(px(-6.0))
                .top(px(3.0))
                .cursor_pointer()
                .child(theme::icon("comment", 13.0, if resolved { theme::gray(8) } else { theme::gray(12) }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, _, _, cx| {
                        cx.stop_propagation();
                        crate::comments::jump(ws, frame, node.clone(), cx);
                        ws.tl.tab = 2;
                    }),
                )
                .into_any_element(),
        );
    }
    out
}

fn begin_rename(ws: &mut Workspace, name: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    use gpui_component::input::{InputEvent, InputState};
    let input = cx.new(|cx| InputState::new(window, cx).default_value(name.to_string()));
    let old = name.to_string();
    cx.subscribe_in(&input, window, move |ws, input, ev: &InputEvent, window, cx| match ev {
        InputEvent::PressEnter { .. } | InputEvent::Blur => {
            let to = input.read(cx).value().trim().to_string();
            ws.tl.renaming = None;
            if !to.is_empty() && to != old {
                ws.apply(Command::RenameMarker { name: old.clone(), to }, None, cx);
            }
            window.focus(&ws.focus, cx);
            cx.notify();
        }
        _ => {}
    })
    .detach();
    input.update(cx, |i, cx| {
        i.focus(window, cx);
        i.select_all(window, cx);
    });
    ws.tl.renaming = Some((name.to_string(), input));
    cx.notify();
}

fn layer_rows(ws: &mut Workspace, dur: i64, frame: i64, stack: Option<NodeId>, cx: &mut Context<Workspace>) -> impl IntoElement {
    let pos = move |f: i64| (f as f32 / dur as f32).clamp(0.0, 1.0);
    let key_pos = move |f: i64| pos(f) + 0.5 / dur as f32;
    let clock_len = dur;
    let project = ws.project.clone();
    // A stack's layers, front first; with no stack, every node, top of the
    // graph first (like a layer stack).
    let nodes: Vec<&Node> = match stack.as_ref().and_then(|id| project.nodes.get(id)) {
        Some(s) => crate::stack_cards::layers(&project, s),
        None => {
            let mut all: Vec<&Node> = project.nodes.values().collect();
            all.sort_by(|a, b| a.position[1].total_cmp(&b.position[1]).then(a.position[0].total_cmp(&b.position[0])));
            all
        }
    };
    // Row descriptors first (cheap); elements only for the visible window.
    enum Row<'a> {
        Layer(&'a Node),
        Param(&'a Node, &'a String, &'a kompy_core::Param),
    }
    let mut descs: Vec<Row> = Vec::new();
    for n in nodes {
        descs.push(Row::Layer(n));
        if ws.selection.contains(&n.id) {
            for (name, p) in &n.params {
                if p.is_animated() {
                    descs.push(Row::Param(n, name, p));
                }
            }
        }
    }
    let heights: Vec<f32> = descs.iter().map(|r| if matches!(r, Row::Layer(_)) { ROW_H } else { ROW_H - 2.0 }).collect();
    let vis = crate::virtual_rows::visible(&heights, &ws.tl.rows_scroll, 4);
    let mut rows: Vec<AnyElement> = vec![crate::virtual_rows::spacer(vis.top).into_any_element()];
    for desc in &descs[vis.range.clone()] {
        let n = match desc {
            Row::Layer(n) => *n,
            Row::Param(n, name, p) => {
                let (n, name, p) = (*n, *name, *p);
                let markers: Vec<AnyElement> = p
                    .keys()
                    .iter()
                    .map(|k| {
                        let r = KeyRef { node: n.id.clone(), param: name.clone(), frame: k.frame };
                        key_marker(ws, format!("pk-{}-{name}-{}", n.id, k.frame), key_pos(k.frame), vec![r], k.interp, cx)
                    })
                    .collect();
                rows.push(
                    div()
                        .h(px(ROW_H - 2.0))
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
                                .pl(px(34.0))
                                .border_r_1()
                                .border_color(theme::gray(4))
                                .child(theme::icon("stopwatch", 12.0, theme::gray(10)))
                                .child(div().text_color(theme::gray(10)).child(name.clone())),
                        )
                        .child(div().flex_1().h_full().relative().mx_3().children(markers))
                        .into_any_element(),
                );
                continue;
            }
        };
        let selected = ws.selection.contains(&n.id);
        let range = n.time.unwrap_or(TimeRange { start: 0, end: dur, offset: 0 });
        let (a, b) = (pos(range.start), pos(range.end));
        let summary: Vec<AnyElement> = node_keys(n)
            .into_iter()
            .map(|k| {
                let keys = keys_at(n, k);
                let interp = keys.first().map(|r| interp_of(n, &r.param, k)).unwrap_or_default();
                key_marker(ws, format!("nk-{}-{k}", n.id), key_pos(k), keys, interp, cx)
            })
            .collect();
        let id = n.id.clone();
        let bar_id = n.id.clone();
        let handle = |edge: TrimEdge, ident: String| {
            let node = n.id.clone();
            div()
                .id(gpui::SharedString::from(ident))
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(6.0))
                .when(edge == TrimEdge::Start, |d| d.left_0().rounded_l_md())
                .when(edge == TrimEdge::End, |d| d.right_0().rounded_r_md())
                .cursor_ew_resize()
                .hover(|d| d.bg(theme::gray(9)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let key = ws.next_gesture();
                        let frames_per_px = clock_len as f32 / f32::from(ws.ruler_bounds.get().size.width).max(1.0);
                        ws.drag = Drag::Trim { node: node.clone(), edge: edge.with(&ev.modifiers), start_x: f32::from(ev.position.x), orig: range, key, frames_per_px, applied: 0 };
                    }),
                )
        };
        rows.push(
            div()
                .id(gpui::SharedString::from(format!("tl-{}", n.id)))
                .h(px(ROW_H))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(theme::gray(3))
                .when(selected, |d| d.bg(theme::gray(3)))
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
                        .cursor_pointer()
                        .child(theme::icon(theme::kind_icon(&n.kind), 13.0, if selected { theme::gray(12) } else { theme::gray(10) }))
                        .child(div().flex_1().overflow_hidden().whitespace_nowrap().text_color(if selected { theme::gray(12) } else { theme::gray(11) }).child(n.name.clone()))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |ws, _, _, cx| {
                            ws.selection = [id.clone()].into();
                            ws.request_render();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .relative()
                        .mx_3()
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!("bar-{}", n.id)))
                                .absolute()
                                .top(px(4.0))
                                .bottom(px(4.0))
                                .left(relative(a))
                                .w(relative((b - a).max(0.002)))
                                .rounded_md()
                                .bg(if selected { theme::gray(7) } else { theme::gray(5) })
                                .border_1()
                                .border_color(if selected { theme::gray(9) } else { theme::gray(6) })
                                .cursor_grab()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        window.focus(&ws.focus, cx);
                                        ws.tl.selected.clear();
                                        ws.selection = [bar_id.clone()].into();
                                        let key = ws.next_gesture();
                                        let frames_per_px = clock_len as f32 / f32::from(ws.ruler_bounds.get().size.width).max(1.0);
                                        ws.drag = Drag::Trim { node: bar_id.clone(), edge: TrimEdge::Move.with(&ev.modifiers), start_x: f32::from(ev.position.x), orig: range, key, frames_per_px, applied: 0 };
                                        ws.request_render();
                                        cx.notify();
                                    }),
                                )
                                .child(handle(TrimEdge::Start, format!("trim-s-{}", n.id)))
                                .child(handle(TrimEdge::End, format!("trim-e-{}", n.id))),
                        )
                        .children(summary),
                )
                .into_any_element(),
        );
    }
    rows.push(crate::virtual_rows::spacer(vis.bottom).into_any_element());
    let empty = descs.is_empty();
    div()
        .flex_1()
        .min_h_0()
        .relative()
        .child(div().id("tl-rows").size_full().overflow_y_scroll().track_scroll(&ws.tl.rows_scroll).children(rows).when(empty, |d| {
            d.child(div().p_3().text_color(theme::gray(9)).child("Layers appear here as you add nodes"))
        }))
        .child(
            // Playhead line, aligned with the ruler's track.
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(LABEL_W))
                .right_0()
                .mx_3()
                .child(div().absolute().top_0().bottom_0().left(relative(key_pos(frame))).w(px(1.0)).bg(theme::gray(12))),
        )
}
