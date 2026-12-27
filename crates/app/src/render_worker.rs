//! Renders on a background thread so the UI thread never waits on the GPU.
//! The UI sends the latest request; stale queued requests are skipped.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use kompy_core::Project;
use kompy_render::{DisplayTransform, Gpu, RenderRequest, Renderer, ViewerTarget};

pub struct Request {
    pub project: Arc<Project>,
    pub dir: Option<PathBuf>,
    pub node: String,
    pub frame: i64,
    pub scale: f32,
}

pub struct Frame {
    pub texture: Arc<wgpu::Texture>,
    pub width: u32,
    pub height: u32,
    pub render_ms: f32,
    pub nodes_rendered: usize,
    /// Some video came from its proxy (see kompy_media::proxy).
    pub proxy: bool,
}

pub enum Response {
    Frame(Frame),
    Error { message: String },
}

pub struct RenderWorker {
    tx: crossbeam_channel::Sender<Request>,
}

impl RenderWorker {
    /// Starts the worker on the window's shared device. Returns the worker and
    /// the stream of responses for the UI to await.
    pub fn start(gpu: Gpu) -> anyhow::Result<(Self, UnboundedReceiver<Response>)> {
        let mut renderer = Renderer::new(gpu.clone())?;
        // The viewer scrubs heavy footage through proxies; exports and
        // agents use their own renderers, which always read originals.
        renderer.set_use_proxies(true);
        let (tx, rx) = crossbeam_channel::unbounded::<Request>();
        let (out_tx, out_rx) = unbounded();
        std::thread::Builder::new()
            .name("kompy-render".into())
            .spawn(move || run(gpu, renderer, rx, out_tx))?;
        Ok((Self { tx }, out_rx))
    }

    pub fn send(&self, req: Request) {
        let _ = self.tx.send(req);
    }
}

fn run(gpu: Gpu, mut renderer: Renderer, rx: crossbeam_channel::Receiver<Request>, out: UnboundedSender<Response>) {
    let display = DisplayTransform::new(&gpu);
    // A small ring of display textures: the UI may still be sampling the
    // previous one while the next is written.
    let mut ring: Vec<ViewerTarget> = Vec::new();
    let mut next = 0usize;
    while let Ok(mut req) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            req = newer;
        }
        let t = Instant::now();
        let result = renderer.render(&RenderRequest {
            project: &req.project,
            dir: req.dir.as_deref(),
            node: &req.node,
            frame: req.frame,
            scale: req.scale,
        });
        let response = match result {
            Ok(r) => {
                let (w, h) = (r.tex.width, r.tex.height);
                ring.retain(|t| t.width == w && t.height == h);
                while ring.len() < 3 {
                    ring.push(ViewerTarget::new(&gpu, w, h));
                }
                next = (next + 1) % ring.len();
                let target = &ring[next];
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                display.encode(&gpu, &mut encoder, &r.tex.view, &target.view);
                gpu.queue.submit([encoder.finish()]);
                Response::Frame(Frame {
                    texture: target.texture.clone(),
                    width: w,
                    height: h,
                    render_ms: t.elapsed().as_secs_f32() * 1000.0,
                    nodes_rendered: renderer.stats.nodes_rendered,
                    proxy: renderer.stats.proxy_frames > 0,
                })
            }
            Err(e) => Response::Error { message: format!("{e:#}") },
        };
        if out.unbounded_send(response).is_err() {
            break;
        }
    }
}
