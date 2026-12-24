//! Headless Kompy: render frames from a project folder.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use kompy_core::{Actor, Command, Param, Session, Settings, Value};
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};

const USAGE: &str = "usage:
  kompy render <project-dir> --node <id|name> [--frame N] [--scale S] -o <out.png>
  kompy demo <project-dir> --image <file>   (writes a sample image -> blur -> merge project)";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("render") => render(&args[1..]),
        Some("demo") => demo(&args[1..]),
        _ => bail!("{USAGE}"),
    }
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
