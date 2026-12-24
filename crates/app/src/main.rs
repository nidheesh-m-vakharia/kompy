//! Kompy desktop app.

use std::any::Any;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    App, Bounds, Context, ObjectFit, QuitMode, SharedString, SurfaceSource, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size, surface,
};
use kompy_core::Session;
use kompy_render::{DisplayTransform, Gpu, RenderRequest, Renderer, ViewerTarget};

/// Project folder from the command line; until the canvas exists (M3) the
/// viewer shows its last node by name or the `--node` argument.
fn args() -> (Option<std::path::PathBuf>, Option<String>) {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let node = a.iter().position(|x| x == "--node").and_then(|i| a.get(i + 1)).cloned();
    (a.first().filter(|x| !x.starts_with("--")).map(Into::into), node)
}

/// GPU state created lazily from the window's own device.
struct ViewerGpu {
    gpu: Gpu,
    renderer: Renderer,
    session: Session,
    node: String,
    display: DisplayTransform,
    target: ViewerTarget,
}

struct Viewer {
    gpu: Option<ViewerGpu>,
    start: Instant,
    last_frame: Instant,
    frame_ms: f32,
    error: Option<SharedString>,
}

impl Viewer {
    fn ensure_gpu(&mut self, window: &Window) -> Option<&mut ViewerGpu> {
        if self.gpu.is_none() {
            let Some(ctx) = window.gpu_context() else {
                self.error = Some("window has no wgpu context (is the macos-wgpu renderer enabled?)".into());
                return None;
            };
            let Ok(ctx) = ctx.downcast::<(Arc<wgpu::Device>, Arc<wgpu::Queue>)>() else {
                self.error = Some("window GPU context is not a wgpu device".into());
                return None;
            };
            let (device, queue) = *ctx;
            let gpu = Gpu::new(device, queue);
            let renderer = match Renderer::new(gpu.clone()) {
                Ok(r) => r,
                Err(e) => {
                    self.error = Some(format!("{e:#}").into());
                    return None;
                }
            };
            let (dir, node) = args();
            let session = match dir {
                Some(d) => match Session::open(renderer.catalog().clone(), &d) {
                    Ok(s) => s,
                    Err(e) => {
                        self.error = Some(e.to_string().into());
                        return None;
                    }
                },
                None => {
                    self.error = Some("usage: kompy-app <project-dir> [--node <id|name>]".into());
                    return None;
                }
            };
            let Some(node) = node.or_else(|| session.project().nodes.values().last().map(|n| n.id.clone())) else {
                self.error = Some("project has no nodes".into());
                return None;
            };
            let (w, h) = Renderer::output_size(session.project(), 1.0);
            self.gpu = Some(ViewerGpu {
                display: DisplayTransform::new(&gpu),
                target: ViewerTarget::new(&gpu, w, h),
                renderer,
                session,
                node,
                gpu,
            });
        }
        self.gpu.as_mut()
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32() * 1000.0;
        self.frame_ms = self.frame_ms * 0.9 + dt * 0.1;
        self.last_frame = now;
        let frame_no = (now.duration_since(self.start).as_secs_f64() * 30.0) as i64;

        let mut error = None;
        let frame = self.ensure_gpu(window).and_then(|v| {
            let req = RenderRequest {
                project: v.session.project(),
                dir: v.session.dir(),
                node: &v.node,
                frame: frame_no % v.session.project().settings.duration as i64,
                scale: 1.0,
            };
            let rendered = match v.renderer.render(&req) {
                Ok(r) => r,
                Err(e) => {
                    error = Some(format!("{e:#}"));
                    return None;
                }
            };
            // Same device and queue as GPUI: this submission is ordered before
            // GPUI's frame submission, so the texture is ready when sampled.
            let mut encoder = v.gpu.device.create_command_encoder(&Default::default());
            v.display.encode(&v.gpu, &mut encoder, &rendered.tex.view, &v.target.view);
            v.gpu.queue.submit([encoder.finish()]);
            let texture: Arc<dyn Any + Send + Sync> = v.target.texture.clone();
            Some(SurfaceSource::Texture {
                texture,
                size: size(gpui::DevicePixels(v.target.width as i32), gpui::DevicePixels(v.target.height as i32)),
            })
        });
        if let Some(e) = error {
            self.error = Some(e.into());
        }
        window.request_animation_frame();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x0d1117))
            .text_color(rgb(0xe6edf3))
            .child(
                div()
                    .p_2()
                    .text_sm()
                    .child(format!("kompy viewer - {:.2} ms/frame", self.frame_ms)),
            )
            .child(match (frame, &self.error) {
                (Some(source), _) => div()
                    .flex_1()
                    .child(surface(source).object_fit(ObjectFit::Contain).size_full()),
                (None, err) => div()
                    .flex_1()
                    .child(err.clone().unwrap_or_else(|| "no GPU".into())),
            })
    }
}

fn main() {
    env_logger::init();
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1280.), px(760.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|_| Viewer {
                        gpu: None,
                        start: Instant::now(),
                        last_frame: Instant::now(),
                        frame_ms: 16.0,
                        error: None,
                    })
                },
            )
            .unwrap();
            cx.activate(true);
        });
}

