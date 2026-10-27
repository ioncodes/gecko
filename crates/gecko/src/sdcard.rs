use std::io;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use fatfs::{FileSystem, FormatVolumeOptions, FsOptions};

const CAPACITY_UNIT: usize = 256 * 1024;
const MAX_CAPACITY: usize = CAPACITY_UNIT * 4096;

#[derive(Default)]
pub struct SdCard {
    image: Option<Vec<u8>>,
    path: PathBuf,
}

impl SdCard {
    pub fn from_folder(path: &Path) -> io::Result<Self> {
        let mut stream = Cursor::new(vec![0; MAX_CAPACITY]);
        fatfs::format_volume(
            &mut stream,
            FormatVolumeOptions::new()
                .fat_type(fatfs::FatType::Fat32)
                .bytes_per_sector(512),
        )?;

        let img = FileSystem::new(&mut stream, FsOptions::new())?;
        copy_folder(path, &img.root_dir())?;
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
        extract_folder(&img.root_dir(), &self.path)?;
        img.unmount()
    }
}

impl Drop for SdCard {
    fn drop(&mut self) {
        if let Err(error) = self.write_back() {
            tracing::error!(%error, path = %self.path.display(), "failed to write back SD card");
        }
    }
}

fn copy_folder(source: &Path, dir: &fatfs::Dir<'_, &mut Cursor<Vec<u8>>>) -> io::Result<()> {
    for entry in source.read_dir()? {
        let path = entry?.path();
        let name = path.file_name().unwrap().to_str().unwrap();

        if path.is_dir() {
            copy_folder(&path, &dir.create_dir(name)?)?;
        } else {
            let mut file = dir.create_file(name)?;
            io::copy(&mut std::fs::File::open(&path)?, &mut file)?;
        }
    }

    Ok(())
}

fn extract_folder(dir: &fatfs::Dir<'_, &mut Cursor<Vec<u8>>>, target: &Path) -> io::Result<()> {
    std::fs::create_dir_all(target)?;

    for entry in dir.iter() {
        let entry = entry?;
        let name = entry.file_name();
        if name == "." || name == ".." {
            continue;
        }

        let path = target.join(&name);
        if entry.is_dir() {
            extract_folder(&entry.to_dir(), &path)?;
        } else {
            io::copy(&mut entry.to_file(), &mut std::fs::File::create(&path)?)?;
        }
    }

    Ok(())
}
