use std::collections::BTreeMap;
use std::fs::{File, FileTimes};
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone};
use fatfs::{DefaultTimeProvider, FileSystem, FormatVolumeOptions, FsOptions, LossyOemCpConverter, StdIoWrapper};
use serde::{Deserialize, Serialize};

const CAPACITY_UNIT: usize = 256 * 1024;
const MAX_CAPACITY: usize = CAPACITY_UNIT * 4096;

const TIMESTAMPS_FILE: &str = ".gecko-timestamps.json";

type SdDirectory<'a, 'b> =
    fatfs::Dir<'a, StdIoWrapper<&'b mut Cursor<Vec<u8>>>, DefaultTimeProvider, LossyOemCpConverter>;

type Timestamps = BTreeMap<String, FileTimestamps>;

#[derive(Serialize, Deserialize)]
struct FileTimestamps {
    created: NaiveDateTime,
    modified: NaiveDateTime,
}

#[derive(Default)]
pub struct SdCard {
    image: Option<Vec<u8>>,
    path: PathBuf,
}

impl SdCard {
    pub fn from_folder(path: &Path) -> io::Result<Self> {
        let timestamps: Timestamps = std::fs::read_to_string(path.join(TIMESTAMPS_FILE))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();

        let mut stream = Cursor::new(vec![0; MAX_CAPACITY]);
        fatfs::format_volume(
            &mut StdIoWrapper::new(&mut stream),
            FormatVolumeOptions::new()
                .fat_type(fatfs::FatType::Fat32)
                .bytes_per_sector(512),
        )?;

        let img = FileSystem::new(&mut stream, FsOptions::new())?;
        copy_folder(path, &img.root_dir(), "", &timestamps)?;
        img.unmount()?;

        Ok(Self {
            image: Some(stream.into_inner()),
            path: path.to_path_buf(),
        })
    }

    pub fn is_inserted(&self) -> bool {
        self.image.is_some()
    }

    pub(crate) fn image(&self) -> &[u8] {
        self.image.as_deref().expect("SD card command without an inserted card")
    }

    pub(crate) fn image_mut(&mut self) -> &mut [u8] {
        self.image
            .as_deref_mut()
            .expect("SD card command without an inserted card")
    }

    fn write_back(&mut self) -> io::Result<()> {
        let Some(image) = self.image.take() else {
            return Ok(());
        };

        let mut stream = Cursor::new(image);
        let img = FileSystem::new(&mut stream, FsOptions::new())?;
        let mut timestamps = Timestamps::new();
        extract_folder(&img.root_dir(), &self.path, "", &mut timestamps)?;
        img.unmount()?;

        serde_json::to_writer_pretty(File::create(self.path.join(TIMESTAMPS_FILE))?, &timestamps)?;

        Ok(())
    }
}

impl Drop for SdCard {
    fn drop(&mut self) {
        if let Err(error) = self.write_back() {
            tracing::error!(%error, path = %self.path.display(), "failed to write back SD card");
        }
    }
}

fn copy_folder(source: &Path, dir: &SdDirectory<'_, '_>, prefix: &str, timestamps: &Timestamps) -> io::Result<()> {
    for entry in source.read_dir()? {
        let path = entry?.path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if prefix.is_empty() && name == TIMESTAMPS_FILE {
            continue;
        }

        if path.is_dir() {
            copy_folder(&path, &dir.create_dir(name)?, &format!("{prefix}{name}/"), timestamps)?;
        } else {
            let mut source = File::open(&path)?;
            let metadata = source.metadata()?;
            let mut file = dir.create_file(name)?;
            io::copy(&mut source, &mut file)?;

            let earliest = NaiveDate::from_ymd_opt(1980, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap();
            let latest = NaiveDate::from_ymd_opt(2107, 12, 31)
                .unwrap()
                .and_hms_milli_opt(23, 59, 59, 999)
                .unwrap();
            let modified = metadata.modified()?;
            let [created, modified, accessed] = [
                metadata.created().unwrap_or(modified),
                modified,
                metadata.accessed().unwrap_or(modified),
            ]
            .map(|time| DateTime::<Local>::from(time).naive_local().clamp(earliest, latest));

            let created = match timestamps.get(&format!("{prefix}{name}")) {
                Some(cached) if cached.modified == modified => cached.created,
                _ => created,
            };

            file.set_created(created.into());
            file.set_modified(modified.into());
            file.set_accessed(accessed.date().into());
        }
    }

    Ok(())
}

fn extract_folder(
    dir: &SdDirectory<'_, '_>,
    target: &Path,
    prefix: &str,
    timestamps: &mut Timestamps,
) -> io::Result<()> {
    std::fs::create_dir_all(target)?;

    for entry in dir.iter() {
        let entry = entry?;
        let name = entry.file_name();
        if name == "." || name == ".." {
            continue;
        }

        let path = target.join(&name);
        if entry.is_dir() {
            extract_folder(&entry.to_dir(), &path, &format!("{prefix}{name}/"), timestamps)?;
        } else {
            let mut file = File::create(&path)?;
            io::copy(&mut entry.to_file(), &mut file)?;

            let created = fat_time(entry.created().date, entry.created().time);
            let modified = fat_time(entry.modified().date, entry.modified().time);
            let accessed = fat_time(entry.accessed(), fatfs::Time::new(0, 0, 0, 0));
            if let (Some(created), Some(modified)) = (created, modified) {
                timestamps.insert(format!("{prefix}{name}"), FileTimestamps { created, modified });
            }

            let host_time =
                |time: Option<NaiveDateTime>| Some(SystemTime::from(Local.from_local_datetime(&time?).earliest()?));
            let mut times = FileTimes::new();
            if let Some(modified) = host_time(modified) {
                times = times.set_modified(modified);
            }
            if let Some(accessed) = host_time(accessed) {
                times = times.set_accessed(accessed);
            }

            if let Err(error) = file.set_times(times) {
                tracing::warn!(%error, path = %path.display(), "failed to restore SD file times");
            }
        }
    }

    Ok(())
}

fn fat_time(date: fatfs::Date, time: fatfs::Time) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(date.year as i32, date.month as u32, date.day as u32)?.and_hms_milli_opt(
        time.hour as u32,
        time.min as u32,
        time.sec as u32,
        time.millis as u32,
    )
}
