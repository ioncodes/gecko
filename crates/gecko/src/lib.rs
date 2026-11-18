pub mod audio;
pub mod common;
pub mod debug;
pub mod dvd;
pub mod flipper;
#[cfg(feature = "fps-counter")]
pub mod fps;
pub mod gamecube;
pub mod gekko;
pub mod hollywood;
pub mod host;
pub mod input;
pub mod ipl;
pub mod jit;
pub mod mmio;
pub mod pacing;
pub mod paths;
#[cfg(any(feature = "jit-stats", feature = "gx-stats", feature = "frame-timings"))]
pub mod profile;
pub mod savestate;
pub mod scheduler;
pub mod sdcard;
pub mod system;
#[cfg(all(target_family = "wasm", target_os = "unknown"))]
pub use memfs as vfs;
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
pub use std::fs as vfs;
pub mod wii;

#[cfg(all(feature = "jit", target_arch = "aarch64"))]
pub(crate) use arm64 as jit_backend;
#[cfg(all(feature = "jit", target_arch = "wasm32"))]
pub(crate) use wasm as jit_backend;
#[cfg(all(feature = "jit", target_arch = "x86_64"))]
pub(crate) use x64 as jit_backend;

pub use gamecube::GameCube;
pub use hollywood::starlet::lle::ConsoleFiles;
pub use input::{HostInput, InputSink};
pub use system::{ExecutionMode, GC, System, SystemId, WII};
pub use wii::Wii;

#[cfg(feature = "hooks")]
pub mod hooks;
