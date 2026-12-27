//! Headless Kompy: render frames, export, and the MCP agent bridge.

mod bench;
mod look;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use kompy_agent::ExportManager;
use kompy_core::{Actor, Command, Param, Session, Settings, Value};
use kompy_media::encode::{Chroma, Codec, ExportSettings, JobState};
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};

const USAGE: &str = "usage:
  kompy render <project-dir> --node <id|name> [--frame N] [--scale S] -o <out.png>
  kompy export <project-dir> (--export-node <id|name> | [--node <id|name>] --out <file> [--codec C])
               [--start N] [--end N] [--quality Q] [--bitrate KBPS] [--bit-depth B] [--chroma 420|422|444]
               [--alpha] [--width W] [--height H] [--no-hardware]
  kompy encoders                          (export codecs and the encoder each would use)
  kompy mcp [--project <dir>]             (stdio bridge to the running Kompy app's agent socket)
  kompy mcp --headless <project-dir>      (MCP server over stdio without the app; creates the project if missing)
  kompy demo <project-dir> --image <file> (writes a sample image -> blur -> merge project)
  kompy bench                             (measures render latency and playback on this machine)
  kompy contact-sheet <project-dir> [--node N] [--start T] [--end T] [--step F] [--columns C] [--thumb-width W] -o <sheet.png>
  kompy check <project-dir> [--node N] [--start T] [--end T] [--json]
  kompy analyze-reference <video> [--cut-threshold 0.4]
  (times: 42 = frame, 1.5s = seconds, 3:2 = bar:beat, @name = marker)";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // A project's effects/ folder holds node kinds of its own: load them
    // before any catalog is built.
    let project = match args.first().map(String::as_str) {
        Some("render" | "export" | "contact-sheet" | "check") => args.get(1).cloned(),
        Some("mcp") => flag(&args, "--headless").or_else(|| flag(&args, "--project")).map(String::from),
        _ => None,
    };
    if let Some(dir) = project.filter(|d| !d.starts_with("--")) {
        kompy_render::fx::registry().set_project_dir(Some(std::path::Path::new(&dir)));
    }
    match args.first().map(String::as_str) {
        Some("render") => render(&args[1..]),
        Some("export") => export(&args[1..]),
        Some("encoders") => encoders(),
        Some("mcp") => mcp(&args[1..]),
        Some("demo") => demo(&args[1..]),
        Some("bench") => bench::run(),
        Some("contact-sheet") => look::contact_sheet(&args[1..]),
        Some("check") => look::check(&args[1..]),
        Some("analyze-reference") => look::analyze_reference(&args[1..]),
        _ => bail!("{USAGE}"),
    }
}

/// A `RenderFn` over a headless GPU device, for headless MCP and export.
fn encoders() -> Result<()> {
    let enc = kompy_media::encode::Encoders::detect();
    println!("ffmpeg: {}", enc.ffmpeg.as_deref().unwrap_or("not found"));
    for (codec, e) in enc.summary() {
        println!("{:<14} {}", codec.name(), e.unwrap_or_else(|| "unavailable".into()));
    }
    Ok(())
}

fn mcp(args: &[String]) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    if args.iter().any(|a| a == "--headless") {
        let dir = PathBuf::from(flag(args, "--headless").context("--headless needs a project folder")?);
        let gpu = Gpu::headless()?;
        let renderer = Renderer::new(gpu.clone())?;
        let catalog = renderer.catalog().clone();
        let session = if dir.join(kompy_core::file::PROJECT_FILE).exists() {
            Session::open(catalog, &dir)?
        } else {
            std::fs::create_dir_all(&dir)?;
            let mut s = Session::with_project(catalog, Default::default(), Some(dir.clone()));
            s.save(None)?;
            s
        }
        .into_shared();
        drop(renderer);
        let render = kompy_agent::gpu_render_fn(gpu)?;
        let autosave = session.clone();
        let served = rt.block_on(async {
            // Autosave while the agent works; the agent can also call save_project.
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    let _ = autosave.lock().autosave();
                }
            });
            kompy_agent::serve(session.clone(), render, tokio::io::join(tokio::io::stdin(), tokio::io::stdout())).await
        });
        // No person is there to be asked: when the agent disconnects, keep its edits.
        let mut s = session.lock();
        if s.is_dirty() {
            let saved = s.save(None)?;
            eprintln!("kompy: saved unsaved edits to {}", saved.display());
        }
        return served;
    }
    let project = flag(args, "--project").map(PathBuf::from);
    let socket = kompy_agent::find_socket(project.as_deref())?;
    rt.block_on(kompy_agent::bridge_stdio(&socket))
}

fn export(args: &[String]) -> Result<()> {
    let dir = PathBuf::from(args.first().context(USAGE)?);
    let gpu = Gpu::headless()?;
    let renderer = Renderer::new(gpu.clone())?;
    let session = Session::open(renderer.catalog().clone(), &dir)?;
    let project = Arc::new(session.project().clone());
    let (node, mut s) = match flag(args, "--export-node") {
        Some(id) => {
            let n = project.find(id).with_context(|| format!("no node {id:?}"))?;
            let s = kompy_agent::settings_from_export_node(&project, n, Some(&dir)).map_err(anyhow::Error::msg)?;
            (n.id.clone(), s)
        }
        None => {
            let node = match flag(args, "--node") {
                Some(n) => project.find(n).with_context(|| format!("no node {n:?}"))?.id.clone(),
                None => project.default_output().context("project is empty")?.id.clone(),
            };
            let out = flag(args, "--out").context("missing --out <file> (or use --export-node)")?;
            let s = ExportSettings {
                output: out.into(),
                codec: Codec::H264,
                start: 0,
                end: project.settings.duration as i64,
                width: None,
                height: None,
                frame_rate: None,
                quality: None,
                bitrate_kbps: None,
                bit_depth: None,
                chroma: None,
                alpha: false,
                hardware: true,
                audio_from: None,
                audio_offset_seconds: 0.0,
            };
            (node, s)
        }
    };
    if let Some(c) = flag(args, "--codec") {
        s.codec = Codec::parse(c).map_err(anyhow::Error::msg)?;
    }
    if let Some(o) = flag(args, "--out") {
        s.output = o.into();
    }
    let num = |name: &str| -> Result<Option<i64>> {
        flag(args, name).map(|v| v.parse::<i64>().with_context(|| format!("{name} must be an integer"))).transpose()
    };
    if let Some(v) = num("--start")? {
        s.start = v;
    }
    if let Some(v) = num("--end")? {
        s.end = v;
    }
    s.quality = num("--quality")?.map(|v| v as u8).or(s.quality);
    s.bitrate_kbps = num("--bitrate")?.map(|v| v as u32).or(s.bitrate_kbps);
    s.bit_depth = num("--bit-depth")?.map(|v| v as u8).or(s.bit_depth);
    s.width = num("--width")?.map(|v| v as u32).or(s.width);
    s.height = num("--height")?.map(|v| v as u32).or(s.height);
    if let Some(c) = flag(args, "--chroma") {
        s.chroma = Some(match c {
            "420" => Chroma::C420,
            "422" => Chroma::C422,
            "444" => Chroma::C444,
            o => bail!("--chroma {o:?} is invalid; use 420, 422 or 444"),
        });
    }
    if args.iter().any(|a| a == "--alpha") {
        s.alpha = true;
    }
    if args.iter().any(|a| a == "--no-hardware") {
        s.hardware = false;
    }
    drop(renderer);
        let render = kompy_agent::gpu_render_fn(gpu)?;
    let exports = Arc::new(ExportManager::default());
    let t = std::time::Instant::now();
    let id = match exports.start(project, Some(dir.clone()), node, s, render) {
        Ok(id) => id,
        Err(problems) => {
            for p in &problems {
                eprintln!("- {} Fix: {}", p.message, p.fix);
            }
            bail!("export settings are invalid; nothing was written");
        }
    };
    let info = exports.wait(id).context("export job vanished")?;
    eprintln!("{:?}: {} frames via {} in {:?} -> {}", info.state, info.frames_done, info.encoder, t.elapsed(), info.output);
    if info.state != JobState::Done {
        bail!("export did not finish");
    }
    Ok(())
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn render(args: &[String]) -> Result<()> {
    let dir = PathBuf::from(args.first().context(USAGE)?);
    let node = flag(args, "--node").context("missing --node")?;
    let out = PathBuf::from(flag(args, "-o").context("missing -o")?);
    let frame: i64 = flag(args, "--frame").unwrap_or("0").parse().context("--frame must be an integer")?;
    let scale: f32 = flag(args, "--scale").unwrap_or("1").parse().context("--scale must be a number")?;
    let gpu = Gpu::headless()?;
    let mut renderer = Renderer::new(gpu.clone())?;
    let session = Session::open(renderer.catalog().clone(), &dir)?;
    let t = std::time::Instant::now();
    let r = renderer.render(&RenderRequest { project: session.project(), dir: Some(&dir), node, frame, scale })?;
    let pixels = Readback::new(&gpu).read(&gpu, &r.tex, Encoding::SrgbStraight)?;
    pixels.save_png(&out)?;
    eprintln!("rendered {node} frame {frame} ({}x{}) in {:?} -> {}", pixels.width, pixels.height, t.elapsed(), out.display());
    Ok(())
}

fn demo(args: &[String]) -> Result<()> {
    let dir = PathBuf::from(args.first().context(USAGE)?);
    let image = flag(args, "--image").context("missing --image")?;
    std::fs::create_dir_all(dir.join("media"))?;
    let name = std::path::Path::new(image).file_name().context("bad --image")?;
    std::fs::copy(image, dir.join("media").join(name))?;
    let gpu = Gpu::headless()?;
    let renderer = Renderer::new(gpu)?;
    let mut s = Session::new(renderer.catalog().clone());
    let add = |kind: &str, id: &str, pos: [f32; 2], params: Vec<(&str, Value)>, inputs: Vec<(&str, &str)>| Command::AddNode {
        kind: kind.into(),
        id: Some(id.into()),
        name: None,
        position: Some(pos),
        params: params.into_iter().map(|(k, v)| (k.into(), Param::Static(v))).collect(),
        inputs: inputs.into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
    };
    s.apply(
        Command::Batch {
            commands: vec![
                Command::SetSettings { settings: Settings::default() },
                add("image", "plate", [0.0, 0.0], vec![("file", Value::String(format!("media/{}", name.to_string_lossy())))], vec![]),
                add("blur", "soften", [0.0, 140.0], vec![("radius", Value::Number(24.0))], vec![("source", "plate")]),
                add("solid", "tint", [220.0, 0.0], vec![("color", Value::Vec4([1.0, 0.35, 0.05, 0.45]))], vec![]),
                add("merge", "comp", [110.0, 280.0], vec![("mode", Value::String("screen".into()))], vec![("background", "soften"), ("foreground", "tint")]),
            ],
        },
        Actor::User,
    )?;
    s.save(Some(&dir))?;
    eprintln!("wrote {}/project.json", dir.display());
    Ok(())
}
