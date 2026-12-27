//! Viewer proxies for heavy footage: built in the background, used only by
//! a renderer that asks for them and only when they have enough pixels,
//! never by exports, and rebuilt when the source changes.

use std::path::{Path, PathBuf};
use std::process::Command as Proc;
use std::time::Instant;

use kompy_core::*;
use kompy_media::proxy::{self, ProxyState};
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};

/// 3 s of 4K long-GOP H.264 at 24 fps (72 frames, a keyframe every 2 s).
fn uhd_clip(dir: &Path, name: &str, pattern: &str) -> PathBuf {
    let path = dir.join(name);
    let ok = Proc::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &format!("{pattern}=size=3840x2160:rate=24:duration=3")])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-g", "48", "-pix_fmt", "yuv420p"])
        .arg(&path)
        .status()
        .expect("ffmpeg must be installed");
    assert!(ok.success());
    path
}

struct T {
    s: Session,
    gpu: Gpu,
}

fn project(dir: &Path, clip: &Path) -> T {
    let gpu = Gpu::headless().expect("GPU");
    let catalog = Renderer::new(gpu.clone()).unwrap().catalog().clone();
    let mut s = Session::with_project(catalog, Default::default(), Some(dir.to_path_buf()));
    let settings = Settings { width: 3840, height: 2160, frame_rate: Rational::new(24, 1), duration: 72, ..Default::default() };
    s.apply(Command::SetSettings { settings }, Actor::User).unwrap();
    let params = [("file".to_string(), Param::Static(Value::String(clip.to_string_lossy().into())))].into();
    s.apply(Command::AddNode { kind: "video".into(), id: Some("v".into()), name: None, position: None, params, inputs: Default::default() }, Actor::User).unwrap();
    T { s, gpu }
}

impl T {
    fn render(&self, r: &mut Renderer, frame: i64, scale: f32) -> kompy_media::Pixels {
        let dir = self.s.dir().map(Path::to_path_buf);
        let out = r.render(&RenderRequest { project: self.s.project(), dir: dir.as_deref(), node: "v", frame, scale }).unwrap();
        Readback::new(&self.gpu).read(&self.gpu, &out.tex, Encoding::SrgbStraight).unwrap()
    }
}

fn viewer(gpu: &Gpu) -> Renderer {
    let mut r = Renderer::new(gpu.clone()).unwrap();
    r.set_use_proxies(true);
    r
}

#[test]
fn viewer_scrubs_4k_backward_through_the_proxy() {
    if Gpu::headless().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let clip = uhd_clip(dir.path(), "uhd.mp4", "testsrc2");
    let t = project(dir.path(), &clip);
    let mut r = viewer(&t.gpu);
    // The first viewer render starts the build and reads the original meanwhile.
    t.render(&mut r, 0, 0.25);
    assert_eq!(r.stats.proxy_frames, 0);
    let ready = proxy::wait(dir.path(), &clip);
    assert!(matches!(ready, ProxyState::Ready { frames: 72, width: 1280, height: 720 }), "{ready:?}");

    // Preview scale (960x540 shown): the 1280 px proxy has enough pixels.
    let via_proxy = t.render(&mut r, 40, 0.25);
    assert_eq!(r.stats.proxy_frames, 1, "the viewer reads the proxy at preview scale");
    // And it looks like the original: same place, same code values.
    let original = t.render(&mut Renderer::new(t.gpu.clone()).unwrap(), 40, 0.25);
    let diff = via_proxy.data.iter().zip(&original.data).map(|(a, b)| (a - b).abs()).sum::<f32>() / via_proxy.data.len() as f32;
    assert!(diff < 0.03, "proxy and original differ by {diff} on average");

    // Full resolution needs the original.
    t.render(&mut r, 40, 1.0);
    assert_eq!(r.stats.proxy_frames, 0, "3840 px shown: the original");

    // Backward scrub at preview scale, frame by frame.
    let start = Instant::now();
    for f in (0..72).rev() {
        let dir = t.s.dir().map(Path::to_path_buf);
        r.render(&RenderRequest { project: t.s.project(), dir: dir.as_deref(), node: "v", frame: f, scale: 0.25 }).unwrap();
    }
    t.render(&mut r, 0, 0.25); // waits for the GPU
    let fps = 73.0 / start.elapsed().as_secs_f64();
    assert!(fps >= 24.0, "backward scrub ran at {fps:.1} fps");
    eprintln!("4K long-GOP backward scrub through the proxy: {fps:.0} fps");
}

#[test]
fn exports_never_read_proxies() {
    if Gpu::headless().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let clip = uhd_clip(dir.path(), "uhd.mp4", "testsrc2");
    let t = project(dir.path(), &clip);
    let mut export = Renderer::new(t.gpu.clone()).unwrap();
    let before = t.render(&mut export, 30, 0.25);
    // Build the proxy, then render again: byte-identical, no proxy frames.
    proxy::ensure(dir.path(), &clip, &kompy_media::video::probe(&clip).unwrap());
    assert!(matches!(proxy::wait(dir.path(), &clip), ProxyState::Ready { .. }));
    let after = t.render(&mut Renderer::new(t.gpu.clone()).unwrap(), 30, 0.25);
    assert_eq!(export.stats.proxy_frames, 0);
    assert_eq!(before.data, after.data, "the same pixels with or without a proxy");
}

#[test]
fn proxies_rebuild_when_the_source_changes() {
    let dir = tempfile::tempdir().unwrap();
    let clip = uhd_clip(dir.path(), "uhd.mp4", "testsrc2");
    let info = kompy_media::video::probe(&clip).unwrap();
    assert!(proxy::wants_proxy(&info));
    assert!(proxy::ensure(dir.path(), &clip, &info).is_none(), "builds in the background");
    let ProxyState::Ready { .. } = proxy::wait(dir.path(), &clip) else { panic!("no proxy") };
    let first = proxy::ensure(dir.path(), &clip, &info).unwrap();
    assert!(first.dir.starts_with(dir.path().join(".cache/proxies")));

    // Replace the source: a new version builds, and the old one goes.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let other = uhd_clip(dir.path(), "other.mp4", "testsrc");
    std::fs::rename(&other, &clip).unwrap();
    assert_eq!(proxy::state(dir.path(), &clip), ProxyState::None, "the old proxy no longer matches");
    let info = kompy_media::video::probe(&clip).unwrap();
    proxy::ensure(dir.path(), &clip, &info);
    let ProxyState::Ready { .. } = proxy::wait(dir.path(), &clip) else { panic!("no rebuilt proxy") };
    let second = proxy::ensure(dir.path(), &clip, &info).unwrap();
    assert_ne!(first.dir, second.dir);
    assert!(!first.dir.exists(), "the stale proxy was removed");

    // 1080p and smaller footage needs none.
    let small = kompy_media::video::VideoInfo { width: 1920, height: 1080, ..info };
    assert!(!proxy::wants_proxy(&small));
}
