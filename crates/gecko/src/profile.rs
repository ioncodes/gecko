use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct HeatmapConfig {
    pub enabled: bool,
    pub interval_frames: u32,
    pub out_dir: PathBuf,
    pub top_k: usize,
}

impl Default for HeatmapConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_frames: 60,
            out_dir: PathBuf::from("./profile-dumps"),
            top_k: 64,
        }
    }
}

impl HeatmapConfig {
    pub fn ppc_csv_path(&self) -> PathBuf {
        self.out_dir.join("ppc-heatmap.csv")
    }

    pub fn dsp_csv_path(&self) -> PathBuf {
        self.out_dir.join("dsp-heatmap.csv")
    }
}

pub fn ensure_dir(path: &Path) -> std::io::Result<()> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(path)
}

#[cfg(feature = "jit-stats")]
pub fn resolve_symbol(addr: usize) -> Option<String> {
    let mut name: Option<String> = None;
    backtrace::resolve(addr as *mut std::ffi::c_void, |sym| {
        if name.is_none() {
            if let Some(n) = sym.name() {
                name = Some(format!("{:#}", n));
            }
        }
    });
    name
}

pub fn write_file_atomic(
    path: &Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }

    let tmp = path.with_extension("tmp");
    {
        let mut file = std::fs::File::create(&tmp)?;
        write(&mut file)?;
        file.sync_data().ok();
    }
    std::fs::rename(&tmp, path)
}

#[cfg(feature = "frame-timings")]
pub mod frame_timings {
    use std::cell::Cell;
    use std::time::Instant;

    #[derive(Clone, Copy)]
    pub enum Kind {
        DspCompile,
        VertexCompile,
        DspRun,
        PpcRun,
        StarletRun,
    }

    const KINDS: usize = Kind::StarletRun as usize + 1;

    thread_local! {
        static TOTALS: Cell<[(u64, u64); KINDS]> = const { Cell::new([(0, 0); KINDS]) };
    }

    pub struct Timer {
        kind: Kind,
        start: Instant,
    }

    impl Timer {
        pub fn new(kind: Kind) -> Self {
            Self {
                kind,
                start: Instant::now(),
            }
        }
    }

    impl Drop for Timer {
        fn drop(&mut self) {
            let ns = self.start.elapsed().as_nanos() as u64;

            TOTALS.with(|cell| {
                let mut totals = cell.get();
                totals[self.kind as usize].0 += 1;
                totals[self.kind as usize].1 += ns;
                cell.set(totals);
            });
        }
    }

    pub fn take() -> [(u64, u64); KINDS] {
        TOTALS.with(|cell| cell.replace([(0, 0); KINDS]))
    }
}
