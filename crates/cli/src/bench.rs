//! `kompy bench`: measures the performance targets on this machine.
//!
//! Graph (10 nodes, 1080p): plate image -> exposure -> blur -> transform;
//! text -> glow -> drop shadow; merge -> hue/sat -> noise (animated) -> viewer.

use std::time::{Duration, Instant};

use anyhow::Result;
use kompy_core::{Actor, Command, Param, Session, Settings, Value};
use kompy_render::{Gpu, RenderRequest, Renderer};

fn add(kind: &str, id: &str, params: Vec<(&str, Value)>, inputs: Vec<(&str, &str)>) -> Command {
    Command::AddNode {
        kind: kind.into(),
        id: Some(id.into()),
        name: None,
        position: None,
        params: params.into_iter().map(|(k, v)| (k.into(), Param::Static(v))).collect(),
        inputs: inputs.into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
    }
}

/// Waits until all submitted GPU work has finished.
fn gpu_wait(gpu: &Gpu) {
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
}

fn stats(mut v: Vec<Duration>) -> (f64, f64, f64) {
    v.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    (ms(v[v.len() / 2]), ms(v[v.len() * 9 / 10]), ms(*v.last().unwrap()))
}

pub fn run() -> Result<()> {
    let t0 = Instant::now();
    let gpu = Gpu::headless()?;
    let mut renderer = Renderer::new(gpu.clone())?;
    let setup = t0.elapsed();
    let dir = std::env::temp_dir().join("kompy-bench");
    std::fs::create_dir_all(&dir)?;
    let plate = dir.join("plate.png");
    if !plate.exists() {
        let mut img = image::RgbaImage::new(1920, 1080);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x ^ y) % 256) as u8, 255]);
        }
        img.save(&plate)?;
    }
    let mut s = Session::new(renderer.catalog().clone());
    s.apply(
        Command::Batch {
            commands: vec![
                Command::SetSettings { settings: Settings { width: 1920, height: 1080, ..Default::default() } },
                add("image", "plate", vec![("file", Value::String(plate.to_string_lossy().into()))], vec![]),
                add("exposure", "expo", vec![("exposure", Value::Number(0.3))], vec![("source", "plate")]),
                add("blur", "blur", vec![("radius", Value::Number(12.0))], vec![("source", "expo")]),
                add("transform", "xf", vec![("rotate", Value::Number(3.0))], vec![("source", "blur")]),
                add("text", "title", vec![("text", Value::String("KOMPY BENCH".into())), ("font_size", Value::Number(180.0))], vec![]),
                add("glow", "glow", vec![], vec![("source", "title")]),
                add("drop_shadow", "shadow", vec![], vec![("source", "glow")]),
                add("merge", "comp", vec![], vec![("background", "xf"), ("foreground", "shadow")]),
                add("hue_saturation", "grade", vec![("saturation", Value::Number(1.2))], vec![("source", "comp")]),
                add("noise", "grain", vec![("amount", Value::Number(0.04))], vec![("source", "grade")]),
            ],
        },
        Actor::User,
    )?;
    fn req(s: &Session, frame: i64) -> RenderRequest<'_> {
        RenderRequest { project: s.project(), dir: None, node: "grain", frame, scale: 1.0 }
    }

    // Cold: first render (pipeline compile, image decode, upload), split into
    // the image branch and the text branch to see where time goes.
    let t = Instant::now();
    renderer.render(&RenderRequest { node: "xf", ..req(&s, 0) })?;
    gpu_wait(&gpu);
    let cold_image = t.elapsed();
    let t = Instant::now();
    renderer.render(&RenderRequest { node: "title", ..req(&s, 0) })?;
    gpu_wait(&gpu);
    let cold_text = t.elapsed();
    let t = Instant::now();
    renderer.render(&req(&s, 0))?;
    gpu_wait(&gpu);
    let cold = cold_image + cold_text + t.elapsed();

    // Param change mid-graph -> updated 1080p frame (GPU work complete).
    let mut change = Vec::new();
    for i in 0..60 {
        s.apply(
            Command::SetParam { node: "blur".into(), param: "radius".into(), value: Param::Static(Value::Number(8.0 + (i % 20) as f64)) },
            Actor::User,
        )?;
        let t = Instant::now();
        renderer.render(&req(&s, 0))?;
        gpu_wait(&gpu);
        change.push(t.elapsed());
    }
    let rerendered = renderer.stats.nodes_rendered;

    // Interactive (half resolution while dragging).
    let mut half = Vec::new();
    for i in 0..60 {
        s.apply(
            Command::SetParam { node: "blur".into(), param: "radius".into(), value: Param::Static(Value::Number(8.0 + (i % 20) as f64 + 0.5)) },
            Actor::User,
        )?;
        let t = Instant::now();
        renderer.render(&RenderRequest { scale: 0.5, ..req(&s, 0) })?;
        gpu_wait(&gpu);
        half.push(t.elapsed());
    }

    // Playback: rotation animates mid-graph, so transform, merge, grade and
    // grain re-render every frame (plate, exposure, blur and text are cached).
    for (frame, v) in [(0, 0.0), (149, 30.0)] {
        s.apply(
            Command::SetKeyframe { node: "xf".into(), param: "rotate".into(), frame, value: Value::Number(v), interp: None, ease: None },
            Actor::User,
        )?;
    }
    let t = Instant::now();
    let mut per = Vec::new();
    for f in 0..150 {
        let tf = Instant::now();
        renderer.render(&req(&s, f))?;
        gpu_wait(&gpu);
        per.push(tf.elapsed());
    }
    let play = t.elapsed();

    // Video playback: 1080p30 H.264 decoded through ffmpeg, through a grade
    // and the text comp, every frame new.
    let clip = dir.join("clip.mp4");
    if !clip.exists() {
        let ok = std::process::Command::new(kompy_media::video::ffmpeg_bin())
            .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30", "-t", "5"])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            println!("video playback: skipped (ffmpeg could not make a test clip)");
        }
    }
    let video_fps = if clip.exists() {
        s.apply(
            Command::Batch {
                commands: vec![
                    add("video", "clip", vec![("file", Value::String(clip.to_string_lossy().into()))], vec![]),
                    Command::Connect { from: "clip".into(), to: "expo".into(), port: "source".into() },
                ],
            },
            Actor::User,
        )?;
        renderer.render(&req(&s, 0))?;
        gpu_wait(&gpu);
        let t = Instant::now();
        for f in 0..150 {
            renderer.render(&req(&s, f))?;
            gpu_wait(&gpu);
        }
        Some(150.0 / t.elapsed().as_secs_f64())
    } else {
        None
    };

    // Keep the project (with the video) for measuring the app during playback.
    let saved = dir.join("bench.kompy");
    s.save(Some(&saved))?;

    let (c50, c90, cmax) = stats(change);
    let (h50, h90, _) = stats(half);
    let (p50, p90, _) = stats(per);
    println!("setup (device + catalog + pipelines lazily): {:.1} ms", setup.as_secs_f64() * 1000.0);
    println!(
        "cold first frame (10 nodes, 1080p): {:.1} ms (image branch {:.1} ms, text branch {:.1} ms)",
        cold.as_secs_f64() * 1000.0,
        cold_image.as_secs_f64() * 1000.0,
        cold_text.as_secs_f64() * 1000.0
    );
    println!("param change -> 1080p frame: median {c50:.2} ms, p90 {c90:.2} ms, max {cmax:.2} ms ({rerendered} nodes re-rendered)");
    println!("param change -> half-res preview: median {h50:.2} ms, p90 {h90:.2} ms");
    println!(
        "playback 1080p (animated rotation: 4 of 10 nodes re-render per frame): {:.1} fps ({p50:.2} ms median, {p90:.2} ms p90)",
        150.0 / play.as_secs_f64()
    );
    println!("project saved to {} (open it with KOMPY_PERF=play kompy-app)", saved.display());
    if let Some(fps) = video_fps {
        println!("playback 1080p30 H.264 video through the full graph (all 10 nodes per frame): {fps:.1} fps");
    }
    Ok(())
}

