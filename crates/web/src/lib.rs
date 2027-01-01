use std::cell::RefCell;
use std::collections::VecDeque;
use std::ops::{BitAndAssign, BitOrAssign, Not};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::ViewportId;
use gecko::audio::{AidBlock, AudioSink};
use gecko::flipper::si::pad::{self, PadStatus, STICK_CENTER, STICK_MAX, STICK_MIN, TRIGGER_MAX, TRIGGER_MIN};
use gecko::flipper::vi::regs::RefreshRate;
use gecko::hollywood::starlet::hle::usb;
use gecko::host::{DrawVertex, GxAction, RenderSink};
use gecko::sdcard::SdCard;
use gecko::{ConsoleFiles, GC, GameCube, HostInput, System, SystemId, WII, Wii};
use image::{ChunkedData, Dol};
use wasm_bindgen::prelude::*;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::web::{EventLoopExtWebSys, WindowAttributesExtWebSys};
use winit::window::{Window, WindowId};

mod allocator;
#[cfg(feature = "debug")]
mod debug_ui;

const MAX_LAG_MS: f64 = 100.0;
const AUDIO_LATENCY_SECONDS: f64 = 0.05;
const AUDIO_MAX_AHEAD_SECONDS: f64 = 0.2;

const INTERNAL_DIRECTORY: &str = "internal";
const SRAM_FILE: &str = "internal/sram.bin";
const MEMCARD_A_FILE: &str = "internal/memcard_a.raw";

const BLIT_SHADER: &str = "
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_samp: sampler;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    var out: VsOut;
    out.position = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(uv.x, 1.0 - uv.y);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let color = textureSample(src_tex, src_samp, in.uv);
    return vec4<f32>(color.rgb, 1.0);
}
";

/// One queued [`GxAction`] alongside the vertices appended to the sink's
/// scratch buffer since the previous action. The main-thread drainer
/// extends the renderer's `scratch_vertices` with `vertices` *before*
/// processing `action`, so each draw's `base_vertex` indexes correctly
/// even when an earlier action (e.g. `CopyXfb`) cleared the renderer's
/// scratch mid-batch.
struct ActionMessage {
    action: GxAction,
    vertices: Vec<DrawVertex>,
}

/// Shared between [`WebSink`] (running on the emulator side) and the main
/// thread that drains the queue. The `epoch` is bumped each time the main
/// thread drains; the sink uses it to know when to reset its mirrored
/// vertex scratch.
struct WebSinkShared {
    messages: Vec<ActionMessage>,
    epoch: u64,
    reset_efb: bool,
}

type WebSinkQueue = Arc<Mutex<WebSinkShared>>;

/// RenderSink that queues actions for synchronous processing on the main thread.
struct WebSink {
    shared: WebSinkQueue,
    /// Vertex scratch handed to the gecko side via
    /// [`RenderSink::vertex_scratch`]. Cleared when the main thread bumps
    /// `shared.epoch` (frame boundary) and again on any action that resets
    /// the renderer's scratch — keeping the gecko side's `base_vertex` in
    /// step with the per-message deltas we ship to the drainer.
    scratch: Vec<DrawVertex>,
    /// How much of `scratch` has been shipped in a prior `exec` message.
    /// New vertices appended past this index are the delta for the next
    /// message.
    scratch_sent_len: usize,
    last_epoch: u64,
}

impl RenderSink for WebSink {
    fn exec(&mut self, action: GxAction) {
        let mut s = self.shared.lock().unwrap();
        if s.epoch != self.last_epoch {
            self.scratch.clear();
            self.scratch_sent_len = 0;
            self.last_epoch = s.epoch;
        }
        let vertices = if self.scratch.len() > self.scratch_sent_len {
            self.scratch[self.scratch_sent_len..].to_vec()
        } else {
            Vec::new()
        };
        self.scratch_sent_len = self.scratch.len();
        let resets = backend_wgpu::sink::action_resets_vertex_scratch(&action);
        s.messages.push(ActionMessage { action, vertices });
        drop(s);
        if resets {
            self.scratch.clear();
            self.scratch_sent_len = 0;
        }
    }

    fn vertex_scratch(&mut self) -> &mut Vec<DrawVertex> {
        let s = self.shared.lock().unwrap();
        if s.epoch != self.last_epoch {
            self.scratch.clear();
            self.scratch_sent_len = 0;
            self.last_epoch = s.epoch;
        }
        drop(s);
        &mut self.scratch
    }

    fn reset_efb(&mut self) {
        self.shared.lock().unwrap().reset_efb = true;
    }
}

struct State {
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    gx_renderer: backend_wgpu::GxRenderer,
    blit_pipeline: wgpu::RenderPipeline,
    blit_bind_group_layout: wgpu::BindGroupLayout,
    blit_sampler: wgpu::Sampler,
    egui_ctx: egui::Context,
    egui_renderer: egui_wgpu::Renderer,
    egui_winit: egui_winit::State,
    fps_history: VecDeque<f64>,
    last_frame_ms: f64,
    lag_ms: f64,
    uncapped: bool,
    fresh: bool,
    spare_vertices: Vec<DrawVertex>,
}

struct AudioQueue {
    frames: Vec<(i16, i16)>,
    sample_rate: u32,
}

type SharedAudio = Arc<Mutex<AudioQueue>>;

struct WebAudioSink(SharedAudio);

impl AudioSink for WebAudioSink {
    fn set_sample_rate(&mut self, sample_rate: u32) {
        self.0.lock().unwrap().sample_rate = sample_rate;
    }

    fn push_stereo_i16(&mut self, left: i16, right: i16) {
        self.0.lock().unwrap().frames.push((left, right));
    }

    fn push_stereo_block(&mut self, frames: &AidBlock) {
        self.0.lock().unwrap().frames.extend_from_slice(frames);
    }
}

struct AudioOutput {
    context: web_sys::AudioContext,
    queue: SharedAudio,
    next_time: f64,
}

impl AudioOutput {
    fn flush(&mut self) -> Result<(), JsValue> {
        let (frames, sample_rate) = {
            let mut queue = self.queue.lock().unwrap();
            (std::mem::take(&mut queue.frames), queue.sample_rate)
        };

        if frames.is_empty() {
            return Ok(());
        }

        let now = self.context.current_time();
        if self.next_time < now {
            self.next_time = now + AUDIO_LATENCY_SECONDS;
        }
        if self.next_time - now > AUDIO_MAX_AHEAD_SECONDS {
            return Ok(());
        }

        let buffer = self.context.create_buffer(2, frames.len() as u32, sample_rate as f32)?;
        let left: Vec<f32> = frames.iter().map(|&(left, _)| left as f32 / 32768.0).collect();
        let right: Vec<f32> = frames.iter().map(|&(_, right)| right as f32 / 32768.0).collect();
        buffer.copy_to_channel(&left, 0)?;
        buffer.copy_to_channel(&right, 1)?;

        let source = self.context.create_buffer_source()?;
        source.set_buffer(Some(&buffer));
        source.connect_with_audio_node(&self.context.destination())?;
        source.start_with_when(self.next_time)?;

        self.next_time += frames.len() as f64 / sample_rate as f64;
        Ok(())
    }
}

fn now_ms() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map(|p| p.now())
        .unwrap_or(0.0)
}

impl State {
    async fn new(window: Arc<Window>, efb_scale: u32) -> Self {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let surface = instance.create_surface(window.clone()).unwrap();

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .expect("failed to find a suitable GPU adapter");

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .expect("failed to create device");

        let size = window.inner_size();
        let surface_caps = surface.get_capabilities(&adapter);

        let surface_format = surface_caps
            .formats
            .iter()
            .find(|f| f.is_srgb())
            .copied()
            .unwrap_or(surface_caps.formats[0]);

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
            format: surface_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: surface_caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &surface_config);

        let gx_renderer = backend_wgpu::GxRenderer::new(&device, &queue, surface_format, efb_scale);

        // Blit pipeline (same as sink::Renderer)
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit_shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_SHADER.into()),
        });
        let blit_bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&blit_bind_group_layout)],
            immediate_size: 0,
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit_pipeline"),
            layout: Some(&blit_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blit_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let egui_ctx = egui::Context::default();
        #[cfg(feature = "debug")]
        {
            let mut fonts = egui::FontDefinitions::default();
            egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
            fonts.font_data.insert(
                "phosphor-fill".into(),
                egui_phosphor::Variant::Fill.font_data().into(),
            );
            fonts.families.insert(
                egui::FontFamily::Name("phosphor-fill".into()),
                vec!["phosphor-fill".into()],
            );
            egui_ctx.set_fonts(fonts);
        }
        let egui_renderer = egui_wgpu::Renderer::new(&device, surface_format, egui_wgpu::RendererOptions::default());
        let egui_winit = egui_winit::State::new(egui_ctx.clone(), ViewportId::ROOT, window.as_ref(), None, None, None);

        let now = now_ms();

        State {
            surface,
            surface_config,
            device,
            queue,
            gx_renderer,
            blit_pipeline,
            blit_bind_group_layout,
            blit_sampler,
            egui_ctx,
            egui_renderer,
            egui_winit,
            fps_history: VecDeque::new(),
            last_frame_ms: now,
            lag_ms: 0.0,
            uncapped: false,
            fresh: false,
            spare_vertices: Vec::new(),
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        self.surface_config.width = width;
        self.surface_config.height = height;
        self.surface.configure(&self.device, &self.surface_config);
    }

    fn emulate<const S: SystemId>(
        &mut self,
        emulator: &mut System<S>,
        action_queue: &WebSinkQueue,
        #[cfg(feature = "debug")] debug_state: &mut debug_ui::DebugState,
    ) {
        let start_cycles = emulator.scheduler.cycles;

        #[cfg(feature = "debug")]
        debug_state.tick(emulator);
        #[cfg(not(feature = "debug"))]
        emulator.run_until_vsync();

        let emulated = gecko::scheduler::cycles_to_duration(S, emulator.scheduler.cycles - start_cycles);
        self.lag_ms -= emulated.as_secs_f64() * 1000.0;

        let now = now_ms();
        self.fps_history.push_back(now);
        while self.fps_history.front().is_some_and(|&time| now - time > 1000.0) {
            self.fps_history.pop_front();
        }

        // Drain queued action messages.
        let (messages, reset_efb) = {
            let mut s = action_queue.lock().unwrap();
            s.epoch = s.epoch.wrapping_add(1);
            (std::mem::take(&mut s.messages), std::mem::take(&mut s.reset_efb))
        };
        if reset_efb {
            self.gx_renderer.reset_efb(&self.device, &self.queue);
        }

        // Start the frame with an empty external scratch; each message
        // contributes its vertex delta to it before its action runs, and
        // actions that flush the renderer's scratch truncate the external
        // one back to zero in lockstep.
        let mut spare = std::mem::take(&mut self.spare_vertices);
        spare.clear();
        let mut external_scratch = self.gx_renderer.replace_vertex_scratch(spare);
        external_scratch.clear();
        for msg in messages {
            external_scratch.extend_from_slice(&msg.vertices);
            self.gx_renderer.process_action_with_external_scratch(
                &self.device,
                &self.queue,
                &msg.action,
                &mut external_scratch,
            );
        }

        self.gx_renderer.flush_pending_draws(&self.device);
        self.spare_vertices = external_scratch;
        self.fresh = true;
    }

    fn present<const S: SystemId>(
        &mut self,
        emulator: &mut System<S>,
        #[cfg(feature = "debug")] debug_state: &mut debug_ui::DebugState,
        window: &Window,
    ) {
        if !std::mem::take(&mut self.fresh) {
            return;
        }

        let fps = self.fps_history.len() as f64;
        let native_hz = match emulator.vi.dcr.video_format().refresh_rate() {
            RefreshRate::Hz60 => 60.0_f64,
            RefreshRate::Hz50 => 50.0_f64,
        };
        let native_pct = (fps / native_hz) * 100.0;

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => return,
        };
        let view = frame.texture.create_view(&Default::default());

        // Blit the GxRenderer's XFB output to the swapchain.
        self.blit_xfb(&view, backend_wgpu::sink::TargetAspect::auto(S == WII));

        // egui overlay
        let raw_input = self.egui_winit.take_egui_input(window);
        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            let ctx = ui.ctx().clone();
            let frame_style =
                egui::Frame::window(&ctx.global_style()).fill(egui::Color32::from_rgba_unmultiplied(20, 20, 20, 180));
            egui::Window::new("perf_hud")
                .title_bar(false)
                .resizable(false)
                .movable(false)
                .anchor(egui::Align2::RIGHT_TOP, [-8.0, 8.0])
                .frame(frame_style)
                .show(&ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(format!("{fps:.0} FPS  {native_pct:.0}%")).monospace());
                        ui.toggle_value(&mut self.uncapped, "Uncapped (Tab)");
                    });
                });

            #[cfg(feature = "debug")]
            debug_state.show(&ctx, emulator);
        });

        self.egui_winit
            .handle_platform_output(window, full_output.platform_output);

        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.surface_config.width, self.surface_config.height],
            pixels_per_point: window.scale_factor() as f32,
        };
        let tris = self
            .egui_ctx
            .tessellate(full_output.shapes, screen_desc.pixels_per_point);

        for (id, delta) in full_output.textures_delta.set {
            self.egui_renderer.update_texture(&self.device, &self.queue, id, &delta);
        }

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        self.egui_renderer
            .update_buffers(&self.device, &self.queue, &mut encoder, &tris, &screen_desc);
        {
            let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.egui_renderer
                .render(&mut rpass.forget_lifetime(), &tris, &screen_desc);
        }
        self.queue.submit([encoder.finish()]);

        for id in full_output.textures_delta.free {
            self.egui_renderer.free_texture(&id);
        }

        frame.present();
    }

    fn blit_xfb(&self, target: &wgpu::TextureView, aspect: backend_wgpu::sink::TargetAspect) {
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit_bg"),
            layout: &self.blit_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.gx_renderer.xfb_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.blit_sampler),
                },
            ],
        });

        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("xfb_blit"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            let (x, y, width, height) = backend_wgpu::sink::viewport_for_aspect(
                (self.surface_config.width, self.surface_config.height),
                aspect,
            );
            rpass.set_viewport(x, y, width, height, 0.0, 1.0);
            rpass.set_pipeline(&self.blit_pipeline);
            rpass.set_bind_group(0, &bind_group, &[]);
            rpass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
    }
}

// shared between async wgpu init and the winit event loop
type SharedState = Rc<RefCell<Option<State>>>;

struct PendingPromise {
    resolve: js_sys::Function,
    reject: js_sys::Function,
}

impl PendingPromise {
    fn settle(self, result: Result<JsValue, gecko::savestate::StateError>) {
        let _ = match result {
            Ok(value) => self.resolve.call1(&JsValue::NULL, &value),
            Err(err) => self.reject.call1(&JsValue::NULL, &err.to_string().into()),
        };
    }
}

enum Command {
    SaveState(PendingPromise),
    LoadState(Vec<u8>, PendingPromise),
    SetPaused(bool),
}

struct App<const S: SystemId> {
    emulator: System<S>,
    input: HostInput,
    action_queue: WebSinkQueue,
    window: Option<Arc<Window>>,
    state: SharedState,
    audio: Option<AudioOutput>,
    efb_scale: u32,
    paused: bool,
    #[cfg(feature = "debug")]
    debug_state: debug_ui::DebugState,
    #[cfg(feature = "debug")]
    freecam_input_blocked: bool,
}

impl<const S: SystemId> ApplicationHandler<Command> for App<S> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let window = Arc::new(
            event_loop
                .create_window(Window::default_attributes().with_title("Gecko").with_append(true))
                .unwrap(),
        );

        let shared = self.state.clone();
        let win = window.clone();
        let efb_scale = self.efb_scale;
        wasm_bindgen_futures::spawn_local(async move {
            let state = State::new(win.clone(), efb_scale).await;
            *shared.borrow_mut() = Some(state);
            win.request_redraw();
        });

        self.window = Some(window);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        {
            if let Some(state) = self.state.borrow_mut().as_mut() {
                if let Some(window) = self.window.as_ref() {
                    let _ = state.egui_winit.on_window_event(window, &event);
                }
            }
        }

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(state) = self.state.borrow_mut().as_mut() {
                    state.resize(size.width, size.height);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let Some(audio) = &self.audio {
                    let _ = audio.context.resume();
                }

                let pressed = event.state.is_pressed();
                if let PhysicalKey::Code(key) = event.physical_key {
                    if key == KeyCode::Tab && pressed && !event.repeat {
                        if let Some(state) = self.state.borrow_mut().as_mut() {
                            state.uncapped = !state.uncapped;
                        }
                    }

                    match &mut self.input {
                        HostInput::Gc(pad) => update_pad(pad, key, pressed),
                        HostInput::Wii {
                            wiimote_buttons,
                            wiimote_shake,
                            nunchuk_buttons,
                            nunchuk_stick_x,
                            nunchuk_stick_y,
                            ..
                        } => {
                            update_wiimote(
                                wiimote_buttons,
                                wiimote_shake,
                                nunchuk_buttons,
                                (nunchuk_stick_x, nunchuk_stick_y),
                                key,
                                pressed,
                            );
                        }
                    }

                    #[cfg(feature = "debug")]
                    if self.debug_state.freecam.enabled {
                        return;
                    }

                    self.emulator.apply_host_input(&self.input);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let (HostInput::Wii { ir_pointer, .. }, Some(window)) = (&mut self.input, &self.window) {
                    let size = window.inner_size();
                    let aim = (
                        position.x as f32 / size.width.max(1) as f32,
                        position.y as f32 / size.height.max(1) as f32,
                    );
                    *ir_pointer = Some(gecko::input::aim_to_ir(aim.0, aim.1));
                    self.emulator.apply_host_input(&self.input);
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if let HostInput::Wii { ir_pointer, .. } = &mut self.input {
                    *ir_pointer = None;
                    self.emulator.apply_host_input(&self.input);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(audio) = &self.audio {
                    let _ = audio.context.resume();
                }

                let mask = match button {
                    MouseButton::Left => usb::BTN_A,
                    MouseButton::Right => usb::BTN_B,
                    _ => return,
                };

                if let HostInput::Wii { wiimote_buttons, .. } = &mut self.input {
                    set_bits(wiimote_buttons, mask, state == ElementState::Pressed);
                    self.emulator.apply_host_input(&self.input);
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(window) = self.window.clone() {
                    if let Some(state) = self.state.borrow_mut().as_mut() {
                        state.present(
                            &mut self.emulator,
                            #[cfg(feature = "debug")]
                            &mut self.debug_state,
                            &window,
                        );
                    }

                    #[cfg(feature = "debug")]
                    if self.debug_state.freecam.enabled != self.freecam_input_blocked {
                        self.freecam_input_blocked = self.debug_state.freecam.enabled;

                        if self.freecam_input_blocked {
                            self.emulator.apply_host_input(&HostInput::neutral_for(S));
                        } else {
                            self.emulator.apply_host_input(&self.input);
                        }
                    }

                    window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, command: Command) {
        match command {
            Command::SaveState(promise) => {
                let result = self.emulator.save_state();
                promise.settle(result.map(|data| js_sys::Uint8Array::from(data.as_slice()).into()));
            }
            Command::LoadState(data, promise) => {
                let result = self.emulator.load_state(&data);
                self.emulator.apply_host_input(&self.input);
                promise.settle(result.map(|()| JsValue::UNDEFINED));
            }
            Command::SetPaused(paused) => {
                self.paused = paused;

                if let Some(audio) = &self.audio {
                    let _ = if paused {
                        audio.context.suspend()
                    } else {
                        audio.context.resume()
                    };
                }

                if let Some(state) = self.state.borrow_mut().as_mut() {
                    state.last_frame_ms = now_ms();
                    state.lag_ms = 0.0;
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.paused {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }

        let mut state = self.state.borrow_mut();
        let Some(state) = state.as_mut() else {
            return;
        };

        let now = now_ms();
        state.lag_ms = (state.lag_ms + now - state.last_frame_ms).min(MAX_LAG_MS);
        state.last_frame_ms = now;

        if state.uncapped || state.lag_ms > 0.0 {
            state.emulate(
                &mut self.emulator,
                &self.action_queue,
                #[cfg(feature = "debug")]
                &mut self.debug_state,
            );

            if let Some(audio) = &mut self.audio {
                let _ = audio.flush();
            }
        }

        if state.uncapped {
            state.lag_ms = 0.0;
        }

        let control_flow = if state.uncapped || state.lag_ms > 0.0 {
            ControlFlow::Poll
        } else {
            ControlFlow::wait_duration(Duration::from_secs_f64(-state.lag_ms / 1000.0))
        };
        event_loop.set_control_flow(control_flow);
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct FileBuffer(Vec<Vec<u8>>);

#[wasm_bindgen]
impl FileBuffer {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: Vec<u8>) {
        self.0.push(chunk);
    }
}

#[wasm_bindgen]
pub struct Emulator {
    proxy: EventLoopProxy<Command>,
    game_id: String,
    savestates: bool,
}

#[wasm_bindgen]
impl Emulator {
    #[wasm_bindgen(getter)]
    pub fn game_id(&self) -> String {
        self.game_id.clone()
    }

    #[wasm_bindgen(getter)]
    pub fn savestates(&self) -> bool {
        self.savestates
    }

    pub fn save_state(&self) -> js_sys::Promise {
        js_sys::Promise::new(&mut |resolve, reject| {
            let promise = PendingPromise { resolve, reject };
            let _ = self.proxy.send_event(Command::SaveState(promise));
        })
    }

    pub fn load_state(&self, data: Vec<u8>) -> js_sys::Promise {
        let mut data = Some(data);
        js_sys::Promise::new(&mut |resolve, reject| {
            let data = data.take().unwrap();
            let promise = PendingPromise { resolve, reject };
            let _ = self.proxy.send_event(Command::LoadState(data, promise));
        })
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.proxy.send_event(Command::SetPaused(paused));
    }
}

#[wasm_bindgen]
pub fn restore_file(path: String, data: Vec<u8>) {
    let path = Path::new(&path);
    if let Some(parent) = path.parent() {
        gecko::vfs::create_dir_all(parent).unwrap();
    }

    gecko::vfs::write(path, data).unwrap();
}

#[wasm_bindgen]
pub fn persistent_files_generation() -> f64 {
    gecko::vfs::generation() as f64
}

#[wasm_bindgen]
pub fn persistent_files() -> js_sys::Array {
    let files = js_sys::Array::new();
    for directory in [Path::new(INTERNAL_DIRECTORY), gecko::paths::fs_root().as_path()] {
        collect_files(directory, &files);
    }
    files
}

fn collect_files(directory: &Path, files: &js_sys::Array) {
    let Ok(entries) = gecko::vfs::read_dir(directory) else {
        return;
    };

    for path in entries.flatten().map(|entry| entry.path()) {
        if gecko::vfs::metadata(&path).is_ok_and(|metadata| metadata.is_dir()) {
            collect_files(&path, files);
        } else if let Ok(data) = gecko::vfs::read(&path) {
            let path = JsValue::from(path.to_string_lossy().as_ref());
            files.push(&js_sys::Array::of2(&path, &js_sys::Uint8Array::from(data.as_slice())));
        }
    }
}

#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn start_emulator(
    rom: Option<FileBuffer>,
    filename: String,
    wii_dol: bool,
    lle: bool,
    dsp_irom: Option<Vec<u8>>,
    ipl: Option<Vec<u8>>,
    boot0: Option<Vec<u8>>,
    otp: Option<Vec<u8>>,
    seeprom: Option<Vec<u8>>,
    nand: Option<Vec<u8>>,
    upscale: u32,
) -> Emulator {
    console_error_panic_hook::set_once();

    let Some(rom) = rom else {
        if boot0.is_some() && otp.is_some() && nand.is_some() {
            let console = console_files(boot0, otp, seeprom, nand);
            let emulator = Wii::boot_system_menu(&console, SdCard::default());
            return spawn_app(emulator, "SystemMenu".into(), dsp_irom, upscale);
        }

        let ipl = ipl.expect("booting without a game requires an IPL or Wii console files");
        return spawn_app(GameCube::with_ipl(&ipl, false), "ipl".into(), dsp_irom, upscale);
    };

    let rom_data = ChunkedData::from_chunks(rom.0);
    let name = filename.to_lowercase();
    if name.ends_with(".bin") || name.ends_with(".ipl") {
        let emulator = GameCube::with_ipl(&rom_data.into_vec(), false);
        return spawn_app(emulator, "ipl".into(), dsp_irom, upscale);
    }

    if name.ends_with(".dol") {
        let data = rom_data.into_vec();
        let game_id = gecko::jit::cache::dol_cache_id(&data);
        let dol = Dol::parse(data);
        return match (wii_dol, lle) {
            (true, true) => {
                let console = console_files(boot0, otp, seeprom, nand);
                let emulator = Wii::with_image_and_starlet_lle(&dol, Some(&console), SdCard::default());
                spawn_app(emulator, game_id, dsp_irom, upscale)
            }
            (true, false) => spawn_app(Wii::with_image(&dol), game_id, dsp_irom, upscale),
            (false, _) => spawn_app(GameCube::with_image(&dol), game_id, dsp_irom, upscale),
        };
    }

    let dvd = image::load_dvd(rom_data);
    let game_id = dvd.header().game_id();
    match (dvd.header().is_wii(), lle) {
        (true, true) => {
            let console = console_files(boot0, otp, seeprom, nand);
            let emulator = Wii::apploader_hle(dvd).starlet_lle(Some(console)).build();
            spawn_app(emulator, game_id, dsp_irom, upscale)
        }
        (true, false) => spawn_app(Wii::apploader_hle(dvd).build(), game_id, dsp_irom, upscale),
        (false, true) => {
            let mut emulator = GameCube::with_ipl(&ipl.expect("GameCube LLE requires an IPL"), false);
            emulator.insert_dvd(dvd);
            spawn_app(emulator, game_id, dsp_irom, upscale)
        }
        (false, false) => spawn_app(GameCube::with_ipl_hle(dvd), game_id, dsp_irom, upscale),
    }
}

fn console_files(
    boot0: Option<Vec<u8>>,
    otp: Option<Vec<u8>>,
    seeprom: Option<Vec<u8>>,
    nand: Option<Vec<u8>>,
) -> ConsoleFiles {
    let directory = Path::new("console");
    gecko::vfs::create_dir_all(directory).unwrap();

    let store = |name: &str, data: Vec<u8>| {
        let path = directory.join(name);
        gecko::vfs::write(&path, data).unwrap();
        path
    };

    ConsoleFiles {
        boot0: store("boot0.bin", boot0.expect("Wii LLE requires boot0")),
        otp: store("otp.bin", otp.expect("Wii LLE requires an OTP dump")),
        seeprom: seeprom.map(|data| store("seeprom.bin", data)),
        nand: store("nand.bin", nand.expect("Wii LLE requires a NAND image")),
        nand_read_only: false,
        usb_drive: None,
        usb_drive_read_only: false,
    }
}

fn spawn_app<const S: SystemId>(
    mut emulator: System<S>,
    game_id: String,
    dsp_irom: Option<Vec<u8>>,
    efb_scale: u32,
) -> Emulator {
    if let Some(irom) = dsp_irom {
        emulator.dsp.load_irom(&irom);
    }

    if S == GC {
        emulator.set_sram_path(SRAM_FILE.into());
        emulator.insert_memory_card(0, Some(MEMCARD_A_FILE.into()), 256);
    }

    let input = HostInput::neutral_for(S);
    emulator.apply_host_input(&input);

    let queue = Arc::new(Mutex::new(AudioQueue {
        frames: Vec::new(),
        sample_rate: emulator.ai.control.aid_sample_rate_hz(),
    }));
    emulator.audio_sink = Box::new(WebAudioSink(queue.clone()));
    let audio = web_sys::AudioContext::new().ok().map(|context| AudioOutput {
        context,
        queue,
        next_time: 0.0,
    });

    let action_queue: WebSinkQueue = Arc::new(Mutex::new(WebSinkShared {
        messages: Vec::new(),
        epoch: 0,
        reset_efb: false,
    }));
    emulator.render_sink = Box::new(WebSink {
        shared: action_queue.clone(),
        scratch: Vec::new(),
        scratch_sent_len: 0,
        last_epoch: 0,
    });

    let event_loop = EventLoop::with_user_event().build().unwrap();
    let handle = Emulator {
        proxy: event_loop.create_proxy(),
        game_id,
        savestates: emulator.supports_savestates(),
    };

    let app = App {
        emulator,
        input,
        action_queue,
        window: None,
        state: Rc::new(RefCell::new(None)),
        audio,
        efb_scale,
        paused: false,
        #[cfg(feature = "debug")]
        debug_state: debug_ui::DebugState::default(),
        #[cfg(feature = "debug")]
        freecam_input_blocked: false,
    };

    event_loop.spawn_app(app);
    handle
}

fn set_bits<T: Copy + BitOrAssign + BitAndAssign + Not<Output = T>>(bits: &mut T, mask: T, on: bool) {
    if on {
        *bits |= mask;
    } else {
        *bits &= !mask;
    }
}

fn update_pad(pad: &mut PadStatus, key: KeyCode, pressed: bool) {
    match key {
        KeyCode::ArrowUp => pad.stick_y = if pressed { STICK_MAX } else { STICK_CENTER },
        KeyCode::ArrowDown => pad.stick_y = if pressed { STICK_MIN } else { STICK_CENTER },
        KeyCode::ArrowLeft => pad.stick_x = if pressed { STICK_MIN } else { STICK_CENTER },
        KeyCode::ArrowRight => pad.stick_x = if pressed { STICK_MAX } else { STICK_CENTER },
        KeyCode::KeyX => set_bits(&mut pad.buttons, pad::A, pressed),
        KeyCode::KeyZ => set_bits(&mut pad.buttons, pad::B, pressed),
        KeyCode::KeyC => set_bits(&mut pad.buttons, pad::X, pressed),
        KeyCode::KeyV => set_bits(&mut pad.buttons, pad::Y, pressed),
        KeyCode::Enter => set_bits(&mut pad.buttons, pad::START, pressed),
        KeyCode::KeyA => {
            set_bits(&mut pad.buttons, pad::L, pressed);
            pad.trigger_left = if pressed { TRIGGER_MAX } else { TRIGGER_MIN };
        }
        KeyCode::KeyS => {
            set_bits(&mut pad.buttons, pad::R, pressed);
            pad.trigger_right = if pressed { TRIGGER_MAX } else { TRIGGER_MIN };
        }
        KeyCode::KeyD => set_bits(&mut pad.buttons, pad::Z, pressed),
        KeyCode::KeyI => set_bits(&mut pad.buttons, pad::DPAD_UP, pressed),
        KeyCode::KeyK => set_bits(&mut pad.buttons, pad::DPAD_DOWN, pressed),
        KeyCode::KeyJ => set_bits(&mut pad.buttons, pad::DPAD_LEFT, pressed),
        KeyCode::KeyL => set_bits(&mut pad.buttons, pad::DPAD_RIGHT, pressed),
        _ => {}
    }
}

fn update_wiimote(
    buttons: &mut u16,
    shake: &mut bool,
    nunchuk_buttons: &mut u8,
    (stick_x, stick_y): (&mut u8, &mut u8),
    key: KeyCode,
    pressed: bool,
) {
    let deflect = |direction: u8| if pressed { direction } else { usb::NUNCHUK_STICK_CENTER };

    match key {
        KeyCode::ArrowUp => *stick_y = deflect(usb::NUNCHUK_STICK_MAX),
        KeyCode::ArrowDown => *stick_y = deflect(usb::NUNCHUK_STICK_MIN),
        KeyCode::ArrowLeft => *stick_x = deflect(usb::NUNCHUK_STICK_MIN),
        KeyCode::ArrowRight => *stick_x = deflect(usb::NUNCHUK_STICK_MAX),
        KeyCode::KeyX => set_bits(buttons, usb::BTN_A, pressed),
        KeyCode::KeyZ => set_bits(buttons, usb::BTN_B, pressed),
        KeyCode::KeyC => set_bits(buttons, usb::BTN_ONE, pressed),
        KeyCode::KeyV => set_bits(buttons, usb::BTN_TWO, pressed),
        KeyCode::Enter => set_bits(buttons, usb::BTN_PLUS, pressed),
        KeyCode::Backspace => set_bits(buttons, usb::BTN_MINUS, pressed),
        KeyCode::KeyH => set_bits(buttons, usb::BTN_HOME, pressed),
        KeyCode::KeyA => set_bits(nunchuk_buttons, usb::NUNCHUK_BTN_C, pressed),
        KeyCode::KeyS => set_bits(nunchuk_buttons, usb::NUNCHUK_BTN_Z, pressed),
        KeyCode::KeyD => *shake = pressed,
        KeyCode::KeyI => set_bits(buttons, usb::BTN_UP, pressed),
        KeyCode::KeyK => set_bits(buttons, usb::BTN_DOWN, pressed),
        KeyCode::KeyJ => set_bits(buttons, usb::BTN_LEFT, pressed),
        KeyCode::KeyL => set_bits(buttons, usb::BTN_RIGHT, pressed),
        _ => {}
    }
}
