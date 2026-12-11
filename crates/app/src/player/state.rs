use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use backend_wgpu::capture::CapturedFrame;
use backend_wgpu::sink::{Renderer, TargetAspect};
use gecko::audio::EmptyAudioSink;
use gecko::fps::{self, FpsShared};
use gecko::gamecube::GameCube;
use gecko::hollywood::starlet::hle::usb;
use gecko::sdcard::SdCard;
use gecko::wii::Wii;
use gecko::{ConsoleFiles, HostInput, system};
use iced::keyboard::key::{Code, Physical};
use iced::mouse::Button as MouseButton;
use iced::{Point, Size};

use crate::config::{
    self, BOOT0_FILE, Config, DSP_COEF_FILE, DSP_ROM_FILE, IPL_FILE, MEMCARD_A_FILE, NAND_IMAGE_FILE, OTP_FILE,
    SRAM_FILE,
};
use crate::game::{Format, Game, Platform, SYSTEM_MENU_ID};
use crate::keybinds::{Hotkey, Keymap};
use crate::player::{audio, emu_thread, input};

struct BootParams {
    starlet_lle: Option<ConsoleFiles>,
    disc_path: PathBuf,
    format: Format,
    dsp_path: Option<PathBuf>,
    coef_path: Option<PathBuf>,
    ipl_path: Option<PathBuf>,
    skip_ipl: bool,
    sram_path: Option<PathBuf>,
    memcard_path: Option<PathBuf>,
    execution_mode: gecko::ExecutionMode,
    input_config: hostinput::InputConfig,
    texture_packs: bool,
}

struct Initialized {
    renderer: Renderer,
    _audio_stream: Mutex<Option<cpal::Stream>>,
}

pub struct PlayerState {
    boot: Mutex<Option<BootParams>>,
    initialized: OnceLock<Initialized>,
    shutdown: Arc<AtomicBool>,
    throttle: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    save_state: Arc<AtomicBool>,
    load_state: Arc<AtomicBool>,
    aspect: TargetAspect,
    upscale: u32,
    input: Arc<Mutex<HostInput>>,
    keymap: Mutex<Keymap>,
    input_updates: hostinput::manager::InputUpdates,
    wii_config: Mutex<(hostinput::config::WiiConfig, crate::keybinds::WiiKeysConfig)>,
    platform: Platform,
    boot_error: Option<String>,
    first_frame: Arc<AtomicBool>,
    fps: FpsShared,
    pointer: Mutex<Pointer>,
}

#[derive(Default)]
struct Pointer {
    aim: (f32, f32),
    anchor: Option<Point>,
}

#[derive(Debug, Clone)]
pub enum PlayerStatus {
    Booting,
    Failed(String),
    Ready,
}

impl std::fmt::Debug for PlayerState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlayerState").field("platform", &self.platform).finish()
    }
}

impl PlayerState {
    pub fn new(game: &Game, config: &Config, console_override: Option<&ConsoleFiles>) -> Arc<Self> {
        let aspect = config.aspect.target(game.platform);
        let neutral = match game.platform {
            Platform::Wii => HostInput::wii_neutral().with_wii_options(
                config.input.wii.nunchuk_attached.unwrap_or(true),
                config.input.wii.sideways.unwrap_or(false),
            ),
            Platform::Gcn => HostInput::gc_connected(),
        };

        let system_dir = config.system_dir_resolved();
        let dsp = Config::resolve_in_dir(&config.dsp_rom, &system_dir, DSP_ROM_FILE);
        let coef = Config::resolve_in_dir(&config.dsp_coef, &system_dir, DSP_COEF_FILE);
        let ipl = if config.ipl_hle {
            None
        } else {
            Config::resolve_in_dir(&config.ipl, &system_dir, IPL_FILE)
        };
        let lle_requested = game.platform == Platform::Wii
            && (game.format == Format::Nand || config.starlet_lle || console_override.is_some());
        let starlet_lle = lle_requested
            .then(|| console_override.cloned().or_else(|| config.console_files()))
            .flatten();
        let boot_error = self::validate(game.platform, game.format, &ipl, config.ipl_hle, &system_dir).or_else(|| {
            (lle_requested && starlet_lle.is_none()).then(|| self::missing_console_files(config, game.format))
        });

        Arc::new(Self {
            boot: Mutex::new(Some(BootParams {
                starlet_lle,
                disc_path: game.path.clone(),
                format: game.format,
                dsp_path: dsp,
                coef_path: coef,
                ipl_path: ipl,
                skip_ipl: config.skip_ipl,
                sram_path: config.sram_enabled.then(|| config::data_relative(SRAM_FILE)),
                memcard_path: config.memcard_enabled.then(|| config::data_relative(MEMCARD_A_FILE)),
                execution_mode: config.cpu_mode.into(),
                input_config: config.input.clone(),
                texture_packs: config.texture_packs,
            })),
            initialized: OnceLock::new(),
            shutdown: Arc::new(AtomicBool::new(false)),
            throttle: Arc::new(AtomicBool::new(true)),
            paused: Arc::new(AtomicBool::new(false)),
            save_state: Arc::new(AtomicBool::new(false)),
            load_state: Arc::new(AtomicBool::new(false)),
            aspect,
            upscale: config.upscale,
            input: Arc::new(Mutex::new(neutral)),
            keymap: Mutex::new(config.keyboard.resolve()),
            input_updates: Arc::new(Mutex::new(None)),
            wii_config: Mutex::new((config.input.wii.clone(), config.keyboard.wii.clone())),
            platform: game.platform,
            boot_error,
            first_frame: Arc::new(AtomicBool::new(false)),
            fps: Arc::new(AtomicU64::new(0)),
            pointer: Mutex::new(Pointer::default()),
        })
    }

    pub fn status(&self) -> PlayerStatus {
        if let Some(err) = &self.boot_error {
            return PlayerStatus::Failed(err.clone());
        }
        if self.first_frame.load(Ordering::Relaxed) {
            return PlayerStatus::Ready;
        }
        PlayerStatus::Booting
    }

    pub fn blit(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: (u32, u32),
        load: wgpu::LoadOp<wgpu::Color>,
    ) {
        if let Some(init) = self.initialized.get() {
            init.renderer.blit_into_encoder(encoder, target, size, load);
        }
    }

    pub fn start_boot(this: &Arc<Self>, device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) {
        if this.boot_error.is_some() || this.initialized.get().is_some() {
            return;
        }
        let Some(params) = this.boot.lock().unwrap().take() else {
            return;
        };

        let device = device.clone();
        let queue = queue.clone();
        let state = this.clone();
        std::thread::Builder::new()
            .name("gecko-player".into())
            .spawn(move || self::player_thread(state, params, device, queue, format))
            .expect("spawn player thread");
    }

    pub fn refresh_wii_input(&self, config: &Config) {
        if self.platform != Platform::Wii {
            return;
        }

        let mut current = self.wii_config.lock().unwrap();
        if current.0 == config.input.wii && current.1 == config.keyboard.wii {
            return;
        }

        let mut input = self.input.lock().unwrap();
        *input = input.cleared().with_wii_options(
            config.input.wii.nunchuk_attached.unwrap_or(true),
            config.input.wii.sideways.unwrap_or(false),
        );

        self.keymap.lock().unwrap().wii = config.keyboard.resolve().wii;
        *self.input_updates.lock().unwrap() = Some(config.input.clone());
        *current = (config.input.wii.clone(), config.keyboard.wii.clone());
    }

    pub fn handle_keyboard(&self, key: Code, pressed: bool) {
        let mut input_guard = self.input.lock().unwrap();
        let keymap = self.keymap.lock().unwrap();
        match &mut *input_guard {
            HostInput::Gc(pad) => input::update_pad(pad, &keymap.gc, key, pressed),
            HostInput::Wii {
                wiimote_buttons,
                wiimote_shake,
                nunchuk_buttons,
                nunchuk_stick_x,
                nunchuk_stick_y,
                ..
            } => {
                input::update_wiimote_keys(wiimote_buttons, &keymap.wii, key, pressed);
                input::update_wiimote_motion_keys(wiimote_shake, &keymap.wii, key, pressed);
                input::update_nunchuk_keys(
                    nunchuk_buttons,
                    nunchuk_stick_x,
                    nunchuk_stick_y,
                    &keymap.wii,
                    key,
                    pressed,
                );
            }
        }
    }

    pub fn clear_input(&self) {
        let mut input = self.input.lock().unwrap();
        *input = input.cleared();
    }

    pub fn hotkey(&self, key: Code) -> Option<Hotkey> {
        self.keymap.lock().unwrap().hotkeys.lookup(key)
    }

    pub fn handle_mouse_button(&self, button: MouseButton, pressed: bool) {
        let mask = match button {
            MouseButton::Left => usb::BTN_A,
            MouseButton::Right => usb::BTN_B,
            _ => return,
        };

        let mut input_guard = self.input.lock().unwrap();
        if let HostInput::Wii { wiimote_buttons, .. } = &mut *input_guard {
            if pressed {
                *wiimote_buttons |= mask;
            } else {
                *wiimote_buttons &= !mask;
            }
        }
    }

    pub fn set_ir_pointer(&self, aim: (f32, f32), cursor: Point) {
        *self.pointer.lock().unwrap() = Pointer {
            aim,
            anchor: Some(cursor),
        };
        self.apply_ir_pointer(aim);
    }

    pub fn move_ir_pointer(&self, delta: (f32, f32)) {
        const OVERSCAN: f32 = 0.35;

        let mut pointer = self.pointer.lock().unwrap();
        pointer.aim = (
            (pointer.aim.0 + delta.0).clamp(-OVERSCAN, 1.0 + OVERSCAN),
            (pointer.aim.1 + delta.1).clamp(-OVERSCAN, 1.0 + OVERSCAN),
        );
        let aim = pointer.aim;
        drop(pointer);

        self.apply_ir_pointer(aim);
    }

    pub fn drag_ir_pointer(&self, cursor: Point, picture: Size) {
        let anchor = self.pointer.lock().unwrap().anchor.replace(cursor);

        if let Some(anchor) = anchor {
            let delta = (
                (cursor.x - anchor.x) / picture.width,
                (cursor.y - anchor.y) / picture.height,
            );
            self.move_ir_pointer(delta);
        }
    }

    fn apply_ir_pointer(&self, aim: (f32, f32)) {
        if self.platform != Platform::Wii {
            return;
        }
        let (ir_x, ir_y) = gecko::input::aim_to_ir(aim.0, aim.1);
        let mut input_guard = self.input.lock().unwrap();
        if let HostInput::Wii { ir_pointer, .. } = &mut *input_guard {
            *ir_pointer = Some((ir_x, ir_y));
        }
    }

    pub fn clear_ir_pointer(&self) {
        if self.platform != Platform::Wii {
            return;
        }
        let mut input_guard = self.input.lock().unwrap();
        if let HostInput::Wii { ir_pointer, .. } = &mut *input_guard {
            *ir_pointer = None;
        }
    }

    pub fn fps(&self) -> (f32, f32) {
        fps::read(&self.fps)
    }

    pub fn aspect(&self) -> TargetAspect {
        self.aspect
    }

    pub fn capture_frame(&self) -> Option<CapturedFrame> {
        self.initialized.get().and_then(|init| init.renderer.capture_xfb())
    }

    pub fn toggle_throttle(&self) -> bool {
        !self.throttle.fetch_xor(true, Ordering::Relaxed)
    }

    pub fn toggle_pause(&self) {
        self.paused.fetch_xor(true, Ordering::Relaxed);
    }

    pub fn request_save_state(&self) {
        self.save_state.store(true, Ordering::Relaxed);
    }

    pub fn request_load_state(&self) {
        self.load_state.store(true, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }
}

impl Drop for PlayerState {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }
}

pub fn physical_to_code(physical: &Physical) -> Option<Code> {
    match physical {
        Physical::Code(code) => Some(*code),
        Physical::Unidentified(_) => None,
    }
}

fn player_thread(
    state: Arc<PlayerState>,
    params: BootParams,
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
) {
    tracing::warn!(?format, path = %params.disc_path.display(), "player booting");

    if params.format == Format::Nand {
        let (renderer, sink) = self::create_renderer(&state, device, queue, format);
        let files = params
            .starlet_lle
            .as_ref()
            .expect("System Menu boot requires Starlet LLE files");
        let emu = Wii::boot_system_menu(files, SdCard::default());
        self::finish_boot(state, params, renderer, sink, emu, SYSTEM_MENU_ID.to_owned());
        return;
    }

    let data = match std::fs::read(&params.disc_path) {
        Ok(b) => b,
        Err(err) => {
            tracing::error!(?err, path = %params.disc_path.display(), "read disc");
            return;
        }
    };
    if state.shutdown.load(Ordering::Relaxed) {
        return;
    }

    let (renderer, sink) = self::create_renderer(&state, device, queue, format);

    if params.format == Format::Dol {
        let game_id = gecko::jit::cache::dol_cache_id(&data);
        let dol = image::Dol::parse(data);
        match state.platform {
            Platform::Wii => {
                let emu = Wii::with_image_and_starlet_lle(&dol, params.starlet_lle.as_ref(), SdCard::default());
                self::finish_boot(state, params, renderer, sink, emu, game_id)
            }
            Platform::Gcn => self::finish_boot(state, params, renderer, sink, GameCube::with_image(&dol), game_id),
        }
        return;
    }

    let dvd = image::load_dvd(data);
    let game_id = dvd.header().game_id();

    match state.platform {
        Platform::Wii => {
            let emu = Wii::apploader_hle(dvd).starlet_lle(params.starlet_lle.clone()).build();
            self::finish_boot(state, params, renderer, sink, emu, game_id)
        }
        Platform::Gcn => {
            let emu = self::build_gamecube(dvd, &params);
            self::finish_boot(state, params, renderer, sink, emu, game_id);
        }
    }
}

fn create_renderer(
    state: &PlayerState,
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
) -> (Renderer, backend_wgpu::sink::ThreadedSink) {
    let (renderer, sink) = Renderer::new(device, queue, format, state.aspect, state.upscale);
    let first_frame = state.first_frame.clone();
    renderer.set_frame_ready_callback(move |_| {
        first_frame.store(true, Ordering::Relaxed);
    });

    (renderer, sink)
}

fn finish_boot<const S: gecko::system::SystemId>(
    state: Arc<PlayerState>,
    params: BootParams,
    renderer: Renderer,
    sink: backend_wgpu::sink::ThreadedSink,
    mut emu: gecko::system::System<S>,
    game_id: String,
) {
    if params.texture_packs {
        sink.load_texture_pack(&gecko::paths::resolve("texturepacks"), &game_id);
    }
    self::configure_emu(&mut emu, &params, sink, state.fps.clone());
    if S == system::WII {
        emu.starlet.set_widescreen(state.aspect.is_widescreen());
    }
    emu.apply_host_input(&*state.input.lock().unwrap());

    let audio = self::install_audio_sink(&mut emu);
    let _ = emu.load_jit_cache(&game_id);
    self::set_initialized(&state, renderer, audio, &game_id);

    let savestate_path = gecko::savestate::state_path(Some(&game_id));

    emu_thread::run::<S>(
        emu,
        state.input.clone(),
        params.input_config,
        state.input_updates.clone(),
        Some(game_id),
        state.throttle.clone(),
        state.paused.clone(),
        state.shutdown.clone(),
        savestate_path,
        state.save_state.clone(),
        state.load_state.clone(),
    );
}

fn ensure_internal_dir(path: Option<&Path>) {
    if let Some(dir) = path.and_then(Path::parent)
        && let Err(err) = std::fs::create_dir_all(dir)
    {
        tracing::warn!(?err, dir = %dir.display(), "failed to create internal storage dir");
    }
}

fn build_gamecube(dvd: Box<dyn image::Dvd>, params: &BootParams) -> gecko::system::System<{ system::GC }> {
    let mut emu = match params.ipl_path.as_deref() {
        None => GameCube::with_ipl_hle(dvd),
        Some(ipl_path) => match std::fs::read(ipl_path) {
            Ok(ipl_data) => {
                tracing::warn!(path = %ipl_path.display(), skip_ipl = params.skip_ipl, "booting via real IPL");
                let mut emu = GameCube::with_ipl(&ipl_data, params.skip_ipl);
                emu.insert_dvd(dvd);
                emu
            }
            Err(err) => {
                tracing::warn!(?err, path = %ipl_path.display(), "IPL.bin unreadable; falling back to IPL HLE");
                GameCube::with_ipl_hle(dvd)
            }
        },
    };

    // Persist console SRAM and attach the Slot A memory card when enabled.
    self::ensure_internal_dir(params.sram_path.as_deref().or(params.memcard_path.as_deref()));

    if let Some(sram_path) = &params.sram_path {
        emu.set_sram_path(sram_path.clone());
    }

    if let Some(memcard_path) = &params.memcard_path {
        emu.insert_memory_card(0, Some(memcard_path.clone()), 256);
    }

    emu
}

fn configure_emu<const S: gecko::system::SystemId>(
    emu: &mut gecko::system::System<S>,
    params: &BootParams,
    sink: backend_wgpu::sink::ThreadedSink,
    fps: FpsShared,
) {
    emu.set_execution_mode(params.execution_mode);
    self::load_dsp_roms(emu, params.dsp_path.as_deref(), params.coef_path.as_deref());
    emu.render_sink = Box::new(sink);
    emu.fps_counter.shared = fps;
}

fn set_initialized(state: &Arc<PlayerState>, renderer: Renderer, audio: Option<cpal::Stream>, game_id: &str) {
    let _ = state.initialized.set(Initialized {
        renderer,
        _audio_stream: Mutex::new(audio),
    });
    tracing::warn!(game = %game_id, "player boot complete");
}

fn validate(
    platform: Platform,
    format: Format,
    ipl: &Option<PathBuf>,
    ipl_hle: bool,
    system_dir: &Path,
) -> Option<String> {
    if platform != Platform::Gcn || format == Format::Dol || ipl_hle || ipl.is_some() {
        return None;
    }

    Some(format!(
        "GameCube games require {IPL_FILE}. Enable Settings > Boot > IPL HLE (GameCube) to boot without it.

Place it under {} or set an explicit path in config.toml.",
        system_dir.display(),
    ))
}

fn missing_console_files(config: &Config, format: Format) -> String {
    let purpose = if format == Format::Nand {
        "The Wii System Menu requires"
    } else {
        "Starlet LLE (Wii) is enabled and requires"
    };

    format!(
        "{purpose} {BOOT0_FILE}, {OTP_FILE} and {NAND_IMAGE_FILE}. Import them with Settings > Guided Setup > Show advanced.

Place them under {} or set explicit paths in config.toml.",
        config.starlet_dir_resolved().display(),
    )
}

fn load_dsp_roms<const S: gecko::system::SystemId>(
    emulator: &mut gecko::system::System<S>,
    dsp_path: Option<&Path>,
    coef_path: Option<&Path>,
) {
    if let Some(path) = dsp_path {
        match std::fs::read(path) {
            Ok(data) => emulator.dsp.load_irom(&data),
            Err(err) => tracing::warn!(?err, path = %path.display(), "failed to load DSP IROM"),
        }
    }

    if let Some(path) = coef_path {
        match std::fs::read(path) {
            Ok(data) => emulator.dsp.load_coef(&data),
            Err(err) => tracing::warn!(?err, path = %path.display(), "failed to load DSP coef ROM"),
        }
    }
}

fn install_audio_sink<const S: gecko::system::SystemId>(
    emulator: &mut gecko::system::System<S>,
) -> Option<cpal::Stream> {
    let emulated_rate = emulator.ai.control.aid_sample_rate_hz();
    match audio::open(emulated_rate) {
        Ok(backend) => {
            emulator.audio_sink = Box::new(backend.sink);
            Some(backend.stream)
        }
        Err(err) => {
            tracing::warn!(?err, "failed to open CPAL output; running silent");
            emulator.audio_sink = Box::new(EmptyAudioSink);
            None
        }
    }
}
