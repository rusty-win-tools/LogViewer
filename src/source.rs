use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{
        fs::{FileExt, MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    sync::Arc,
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
        GetFileInformationByHandle,
    },
    System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
};

const SKIP: u32 = FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
    | FILE_ATTRIBUTE_RECALL_ON_OPEN;
const FLAGS: u32 = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL;

fn normal_name(name: &str) -> bool {
    if name.contains(':') || name.ends_with([' ', '.']) {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

fn drive(path: &Path) -> io::Result<u8> {
    let mut parts = path.components();
    if let Some(Component::Prefix(prefix)) = parts.next()
        && let Prefix::Disk(letter) = prefix.kind()
        && parts.next() == Some(Component::RootDir)
        && path.file_name().is_some()
        && parts
            .all(|p| matches!(p, Component::Normal(name) if name.to_str().is_some_and(normal_name)))
    {
        return Ok(letter);
    }
    Err(io::Error::other("Choose a regular file on a local drive."))
}

pub fn guard_parents(path: &Path) -> io::Result<Vec<File>> {
    let letter = drive(path)?;
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    if !matches!(
        unsafe { GetDriveTypeW(root.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK
    ) {
        return Err(io::Error::other(
            "Network and unavailable drives aren't supported.",
        ));
    }
    let mut parents: Vec<_> = path.ancestors().skip(1).collect();
    parents.reverse();
    let mut guards = Vec::with_capacity(parents.len());
    for parent in parents {
        let guard = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FLAGS | FILE_FLAG_BACKUP_SEMANTICS)
            .open(parent)?;
        let info = guard.metadata()?;
        if !info.is_dir() || info.file_attributes() & SKIP != 0 {
            return Err(io::Error::other(
                "Choose a local folder without links or offline placeholders.",
            ));
        }
        guards.push(guard);
    }
    Ok(guards)
}

pub fn read_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "The log shrank during a read.",
                ));
            }
            Ok(n) => {
                offset += n as u64;
                buf = &mut buf[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileId {
    volume: u32,
    index: u64,
}

fn file_id(file: &File) -> io::Result<FileId> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(FileId {
        volume: info.dwVolumeSerialNumber,
        index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    })
}

#[derive(Debug)]
pub struct Stamp {
    pub path: PathBuf,
    pub len: u64,
    id: FileId,
    modified: u64,
    head: Vec<u8>,
    tail: Vec<u8>,
}

impl Stamp {
    // Compare samples at the old boundary too: a copy/truncate writer may
    // already have grown the same file beyond its previous length.
    pub fn still_matches(&self, file: &File) -> io::Result<bool> {
        let info = file.metadata()?;
        if info.len() < self.len
            || file_id(file)? != self.id
            || (info.len() == self.len && info.last_write_time() != self.modified)
        {
            return Ok(false);
        }
        let mut sample = [0; 4096];
        read_at(file, 0, &mut sample[..self.head.len()])?;
        if sample[..self.head.len()] != self.head {
            return Ok(false);
        }
        read_at(
            file,
            self.len - self.tail.len() as u64,
            &mut sample[..self.tail.len()],
        )?;
        Ok(sample[..self.tail.len()] == self.tail)
    }
}

pub struct Source {
    pub file: File,
    pub stamp: Arc<Stamp>,
}

impl Source {
    pub fn open(path: &Path) -> io::Result<Self> {
        let _guards = guard_parents(path)?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FLAGS)
            .open(path)?;
        let info = file.metadata()?;
        if !info.is_file() || info.file_attributes() & SKIP != 0 {
            return Err(io::Error::other(
                "Not a regular local file, or a link or offline placeholder.",
            ));
        }
        let len = info.len();
        let mut head = vec![0; len.min(4096) as usize];
        read_at(&file, 0, &mut head)?;
        if head.contains(&0) || head.starts_with(&[0xff, 0xfe]) || head.starts_with(&[0xfe, 0xff]) {
            return Err(io::Error::other(
                "This looks like binary or UTF-16 data. Choose a UTF-8 text log.",
            ));
        }
        let mut tail = vec![0; len.saturating_sub(head.len() as u64).min(512) as usize];
        read_at(&file, len - tail.len() as u64, &mut tail)?;
        let stamp = Arc::new(Stamp {
            path: path.to_owned(),
            len,
            id: file_id(&file)?,
            modified: info.last_write_time(),
            head,
            tail,
        });
        Ok(Self { file, stamp })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Fixture;
    use std::fs;

    #[test]
    fn only_regular_local_text_paths() {
        for path in [
            r"\\host\share\a.log",
            r"\\?\UNC\host\share\file",
            r"\\.\pipe\a",
            r"relative",
            r"C:\log:stream",
            r"C:\logs\COM2.log",
        ] {
            assert!(drive(Path::new(path)).is_err());
        }
        let dir = Fixture::new();
        let path = dir.path.join("binary.log");
        fs::write(&path, b"one\x00two").unwrap();
        assert!(Source::open(&path).is_err());
        assert!(Source::open(&dir.path).is_err());
    }
}
