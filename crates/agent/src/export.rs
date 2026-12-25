//! Export jobs started by the agent (or the app/CLI): validation first, then
//! a worker thread rendering frames through the host's `RenderFn`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use kompy_core::{Node, Project, Value};
use kompy_media::encode::{self, Chroma, Codec, Encoders, ExportJob, ExportSettings, JobState, Problem, ProjectFormat};
use parking_lot::Mutex;
use serde::Serialize;

use crate::{RenderFn, RenderJob};

pub fn project_format(p: &Project) -> ProjectFormat {
    ProjectFormat {
        width: p.settings.width,
        height: p.settings.height,
        frame_rate: p.settings.frame_rate,
        duration: p.settings.duration,
    }
}

fn param_str(n: &Node, name: &str) -> Option<String> {
    n.param_at(name, 0.0).and_then(|v| v.as_str().map(String::from))
}

fn param_num(n: &Node, name: &str) -> Option<f64> {
    n.param_at(name, 0.0).and_then(|v| v.as_f64())
}

/// Reads an `export` node's params into settings. Returns the node to render
/// (the export node itself, which passes its input through) and the settings.
pub fn settings_from_export_node(project: &Project, node: &Node, dir: Option<&Path>) -> Result<ExportSettings, String> {
    if node.kind != "export" {
        return Err(format!("node {} ({}) is a {} node, not an export node", node.id, node.name, node.kind));
    }
    if node.inputs.is_empty() {
        return Err(format!("export node {} ({}) has nothing connected to its source input", node.id, node.name));
    }
    let output = param_str(node, "output").unwrap_or_default();
    if output.is_empty() {
        return Err(format!("export node {} ({}) has no output path", node.id, node.name));
    }
    let output = match dir {
        Some(d) if Path::new(&output).is_relative() => d.join(&output),
        _ => PathBuf::from(&output),
    };
    let codec = Codec::parse(&param_str(node, "codec").unwrap_or_else(|| "h264".into()))?;
    let end = param_num(node, "end").unwrap_or(-1.0) as i64;
    let nonzero = |v: Option<f64>| v.filter(|x| *x > 0.0).map(|x| x as u32);
    let chroma = match param_str(node, "chroma").as_deref() {
        Some("420") => Some(Chroma::C420),
        Some("422") => Some(Chroma::C422),
        Some("444") => Some(Chroma::C444),
        _ => None,
    };
    Ok(ExportSettings {
        output,
        codec,
        start: param_num(node, "start").unwrap_or(0.0) as i64,
        end: if end < 0 { project.settings.duration as i64 } else { end },
        width: nonzero(param_num(node, "width")),
        height: nonzero(param_num(node, "height")),
        frame_rate: None,
        quality: param_num(node, "quality").map(|q| q.clamp(0.0, 100.0) as u8),
        bitrate_kbps: nonzero(param_num(node, "bitrate")),
        bit_depth: param_str(node, "bit_depth").and_then(|s| s.parse().ok()),
        chroma,
        alpha: matches!(node.param_at("alpha", 0.0), Some(Value::Bool(true))),
        hardware: true,
        audio_from: None,
        audio_offset_seconds: 0.0,
    })
}

#[derive(Clone, Serialize)]
pub struct JobInfo {
    pub id: u64,
    pub output: String,
    pub codec: String,
    pub encoder: String,
    pub frames_done: u64,
    pub frames_total: u64,
    pub state: JobState,
}

struct Entry {
    job: ExportJob,
    codec: Codec,
    encoder: String,
}

/// Tracks running and finished export jobs.
#[derive(Default)]
pub struct ExportManager {
    jobs: Mutex<BTreeMap<u64, Entry>>,
    encoders: OnceLock<Encoders>,
}

impl ExportManager {
    pub fn encoders(&self) -> &Encoders {
        self.encoders.get_or_init(Encoders::detect)
    }

    /// Validates and starts an export on a worker thread. `node` is what to
    /// render. On invalid settings nothing starts and every problem is returned.
    pub fn start(
        self: &Arc<Self>,
        project: Arc<Project>,
        dir: Option<PathBuf>,
        node: String,
        settings: ExportSettings,
        render: RenderFn,
    ) -> Result<u64, Vec<Problem>> {
        let format = project_format(&project);
        let settings = with_project_audio(&project, dir.as_deref(), settings)?;
        let (resolved, problems) = encode::validate(&settings, format, self.encoders());
        if !problems.is_empty() {
            return Err(problems);
        }
        let total = encode::frame_plan(&resolved, format.frame_rate).len() as u64;
        let job = ExportJob::new(total, resolved.settings.output.clone());
        let id = {
            let mut jobs = self.jobs.lock();
            let id = jobs.keys().next_back().map_or(1, |k| k + 1);
            jobs.insert(id, Entry { job: job.clone(), codec: settings.codec, encoder: resolved.encoder.clone() });
            id
        };
        std::thread::Builder::new()
            .name(format!("kompy-export-{id}"))
            .spawn(move || {
                let mut frames = |frame: i64, scale: f32, encoding| {
                    render(RenderJob { project: project.clone(), dir: dir.clone(), node: node.clone(), frame, scale, encoding, motion_blur: true })
                };
                if let Err(e) = encode::run(&resolved, format, &mut frames, &job) {
                    log::warn!("export {id} ended: {e:#}");
                }
            })
            .expect("spawn export thread");
        Ok(id)
    }

    pub fn info(&self, id: u64) -> Option<JobInfo> {
        self.jobs.lock().get(&id).map(|e| to_info(id, e))
    }

    pub fn list(&self) -> Vec<JobInfo> {
        self.jobs.lock().iter().map(|(id, e)| to_info(*id, e)).collect()
    }

    pub fn cancel(&self, id: u64) -> bool {
        match self.jobs.lock().get(&id) {
            Some(e) => {
                e.job.cancel();
                true
            }
            None => false,
        }
    }

    /// Blocks until a job leaves the running state (tests, CLI).
    pub fn wait(&self, id: u64) -> Option<JobInfo> {
        loop {
            let info = self.info(id)?;
            if info.state != JobState::Running {
                return Some(info);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

fn to_info(id: u64, e: &Entry) -> JobInfo {
    let (done, total) = e.job.progress();
    JobInfo {
        id,
        output: e.job.output.display().to_string(),
        codec: e.codec.name(),
        encoder: if e.encoder.is_empty() { "built-in".into() } else { e.encoder.clone() },
        frames_done: done,
        frames_total: total,
        state: e.job.state.lock().clone(),
    }
}

/// Video exports carry the project's audio mix (voice, music with ducking,
/// effects) unless the settings already name an audio source. The mix is
/// rendered into `<project>/.cache/audio/export` and offset to the export's
/// first frame.
fn with_project_audio(project: &Project, dir: Option<&Path>, mut s: ExportSettings) -> Result<ExportSettings, Vec<Problem>> {
    if s.audio_from.is_some() || project.audio.iter().all(|c| c.muted) || s.codec.is_still() || s.codec == Codec::Gif {
        return Ok(s);
    }
    let work = dir.map(|d| d.join(kompy_core::file::CACHE_DIR)).unwrap_or_else(std::env::temp_dir).join("audio").join("export");
    match kompy_media::audio::mix_project(project, dir, &work) {
        Ok(Some(stems)) => {
            s.audio_offset_seconds = project.settings.seconds(s.start as f64).max(0.0);
            s.audio_from = Some(stems.mix);
            Ok(s)
        }
        Ok(None) => Ok(s),
        Err(e) => Err(vec![Problem {
            message: format!("the audio mix failed: {e:#}."),
            fix: "fix or mute the clip named in the error (list_audio, set_audio).".into(),
        }]),
    }
}
