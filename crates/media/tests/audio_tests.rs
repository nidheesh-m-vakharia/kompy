//! Audio tests on generated signals (ffmpeg lavfi): mix, ducking, checks.

use std::path::Path;
use std::process::Command;

use kompy_core::*;
use kompy_media::audio::{self, Targets};

fn synth(path: &Path, lavfi: &str, secs: f64) {
    let ok = Command::new(kompy_media::video::ffmpeg_bin())
        .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", lavfi, "-t", &secs.to_string(), "-ac", "1", "-ar", "48000"])
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok, "ffmpeg lavfi {lavfi}");
}

fn clip(name: &str, file: &str, role: AudioRole, start: i64) -> AudioClip {
    AudioClip {
        id: String::new(),
        name: name.into(),
        file: file.into(),
        role,
        start,
        marker: None,
        source_in: 0.0,
        source_out: None,
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        muted: false,
    }
}

fn have_ffmpeg() -> bool {
    Command::new(kompy_media::video::ffmpeg_bin()).arg("-version").output().is_ok_and(|o| o.status.success())
}

fn project(clips: Vec<AudioClip>, secs: u32) -> Project {
    let mut p = Project::default();
    p.settings.frame_rate = Rational::new(30, 1);
    p.settings.duration = secs * 30;
    p.audio = clips;
    p
}

#[test]
fn ducking_lowers_music_under_voice_and_recovers() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg not found");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    synth(&d.path().join("music.wav"), "sine=f=220:sample_rate=48000,volume=0.5", 6.0);
    synth(&d.path().join("voice.wav"), "anoisesrc=c=pink:a=0.4:r=48000:seed=7,tremolo=f=4:d=0.6", 2.0);
    let p = project(vec![clip("score", "music.wav", AudioRole::Music, 0), clip("line_01", "voice.wav", AudioRole::Voice, 60)], 6);
    let clips = audio::plan(&p, Some(d.path())).unwrap();
    assert_eq!(clips.len(), 2);
    assert!((clips[1].start - 2.0).abs() < 1e-9);
    let stems = audio::mixdown(&clips, 6.0, &d.path().join("work")).unwrap();
    let music = audio::decode(&stems.music, 1).unwrap();
    let rms = |a: f64, b: f64| {
        let s = &music[(a * 48000.0) as usize..(b * 48000.0) as usize];
        20.0 * ((s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt() as f64).log10()
    };
    let (before, under, after) = (rms(0.5, 1.5), rms(2.5, 3.5), rms(5.2, 5.9));
    eprintln!("music {before:.1} dBFS before voice, {under:.1} under voice (ducked {:.1} dB), {after:.1} after", before - under);
    assert!(before - under > 4.0, "music ducks under the voice");
    assert!((before - after).abs() < 1.5, "music recovers after the voice");

    let report = audio::check_project(&p, Some(d.path()), &d.path().join("check"), &Targets::default()).unwrap();
    let lo = report.loudness.clone().unwrap();
    eprintln!("loudness {:.1} LUFS, LRA {:.1} LU, true peak {:.1} dBTP", lo.integrated_lufs, lo.range_lu, lo.true_peak_dbtp);
    for i in &report.issues {
        eprintln!("issue {:.2}s {} {}: {} -> {}", i.time_s, i.element, i.kind, i.message, i.fix);
    }
    assert!(lo.integrated_lufs < 0.0 && lo.integrated_lufs > -40.0);
    assert!(lo.true_peak_dbtp <= 0.0, "limiter keeps the mix below full scale");
}

#[test]
fn checks_find_clipping_clicks_silence_and_masking() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg not found");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    synth(&d.path().join("hot.wav"), "sine=f=300:sample_rate=48000,volume=16", 1.0);
    synth(&d.path().join("soft.wav"), "anoisesrc=c=pink:a=0.06:r=48000:seed=7", 1.5);
    synth(&d.path().join("loud.wav"), "anoisesrc=c=brown:a=0.9:r=48000:seed=7", 1.5);
    let mut s = vec![0.0f32; 48000];
    s[24000] = 0.9;
    audio::write_wav(&d.path().join("click.wav"), &s, 48000, 1).unwrap();
    let mut music = clip("bed", "loud.wav", AudioRole::Music, 30);
    music.gain_db = 6.0;
    let p = project(
        vec![
            clip("hot_line", "hot.wav", AudioRole::Voice, 0),
            clip("soft_line", "soft.wav", AudioRole::Voice, 30),
            music,
            clip("tick", "click.wav", AudioRole::Sfx, 120),
        ],
        10,
    );
    let report = audio::check_project(&p, Some(d.path()), &d.path().join("check"), &Targets::default()).unwrap();
    for i in &report.issues {
        eprintln!("issue {:.2}s {} {}: {} -> {}", i.time_s, i.element, i.kind, i.message, i.fix);
    }
    let has = |kind: &str, element: &str| report.issues.iter().any(|i| i.kind == kind && i.element == element);
    assert!(has("clipping", "hot_line"), "clipped recording found");
    assert!(has("masked_voice", "soft_line"), "music masking the soft line found");
    assert!(has("silence", "mix"), "silent tail found");
    let click = report.issues.iter().find(|i| i.kind == "click" && i.element == "tick").expect("click in tick found");
    assert!((click.time_s - 4.5).abs() < 0.05, "click at 4.5 s, got {:.3}", click.time_s);
    // The music bed stops dead at 2.5 s: an edit click on its edge.
    assert!(report.issues.iter().any(|i| i.kind == "click" && (i.element == "bed" || i.element == "soft_line") && (i.time_s - 2.5).abs() < 0.05));
}

#[test]
fn clean_voice_hits_target_loudness_and_keeps_original() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg not found");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("raw.wav");
    synth(&src, "anoisesrc=c=pink:a=0.05:r=48000:seed=7,tremolo=f=5:d=0.7", 6.0);
    let out = d.path().join("raw_clean.wav");
    audio::clean_voice(&src, &out, -16.0).unwrap();
    assert!(src.exists(), "original kept");
    let lo = audio::loudness(&out).unwrap();
    eprintln!("cleaned: {:.1} LUFS, true peak {:.1} dBTP", lo.integrated_lufs, lo.true_peak_dbtp);
    assert!((lo.integrated_lufs + 16.0).abs() < 2.0, "near -16 LUFS: {:.1}", lo.integrated_lufs);
    assert!(lo.true_peak_dbtp <= -0.9);
    assert!(audio::clean_voice(&src, &out, 3.0).unwrap_err().to_string().contains("-40 to -5"));
    let cache = d.path().join("cache");
    let a = audio::peaks(&out, 50, Some(&cache)).unwrap();
    let b = audio::peaks(&out, 50, Some(&cache)).unwrap();
    assert_eq!(a, b);
    assert!((a.len() as i64 - 300).abs() <= 1, "{} buckets for 6 s at 50/s", a.len());
}

#[test]
fn script_check_finds_missing_lines() {
    let words: Vec<audio::Word> = "hello there the doc lands on the desk"
        .split(' ')
        .enumerate()
        .map(|(i, w)| audio::Word { start: i as f64 * 0.3, end: i as f64 * 0.3 + 0.25, text: w.into() })
        .collect();
    let missing = audio::missing_lines("Hello there!\nThe doc lands on the desk.\nSam waves goodbye.", &words);
    assert_eq!(missing, vec!["Sam waves goodbye.".to_string()]);
}
