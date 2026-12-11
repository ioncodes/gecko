use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

enum Node {
    Dir,
    File(Arc<Mutex<Vec<u8>>>),
}

static NODES: Mutex<BTreeMap<PathBuf, Node>> = Mutex::new(BTreeMap::new());
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            _ => {}
        }
    }
    out
}

fn parent_is_dir(nodes: &BTreeMap<PathBuf, Node>, path: &Path) -> bool {
    path.parent()
        .is_none_or(|parent| parent.as_os_str().is_empty() || matches!(nodes.get(parent), Some(Node::Dir)))
}

pub struct Metadata {
    dir: bool,
    len: u64,
}

impl Metadata {
    pub fn is_dir(&self) -> bool {
        self.dir
    }

    pub fn is_file(&self) -> bool {
        !self.dir
    }

    pub fn len(&self) -> u64 {
        self.len
    }
}

pub fn metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    let path = self::normalize(path.as_ref());
    if path.as_os_str().is_empty() {
        return Ok(Metadata { dir: true, len: 0 });
    }

    match NODES.lock().unwrap().get(&path) {
        Some(Node::Dir) => Ok(Metadata { dir: true, len: 0 }),
        Some(Node::File(data)) => Ok(Metadata {
            dir: false,
            len: data.lock().unwrap().len() as u64,
        }),
        None => Err(ErrorKind::NotFound.into()),
    }
}

pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    self::metadata(path.as_ref())?;
    Ok(self::normalize(path.as_ref()))
}

pub fn create_dir(path: impl AsRef<Path>) -> io::Result<()> {
    let path = self::normalize(path.as_ref());
    let mut nodes = NODES.lock().unwrap();

    if nodes.contains_key(&path) {
        return Err(ErrorKind::AlreadyExists.into());
    }
    if !self::parent_is_dir(&nodes, &path) {
        return Err(ErrorKind::NotFound.into());
    }

    nodes.insert(path, Node::Dir);
    GENERATION.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

pub fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    let path = self::normalize(path.as_ref());
    let mut nodes = NODES.lock().unwrap();

    let mut ancestors: Vec<&Path> = path.ancestors().filter(|a| !a.as_os_str().is_empty()).collect();
    ancestors.reverse();

    for ancestor in ancestors {
        match nodes.get(ancestor) {
            Some(Node::Dir) => {}
            Some(Node::File(_)) => return Err(ErrorKind::NotADirectory.into()),
            None => {
                nodes.insert(ancestor.to_path_buf(), Node::Dir);
                GENERATION.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    Ok(())
}

pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    match NODES.lock().unwrap().get(&self::normalize(path.as_ref())) {
        Some(Node::File(data)) => Ok(data.lock().unwrap().clone()),
        Some(Node::Dir) => Err(ErrorKind::IsADirectory.into()),
        None => Err(ErrorKind::NotFound.into()),
    }
}

pub fn write(path: impl AsRef<Path>, contents: impl Into<Vec<u8>>) -> io::Result<()> {
    let path = self::normalize(path.as_ref());
    let mut nodes = NODES.lock().unwrap();

    match nodes.get(&path) {
        Some(Node::File(data)) => *data.lock().unwrap() = contents.into(),
        Some(Node::Dir) => return Err(ErrorKind::IsADirectory.into()),
        None if !self::parent_is_dir(&nodes, &path) => return Err(ErrorKind::NotFound.into()),
        None => {
            nodes.insert(path, Node::File(Arc::new(Mutex::new(contents.into()))));
        }
    }

    GENERATION.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

pub fn remove_file(path: impl AsRef<Path>) -> io::Result<()> {
    let path = self::normalize(path.as_ref());
    let mut nodes = NODES.lock().unwrap();

    match nodes.get(&path) {
        Some(Node::File(_)) => {
            nodes.remove(&path);
            GENERATION.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        Some(Node::Dir) => Err(ErrorKind::IsADirectory.into()),
        None => Err(ErrorKind::NotFound.into()),
    }
}

pub fn remove_dir(path: impl AsRef<Path>) -> io::Result<()> {
    let path = self::normalize(path.as_ref());
    let mut nodes = NODES.lock().unwrap();

    match nodes.get(&path) {
        Some(Node::Dir) if nodes.keys().any(|key| key != &path && key.starts_with(&path)) => {
            Err(ErrorKind::DirectoryNotEmpty.into())
        }
        Some(Node::Dir) => {
            nodes.remove(&path);
            GENERATION.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        Some(Node::File(_)) => Err(ErrorKind::NotADirectory.into()),
        None => Err(ErrorKind::NotFound.into()),
    }
}

pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    let from = self::normalize(from.as_ref());
    let to = self::normalize(to.as_ref());
    let mut nodes = NODES.lock().unwrap();

    if !nodes.contains_key(&from) {
        return Err(ErrorKind::NotFound.into());
    }
    if !self::parent_is_dir(&nodes, &to) {
        return Err(ErrorKind::NotFound.into());
    }

    let moved: Vec<PathBuf> = nodes.keys().filter(|key| key.starts_with(&from)).cloned().collect();
    for key in moved {
        let node = nodes.remove(&key).unwrap();
        nodes.insert(to.join(key.strip_prefix(&from).unwrap()), node);
    }

    GENERATION.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

pub struct DirEntry {
    path: PathBuf,
}

impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    pub fn file_name(&self) -> OsString {
        self.path.file_name().unwrap_or_default().to_owned()
    }
}

pub fn read_dir(path: impl AsRef<Path>) -> io::Result<std::vec::IntoIter<io::Result<DirEntry>>> {
    let path = self::normalize(path.as_ref());
    if !self::metadata(&path)?.is_dir() {
        return Err(ErrorKind::NotADirectory.into());
    }

    let entries: Vec<io::Result<DirEntry>> = NODES
        .lock()
        .unwrap()
        .keys()
        .filter(|key| key.parent() == Some(path.as_path()))
        .map(|key| Ok(DirEntry { path: key.clone() }))
        .collect();

    Ok(entries.into_iter())
}

#[derive(Default)]
pub struct OpenOptions {
    read: bool,
    write: bool,
    create_new: bool,
}

impl OpenOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn read(&mut self, read: bool) -> &mut Self {
        self.read = read;
        self
    }

    pub fn write(&mut self, write: bool) -> &mut Self {
        self.write = write;
        self
    }

    pub fn create_new(&mut self, create_new: bool) -> &mut Self {
        self.create_new = create_new;
        self
    }

    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        let path = self::normalize(path.as_ref());
        let mut nodes = NODES.lock().unwrap();

        let data = match nodes.get(&path) {
            Some(_) if self.create_new => return Err(ErrorKind::AlreadyExists.into()),
            Some(Node::File(data)) => data.clone(),
            Some(Node::Dir) => return Err(ErrorKind::IsADirectory.into()),
            None if !self.create_new || !self::parent_is_dir(&nodes, &path) => {
                return Err(ErrorKind::NotFound.into());
            }
            None => {
                let data = Arc::new(Mutex::new(Vec::new()));
                nodes.insert(path, Node::File(data.clone()));
                GENERATION.fetch_add(1, Ordering::Relaxed);
                data
            }
        };

        Ok(File {
            data,
            position: 0,
            read: self.read,
            write: self.write,
        })
    }
}

pub struct File {
    data: Arc<Mutex<Vec<u8>>>,
    position: u64,
    read: bool,
    write: bool,
}

impl File {
    pub fn metadata(&self) -> io::Result<Metadata> {
        Ok(Metadata {
            dir: false,
            len: self.data.lock().unwrap().len() as u64,
        })
    }
}

impl Read for File {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.read {
            return Err(ErrorKind::PermissionDenied.into());
        }

        let data = self.data.lock().unwrap();
        let start = (self.position as usize).min(data.len());
        let count = buf.len().min(data.len() - start);
        buf[..count].copy_from_slice(&data[start..start + count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Write for File {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !self.write {
            return Err(ErrorKind::PermissionDenied.into());
        }

        let mut data = self.data.lock().unwrap();
        let start = self.position as usize;
        let end = start + buf.len();
        if data.len() < end {
            data.resize(end, 0);
        }
        data[start..end].copy_from_slice(buf);
        self.position = end as u64;
        GENERATION.fetch_add(1, Ordering::Relaxed);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for File {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let len = self.data.lock().unwrap().len() as i64;
        let target = match pos {
            SeekFrom::Start(offset) => offset as i64,
            SeekFrom::Current(offset) => self.position as i64 + offset,
            SeekFrom::End(offset) => len + offset,
        };

        if target < 0 {
            return Err(ErrorKind::InvalidInput.into());
        }

        self.position = target as u64;
        Ok(self.position)
    }
}
