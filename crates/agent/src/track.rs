//! Tracking jobs: a tracker node's points followed through its source on a
//! worker thread, then written back as keyframes in one undo step.
//!
//! The job renders the tracker's source through the host's `RenderFn` (so
//! it tracks exactly what the graph shows), matches each point with
//! `kompy_media::track`, and when it ends (done or cancelled) applies one
//! batch: `track_N` gets a keyframe per tracked frame and `confidence_N` the
//! match score there. Keys outside the tracked frames are kept, so tracking
//! forward and then backward from the same frame builds one track.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use kompy_core::{Actor, Command, Interp, Keyframe, Param, SharedSession, Value, new_id};
use kompy_media::encode::FrameEncoding;
use kompy_media::track::{Luma, PointTracker};
use parking_lot::Mutex;
use serde::Serialize;

use crate::{RenderFn, RenderJob};

/// Most points a tracker node holds (`track_1` .. `track_4`).
pub const MAX_TRACKS: usize = 4;

/// What to track: points of `node` (1-based; empty = every point in use),
/// taken where they are at `from` and followed to `to` (inclusive; earlier
/// than `from` tracks backward).
#[derive(Clone, Debug)]
pub struct TrackRequest {
    pub node: String,
    pub tracks: Vec<usize>,
    pub from: i64,
    pub to: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", tag = "state", content = "error")]
pub enum TrackState {
    Running,
    Done,
    Cancelled,
    Failed(String),
}

/// How one point fared.
#[derive(Clone, Debug, Serialize)]
pub struct TrackReport {
    pub track: usize,
    /// Frames with a keyframe from this job (the start frame included).
    pub frames: usize,
    /// The last frame tracked.
    pub last_frame: i64,
    /// First frame where the match fell below `min_confidence` (occluded,
    /// lost, or off the image); the track stops there.
    pub lost_at: Option<i64>,
    pub mean_confidence: f64,
    pub min_confidence: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TrackInfo {
    pub id: u64,
    /// The tracker node's id.
    pub node: String,
    pub from: i64,
    pub to: i64,
    pub frames_done: u64,
    pub frames_total: u64,
    #[serde(flatten)]
    pub state: TrackState,
    /// Filled when the job ends.
    pub tracks: Vec<TrackReport>,
}

struct Job {
    info: Mutex<TrackInfo>,
    done: AtomicU64,
    cancel: AtomicBool,
}

/// Running and finished tracking jobs.
#[derive(Default)]
pub struct TrackManager {
    jobs: Mutex<BTreeMap<u64, Arc<Job>>>,
}

/// Where one point starts.
struct Start {
    track: usize,
    pos: [f64; 2],
}

/// Settings read from the tracker node when the job starts.
struct Plan {
    node: String,
    source: String,
    starts: Vec<Start>,
    pattern: [f64; 2],
    search: [f64; 2],
    min_confidence: f64,
}

fn plan(session: &SharedSession, req: &TrackRequest) -> Result<Plan, String> {
    let s = session.lock();
    let project = s.project();
    let n = project.find(&req.node).ok_or_else(|| format!("no node with id or name {:?}", req.node))?;
    if n.kind != "tracker" {
        return Err(format!("{} ({}) is a {} node; tracking needs a tracker node (add_node kind \"tracker\")", n.id, n.name, n.kind));
    }
    let source = n
        .inputs
        .get("source")
        .map(|l| l.node.clone())
        .ok_or_else(|| format!("tracker {} ({}) has nothing connected to its source input", n.id, n.name))?;
    let duration = project.settings.duration as i64;
    for f in [req.from, req.to] {
        if !(0..duration).contains(&f) {
            return Err(format!("frame {f} is outside the project (0..{})", duration - 1));
        }
    }
    let num = |name: &str| n.param_at(name, req.from as f64).and_then(|v| v.as_f64());
    let vec2 = |name: &str| n.param_at(name, req.from as f64).and_then(|v| v.as_vec2());
    let in_use = num("tracks").unwrap_or(1.0).clamp(1.0, MAX_TRACKS as f64) as usize;
    let tracks: Vec<usize> = if req.tracks.is_empty() { (1..=in_use).collect() } else { req.tracks.clone() };
    if let Some(bad) = tracks.iter().find(|t| !(1..=in_use).contains(*t)) {
        return Err(format!("track {bad} is not in use: tracker {} has tracks 1..{in_use} (raise its \"tracks\" param to use more)", n.id));
    }
    let starts = tracks.iter().map(|&track| Start { track, pos: vec2(&format!("track_{track}")).unwrap_or([0.0, 0.0]) }).collect();
    Ok(Plan {
        node: n.id.clone(),
        source,
        starts,
        pattern: vec2("pattern").unwrap_or([31.0, 31.0]),
        search: vec2("search").unwrap_or([91.0, 91.0]),
        min_confidence: num("min_confidence").unwrap_or(0.5),
    })
}

/// A point's tracked frames: frame -> (centre-relative position, score).
type Samples = BTreeMap<i64, ([f64; 2], f64)>;

impl TrackManager {
    /// Checks the request and starts tracking on a worker thread. The
    /// keyframes are applied as `actor` when the job ends.
    pub fn start(self: &Arc<Self>, session: SharedSession, render: RenderFn, req: TrackRequest, actor: Actor) -> Result<u64, String> {
        let plan = plan(&session, &req)?;
        let (project, dir) = {
            let s = session.lock();
            (Arc::new(s.project().clone()), s.dir().map(|d| d.to_path_buf()))
        };
        let step: i64 = if req.to >= req.from { 1 } else { -1 };
        let total = (req.to - req.from).unsigned_abs() + 1;
        let job = Arc::new(Job {
            info: Mutex::new(TrackInfo {
                id: 0,
                node: plan.node.clone(),
                from: req.from,
                to: req.to,
                frames_done: 0,
                frames_total: total,
                state: TrackState::Running,
                tracks: vec![],
            }),
            done: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
        });
        let id = {
            let mut jobs = self.jobs.lock();
            let id = jobs.keys().next_back().map_or(1, |k| k + 1);
            job.info.lock().id = id;
            jobs.insert(id, job.clone());
            id
        };
        std::thread::Builder::new()
            .name(format!("kompy-track-{id}"))
            .spawn(move || {
                let frame_image = |frame: i64| -> anyhow::Result<Luma> {
                    let px = render(RenderJob {
                        project: project.clone(),
                        dir: dir.clone(),
                        node: plan.source.clone(),
                        frame,
                        scale: 1.0,
                        encoding: FrameEncoding::SrgbStraight,
                        motion_blur: false,
                    })?;
                    Ok(Luma::from_pixels(&px))
                };
                let outcome = run(&plan, req.from, req.to, step, &job, frame_image);
                let (state, samples) = match outcome {
                    Ok(samples) => (if job.cancel.load(Ordering::Relaxed) { TrackState::Cancelled } else { TrackState::Done }, samples),
                    Err(e) => (TrackState::Failed(format!("{e:#}")), vec![]),
                };
                let state = match (&state, write_back(&session, &plan.node, &samples, actor)) {
                    (TrackState::Failed(_), _) | (_, Ok(())) => state,
                    (_, Err(e)) => TrackState::Failed(e),
                };
                let reports = samples.iter().map(|(t, s, lost)| report(*t, s, *lost, step)).collect();
                let mut info = job.info.lock();
                info.frames_done = job.done.load(Ordering::Relaxed);
                info.state = state;
                info.tracks = reports;
            })
            .expect("spawn track thread");
        Ok(id)
    }

    pub fn info(&self, id: u64) -> Option<TrackInfo> {
        self.jobs.lock().get(&id).map(|j| snapshot(j))
    }

    pub fn list(&self) -> Vec<TrackInfo> {
        self.jobs.lock().values().map(|j| snapshot(j)).collect()
    }

    /// Stops a job; what was tracked so far is still applied.
    pub fn cancel(&self, id: u64) -> bool {
        match self.jobs.lock().get(&id) {
            Some(j) => {
                j.cancel.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    /// Blocks until a job ends (tests, CLI, agent tools that wait).
    pub fn wait(&self, id: u64) -> Option<TrackInfo> {
        loop {
            let info = self.info(id)?;
            if info.state != TrackState::Running {
                return Some(info);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

fn snapshot(j: &Job) -> TrackInfo {
    let mut info = j.info.lock().clone();
    if info.state == TrackState::Running {
        info.frames_done = j.done.load(Ordering::Relaxed);
    }
    info
}

/// Tracks every point from `from` toward `to`. Returns, per point, its
/// samples and the frame where it was lost (if it was).
fn run(
    plan: &Plan,
    from: i64,
    to: i64,
    step: i64,
    job: &Job,
    mut frame_image: impl FnMut(i64) -> anyhow::Result<Luma>,
) -> anyhow::Result<Vec<(usize, Samples, Option<i64>)>> {
    let first = frame_image(from)?;
    let (cx, cy) = (first.width as f64 / 2.0, first.height as f64 / 2.0);
    let mut live: Vec<(usize, Option<PointTracker>, Samples, Option<i64>)> = plan
        .starts
        .iter()
        .map(|s| {
            let at = [s.pos[0] + cx, s.pos[1] + cy];
            let tracker = PointTracker::new(&first, at, plan.pattern, plan.search);
            let lost = tracker.is_none().then_some(from);
            let samples = if tracker.is_some() { Samples::from([(from, (s.pos, 1.0))]) } else { Samples::new() };
            (s.track, tracker, samples, lost)
        })
        .collect();
    job.done.store(1, Ordering::Relaxed);
    let mut frame = from;
    while frame != to && !job.cancel.load(Ordering::Relaxed) && live.iter().any(|t| t.1.is_some()) {
        frame += step;
        let img = frame_image(frame)?;
        for (_, tracker, samples, lost) in &mut live {
            let Some(t) = tracker else { continue };
            match t.step(&img).filter(|m| m.score >= plan.min_confidence) {
                Some(m) => {
                    samples.insert(frame, ([m.pos[0] - cx, m.pos[1] - cy], m.score));
                }
                None => {
                    *tracker = None;
                    *lost = Some(frame);
                }
            }
        }
        job.done.fetch_add(1, Ordering::Relaxed);
    }
    Ok(live.into_iter().map(|(track, _, samples, lost)| (track, samples, lost)).collect())
}

fn report(track: usize, samples: &Samples, lost_at: Option<i64>, step: i64) -> TrackReport {
    let scores: Vec<f64> = samples.values().map(|s| s.1).collect();
    TrackReport {
        track,
        frames: samples.len(),
        last_frame: if step > 0 { samples.keys().next_back() } else { samples.keys().next() }.copied().unwrap_or_default(),
        lost_at,
        mean_confidence: if scores.is_empty() { 0.0 } else { scores.iter().sum::<f64>() / scores.len() as f64 },
        min_confidence: scores.iter().copied().reduce(f64::min).unwrap_or(0.0),
    }
}

/// `existing` keys outside the tracked frames, plus one linear key per
/// tracked frame.
fn merged_keys(existing: Option<&Param>, samples: &Samples, value: impl Fn(&([f64; 2], f64)) -> Value) -> Vec<Keyframe> {
    let mut keys: Vec<Keyframe> = existing.map(|p| p.keys().to_vec()).unwrap_or_default();
    keys.retain(|k| !samples.contains_key(&k.frame));
    keys.extend(samples.iter().map(|(&frame, s)| Keyframe {
        id: new_id("k"),
        frame,
        value: value(s),
        interp: Interp::Linear,
        ease: kompy_core::anim::default_ease(),
        marker: None,
    }));
    keys.sort_by_key(|k| k.frame);
    keys
}

/// Applies the tracked samples to the node as one undo step.
fn write_back(session: &SharedSession, node: &str, samples: &[(usize, Samples, Option<i64>)], actor: Actor) -> Result<(), String> {
    if samples.iter().all(|(_, s, _)| s.is_empty()) {
        return Ok(());
    }
    let mut s = session.lock();
    let n = s.project().nodes.get(node).ok_or_else(|| format!("tracker {node} was deleted while tracking"))?;
    let mut commands = vec![];
    for (track, samples, _) in samples.iter().filter(|(_, s, _)| !s.is_empty()) {
        for (param, value) in [
            (format!("track_{track}"), (|s: &([f64; 2], f64)| Value::Vec2(s.0)) as fn(&([f64; 2], f64)) -> Value),
            (format!("confidence_{track}"), |s| Value::Number(s.1)),
        ] {
            let existing = n.params.get(&param);
            let keys = merged_keys(existing, samples, value);
            let animated = Param::Animated { keys };
            let value = existing.map_or(animated.clone(), |p| p.with_base(animated));
            commands.push(Command::SetParam { node: node.to_string(), param, value });
        }
    }
    s.apply(Command::Batch { commands }, actor).map(|_| ()).map_err(|e| e.to_string())
}
