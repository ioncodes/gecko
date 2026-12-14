use std::collections::BTreeMap;
use std::fs::{File, FileTimes};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone};
use fatfs::{DefaultTimeProvider, FileSystem, FormatVolumeOptions, FsOptions, LossyOemCpConverter, StdIoWrapper};
use serde::{Deserialize, Serialize};
use tempfile::{NamedTempFile, TempPath};

pub(crate) const SECTOR_SIZE: usize = 512;
pub(crate) const SDHC_SIZE_UNIT: u32 = 1024;
const SD_SECTORS: u32 = 2 * 1024 * 1024;
const SDHC_SECTORS: u32 = (0xFF5F + 1) * SDHC_SIZE_UNIT;
const PAGE_SIZE: usize = 64 * 1024;

const TIMESTAMPS_FILE: &str = ".gecko-timestamps.json";

type SdDirectory<'a, 'b> = fatfs::Dir<'a, StdIoWrapper<&'b mut CardImage>, DefaultTimeProvider, LossyOemCpConverter>;
type SdFile<'a, 'b> = fatfs::File<'a, StdIoWrapper<&'b mut CardImage>, DefaultTimeProvider, LossyOemCpConverter>;

type Timestamps = BTreeMap<String, FileTimestamps>;

#[derive(Serialize, Deserialize)]
struct FileTimestamps {
    created: NaiveDateTime,
    modified: NaiveDateTime,
}

struct SourceFile {
    path: PathBuf,
    len: u64,
    changed: bool,
}

struct CardImage {
    metadata: BTreeMap<u64, Box<[u8]>>,
    sources: BTreeMap<u64, SourceFile>,
    open_source: Option<(u64, File)>,
    changes: File,
    changed_pages: BTreeMap<u64, u64>,
    position: u64,
    size: u64,
}

impl CardImage {
    fn read_original(&mut self, start: u64, buf: &mut [u8]) -> io::Result<()> {
        let page = start / PAGE_SIZE as u64;
        let offset = (start % PAGE_SIZE as u64) as usize;

        if let Some(data) = self.metadata.get(&page) {
            buf.copy_from_slice(&data[offset..offset + buf.len()]);
        } else {
            buf.fill(0);
        }

        let end = start + buf.len() as u64;
        let overlapping = self
            .sources
            .range(..end)
            .rev()
            .take_while(|(base, source)| **base + source.len > start);

        for (&base, source) in overlapping {
            let file = match &mut self.open_source {
                Some((id, file)) if *id == base => file,
                open_source => &mut open_source.insert((base, File::open(&source.path)?)).1,
            };

            let first = start.max(base);
            let last = end.min(base + source.len);

            file.seek(SeekFrom::Start(first - base))?;
            file.read_exact(&mut buf[(first - start) as usize..(last - start) as usize])?;
        }

        Ok(())
    }

    fn write_changes(&mut self, mut data: &[u8]) -> io::Result<()> {
        let start = self.position;
        let end = start + data.len() as u64;
        let overlapping = self
            .sources
            .range_mut(..end)
            .rev()
            .take_while(|(base, source)| **base + source.len > start);

        for (_, source) in overlapping {
            source.changed = true;
        }

        while !data.is_empty() {
            let (page, range) = self.next_range(data.len());
            let (chunk, rest) = data.split_at(range.len());

            if let Some(&offset) = self.changed_pages.get(&page) {
                self.changes.seek(SeekFrom::Start(offset + range.start as u64))?;
                self.changes.write_all(chunk)?;
            } else {
                let mut contents = vec![0; PAGE_SIZE];
                self.read_original(page * PAGE_SIZE as u64, &mut contents)?;
                contents[range].copy_from_slice(chunk);

                let offset = self.changes.seek(SeekFrom::End(0))?;
                self.changes.write_all(&contents)?;
                self.changed_pages.insert(page, offset);
            }

            data = rest;
        }

        Ok(())
    }

    fn next_range(&mut self, len: usize) -> (u64, Range<usize>) {
        let page = self.position / PAGE_SIZE as u64;
        let offset = (self.position % PAGE_SIZE as u64) as usize;
        let len = (len.min(PAGE_SIZE - offset) as u64).min(self.size - self.position) as usize;

        self.position += len as u64;
        (page, offset..offset + len)
    }
}

impl Read for CardImage {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let start = self.position;
        let (page, range) = self.next_range(buf.len());
        let len = range.len();

        if let Some(&offset) = self.changed_pages.get(&page) {
            self.changes.seek(SeekFrom::Start(offset + range.start as u64))?;
            self.changes.read_exact(&mut buf[..len])?;
        } else {
            self.read_original(start, &mut buf[..len])?;
        }

        Ok(len)
    }
}

impl Write for CardImage {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let (page, range) = self.next_range(buf.len());
        let len = range.len();

        if !self.metadata.contains_key(&page) && buf[..len].iter().all(|&byte| byte == 0) {
            return Ok(len);
        }

        let data = self
            .metadata
            .entry(page)
            .or_insert_with(|| vec![0; PAGE_SIZE].into_boxed_slice());
        data[range].copy_from_slice(&buf[..len]);

        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for CardImage {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.position = match pos {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
            SeekFrom::End(offset) => self.size.checked_add_signed(offset),
        }
        .filter(|&offset| offset <= self.size)
        .ok_or(io::ErrorKind::InvalidInput)?;

        Ok(self.position)
    }
}

#[derive(Default)]
pub struct SdCard {
    image: Option<CardImage>,
    path: PathBuf,
    high_capacity: bool,
}

impl SdCard {
    pub fn from_folder(path: &Path, high_capacity: bool) -> io::Result<Self> {
        let timestamps: Timestamps = std::fs::read_to_string(path.join(TIMESTAMPS_FILE))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();

        let sectors = if high_capacity { SDHC_SECTORS } else { SD_SECTORS };
        let mut stream = CardImage {
            metadata: BTreeMap::new(),
            sources: BTreeMap::new(),
            open_source: None,
            changes: tempfile::tempfile()?,
            changed_pages: BTreeMap::new(),
            position: 0,
            size: sectors as u64 * SECTOR_SIZE as u64,
        };

        fatfs::format_volume(
            &mut StdIoWrapper::new(&mut stream),
            FormatVolumeOptions::new()
                .fat_type(fatfs::FatType::Fat32)
                .bytes_per_sector(SECTOR_SIZE as u16),
        )?;

        let img = FileSystem::new(&mut stream, FsOptions::new())?;
        let mut sources = BTreeMap::new();
        index_folder(path, &img.root_dir(), "", &timestamps, &mut sources)?;
        img.unmount()?;

        stream.sources = sources;

        Ok(Self {
            image: Some(stream),
            path: path.to_path_buf(),
            high_capacity,
        })
    }

    pub fn is_inserted(&self) -> bool {
        self.image.is_some()
    }

    pub(crate) fn is_sdhc(&self) -> bool {
        self.high_capacity
    }

    pub(crate) fn sectors(&self) -> u32 {
        let image = self.image.as_ref().expect("SD card command without an inserted card");
        (image.size / SECTOR_SIZE as u64) as u32
    }

    fn transfer(&mut self, start: u64, len: usize) -> &mut CardImage {
        let image = self.image.as_mut().expect("SD card command without an inserted card");
        assert!(start + len as u64 <= image.size, "SD transfer exceeds card capacity");

        image.position = start;
        image
    }

    pub(crate) fn read_blocks(&mut self, offset: u64, len: usize) -> Vec<u8> {
        let mut data = vec![0; len];
        self.transfer(offset, len)
            .read_exact(&mut data)
            .expect("SD card read failed");
        data
    }

    pub(crate) fn write_blocks(&mut self, offset: u64, data: &[u8]) {
        self.transfer(offset, data.len())
            .write_changes(data)
            .expect("SD card write failed");
    }

    fn write_back(&mut self) -> io::Result<()> {
        let Some(mut stream) = self.image.take() else {
            return Ok(());
        };

        if stream.changed_pages.is_empty() {
            return Ok(());
        }

        let originals = stream
            .sources
            .iter()
            .filter(|(_, file)| !file.changed)
            .map(|(&start, file)| (file.path.clone(), (start, file.len)))
            .collect();

        stream.rewind()?;

        let img = FileSystem::new(&mut stream, FsOptions::new())?;

        let mut timestamps = Timestamps::new();
        let mut pending = Vec::new();
        extract_folder(
            &img.root_dir(),
            &self.path,
            "",
            &mut timestamps,
            &originals,
            &mut pending,
        )?;

        img.unmount()?;
        drop(stream);

        for (file, path) in pending {
            file.persist(path)?;
        }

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

fn contiguous_start(file: &mut SdFile<'_, '_>) -> io::Result<Option<u64>> {
    let mut extents = file.extents();
    let Some(first) = extents.next().transpose()? else {
        return Ok(None);
    };

    let mut next = first.offset + first.size as u64;

    for extent in extents {
        let extent = extent?;
        if extent.offset != next {
            return Ok(None);
        }

        next += extent.size as u64;
    }

    Ok(Some(first.offset))
}

fn index_folder(
    source: &Path,
    dir: &SdDirectory<'_, '_>,
    prefix: &str,
    timestamps: &Timestamps,
    sources: &mut BTreeMap<u64, SourceFile>,
) -> io::Result<()> {
    for entry in source.read_dir()? {
        let path = entry?.path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if prefix.is_empty() && name == TIMESTAMPS_FILE {
            continue;
        }

        let metadata = path.metadata()?;
        if metadata.is_dir() {
            index_folder(
                &path,
                &dir.create_dir(name)?,
                &format!("{prefix}{name}/"),
                timestamps,
                sources,
            )?;
        } else {
            if metadata.len() > u32::MAX as u64 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} exceeds the FAT32 file size limit", path.display()),
                ));
            }

            let mut file = dir.create_file(name)?;
            io::copy(&mut io::repeat(0).take(metadata.len()), &mut file)?;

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
            file.set_attributes(fatfs::FileAttributes::ARCHIVE);

            if metadata.len() != 0 {
                let start =
                    contiguous_start(&mut file)?.ok_or_else(|| io::Error::other("fragmented file on new SD card"))?;

                sources.insert(
                    start,
                    SourceFile {
                        path,
                        len: metadata.len(),
                        changed: false,
                    },
                );
            }
        }
    }

    Ok(())
}

fn extract_folder(
    dir: &SdDirectory<'_, '_>,
    target: &Path,
    prefix: &str,
    timestamps: &mut Timestamps,
    originals: &BTreeMap<PathBuf, (u64, u64)>,
    pending: &mut Vec<(TempPath, PathBuf)>,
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
            extract_folder(
                &entry.to_dir(),
                &path,
                &format!("{prefix}{name}/"),
                timestamps,
                originals,
                pending,
            )?;
        } else {
            let created = fat_time(entry.created().date, entry.created().time);
            let modified = fat_time(entry.modified().date, entry.modified().time);
            let accessed = fat_time(entry.accessed(), fatfs::Time::new(0, 0, 0, 0));
            if let (Some(created), Some(modified)) = (created, modified) {
                timestamps.insert(format!("{prefix}{name}"), FileTimestamps { created, modified });
            }

            let mut source = entry.to_file();
            if let Some(&(start, len)) = originals.get(&path)
                && len == entry.len()
                && contiguous_start(&mut source)? == Some(start)
            {
                continue;
            }

            let mut file = NamedTempFile::new_in(target)?;
            io::copy(&mut source, &mut file)?;

            let host_time =
                |time: Option<NaiveDateTime>| Some(SystemTime::from(Local.from_local_datetime(&time?).earliest()?));
            let mut times = FileTimes::new();

            if let Some(modified) = host_time(modified) {
                times = times.set_modified(modified);
            }

            if let Some(accessed) = host_time(accessed) {
                times = times.set_accessed(accessed);
            }

            if let Err(error) = file.as_file().set_times(times) {
                tracing::warn!(%error, path = %path.display(), "failed to restore SD file times");
            }

            pending.push((file.into_temp_path(), path));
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
