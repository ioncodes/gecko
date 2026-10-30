use crate::audio::AudioSink;
use crate::system::{System, SystemId};

#[derive(Clone, Debug)]
#[cfg_attr(feature = "clap", derive(clap::Args))]
pub struct DebugOptions {
    /// Enable periodic heatmap CSV dumps
    #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
    #[cfg_attr(feature = "clap", arg(long))]
    pub heatmap: bool,

    /// Frames between heatmap CSV writes
    #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
    #[cfg_attr(feature = "clap", arg(long, default_value_t = 60))]
    pub heatmap_interval_frames: u32,

    /// Output directory for heatmap CSV files
    #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
    #[cfg_attr(feature = "clap", arg(long, default_value = "./profile-dumps"))]
    pub heatmap_out: std::path::PathBuf,

    /// Top-K rows per heatmap CSV
    #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
    #[cfg_attr(feature = "clap", arg(long, default_value_t = 64))]
    pub heatmap_top_k: usize,

    /// Append per-second emu FPS samples to a CSV at this path
    #[cfg(feature = "fps-counter")]
    #[cfg_attr(feature = "clap", arg(long))]
    pub fps_log: Option<std::path::PathBuf>,

    /// Write all emulated audio to this WAV file
    #[cfg(feature = "audio-wav-dump")]
    #[cfg_attr(feature = "clap", arg(long, default_value = "dump.wav"))]
    pub wav_dump: std::path::PathBuf,
}

impl DebugOptions {
    #[allow(unused_variables)]
    pub fn apply<const SYSTEM: SystemId>(&self, emulator: &mut System<SYSTEM>) {
        #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
        self.apply_heatmap(emulator);

        #[cfg(feature = "fps-counter")]
        self.apply_fps_log(emulator);
    }

    #[allow(unused_variables, unused_mut)]
    pub fn audio_sinks(&self, emulated_rate: u32) -> Vec<Box<dyn AudioSink>> {
        let mut sinks: Vec<Box<dyn AudioSink>> = Vec::new();

        #[cfg(feature = "audio-wav-dump")]
        sinks.push(self.wav_dump_sink(emulated_rate));

        sinks
    }

    #[cfg(any(feature = "jit-stats", feature = "gx-stats"))]
    fn apply_heatmap<const SYSTEM: SystemId>(&self, emulator: &mut System<SYSTEM>) {
        emulator.heatmap = crate::profile::HeatmapConfig {
            enabled: self.heatmap,
            interval_frames: self.heatmap_interval_frames,
            out_dir: self.heatmap_out.clone(),
            top_k: self.heatmap_top_k,
        };
    }

    #[cfg(feature = "fps-counter")]
    fn apply_fps_log<const SYSTEM: SystemId>(&self, emulator: &mut System<SYSTEM>) {
        if let Some(path) = &self.fps_log {
            emulator.fps_counter.log_path = Some(path.clone());
            let _ = std::fs::write(path, "wall_secs,fps,native_pct,vsyncs\n");
        }
    }

    #[cfg(feature = "audio-wav-dump")]
    fn wav_dump_sink(&self, emulated_rate: u32) -> Box<dyn AudioSink> {
        Box::new(crate::audio::WavAudioSink::create(self.wav_dump.clone(), emulated_rate))
    }
}
