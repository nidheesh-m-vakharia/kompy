//! The editor window: owns UI state, routes every edit through the session,
//! schedules renders and handles shortcuts.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use std::collections::HashMap;

use gpui::{
    Bounds, Context, Entity, FocusHandle, KeyDownEvent, KeyUpEvent, MouseButton, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Window, div, point, prelude::*, px,
};
use gpui::Focusable as _;
use gpui_component::WindowExt;
use gpui_component::input::{InputEvent, InputState};
use kompy_core::{Actor, Command, NodeId, Param, Project, SharedSession, Value};
use kompy_render::Gpu;

use crate::actions::*;
use crate::render_worker::{Frame, RenderWorker, Request, Response};
use crate::theme;

/// What import learned about a file.
pub enum Probe {
    Image(u32, u32),
    Video(kompy_media::video::VideoInfo),
    Svg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Graph,
    Split,
    Viewer,
}

/// The gesture in progress, if any. Mouse moves and releases are handled at
/// the window root so drags keep working outside the element they began on.
#[derive(Clone, Debug, Default)]
pub enum Drag {
    #[default]
    None,
    Pan { start: Point<Pixels>, pan0: Point<f32> },
    MoveNodes { start: Point<Pixels>, origins: Vec<(NodeId, [f32; 2])>, key: String, moved: bool },
    Connect { from: NodeId, mouse: Point<Pixels> },
    Marquee { start: Point<Pixels>, now: Point<Pixels>, additive: bool },
    Scrub { field: Field, start_x: f32, start: f64, step: f64, key: String, moved: bool },
    Playhead,
    ViewerPan { start: Point<Pixels>, pan0: Point<f32> },
    /// A time bar (timeline row, strip or stack card): trim an edge or slide
    /// the whole range, or with modifiers slip, roll or ripple-trim (see
    /// `TrimEdge::with`); `frames_per_px` is the bar's clock scale on
    /// screen, `applied` the frames a ripple start-trim has moved so far.
    Trim { node: NodeId, edge: TrimEdge, start_x: f32, orig: kompy_core::TimeRange, key: String, frames_per_px: f32, applied: i64 },
    /// A stack layer's grip: dragging it up or down changes the layer order.
    Reorder { stack: NodeId, layer: NodeId, start_y: f32, row_h: f32, index0: usize, key: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimEdge {
    Start,
    End,
    Move,
    /// Alt-drag on the body: the window stays, the source slides inside it.
    Slip,
    /// Alt-drag on an edge: move the cut shared with the neighbouring strip.
    RollStart,
    RollEnd,
    /// Shift-drag on an edge: trim and move everything after it.
    RippleStart,
    RippleEnd,
}

impl TrimEdge {
    /// The gesture a bar drag makes with the held modifiers.
    pub fn with(self, m: &gpui::Modifiers) -> TrimEdge {
        match (self, m.alt, m.shift) {
            (TrimEdge::Move, true, _) => TrimEdge::Slip,
            (TrimEdge::Start, true, _) => TrimEdge::RollStart,
            (TrimEdge::End, true, _) => TrimEdge::RollEnd,
            (TrimEdge::Start, _, true) => TrimEdge::RippleStart,
            (TrimEdge::End, _, true) => TrimEdge::RippleEnd,
            (e, ..) => e,
        }
    }
}

/// One editable number: a component of a node param (or a project setting).
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub node: Option<NodeId>,
    pub param: String,
    pub comp: usize,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub int: bool,
}

#[derive(Default)]
pub struct ViewerState {
    pub worker: Option<RenderWorker>,
    pub frame: Option<Frame>,
    pub error: Option<String>,
    in_flight: bool,
    last_key: Option<(u64, String, i64, u32)>,
}

pub struct Workspace {
    pub session: SharedSession,
    pub project: Arc<Project>,
    pub revision: u64,
    pub focus: FocusHandle,
    pub selection: BTreeSet<NodeId>,
    /// The most recent single selection; the viewer keeps showing it.
    pub last_selected: Option<NodeId>,
    /// The stack whose clock the docked timeline shows (see `stack_cards::active_stack`).
    pub active_stack: Option<NodeId>,
    pub frame: i64,
    pub playing: Option<(Instant, i64)>,
    pub mode: ViewMode,
    pub pan: Point<f32>,
    pub zoom: f32,
    pub drag: Drag,
    pub canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub ruler_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub viewer: ViewerState,
    /// Number field being typed into, with its input.
    pub edit: Option<(Field, Entity<InputState>)>,
    /// Text inputs for string params and node names, keyed by (node, param);
    /// the name uses param "".
    pub inputs: HashMap<(NodeId, String), Entity<InputState>>,
    pub color_pickers: HashMap<(NodeId, String), Entity<gpui_component::color_picker::ColorPickerState>>,
    pending_notes: Vec<String>,
    pub interacting: bool,
    /// Viewer zoom (None = fit) and pan in screen pixels.
    pub viewer_zoom: Option<f32>,
    pub viewer_pan: Point<f32>,
    pub viewer_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub left_tab: usize,
    pub left_scroll: gpui::ScrollHandle,
    /// Runs param expressions for the inspector and curve editor (the
    /// renderer has its own engine on the render thread).
    pub script: Option<kompy_script::ScriptEngine>,
    /// Timeline keyframe selection, gestures and curve-editor view.
    pub tl: crate::timeline::TimelineState,
    /// Audio playback, recording and lane state.
    pub audio: crate::audio_playback::AudioState,
    /// On-canvas viewer tools (see viewer_tools).
    pub tools: crate::viewer_tools::Tools,
    /// Export dialog state, the shared export manager (agents use it too),
    /// and (job, done, total) while an export runs.
    pub export_form: Option<crate::export_ui::ExportForm>,
    pub exports: std::sync::Arc<kompy_agent::ExportManager>,
    pub export_progress: Option<(u64, u64, u64)>,
    /// Tracking jobs, shared with agents.
    pub tracks: std::sync::Arc<kompy_agent::TrackManager>,
    /// Renders for exports and agents on the shared device (own cache).
    pub agent_render: Option<kompy_agent::RenderFn>,
    /// The MCP socket listener; dropping it removes the socket.
    pub agent: Option<kompy_agent::AgentHandle>,
    /// The effect open in the code editor.
    pub effect_editor: Option<crate::effects_panel::EffectEditor>,
    pub perf: Option<crate::perf::Perf>,
    space_held: bool,
    space_used: bool,
    gesture_seq: u64,
    pub fit_pending: bool,
}

impl Workspace {
    pub fn new(session: SharedSession, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let (project, revision) = {
            let s = session.lock();
            (Arc::new(view_of(s.project())), s.revision())
        };
        let rx = session.lock().subscribe();
        // Edits can come from other threads (the agent); refresh when they do.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let mut changed = false;
                while rx.try_recv().is_ok() {
                    changed = true;
                }
                if changed && this.update(cx, |ws, cx| ws.refresh(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self::watch_effects(cx);
        // Autosave every 30 s while dirty.
        let autosave = session.clone();
        cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(30)).await;
                if let Err(e) = autosave.lock().autosave() {
                    log::warn!("autosave failed: {e}");
                }
            }
        })
        .detach();
        Self {
            session,
            project,
            revision,
            focus,
            selection: BTreeSet::new(),
            last_selected: None,
            active_stack: None,
            frame: 0,
            playing: None,
            mode: ViewMode::Split,
            pan: point(80.0, 80.0),
            zoom: 1.0,
            drag: Drag::None,
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            ruler_bounds: Rc::new(Cell::new(Bounds::default())),
            viewer: ViewerState::default(),
            edit: None,
            inputs: HashMap::new(),
            color_pickers: HashMap::new(),
            pending_notes: Vec::new(),
            interacting: false,
            viewer_zoom: None,
            viewer_pan: point(0.0, 0.0),
            viewer_bounds: Rc::new(Cell::new(Bounds::default())),
            left_tab: 0,
            left_scroll: gpui::ScrollHandle::new(),
            script: kompy_script::ScriptEngine::new().map_err(|e| log::warn!("expressions unavailable in the editor: {e}")).ok(),
            tl: crate::timeline::TimelineState::new(cx),
            audio: Default::default(),
            tools: Default::default(),
            export_form: None,
            exports: Default::default(),
            export_progress: None,
            tracks: Default::default(),
            agent_render: None,
            agent: None,
            effect_editor: None,
            perf: crate::perf::enabled().then(Default::default),
            space_held: false,
            space_used: false,
            gesture_seq: 0,
            fit_pending: true,
        }
    }

    /// Re-reads the project after any change (ours or the agent's).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let s = self.session.lock();
        if s.revision() != self.revision {
            self.project = Arc::new(view_of(s.project()));
            self.revision = s.revision();
            drop(s);
            self.selection.retain(|id| self.project.nodes.contains_key(id));
            self.request_render();
            cx.notify();
        }
    }

    pub fn dir(&self) -> Option<PathBuf> {
        self.session.lock().dir().map(|p| p.to_path_buf())
    }

    /// Applies a user edit. `merge` groups a continuous gesture into one undo step.
    pub fn apply(&mut self, cmd: Command, merge: Option<String>, cx: &mut Context<Self>) -> Option<Vec<NodeId>> {
        let result = self.session.lock().apply_merging(cmd, Actor::User, merge);
        match result {
            Ok(r) => {
                self.refresh(cx);
                Some(r.created)
            }
            Err(e) => {
                self.flash(e.0, cx);
                None
            }
        }
    }

    /// Shows a notification (pushed on the next render, which has the window).
    pub fn flash(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.pending_notes.push(msg.into());
        cx.notify();
    }

    pub fn next_gesture(&mut self) -> String {
        self.gesture_seq += 1;
        format!("g{}", self.gesture_seq)
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        let label = self.session.lock().undo(Actor::User);
        self.refresh(cx);
        if let Some(l) = label {
            self.flash(format!("Undo: {l}"), cx);
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        let label = self.session.lock().redo(Actor::User);
        self.refresh(cx);
        if let Some(l) = label {
            self.flash(format!("Redo: {l}"), cx);
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.dir().is_none() {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
            let rx = cx.prompt_for_new_path(&home, Some("Untitled.kompy"));
            cx.spawn(async move |this, cx| {
                if let Ok(Ok(Some(path))) = rx.await {
                    let _ = this.update(cx, |ws, cx| {
                        let r = ws.session.lock().save(Some(&path));
                        match r {
                            Ok(p) => ws.flash(format!("Saved {}", p.display()), cx),
                            Err(e) => ws.flash(e.to_string(), cx),
                        }
                    });
                }
            })
            .detach();
            return;
        }
        let r = self.session.lock().save(None);
        match r {
            Ok(p) => self.flash(format!("Saved {}", p.display()), cx),
            Err(e) => self.flash(e.to_string(), cx),
        }
    }

    pub fn delete_selection(&mut self, cx: &mut Context<Self>) {
        if self.selection.is_empty() {
            return;
        }
        let commands = self.selection.iter().map(|id| Command::DeleteNode { node: id.clone() }).collect();
        self.apply(Command::Batch { commands }, None, cx);
        self.selection.clear();
    }

    pub fn duplicate_selection(&mut self, cx: &mut Context<Self>) {
        let nodes: Vec<_> = self.selection.iter().filter_map(|id| self.project.nodes.get(id).cloned()).collect();
        if nodes.is_empty() {
            return;
        }
        let commands = nodes
            .iter()
            .map(|n| Command::AddNode {
                kind: n.kind.clone(),
                id: None,
                name: None,
                position: Some([n.position[0] + 30.0, n.position[1] + 30.0]),
                params: n.params.clone(),
                inputs: n.inputs.iter().map(|(p, l)| (p.clone(), l.node.clone())).collect(),
            })
            .collect();
        if let Some(created) = self.apply(Command::Batch { commands }, None, cx) {
            self.selection = created.into_iter().collect();
        }
    }

    /// Adds a node of `kind`. If one node is selected, the new node takes it
    /// as its first input and sits below it.
    pub fn add_node(&mut self, kind: &str, cx: &mut Context<Self>) {
        let spec = self.session.lock().catalog().get(kind).cloned();
        let Some(spec) = spec else { return };
        let upstream = (self.selection.len() == 1).then(|| self.selection.first().cloned()).flatten();
        let position = match upstream.as_ref().and_then(|id| self.project.nodes.get(id)) {
            Some(n) => [n.position[0], n.position[1] + 140.0],
            None => {
                let b = self.canvas_bounds.get();
                let c = [f32::from(b.size.width) / 2.0, f32::from(b.size.height) / 2.0];
                [((c[0] - self.pan.x) / self.zoom - theme::NODE_W / 2.0).round(), ((c[1] - self.pan.y) / self.zoom - 40.0).round()]
            }
        };
        let mut inputs = std::collections::BTreeMap::new();
        // Connect the selection into the first input that takes its type
        // (an image into an image port, a 3D scene into a scene port).
        let catalog = self.session.lock().catalog().clone();
        if let Some(up) = &upstream {
            let up_out = self.project.nodes.get(up).and_then(|n| catalog.get(&n.kind)).map(|s| s.output).unwrap_or_default();
            if let Some(port) = spec.inputs.iter().find(|p| p.ty == up_out) {
                inputs.insert(port.name.clone(), up.clone());
            }
        }
        let id = kompy_core::new_id("n");
        let mut commands = vec![Command::AddNode {
            kind: kind.into(),
            id: Some(id.clone()),
            name: None,
            position: Some(position),
            params: Default::default(),
            inputs,
        }];
        // A 3D scene needs a Render 3D to be seen: add one if there is none.
        let scene_out = spec.output == kompy_core::PortType::Scene;
        if scene_out && !self.project.nodes.values().any(|n| n.kind == "render3d") {
            commands.push(Command::AddNode {
                kind: "render3d".into(),
                id: None,
                name: None,
                position: Some([position[0], position[1] + 160.0]),
                params: Default::default(),
                inputs: [("scene".to_string(), id.clone())].into(),
            });
        }
        let cmd = Command::Batch { commands };
        if self.apply(cmd, None, cx).is_some() {
            self.selection = [id].into();
        }
    }

    /// Connects the selected node to the viewer (creating one if needed).
    pub fn view_selected(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.selection.first().cloned() else { return };
        if self.project.nodes.get(&sel).is_some_and(|n| n.kind == "viewer") {
            return;
        }
        match self.project.nodes.values().find(|n| n.kind == "viewer").map(|n| n.id.clone()) {
            Some(v) => {
                self.apply(Command::Connect { from: sel, to: v, port: "source".into() }, None, cx);
            }
            None => {
                let pos = self.project.nodes[&sel].position;
                self.apply(
                    Command::AddNode {
                        kind: "viewer".into(),
                        id: None,
                        name: None,
                        position: Some([pos[0] + 220.0, pos[1]]),
                        params: Default::default(),
                        inputs: [("source".to_string(), sel)].into(),
                    },
                    None,
                    cx,
                );
            }
        }
    }

    /// The node the viewer shows: a connected Viewer node; else the node
    /// last selected on its own (kept after clicking away); else the graph's
    /// final output (the image-output end node with the most upstream nodes).
    pub fn viewed_node(&self) -> Option<NodeId> {
        let viewer = self.project.nodes.values().find(|n| n.kind == "viewer" && !n.inputs.is_empty());
        if let Some(v) = viewer {
            return Some(v.id.clone());
        }
        if self.selection.len() == 1 {
            return self.selection.first().cloned();
        }
        if let Some(id) = self.last_selected.as_ref().filter(|id| self.project.nodes.contains_key(*id)) {
            return Some(id.clone());
        }
        self.final_output()
    }

    /// The end of the main branch: among nodes nothing reads from (and that
    /// output images), the one with the most upstream nodes.
    fn final_output(&self) -> Option<NodeId> {
        let catalog = self.session.lock().catalog().clone();
        let consumed: BTreeSet<&str> = self.project.nodes.values().flat_map(|n| n.inputs.values().map(|l| l.node.as_str())).collect();
        let upstream_count = |id: &str| {
            let mut seen = BTreeSet::new();
            let mut stack = vec![id.to_string()];
            while let Some(i) = stack.pop() {
                if let Some(n) = self.project.nodes.get(&i) {
                    for l in n.inputs.values() {
                        if seen.insert(l.node.clone()) {
                            stack.push(l.node.clone());
                        }
                    }
                }
            }
            seen.len()
        };
        self.project
            .nodes
            .values()
            .filter(|n| !consumed.contains(n.id.as_str()))
            .filter(|n| catalog.get(&n.kind).is_none_or(|s| s.output == kompy_core::PortType::Image))
            .max_by(|a, b| upstream_count(&a.id).cmp(&upstream_count(&b.id)).then(a.position[1].total_cmp(&b.position[1])))
            .map(|n| n.id.clone())
    }

    pub fn ensure_worker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewer.worker.is_some() || self.viewer.error.is_some() {
            return;
        }
        let Some(ctx) = window.gpu_context() else {
            self.viewer.error = Some("window has no wgpu context".into());
            return;
        };
        let Ok(ctx) = ctx.downcast::<(Arc<wgpu::Device>, Arc<wgpu::Queue>)>() else {
            self.viewer.error = Some("window GPU context is not wgpu".into());
            return;
        };
        let (device, queue) = *ctx;
        let gpu = Gpu::new(device, queue);
        // Agents and exports get their own renderer on the same device, so
        // their frames never wait behind (or evict) the viewer's.
        match kompy_agent::gpu_render_fn(gpu.clone()) {
            Ok(render) => {
                let dir = self.dir();
                match kompy_agent::spawn_listener(self.session.clone(), render.clone(), kompy_agent::Jobs { exports: self.exports.clone(), tracks: self.tracks.clone() }, dir.as_deref()) {
                    Ok(handle) => self.agent = Some(handle),
                    Err(e) => log::warn!("agent listener not started: {e:#}"),
                }
                self.agent_render = Some(render);
            }
            Err(e) => log::warn!("agent renderer not started: {e:#}"),
        }
        match RenderWorker::start(gpu) {
            Ok((worker, mut rx)) => {
                self.viewer.worker = Some(worker);
                cx.spawn(async move |this, cx| {
                    while let Some(resp) = rx.next().await {
                        if this.update(cx, |ws, cx| ws.on_render(resp, cx)).is_err() {
                            break;
                        }
                    }
                })
                .detach();
                self.request_render();
            }
            Err(e) => self.viewer.error = Some(format!("{e:#}")),
        }
    }

    fn on_render(&mut self, resp: Response, cx: &mut Context<Self>) {
        log::debug!("render response (in flight was {})", self.viewer.in_flight);
        self.viewer.in_flight = false;
        match resp {
            Response::Frame(f) => {
                if let Some(p) = &mut self.perf {
                    p.first_viewer_frame();
                }
                self.viewer.frame = Some(f);
                self.viewer.error = None;
            }
            Response::Error { message, .. } => self.viewer.error = Some(message),
        }
        self.request_render();
        cx.notify();
    }

    /// Sends a render if what the viewer should show changed. At most one
    /// request is in flight; the next goes out when it returns.
    /// Renders again although nothing in the project changed (an effect's
    /// source changed underneath it).
    pub fn force_render(&mut self) {
        self.viewer.last_key = None;
        self.request_render();
    }

    pub fn request_render(&mut self) {
        let Some(worker) = &self.viewer.worker else { return };
        if self.viewer.in_flight {
            return;
        }
        let Some(node) = self.viewed_node() else {
            self.viewer.frame = None;
            return;
        };
        // Drop to half resolution while dragging values or playing back.
        let scale = if self.interacting { 0.5 } else { 1.0 };
        let key = (self.revision, node.clone(), self.frame, (scale * 100.0) as u32);
        if self.viewer.last_key.as_ref() == Some(&key) {
            return;
        }
        self.viewer.in_flight = true;
        log::debug!("render request {:?}", key);
        self.viewer.last_key = Some(key);
        let mut project = (*self.project).clone();
        project.active_layout = None; // already applied by view_of
        worker.send(Request {
            project: Arc::new(project),
            dir: self.dir(),
            node,
            frame: self.frame,
            scale,
        });
    }

    pub fn set_frame(&mut self, frame: i64, cx: &mut Context<Self>) {
        let max = self.project.settings.duration as i64 - 1;
        self.frame = frame.clamp(0, max.max(0));
        self.request_render();
        cx.notify();
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.playing = match self.playing {
            Some(_) => None,
            None => Some((Instant::now(), self.frame)),
        };
        cx.notify();
    }

    /// Advances playback in real time (frames are dropped, not delayed, if
    /// rendering falls behind).
    pub fn tick_playback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((start, frame0)) = self.playing {
            let fps = self.project.settings.frame_rate.as_f64();
            let dur = self.project.settings.duration as i64;
            let f = frame0 + (start.elapsed().as_secs_f64() * fps) as i64;
            self.frame = f.rem_euclid(dur.max(1));
            self.request_render();
            window.request_animation_frame();
            let _ = cx;
        }
    }

    /// Opens a file picker and imports the chosen images.
    pub fn import_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import media".into()),
        });
        cx.spawn(async move |this, cx| {
            match rx.await {
                Ok(Ok(Some(paths))) => {
                    let _ = this.update(cx, |ws, cx| ws.import_files(paths, cx));
                }
                Ok(Err(e)) => {
                    let _ = this.update(cx, |ws, cx| ws.flash(format!("File dialog failed: {e}"), cx));
                }
                _ => {}
            }
        })
        .detach();
    }

    /// Imports media files (images, videos, SVGs) as nodes, one undo step.
    /// Paths are stored relative to the project folder. Importing into an
    /// empty project adopts the first file's size (and a video's frame rate
    /// and length). Probing runs off the UI thread.
    pub fn import_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        // Timelines (.otio) come in as stacks; the rest as media nodes.
        let (timelines, paths): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|p| crate::otio_ui::is_otio(p));
        for t in &timelines {
            self.import_timeline(t, cx);
        }
        if paths.is_empty() {
            return;
        }
        let empty = self.project.nodes.is_empty();
        let task = cx.background_executor().spawn(async move {
            paths
                .into_iter()
                .map(|p| {
                    let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
                    let probe = if kompy_media::video::is_video(&p) {
                        kompy_media::video::probe(&p).map(Probe::Video).map_err(|e| format!("{e:#}"))
                    } else if ext == "svg" {
                        Ok(Probe::Svg)
                    } else if kompy_media::still::is_image(&p) {
                        kompy_media::still::dimensions(&p).map(|(w, h)| Probe::Image(w, h)).map_err(|e| format!("{e:#}"))
                    } else {
                        Err("not a supported image, video or SVG file".to_string())
                    };
                    (p, probe)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let probed = task.await;
            let _ = this.update(cx, |ws, cx| ws.finish_import(probed, empty, cx));
        })
        .detach();
    }

    fn finish_import(&mut self, probed: Vec<(PathBuf, Result<Probe, String>)>, was_empty: bool, cx: &mut Context<Self>) {
        let dir = self.dir();
        let mut commands = Vec::new();
        let mut errors = Vec::new();
        let mut settings = self.project.settings.clone();
        let mut adopted = !was_empty || !self.project.nodes.is_empty();
        let x0 = self.project.nodes.values().map(|n| n.position[0]).fold(f32::NEG_INFINITY, f32::max);
        let x0 = if x0.is_finite() { x0 + 220.0 } else { 0.0 };
        let mut i = 0;
        for (path, probe) in probed {
            let probe = match probe {
                Ok(p) => p,
                Err(e) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    errors.push(format!("{name}: {e}"));
                    continue;
                }
            };
            let stored = match &dir {
                Some(d) => kompy_core::file::relative_to(&path, d),
                None => path.clone(),
            };
            let kind = match &probe {
                Probe::Image(w, h) => {
                    if !adopted {
                        (settings.width, settings.height) = (*w, *h);
                        adopted = true;
                    }
                    "image"
                }
                Probe::Video(info) => {
                    if !adopted {
                        (settings.width, settings.height) = (info.width, info.height);
                        settings.frame_rate = kompy_core::Rational::new(info.fps.0, info.fps.1);
                        settings.duration = (info.frames as u32).max(1);
                        adopted = true;
                    }
                    "video"
                }
                Probe::Svg => "svg",
            };
            let name = path.file_stem().map(|s| s.to_string_lossy().to_string());
            let id = kompy_core::new_id("n");
            commands.push(Command::AddNode {
                kind: kind.into(),
                id: Some(id.clone()),
                name: name.filter(|n| !self.project.nodes.values().any(|x| x.name == *n)),
                position: Some([x0 + i as f32 * 200.0, 0.0]),
                params: [("file".to_string(), Param::Static(Value::String(stored.to_string_lossy().into())))].into(),
                inputs: Default::default(),
            });
            if let Probe::Video(info) = &probe {
                // The layer bar shows the clip's length (in project frames).
                let fps_ratio = settings.frame_rate.as_f64() / info.fps_f64().max(1e-6);
                let end = ((info.frames as f64) * fps_ratio).round().max(1.0) as i64;
                commands.push(Command::SetTimeRange { node: id, time: Some(kompy_core::TimeRange { start: 0, end, offset: 0 }) });
            }
            i += 1;
        }
        if settings != self.project.settings {
            commands.insert(0, Command::SetSettings { settings });
        }
        if !errors.is_empty() {
            self.flash(format!("Could not import: {}", errors.join("; ")), cx);
        }
        let count = i;
        if count == 0 {
            return;
        }
        if let Some(created) = self.apply(Command::Batch { commands }, None, cx) {
            self.flash(format!("Imported {count} file(s)"), cx);
            self.selection = created.into_iter().collect();
            self.fit_pending = true;
            self.request_render();
        }
    }

    // ---- value editing -------------------------------------------------

    /// Current numeric value of a field at the current frame.
    pub fn field_value(&self, f: &Field) -> f64 {
        match &f.node {
            None => setting_value(&self.project, &f.param),
            Some(id) => {
                if !self.project.nodes.contains_key(id) {
                    return 0.0;
                }
                match self.resolved_value(id, &f.param, self.frame as f64).ok() {
                    Some(Value::Number(x)) => x,
                    Some(Value::Vec2(v)) => v[f.comp.min(1)],
                    Some(Value::Vec4(v)) => v[f.comp.min(3)],
                    _ => 0.0,
                }
            }
        }
    }

    /// The input for a param's expression. Edits apply on Enter or when the
    /// field loses focus (not per keystroke: half-typed code does not parse);
    /// an empty field removes the expression.
    pub fn expr_input(&mut self, node: &str, param: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let key = (node.to_string(), format!("expr:{param}"));
        let current = self
            .project
            .nodes
            .get(node)
            .and_then(|n| n.params.get(param))
            .and_then(|p| p.expression())
            .unwrap_or("")
            .to_string();
        if let Some(input) = self.inputs.get(&key).cloned() {
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            if !focused && input.read(cx).value().as_ref() != current {
                input.update(cx, |i, cx| i.set_value(current, window, cx));
            }
            return input;
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current).placeholder("value + Math.sin(time * 2) * 20"));
        let (n, p) = (node.to_string(), param.to_string());
        cx.subscribe_in(&input, window, move |ws, input, ev: &InputEvent, window, cx| {
            if !matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                return;
            }
            let text = input.read(cx).value().trim().to_string();
            let existing = ws.project.nodes.get(&n).and_then(|x| x.params.get(&p)).and_then(|x| x.expression()).map(String::from);
            if existing.as_deref() == Some(text.as_str()) {
                return;
            }
            let cmd = if text.is_empty() {
                if existing.is_none() {
                    return;
                }
                Command::ClearExpression { node: n.clone(), param: p.clone() }
            } else {
                Command::SetExpression { node: n.clone(), param: p.clone(), expr: text }
            };
            ws.apply(cmd, None, cx);
            if matches!(ev, InputEvent::PressEnter { .. }) {
                window.focus(&ws.focus, cx);
            }
        })
        .detach();
        self.inputs.insert(key, input.clone());
        input
    }

    /// A param's value at `frame` with its expression run (if it has one).
    /// Errors describe the script problem (node, param, line, message).
    pub fn resolved_value(&self, node: &str, param: &str, frame: f64) -> Result<Value, String> {
        let p = self.project.nodes.get(node).and_then(|n| n.params.get(param)).ok_or_else(|| format!("no param {param} on {node}"))?;
        if p.expression().is_none() {
            return Ok(p.value_at(frame));
        }
        let engine = self.script.as_ref().ok_or("the expression engine failed to start")?;
        engine.resolve(&self.project, node, param, frame).map_err(|e| e.to_string())
    }

    /// Like `resolved_value`, falling back to the base value on errors
    /// (for drawing curves).
    pub fn sample_value(&self, node: &str, param: &str, frame: f64) -> Option<Value> {
        self.resolved_value(node, param, frame)
            .ok()
            .or_else(|| self.project.nodes.get(node).and_then(|n| n.param_at(param, frame)))
    }

    /// Sets one field. Animated params get a keyframe at the current frame
    /// (like After Effects); static ones change their value.
    pub fn set_field(&mut self, f: &Field, mut x: f64, merge: Option<String>, cx: &mut Context<Self>) {
        if let Some(m) = f.min {
            x = x.max(m);
        }
        if let Some(m) = f.max {
            x = x.min(m);
        }
        if f.int {
            x = x.round();
        }
        let Some(id) = &f.node else {
            if self.layout().is_some() && matches!(f.param.as_str(), "width" | "height") {
                self.flash("This size belongs to the layout; switch to the base layout to change the project size", cx);
                return;
            }
            let mut settings = self.session.lock().project().settings.clone();
            match f.param.as_str() {
                "width" => settings.width = x.max(1.0) as u32,
                "height" => settings.height = x.max(1.0) as u32,
                "duration" => settings.duration = x.max(1.0) as u32,
                "bpm" => settings.tempo.bpm = x.clamp(1.0, 999.0),
                "beats_per_bar" => settings.tempo.beats_per_bar = x.clamp(1.0, 32.0) as u32,
                _ => return,
            }
            self.apply(Command::SetSettings { settings }, merge, cx);
            return;
        };
        let Some(n) = self.project.nodes.get(id) else { return };
        let Some(param) = n.params.get(&f.param) else { return };
        let value = match param.value_at(self.frame as f64) {
            Value::Number(_) => Value::Number(x),
            Value::Vec2(mut v) => {
                v[f.comp.min(1)] = x;
                Value::Vec2(v)
            }
            Value::Vec4(mut v) => {
                v[f.comp.min(3)] = x;
                Value::Vec4(v)
            }
            _ => return,
        };
        let cmd = if param.is_animated() {
            Command::SetKeyframe { node: id.clone(), param: f.param.clone(), frame: self.frame, value, interp: None, ease: None }
        } else {
            Command::SetParam { node: id.clone(), param: f.param.clone(), value: Param::Static(value) }
        };
        self.apply(cmd, merge, cx);
    }

    /// Adds a keyframe at the current frame, or removes the one there.
    pub fn toggle_key(&mut self, node: &str, param: &str, cx: &mut Context<Self>) {
        let Some(n) = self.project.nodes.get(node) else { return };
        let Some(p) = n.params.get(param) else { return };
        let cmd = if p.keys().iter().any(|k| k.frame == self.frame) {
            Command::DeleteKeyframe { node: node.into(), param: param.into(), frame: self.frame }
        } else {
            Command::SetKeyframe {
                node: node.into(),
                param: param.into(),
                frame: self.frame,
                value: p.value_at(self.frame as f64),
                interp: None,
                ease: None,
            }
        };
        self.apply(cmd, None, cx);
    }

    /// Starts typing into a number field (after a click without a drag).
    pub fn begin_edit(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let value = trim_num(self.field_value(&field));
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        cx.subscribe_in(&input, window, |ws, _input, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => ws.commit_edit(window, cx),
            _ => {}
        })
        .detach();
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.edit = Some((field, input));
        cx.notify();
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((field, input)) = self.edit.take() else { return };
        let text = input.read(cx).value().to_string();
        match text.trim().parse::<f64>() {
            Ok(x) => self.set_field(&field, x, None, cx),
            Err(_) if text.trim().is_empty() => {}
            Err(_) => self.flash(format!("{text:?} is not a number"), cx),
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// A text input bound to a string param (or the node name when `param`
    /// is empty). Typing applies edits live as one undo step per field visit.
    pub fn text_input(&mut self, node: &str, param: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let key = (node.to_string(), param.to_string());
        let current = self.text_value(node, param);
        if let Some(input) = self.inputs.get(&key).cloned() {
            // Follow external changes (undo, agent) unless the person is typing.
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            if !focused && input.read(cx).value().as_ref() != current {
                input.update(cx, |i, cx| i.set_value(current, window, cx));
            }
            return input;
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current));
        let (n, p) = key.clone();
        cx.subscribe_in(&input, window, move |ws, input, ev: &InputEvent, window, cx| {
            let text = input.read(cx).value().to_string();
            match ev {
                InputEvent::Change if !p.is_empty() => {
                    if ws.text_value(&n, &p) != text {
                        let cmd = Command::SetParam { node: n.clone(), param: p.clone(), value: Param::Static(Value::String(text)) };
                        ws.apply(cmd, Some(format!("text-{n}-{p}")), cx);
                    }
                }
                InputEvent::PressEnter { .. } | InputEvent::Blur if p.is_empty() => {
                    if ws.text_value(&n, "") != text && !text.trim().is_empty() {
                        ws.apply(Command::RenameNode { node: n.clone(), name: text }, None, cx);
                    }
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        window.focus(&ws.focus, cx);
                    }
                }
                InputEvent::PressEnter { .. } => window.focus(&ws.focus, cx),
                _ => {}
            }
        })
        .detach();
        self.inputs.insert(key, input.clone());
        input
    }

    fn text_value(&self, node: &str, param: &str) -> String {
        let Some(n) = self.project.nodes.get(node) else { return String::new() };
        if param.is_empty() {
            return n.name.clone();
        }
        n.param_at(param, 0.0).and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
    }

    // ---- actions ------------------------------------------------------------

    fn register_actions(div: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div.key_context(CONTEXT)
            .on_action(cx.listener(|ws, _: &Undo, _, cx| ws.undo(cx)))
            .on_action(cx.listener(|ws, _: &Redo, _, cx| ws.redo(cx)))
            .on_action(cx.listener(|ws, _: &Save, _, cx| ws.save(cx)))
            .on_action(cx.listener(|ws, _: &Import, _, cx| ws.import_dialog(cx)))
            .on_action(cx.listener(|ws, _: &DeleteSelection, _, cx| ws.delete_selection(cx)))
            .on_action(cx.listener(|ws, _: &Duplicate, _, cx| ws.duplicate_selection(cx)))
            .on_action(cx.listener(|ws, _: &SelectAll, _, cx| {
                ws.selection = ws.project.nodes.keys().cloned().collect();
                cx.notify();
            }))
            .on_action(cx.listener(|ws, _: &FrameAll, _, cx| {
                ws.fit_pending = true;
                cx.notify();
            }))
            .on_action(cx.listener(|ws, _: &TogglePlay, _, cx| ws.toggle_play(cx)))
            .on_action(cx.listener(|ws, _: &ViewGraph, _, cx| ws.set_mode(ViewMode::Graph, cx)))
            .on_action(cx.listener(|ws, _: &ViewSplit, _, cx| ws.set_mode(ViewMode::Split, cx)))
            .on_action(cx.listener(|ws, _: &ViewViewer, _, cx| ws.set_mode(ViewMode::Viewer, cx)))
            .on_action(cx.listener(|ws, _: &ConnectViewer, _, cx| ws.view_selected(cx)))
            .on_action(cx.listener(|ws, _: &OpenPalette, window, cx| crate::palette::open(ws, window, cx)))
            .on_action(cx.listener(|ws, _: &ToggleBypass, _, cx| ws.toggle_bypass(cx)))
            .on_action(cx.listener(|ws, _: &SplitStrip, _, cx| ws.split_at_playhead(cx)))
            .on_action(cx.listener(|ws, _: &RippleDelete, _, cx| ws.ripple_delete_strip(cx)))
            .on_action(cx.listener(|ws, _: &ReverseStrip, _, cx| ws.reverse_strip(cx)))
            .on_action(cx.listener(|ws, _: &FreezeFrame, _, cx| ws.freeze_at_playhead(cx)))
            .on_action(cx.listener(|ws, _: &ExportTimeline, _, cx| ws.export_timeline(cx)))
            .on_action(cx.listener(|ws, _: &FirstFrame, _, cx| ws.set_frame(0, cx)))
            .on_action(cx.listener(|ws, _: &LastFrame, _, cx| ws.set_frame(i64::MAX, cx)))
            .on_action(cx.listener(|ws, _: &ViewerFit, _, cx| {
                ws.viewer_zoom = None;
                ws.viewer_pan = point(0.0, 0.0);
                cx.notify();
            }))
            .on_action(cx.listener(|ws, _: &ViewerActualSize, _, cx| {
                ws.viewer_zoom = Some(1.0);
                ws.viewer_pan = point(0.0, 0.0);
                cx.notify();
            }))
            .on_action(cx.listener(|ws, a: &AddNode, _, cx| ws.add_node(&a.kind, cx)))
            .on_action(cx.listener(|ws, _: &AddMarker, _, cx| crate::timeline::add_marker_at_playhead(ws, cx)))
            .on_action(cx.listener(|ws, _: &ToggleBeatRuler, _, cx| {
                ws.tl.beats = !ws.tl.beats;
                cx.notify();
            }))
            .on_action(cx.listener(|ws, _: &Export, window, cx| ws.open_export(window, cx)))
    }

    /// The active layout (`None` = base format).
    pub fn layout(&self) -> Option<&str> {
        self.project.active_layout.as_deref()
    }

    pub fn set_layout(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.apply(Command::SetActiveLayout { name }, None, cx);
        self.viewer_zoom = None;
        self.fit_pending = true;
    }

    /// Adds a 9:16 layout from the base size and switches to it.
    pub fn add_vertical_layout(&mut self, cx: &mut Context<Self>) {
        let base = self.session.lock().project().settings.clone();
        let (w, h) = (base.width.min(base.height), base.width.max(base.height));
        let mut name = "vertical".to_string();
        let mut i = 2;
        while self.project.layout(&name).is_some() {
            name = format!("vertical_{i}");
            i += 1;
        }
        let cmd = Command::Batch {
            commands: vec![Command::AddLayout { name: name.clone(), width: w, height: h }, Command::SetActiveLayout { name: Some(name) }],
        };
        self.apply(cmd, None, cx);
        self.fit_pending = true;
    }

    pub fn set_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        self.mode = mode;
        cx.notify();
    }

    pub fn toggle_bypass(&mut self, cx: &mut Context<Self>) {
        let commands: Vec<_> = self
            .selection
            .iter()
            .filter_map(|id| self.project.nodes.get(id))
            .map(|n| Command::SetBypass { node: n.id.clone(), bypass: !n.bypass })
            .collect();
        if !commands.is_empty() {
            self.apply(Command::Batch { commands }, None, cx);
        }
    }

    // ---- input ------------------------------------------------------------

    /// Bare-key shortcuts, active only while the workspace itself (not a
    /// text field) has focus.
    pub fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            return;
        }
        let m = &ev.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        if crate::viewer_tools::key_down(self, ev, cx) {
            return;
        }
        let m = &ev.keystroke.modifiers;
        match ev.keystroke.key.as_str() {
            "backspace" | "delete" if m.shift => self.ripple_delete_strip(cx),
            "backspace" | "delete" => self.delete_selection(cx),
            "s" => self.split_at_playhead(cx),
            "space" => {
                if !ev.is_held {
                    self.space_held = true;
                    self.space_used = false;
                }
            }
            "tab" => {
                let next = match self.mode {
                    ViewMode::Graph => ViewMode::Split,
                    ViewMode::Split => ViewMode::Viewer,
                    ViewMode::Viewer => ViewMode::Graph,
                };
                self.set_mode(next, cx);
            }
            "f" => {
                self.fit_pending = true;
                cx.notify();
            }
            "1" => self.view_selected(cx),
            "m" => crate::timeline::add_marker_at_playhead(self, cx),
            "left" => self.set_frame(self.frame - if m.shift { 10 } else { 1 }, cx),
            "right" => self.set_frame(self.frame + if m.shift { 10 } else { 1 }, cx),
            "home" => self.set_frame(0, cx),
            "end" => self.set_frame(i64::MAX, cx),
            "escape" => {
                self.selection.clear();
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn on_key_up(&mut self, ev: &KeyUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            self.space_held = false;
            return;
        }
        if ev.keystroke.key == "space" {
            if self.space_held && !self.space_used {
                self.toggle_play(cx);
            }
            self.space_held = false;
        }
    }

    pub fn space_pan(&mut self) -> bool {
        if self.space_held {
            self.space_used = true;
        }
        self.space_held
    }

    pub fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if crate::timeline::on_mouse_move(self, ev, cx) {
            return;
        }
        if crate::viewer_tools::mouse_move(self, ev, cx) {
            return;
        }
        match &mut self.drag {
            Drag::None => return,
            Drag::Pan { start, pan0 } => {
                self.pan = point(pan0.x + f32::from(ev.position.x - start.x), pan0.y + f32::from(ev.position.y - start.y));
            }
            Drag::MoveNodes { start, origins, key, moved } => {
                let dx = f32::from(ev.position.x - start.x) / self.zoom;
                let dy = f32::from(ev.position.y - start.y) / self.zoom;
                if !*moved && dx.abs() + dy.abs() < 2.0 {
                    return;
                }
                *moved = true;
                let snap = |v: f32| (v / 10.0).round() * 10.0;
                let commands = origins
                    .iter()
                    .map(|(id, p)| Command::MoveNode { node: id.clone(), position: [snap(p[0] + dx), snap(p[1] + dy)] })
                    .collect();
                let key = key.clone();
                self.apply(Command::Batch { commands }, Some(key), cx);
            }
            Drag::Connect { mouse, .. } => *mouse = ev.position,
            Drag::Marquee { now, .. } => *now = ev.position,
            Drag::Scrub { field, start_x, start, step, key, moved } => {
                let dx = f32::from(ev.position.x) - *start_x;
                if !*moved && dx.abs() < 3.0 {
                    return;
                }
                *moved = true;
                let fine = if ev.modifiers.alt { 0.1 } else if ev.modifiers.shift { 10.0 } else { 1.0 };
                let x = *start + dx as f64 * *step * fine;
                let (field, key) = (field.clone(), key.clone());
                self.interacting = true;
                self.set_field(&field, x, Some(key), cx);
            }
            Drag::Playhead => {
                let f = crate::timeline::frame_at(self, ev.position.x);
                self.set_frame(f, cx);
            }
            Drag::ViewerPan { start, pan0 } => {
                self.viewer_pan = point(pan0.x + f32::from(ev.position.x - start.x), pan0.y + f32::from(ev.position.y - start.y));
            }
            Drag::Reorder { stack, layer, start_y, row_h, index0, key } => {
                let delta = ((f32::from(ev.position.y) - *start_y) / row_h.max(1.0)).round() as i64;
                let (stack, layer, key, target) = (stack.clone(), layer.clone(), key.clone(), *index0 as i64 + delta);
                if let Some(cmd) = crate::stack_cards::reorder_command(&self.project, &stack, &layer, target) {
                    self.apply(cmd, Some(key), cx);
                }
            }
            Drag::Trim { node, edge, start_x, orig, key, frames_per_px, applied } => {
                use kompy_core::edit::{self, Edge};
                let df = ((f32::from(ev.position.x) - *start_x) * *frames_per_px).round() as i64;
                let mut t = *orig;
                let (node, key, edge) = (node.clone(), key.clone(), *edge);
                // Editorial gestures go through kompy_core::edit (against the
                // current state, so each move is relative; one undo step via
                // the gesture key). Moves that cannot apply are skipped.
                let editorial = match edge {
                    TrimEdge::RollEnd => Some(edit::roll(&self.project, &node, orig.end + df)),
                    TrimEdge::RollStart => {
                        let p = &self.project;
                        let prev = p.parent_stack(&node).and_then(|stack| {
                            p.nodes.values().find(|n| n.kind == "strip" && n.id != node && n.time.is_some_and(|nt| Some(nt.end) == p.nodes[&node].time.map(|t| t.start)) && p.parent_stack(&n.id).is_some_and(|s| s.id == stack.id))
                        });
                        prev.map(|prev| edit::roll(p, &prev.id, orig.start + df))
                    }
                    TrimEdge::RippleEnd => Some(edit::ripple_trim(&self.project, &node, Edge::End, orig.end + df)),
                    TrimEdge::RippleStart => {
                        let step = df - *applied;
                        let now = self.project.nodes.get(&node).and_then(|n| n.time).map_or(orig.start, |t| t.start);
                        *applied = df;
                        (step != 0).then(|| edit::ripple_trim(&self.project, &node, Edge::Start, now + step))
                    }
                    _ => None,
                };
                if let Some(result) = editorial {
                    if let Ok(cmd) = result {
                        self.apply(cmd, Some(key), cx);
                    }
                } else if !matches!(edge, TrimEdge::RollStart | TrimEdge::RippleStart) {
                    match edge {
                        TrimEdge::Start => t.start = (orig.start + df).min(orig.end - 1),
                        TrimEdge::End => t.end = (orig.end + df).max(orig.start + 1),
                        TrimEdge::Move => {
                            t.start += df;
                            t.end += df;
                            t.offset += df;
                        }
                        // The source slides with the pointer.
                        TrimEdge::Slip => t.offset += df,
                        _ => {}
                    }
                    if t != *orig || df == 0 {
                        self.apply(Command::SetTimeRange { node, time: Some(t) }, Some(key), cx);
                    }
                }
            }
        }
        cx.notify();
    }

    pub fn on_mouse_up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if crate::timeline::on_mouse_up(self, ev, cx) {
            return;
        }
        if crate::viewer_tools::mouse_up(self, ev, cx) {
            return;
        }
        let drag = std::mem::take(&mut self.drag);
        match drag {
            Drag::Marquee { start, now, additive } => crate::graph::finish_marquee(self, start, now, additive),
            Drag::Scrub { field, moved: false, .. } => self.begin_edit(field, window, cx),
            Drag::Connect { from, .. } => {
                // Dropped on empty canvas: nothing. Drops on ports and nodes
                // are handled (and the drag cleared) by those elements first.
                let _ = (from, ev);
            }
            _ => {}
        }
        if self.interacting {
            self.interacting = false;
            self.request_render();
        }
        cx.notify();
    }
}

/// What the editor shows: the project as its active layout sees it (layout
/// size, overrides merged), keeping the layout list and the active name.
pub fn view_of(p: &Project) -> Project {
    let active = p.active().map(String::from);
    let mut v = p.for_layout(active.as_deref()).unwrap_or_else(|_| p.clone());
    v.active_layout = active;
    v
}

pub fn setting_value(p: &Project, name: &str) -> f64 {
    match name {
        "width" => p.settings.width as f64,
        "height" => p.settings.height as f64,
        "duration" => p.settings.duration as f64,
        "bpm" => p.settings.tempo.bpm,
        "beats_per_bar" => p.settings.tempo.beats_per_bar as f64,
        _ => 0.0,
    }
}

pub fn trim_num(x: f64) -> String {
    let s = format!("{x:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let perf_start = self.perf.as_mut().map(|p| p.frame_start());
        if self.selection.len() == 1 && self.last_selected.as_ref() != self.selection.first() {
            self.last_selected = self.selection.first().cloned();
            self.request_render();
        }
        if perf_start.is_some() && self.playing.is_none() && std::env::var("KOMPY_PERF").as_deref() == Ok("play") {
            self.toggle_play(cx);
        }
        if perf_start.is_some() {
            // Keep the canvas moving so every frame repaints every node.
            self.pan.x += if (self.revision + self.gesture_seq) % 2 == 0 { 0.5 } else { -0.5 };
            window.request_animation_frame();
        }
        self.ensure_worker(window, cx);
        self.tick_playback(window, cx);
        crate::audio_playback::sync(self, window, cx);
        for note in self.pending_notes.drain(..) {
            window.push_notification(note, cx);
        }

        let canvas_area = match self.mode {
            ViewMode::Graph => div().size_full().flex().child(crate::graph::render(self, window, cx)),
            ViewMode::Viewer => div().size_full().flex().child(crate::viewer::render(self, window, cx)),
            ViewMode::Split => div()
                .size_full()
                .flex()
                .child(div().flex_1().flex().border_r_1().border_color(theme::gray(4)).child(crate::graph::render(self, window, cx)))
                .child(div().flex_1().flex().child(crate::viewer::render(self, window, cx))),
        };
        let center = div().size_full().flex().flex_col().relative().min_w_0().child(canvas_area).child(crate::toolbar::render(self, cx));

        let root = div()
            .id("workspace")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_drop(cx.listener(|ws, paths: &gpui::ExternalPaths, _, cx| ws.import_files(paths.paths().to_vec(), cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::app_bg())
            .text_color(theme::text())
            .text_size(px(12.0));
        let el = Self::register_actions(root, cx)
            .child(crate::panels::titlebar(self, window, cx))
            .child(
                gpui_component::v_resizable("main-v")
                    .child(
                        gpui_component::resizable_panel().child(
                            gpui_component::h_resizable("main-h")
                                .child(
                                    gpui_component::resizable_panel()
                                        .size(px(theme::LEFT_W))
                                        .size_range(px(180.0)..px(420.0))
                                        .child(crate::panels::left(self, window, cx)),
                                )
                                .child(gpui_component::resizable_panel().child(center))
                                .child(
                                    gpui_component::resizable_panel()
                                        .size(px(theme::RIGHT_W))
                                        .size_range(px(240.0)..px(520.0))
                                        .child(crate::inspector::render(self, window, cx)),
                                ),
                        ),
                    )
                    .child(
                        gpui_component::resizable_panel()
                            .size(px(theme::TIMELINE_H))
                            .size_range(px(120.0)..px(560.0))
                            .child(crate::timeline::render(self, window, cx)),
                    ),
            );
        if let (Some(p), Some(t)) = (&mut self.perf, perf_start) {
            p.frame_built(t);
        }
        el
    }
}
