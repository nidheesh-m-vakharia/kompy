//! Opt-in measurement (`KOMPY_PERF=1`): logs time from launch to the first
//! viewer frame, and UI frame times every two seconds while the graph canvas
//! pans continuously (so every frame re-lays-out and repaints all nodes).

use std::sync::OnceLock;
use std::time::{Duration, Instant};

static LAUNCH: OnceLock<Instant> = OnceLock::new();

pub fn enabled() -> bool {
    std::env::var_os("KOMPY_PERF").is_some()
}

pub fn mark_launch() {
    LAUNCH.get_or_init(Instant::now);
}

pub fn since_launch() -> Duration {
    LAUNCH.get().map(|t| t.elapsed()).unwrap_or_default()
}

#[derive(Default)]
pub struct Perf {
    first_frame_logged: bool,
    last: Option<Instant>,
    window_start: Option<Instant>,
    intervals: Vec<f32>,
    build_ms: Vec<f32>,
}

impl Perf {
    /// Call at the start of each workspace render; returns the time the
    /// caller should add to `build_ms` once the element tree is built.
    pub fn frame_start(&mut self) -> Instant {
        let now = Instant::now();
        if let Some(last) = self.last {
            self.intervals.push(now.duration_since(last).as_secs_f32() * 1000.0);
        }
        self.last = Some(now);
        let start = *self.window_start.get_or_insert(now);
        if now.duration_since(start) > Duration::from_secs(2) && !self.intervals.is_empty() {
            let mut v = std::mem::take(&mut self.intervals);
            v.sort_by(f32::total_cmp);
            let mut b = std::mem::take(&mut self.build_ms);
            b.sort_by(f32::total_cmp);
            let pct = |v: &[f32], p: f32| v[((v.len() - 1) as f32 * p) as usize];
            eprintln!(
                "[perf] ui frames: {:.1} fps, interval median {:.2} ms p95 {:.2} ms max {:.2} ms; element build median {:.2} ms p95 {:.2} ms",
                v.len() as f32 / now.duration_since(start).as_secs_f32(),
                pct(&v, 0.5),
                pct(&v, 0.95),
                v[v.len() - 1],
                if b.is_empty() { 0.0 } else { pct(&b, 0.5) },
                if b.is_empty() { 0.0 } else { pct(&b, 0.95) },
            );
            self.window_start = Some(now);
        }
        now
    }

    pub fn frame_built(&mut self, start: Instant) {
        self.build_ms.push(start.elapsed().as_secs_f32() * 1000.0);
    }

    pub fn first_viewer_frame(&mut self) {
        if !self.first_frame_logged {
            self.first_frame_logged = true;
            eprintln!("[perf] launch to first viewer frame: {:.0} ms", since_launch().as_secs_f64() * 1000.0);
        }
    }
}
