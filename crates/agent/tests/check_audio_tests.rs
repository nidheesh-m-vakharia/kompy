//! The main `check` report includes the audio section.

use std::process::Command;
use std::sync::Arc;

use kompy_agent::check::{CheckOptions, run};
use kompy_core::{AudioClip, AudioRole, Project, Settings};
use kompy_render::{Gpu, Renderer};

#[test]
fn check_report_includes_audio_issues() {
    let ffmpeg = kompy_media::video::ffmpeg_bin();
    if !Command::new(&ffmpeg).arg("-version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("skipped: ffmpeg not found");
        return;
    }
    let Ok(gpu) = Gpu::headless() else {
        eprintln!("skipped: no GPU");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    // A voice take recorded far too hot: lavfi sine is 1/8 amplitude, so x10 clips.
    let ok = Command::new(&ffmpeg)
        .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=f=330:sample_rate=48000,volume=10", "-t", "2", "-ac", "1"])
        .arg(dir.path().join("hot.wav"))
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok);

    let renderer = Renderer::new(gpu.clone()).unwrap();
    let mut project = Project { settings: Settings { width: 64, height: 36, duration: 60, ..Default::default() }, ..Default::default() };
    let catalog = renderer.catalog().clone();
    let mut s = kompy_core::Session::with_project(catalog, project.clone(), Some(dir.path().to_path_buf()));
    s.apply(
        kompy_core::Command::AddNode {
            kind: "solid".into(),
            id: Some("bg".into()),
            name: None,
            position: None,
            params: Default::default(),
            inputs: Default::default(),
        },
        kompy_core::Actor::User,
    )
    .unwrap();
    project = s.project().clone();
    project.audio.push(AudioClip {
        id: "a_hot".into(),
        name: "line_01".into(),
        file: "hot.wav".into(),
        role: AudioRole::Voice,
        start: 0,
        marker: None,
        source_in: 0.0,
        source_out: None,
        gain_db: 0.0,
        fade_in: 0.01,
        fade_out: 0.01,
        muted: false,
    });

    let render = kompy_agent::gpu_render_fn(gpu).unwrap();
    let report = run(&render, Arc::new(project), Some(dir.path().to_path_buf()), "bg", CheckOptions::default()).unwrap();
    assert!(report.sections.contains_key("audio"), "audio section present");
    let clip = report.issues.iter().find(|i| i.kind == "audio_clipping").unwrap_or_else(|| panic!("no clipping issue in {:#?}", report.issues));
    assert_eq!(clip.element, "line_01");
    assert!(!clip.fix.is_empty());
}
