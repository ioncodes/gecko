mod app;
mod audio;
mod thread;

#[cfg(not(feature = "hotpath-alloc"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(feature = "hotpath-alloc")]
#[derive(Default)]
struct DefaultMiMalloc;
#[cfg(feature = "hotpath-alloc")]
unsafe impl std::alloc::GlobalAlloc for DefaultMiMalloc {
    #[inline]
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        unsafe { std::alloc::GlobalAlloc::alloc(&mimalloc::MiMalloc, layout) }
    }
    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::GlobalAlloc::dealloc(&mimalloc::MiMalloc, ptr, layout) }
    }
    #[inline]
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        unsafe { std::alloc::GlobalAlloc::alloc_zeroed(&mimalloc::MiMalloc, layout) }
    }
    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        unsafe { std::alloc::GlobalAlloc::realloc(&mimalloc::MiMalloc, ptr, layout, new_size) }
    }
}

#[cfg(feature = "hotpath-alloc")]
#[global_allocator]
static GLOBAL: hotpath::CountingAllocator<DefaultMiMalloc> = hotpath::CountingAllocator::new();

use backend_wgpu::sink::TargetAspect;
use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
#[cfg(feature = "audio-wav-dump")]
use gecko::audio::WavAudioSink;
use gecko::audio::{AudioSink, EmptyAudioSink, MultiplexAudioSink};
use gecko::flipper::si::pad::{self, PadStatus, STICK_CENTER, STICK_MAX, STICK_MIN, TRIGGER_MAX, TRIGGER_MIN};
use gecko::gamecube::GameCube;
use gecko::hollywood::starlet::hle::usb as wiimote;
use gecko::system::{self, System, SystemId};
use gecko::wii::Wii;
use gecko::{ConsoleFiles, HostInput};
use image::Dol;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use winit::event_loop::EventLoop;
use winit::keyboard::KeyCode;

#[derive(Debug, Clone, Copy)]
pub enum UserEvent {
    FrameReady { at: Instant },
    Shutdown,
}

#[derive(Parser)]
#[command(
    about = "GameCube/Wii emulator",
    after_help = "Repository: https://github.com/ioncodes/gecko"
)]
struct Args {
    /// Boot BootMii's armboot.bin with an SD card folder.
    #[arg(
        long,
        requires = "sd_card",
        requires = "console_files",
        conflicts_with_all = ["system_menu", "dol", "ipl", "dvd"]
    )]
    bootmii: Option<String>,

    /// Folder to import into an in-memory FAT SD card.
    #[arg(long, value_name = "FOLDER")]
    sd_card: Option<std::path::PathBuf>,
    
    /// Boot the Wii System Menu from NAND using Starlet LLE. Allows --dvd.
    #[arg(long, requires = "console_files", conflicts_with_all = ["dol", "ipl"])]
    system_menu: bool,
    #[arg(
        long,
        default_value_t = false,
        requires = "console_files",
        help = "Use Starlet LLE instead of HLE"
    )]
    starlet_lle: bool,

    #[command(flatten)]
    console: Option<ConsoleFiles>,

    /// Path to the DOL file (GameCube homebrew by default)
    #[arg(long)]
    dol: Option<String>,

    /// Boot the DOL as a Wii executable instead of GameCube
    #[arg(long)]
    wii: bool,

    /// Path to an IPL file (boot the real GameCube IPL)
    #[arg(long)]
    ipl: Option<String>,

    /// Patch the IPL to skip directly to disc boot
    #[arg(long)]
    skip_ipl: bool,

    /// Path to a disc image (.iso or .rvz). System (GameCube vs Wii) is
    /// autodetected from the disc magic; Wii discs require .rvz format.
    #[arg(long)]
    dvd: Option<String>,

    /// Use immediate present mode (no vsync)
    #[arg(long)]
    immediate: bool,

    /// Disable Dolphin texture replacements from the texturepacks directory
    #[arg(long)]
    no_texture_packs: bool,

    /// Override the texture pack root (defaults to texturepacks in the data directory)
    #[arg(long)]
    texture_pack_dir: Option<std::path::PathBuf>,

    /// Disable ANSI escape codes
    #[arg(long)]
    no_ansi: bool,

    /// Path to a DSP IROM binary (defaults to Dolphin's DSP ROM)
    #[arg(long)]
    dsp: Option<String>,

    /// Path to a DSP coefficient ROM binary (defaults to Dolphin's DSP ROM)
    #[arg(long)]
    coef: Option<String>,

    /// Path to a Lua script for scripting hooks
    #[cfg(feature = "scripting")]
    #[arg(long)]
    script: Option<String>,

    /// Display aspect ratio: auto (16:9 Wii / 4:3 GC), 4:3, 16:9, stretch.
    /// On Wii this also sets the console's widescreen setting (SYSCONF IPL.AR).
    #[arg(long, default_value = "auto")]
    aspect: String,

    /// Integer internal resolution multiplier: 1 (native) to 4
    #[arg(long, default_value_t = 1)]
    upscale: u32,

    /// Disable audio output
    #[arg(long)]
    no_audio: bool,

    /// Disable audio-driven framerate cap; emu runs as fast as possible
    #[arg(long)]
    no_cap: bool,

    /// Enable periodic profiling dumps.
    #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
    #[arg(long)]
    heatmap: bool,

    /// Frames between heatmap CSV writes
    #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
    #[arg(long, default_value_t = 60)]
    heatmap_interval_frames: u32,

    /// Output directory for heatmap CSV files
    #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
    #[arg(long, default_value = "./profile-dumps")]
    heatmap_out: String,

    /// Top-K rows per heatmap CSV
    #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
    #[arg(long, default_value_t = 64)]
    heatmap_top_k: usize,

    /// Run an in-process pprof sampling profile for N seconds, then write a
    /// flamegraph SVG (requires --features profile)
    #[cfg(feature = "profile")]
    #[arg(long)]
    pprof_secs: Option<u32>,

    /// Sampling rate (Hz) for pprof
    #[cfg(feature = "profile")]
    #[arg(long, default_value_t = 997)]
    pprof_hz: u32,

    /// Output path for the pprof samples CSV (rank,samples,pct,symbol)
    #[cfg(feature = "profile")]
    #[arg(long, default_value = "./profile-dumps/pprof-samples.csv")]
    pprof_out: String,

    /// Delay starting pprof for N emulated vsyncs (e.g. 3600 = 60s of in-game vsyncs)
    #[cfg(feature = "profile")]
    #[arg(long, default_value_t = 0)]
    pprof_delay: u32,

    /// Append per-second emu FPS samples to a CSV at this path (requires --features fps-counter)
    #[cfg(feature = "fps-counter")]
    #[arg(long)]
    fps_log: Option<String>,

    /// Show a small centered window and block until space is pressed before booting
    #[arg(long)]
    wait: bool,

    /// Wiimote pointer source: auto, gyro, stick, touchpad, or mouse
    #[arg(long, default_value = "mouse")]
    pointer: String,

    /// Start with the Nunchuk detached (F8 toggles attachment)
    #[arg(long)]
    no_nunchuk: bool,

    /// Hold the Wiimote sideways (F9 toggles orientation)
    #[arg(long)]
    sideways: bool,

    /// Force interpreter dispatch for CPU/DSP/Vertex (default: JIT)
    #[arg(long)]
    interpreter: bool,

    /// Record a Dolphin-compatible .dff FIFO dump to this path, from the
    /// first presented frame until the app exits
    #[arg(long)]
    fifo_record: Option<String>,

    /// Path to a GameCube Slot A memory card image (.raw), created blank if
    /// missing. No card is attached unless this is given.
    #[arg(long)]
    memcard: Option<String>,

    /// Path to a GameCube SRAM image (64 bytes), persisting console settings,
    /// clock bias and the memory card flash id across runs. Created on first
    /// write. The IPL boot uses an in-memory default if this is not given.
    #[arg(long)]
    sram: Option<String>,

    /// Load a savestate file right after boot. F5 saves and F7 loads at any
    /// time; the state file lives in the per-game cache directory next to the
    /// JIT caches.
    #[arg(long)]
    load_state: Option<String>,
}

pub struct SavestateRequests {
    pub save: AtomicBool,
    pub load: AtomicBool,
}

fn main() {
    #[cfg(feature = "hotpath")]
    let _hotpath_guard = hotpath::HotpathGuardBuilder::new("main")
        .percentiles(&[50.0, 95.0, 99.0])
        .functions_limit(64)
        .build();

    let args = Args::parse();

    let present_mode = if args.immediate || args.no_cap {
        wgpu::PresentMode::AutoNoVsync
    } else {
        wgpu::PresentMode::Fifo
    };

    if tracing::level_filters::STATIC_MAX_LEVEL != tracing::level_filters::LevelFilter::OFF {
        let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"))
            .add_directive("cranelift_jit=warn".parse().unwrap())
            .add_directive("cranelift_codegen=warn".parse().unwrap())
            .add_directive("cranelift_frontend=warn".parse().unwrap())
            .add_directive("regalloc2=warn".parse().unwrap())
            .add_directive("wgpu_core=warn".parse().unwrap())
            .add_directive("wgpu_hal=warn".parse().unwrap())
            .add_directive("naga=warn".parse().unwrap());

        tracing_subscriber::fmt()
            .without_time()
            .with_ansi(!args.no_ansi)
            .with_env_filter(env_filter)
            .init();
    }

    // Boot dispatch:
    //   --dol           : GameCube homebrew (with_image), or Wii if --wii
    //   --ipl [+ --dvd] : GameCube real IPL boot (with_ipl)
    //   --dvd <path>    : autodetect Wii vs GC, HLE boot via apploader
    //   --system-menu [+ --dvd] or no boot input: Wii System Menu from NAND
    let sd_card = args
        .sd_card
        .as_ref()
        .map_or_else(gecko::sdcard::SdCard::default, |path| {
            gecko::sdcard::SdCard::from_folder(path)
                .unwrap_or_else(|err| panic!("failed to create SD card from {}: {err}", path.display()))
        });

    if let Some(armboot) = &args.bootmii {
        let armboot = std::fs::read(armboot).expect("failed to read BootMii ARM image");

        let mut emulator = Wii::boot_bootmii(args.required_console(), armboot, sd_card);
        configure(&mut emulator, &args);
        run(emulator, present_mode, &args, Some("BootMii".to_string()));
    } else if args.system_menu || (args.dol.is_none() && args.ipl.is_none() && args.dvd.is_none()) {
        let mut emulator = Wii::boot_system_menu(args.required_console(), sd_card);
        if let Some(ref dvd_path) = args.dvd {
            emulator.insert_dvd(load_dvd(dvd_path));
        }
        configure(&mut emulator, &args);
        run(emulator, present_mode, &args, Some("SystemMenu".to_string()));
    } else if let Some(ref dol) = args.dol {
        let data = std::fs::read(dol).expect("failed to read DOL");
        let game_id = gecko::jit::cache::dol_cache_id(&data);
        let dol = Dol::parse(data);
        if args.wii {
            let mut emulator = Wii::with_image_and_starlet_lle(&dol, args.starlet_lle_console(), sd_card);
            configure(&mut emulator, &args);
            run(emulator, present_mode, &args, Some(game_id));
        } else {
            let mut emulator = GameCube::with_image(&dol);
            configure(&mut emulator, &args);
            run(emulator, present_mode, &args, Some(game_id));
        }
    } else if let Some(ref ipl_path) = args.ipl {
        let ipl_data = std::fs::read(ipl_path).expect("failed to read IPL");
        let mut emulator = GameCube::with_ipl(&ipl_data, args.skip_ipl);
        let game_id = if let Some(ref dvd_path) = args.dvd {
            let dvd = load_dvd(dvd_path);
            let game_id = dvd.header().game_id();
            emulator.insert_dvd(dvd);
            Some(game_id)
        } else {
            None
        };
        configure(&mut emulator, &args);
        run(emulator, present_mode, &args, game_id);
    } else if let Some(ref dvd_path) = args.dvd {
        let dvd = load_dvd(dvd_path);
        let game_id = dvd.header().game_id();
        if dvd.header().is_wii() {
            tracing::info!("Detected Wii disc, booting via apploader HLE");
            let builder = Wii::apploader_hle(dvd)
                .starlet_lle(args.starlet_lle_console().cloned())
                .sd_card(sd_card);
            #[cfg(feature = "scripting")]
            let builder = if let Some(ref path) = args.script {
                let host = scripting::LuaHost::from_file(path).expect("failed to load script");
                builder.lua_host(Box::new(host))
            } else {
                builder
            };
            let mut emulator = builder.build();
            configure(&mut emulator, &args);
            run(emulator, present_mode, &args, Some(game_id));
        } else {
            tracing::info!("Detected GameCube disc, booting via IPL HLE");
            let mut emulator = GameCube::with_ipl_hle(dvd);
            configure(&mut emulator, &args);
            run(emulator, present_mode, &args, Some(game_id));
        }
    }
}

impl Args {
    fn required_console(&self) -> &ConsoleFiles {
        self.console.as_ref().unwrap_or_else(|| {
            Self::command()
                .error(
                    ErrorKind::MissingRequiredArgument,
                    "Starlet LLE requires --boot0, --otp and --nand",
                )
                .exit()
        })
    }

    fn starlet_lle_console(&self) -> Option<&ConsoleFiles> {
        self.console.as_ref().filter(|_| self.starlet_lle)
    }
}

fn load_dvd(path: &str) -> Box<dyn image::Dvd> {
    image::load_dvd(std::fs::read(path).expect("failed to read DVD"))
}

fn initial_input<const SYSTEM: SystemId>(args: &Args) -> HostInput {
    if args.bootmii.is_some() {
        HostInput::gc_connected()
    } else {
        HostInput::neutral_for(SYSTEM).with_wii_options(!args.no_nunchuk, args.sideways)
    }
}

fn configure<const SYSTEM: SystemId>(emulator: &mut System<SYSTEM>, args: &Args) {
    emulator.set_execution_mode(if args.interpreter {
        gecko::ExecutionMode::Interpreter
    } else {
        gecko::ExecutionMode::Jit
    });

    if SYSTEM == system::WII {
        let widescreen = TargetAspect::from_arg(&args.aspect, true).is_widescreen();
        emulator.starlet.set_widescreen(widescreen);
    }

    if let Some(ref dsp_path) = args.dsp {
        let dsp_data = std::fs::read(dsp_path).expect("failed to read DSP IROM");
        emulator.dsp.load_irom(&dsp_data);
    }

    if let Some(ref coef_path) = args.coef {
        let coef_data = std::fs::read(coef_path).expect("failed to read DSP coefficient ROM");
        emulator.dsp.load_coef(&coef_data);
    }

    if SYSTEM == gecko::GC {
        if let Some(path) = &args.memcard {
            emulator.insert_memory_card(0, Some(std::path::PathBuf::from(path)), 256);
        }

        if let Some(path) = &args.sram {
            emulator.set_sram_path(std::path::PathBuf::from(path));
        }
    }

    #[cfg(feature = "scripting")]
    if let Some(ref path) = args.script {
        // Already attached for Wii apploader HLE; only attach here for other
        // boot paths.
        if !emulator.has_hook_host() {
            let host = scripting::LuaHost::from_file(path).expect("failed to load script");
            emulator.set_hook_host(Box::new(host));
        }
    }

    emulator.apply_host_input(&initial_input::<SYSTEM>(args));

    #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
    {
        emulator.heatmap = gecko::profile::HeatmapConfig {
            enabled: args.heatmap,
            interval_frames: args.heatmap_interval_frames,
            out_dir: std::path::PathBuf::from(&args.heatmap_out),
            top_k: args.heatmap_top_k,
        };
    }

    #[cfg(feature = "profile")]
    if let Some(secs) = args.pprof_secs {
        emulator.pprof_config = Some(gecko::profile::PprofConfig {
            hz: args.pprof_hz,
            secs,
            out: std::path::PathBuf::from(&args.pprof_out),
            delay_vsyncs: args.pprof_delay,
        });
    }
}

fn run<const SYSTEM: SystemId>(
    mut emulator: System<SYSTEM>,
    present_mode: wgpu::PresentMode,
    args: &Args,
    game_id: Option<String>,
) {
    let target_aspect = TargetAspect::from_arg(&args.aspect, SYSTEM == system::WII);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::all(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });

    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::default(),
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .expect("no compatible wgpu adapter");

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        .expect("failed to acquire wgpu device");

    let surface_format = wgpu::TextureFormat::Bgra8Unorm;

    let (renderer, sink) = backend_wgpu::sink::Renderer::new(
        device.clone(),
        queue.clone(),
        surface_format,
        target_aspect,
        args.upscale,
    );

    if !args.no_texture_packs
        && let Some(id) = game_id.as_deref()
    {
        let root = args
            .texture_pack_dir
            .clone()
            .unwrap_or_else(|| gecko::paths::resolve("texturepacks"));
        sink.load_texture_pack(&root, id);
    }
    emulator.render_sink = Box::new(sink);

    let audio_stream = install_audio_sink(args, &mut emulator);

    #[cfg(feature = "fps-counter")]
    let fps_shared = emulator.fps_counter.shared();
    #[cfg(feature = "fps-counter")]
    if let Some(ref path) = args.fps_log {
        emulator.fps_counter.log_path = Some(std::path::PathBuf::from(path));
        let _ = std::fs::write(path, "wall_secs,fps,native_pct,vsyncs\n");
    }

    let input = Arc::new(Mutex::new(initial_input::<SYSTEM>(args)));

    let event_loop = EventLoop::<UserEvent>::with_user_event().build().unwrap();
    let proxy = event_loop.create_proxy();

    {
        let cb_proxy = proxy.clone();
        renderer.set_frame_ready_callback(move |at| {
            let _ = cb_proxy.send_event(UserEvent::FrameReady { at });
        });
    }

    // Ctrl+C / SIGINT routes through the winit event loop so it tears down
    // through the same path as the window close button. Crucial for the
    // WAV dump: hound only patches the RIFF header sizes when the writer
    // is dropped and Drop only runs if the emu thread is joined cleanly.
    let shutdown_requested = Arc::new(AtomicBool::new(false));
    {
        let shutdown = shutdown_requested.clone();
        let proxy = event_loop.create_proxy();
        if let Err(err) = ctrlc::set_handler(move || {
            if shutdown.swap(true, Ordering::Relaxed) {
                // Motherfucker wants to hard exit so let him
                std::process::exit(69);
            }

            tracing::info!("Ctrl+C received, requesting graceful shutdown");
            let _ = proxy.send_event(UserEvent::Shutdown);
        }) {
            tracing::warn!(?err, "failed to install Ctrl+C handler");
        }
    }

    let emu_input = input.clone();
    let savestate_requests = Arc::new(SavestateRequests {
        save: AtomicBool::new(false),
        load: AtomicBool::new(false),
    });
    let savestate_path = gecko::savestate::state_path(game_id.as_deref());

    if let Some(ref path) = args.load_state {
        match emulator.load_state_from_file(std::path::Path::new(path)) {
            Ok(()) => tracing::info!(path, "savestate loaded"),
            Err(err) => tracing::error!(%err, path, "failed to load savestate, booting normally"),
        }
    }

    if let Some(ref id) = game_id {
        let (ppc_c, ppc_s, dsp_c, dsp_s, vtx_c, vtx_s) = emulator.load_jit_cache(id);
        if ppc_c > 0 || dsp_c > 0 || vtx_c > 0 || ppc_s > 0 || dsp_s > 0 || vtx_s > 0 {
            tracing::info!(
                game = id.as_str(),
                ppc_compiled = ppc_c,
                ppc_skipped = ppc_s,
                dsp_compiled = dsp_c,
                dsp_skipped = dsp_s,
                vtx_compiled = vtx_c,
                vtx_skipped = vtx_s,
                "JIT cache loaded",
            );
        }
    }

    let throttle = !args.no_cap;
    let start_gate = Arc::new(AtomicBool::new(!args.wait));
    let emu_start_gate = start_gate.clone();
    let emu_shutdown = shutdown_requested.clone();
    let fifo_record = args.fifo_record.clone();

    let mut input_config = hostinput::InputConfig::default();
    input_config.wii.pointer = Some(args.pointer.clone());
    input_config.wii.nunchuk_attached = Some(!args.no_nunchuk);
    input_config.wii.sideways = Some(args.sideways);

    drop(proxy);
    let emu_savestate_requests = savestate_requests.clone();
    let emu_handle = std::thread::Builder::new()
        .name("emu".into())
        .spawn(move || {
            thread::emu_thread::<SYSTEM>(
                emulator,
                emu_input,
                input_config,
                game_id,
                throttle,
                emu_start_gate,
                emu_shutdown,
                fifo_record,
                savestate_path,
                emu_savestate_requests,
            )
        })
        .expect("failed to spawn emulator thread");

    let mut app = app::App {
        input,
        wii_notice: None,
        window: None,
        state: None,
        present_mode,
        init: Some(app::AppInit {
            instance,
            adapter,
            device,
            queue,
            renderer,
            surface_format,
        }),
        _audio_stream: audio_stream,
        shutdown_requested,
        start_gate,
        savestate_requests,
        #[cfg(feature = "fps-counter")]
        fps_shared,
    };
    event_loop.run_app(&mut app).unwrap();

    if let Err(err) = emu_handle.join() {
        tracing::error!(?err, "emu thread panicked");
    }

    std::mem::forget(app);
}

fn install_audio_sink<const SYSTEM: SystemId>(args: &Args, emulator: &mut System<SYSTEM>) -> Option<cpal::Stream> {
    let emulated_rate = emulator.ai.control.aid_sample_rate_hz();

    let mut sinks: Vec<Box<dyn AudioSink>> = Vec::new();
    let mut stream: Option<cpal::Stream> = None;

    if !args.no_audio {
        match audio::open(emulated_rate) {
            Ok(backend) => {
                sinks.push(Box::new(backend.sink));
                stream = Some(backend.stream);
            }
            Err(err) => {
                tracing::warn!(?err, "Failed to open CPAL output; running silent");
            }
        }
    }

    #[cfg(feature = "audio-wav-dump")]
    sinks.push(Box::new(WavAudioSink::create("dump.wav", emulated_rate)));

    emulator.audio_sink = match sinks.len() {
        0 => Box::new(EmptyAudioSink),
        1 => sinks.into_iter().next().unwrap(),
        _ => Box::new(MultiplexAudioSink::new(sinks)),
    };

    stream
}

#[inline(always)]
fn set_bit<T: std::ops::BitOrAssign + std::ops::BitAndAssign + std::ops::Not<Output = T> + Copy>(
    bits: &mut T,
    mask: T,
    on: bool,
) {
    if on {
        *bits |= mask;
    } else {
        *bits &= !mask;
    }
}

fn update_pad(pad: &mut PadStatus, key: KeyCode, pressed: bool) {
    match key {
        // Analog stick
        KeyCode::ArrowUp => pad.stick_y = if pressed { STICK_MAX } else { STICK_CENTER },
        KeyCode::ArrowDown => pad.stick_y = if pressed { STICK_MIN } else { STICK_CENTER },
        KeyCode::ArrowLeft => pad.stick_x = if pressed { STICK_MIN } else { STICK_CENTER },
        KeyCode::ArrowRight => pad.stick_x = if pressed { STICK_MAX } else { STICK_CENTER },

        // Face buttons
        KeyCode::KeyX => self::set_bit(&mut pad.buttons, pad::A, pressed),
        KeyCode::KeyZ => self::set_bit(&mut pad.buttons, pad::B, pressed),
        KeyCode::KeyC => self::set_bit(&mut pad.buttons, pad::X, pressed),
        KeyCode::KeyV => self::set_bit(&mut pad.buttons, pad::Y, pressed),
        KeyCode::Enter => self::set_bit(&mut pad.buttons, pad::START, pressed),

        // Triggers
        KeyCode::KeyA => {
            self::set_bit(&mut pad.buttons, pad::L, pressed);
            pad.trigger_left = if pressed { TRIGGER_MAX } else { TRIGGER_MIN };
        }
        KeyCode::KeyS => {
            self::set_bit(&mut pad.buttons, pad::R, pressed);
            pad.trigger_right = if pressed { TRIGGER_MAX } else { TRIGGER_MIN };
        }
        KeyCode::KeyD => self::set_bit(&mut pad.buttons, pad::Z, pressed),

        // D-pad
        KeyCode::KeyI => self::set_bit(&mut pad.buttons, pad::DPAD_UP, pressed),
        KeyCode::KeyK => self::set_bit(&mut pad.buttons, pad::DPAD_DOWN, pressed),
        KeyCode::KeyJ => self::set_bit(&mut pad.buttons, pad::DPAD_LEFT, pressed),
        KeyCode::KeyL => self::set_bit(&mut pad.buttons, pad::DPAD_RIGHT, pressed),

        _ => {}
    }
}

pub fn update_wiimote_keys(buttons: &mut u16, key: KeyCode, pressed: bool) {
    let mask = match key {
        KeyCode::Digit1 => wiimote::BTN_ONE,
        KeyCode::Digit2 => wiimote::BTN_TWO,
        KeyCode::Home => wiimote::BTN_HOME,
        KeyCode::Minus => wiimote::BTN_MINUS,
        KeyCode::Equal => wiimote::BTN_PLUS,
        KeyCode::ArrowUp => wiimote::BTN_UP,
        KeyCode::ArrowDown => wiimote::BTN_DOWN,
        KeyCode::ArrowLeft => wiimote::BTN_LEFT,
        KeyCode::ArrowRight => wiimote::BTN_RIGHT,
        _ => return,
    };
    self::set_bit(buttons, mask, pressed);
}

pub fn update_wiimote_motion_keys(shake: &mut bool, key: KeyCode, pressed: bool) {
    if let KeyCode::ShiftLeft = key {
        *shake = pressed;
    }
}

pub fn update_nunchuk_keys(buttons: &mut u8, stick_x: &mut u8, stick_y: &mut u8, key: KeyCode, pressed: bool) {
    use wiimote::{NUNCHUK_STICK_CENTER as C, NUNCHUK_STICK_MAX as MAX, NUNCHUK_STICK_MIN as MIN};
    match key {
        KeyCode::KeyW => *stick_y = if pressed { MAX } else { C },
        KeyCode::KeyS => *stick_y = if pressed { MIN } else { C },
        KeyCode::KeyA => *stick_x = if pressed { MIN } else { C },
        KeyCode::KeyD => *stick_x = if pressed { MAX } else { C },
        KeyCode::KeyQ => self::set_bit(buttons, wiimote::NUNCHUK_BTN_Z, pressed),
        KeyCode::KeyE => self::set_bit(buttons, wiimote::NUNCHUK_BTN_C, pressed),
        _ => {}
    }
}
