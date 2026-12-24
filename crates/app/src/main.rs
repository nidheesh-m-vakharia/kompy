//! Kompy desktop app.

use std::any::Any;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    App, Bounds, Context, ObjectFit, QuitMode, SharedString, SurfaceSource, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size, surface,
};
use kompy_render::{DisplayTransform, Gpu, TestPattern, ViewerTarget};

const FRAME_W: u32 = 1920;
const FRAME_H: u32 = 1080;

/// GPU state created lazily from the window's own device.
struct ViewerGpu {
    gpu: Gpu,
    pattern: TestPattern,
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
    fn ensure_gpu(&mut self, window: &Window) -> Option<&ViewerGpu> {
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
            self.gpu = Some(ViewerGpu {
                pattern: TestPattern::new(&gpu, FRAME_W, FRAME_H),
                display: DisplayTransform::new(&gpu),
                target: ViewerTarget::new(&gpu, FRAME_W, FRAME_H),
                gpu,
            });
        }
        self.gpu.as_ref()
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32() * 1000.0;
        self.frame_ms = self.frame_ms * 0.9 + dt * 0.1;
        self.last_frame = now;
        let time = now.duration_since(self.start).as_secs_f32();

        let frame = self.ensure_gpu(window).map(|v| {
            // Same device and queue as GPUI: this submission is ordered before
            // GPUI's frame submission, so the texture is ready when sampled.
            let mut encoder = v.gpu.device.create_command_encoder(&Default::default());
            v.pattern.encode(&v.gpu, &mut encoder, time);
            v.display.encode(&v.gpu, &mut encoder, &v.pattern.view, &v.target.view);
            v.gpu.queue.submit([encoder.finish()]);
            let texture: Arc<dyn Any + Send + Sync> = v.target.texture.clone();
            SurfaceSource::Texture {
                texture,
                size: size(gpui::DevicePixels(FRAME_W as i32), gpui::DevicePixels(FRAME_H as i32)),
            }
        });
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
                    .child(format!("kompy - zero-copy wgpu viewer - {:.2} ms/frame", self.frame_ms)),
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

