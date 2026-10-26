use std::io;
use std::io::Cursor;
use std::path::Path;

use fatfs::{FileSystem, FormatVolumeOptions, FsOptions};

const CAPACITY_UNIT: usize = 256 * 1024;
const MAX_CAPACITY: usize = CAPACITY_UNIT * 4096;

#[derive(Default)]
pub struct SdCard {
    image: Option<Vec<u8>>,
}

impl SdCard {
    pub fn from_folder(path: &Path) -> io::Result<Self> {
        let mut stream = Cursor::new(Vec::with_capacity(MAX_CAPACITY));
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
        })
    }

    pub fn is_inserted(&self) -> bool {
        self.image.is_some()
    }

    pub(crate) fn insert_image(&mut self, image: Vec<u8>) {
        assert!(
            !image.is_empty() && image.len().is_multiple_of(CAPACITY_UNIT) && image.len() <= MAX_CAPACITY,
            "SD card image must be a nonzero multiple of 256 KiB up to 1 GiB"
        );

        self.image = Some(image);
    }

    pub(crate) fn image(&self) -> &[u8] {
        self.image.as_deref().expect("SD card command without an inserted card")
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
