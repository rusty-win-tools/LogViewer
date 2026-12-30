use crate::{
    filter::{Detail, Filter},
    lines::{CHUNK, Span, Stream},
    source::{Source, Stamp, guard_parents, read_at},
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::MoveFileW;

pub enum Rows {
    Matches(Arc<Stamp>, Filter, u64),
    Selected(Arc<Stamp>, Span),
    Bookmarks(Vec<Arc<Detail>>),
}

#[derive(Default)]
struct Progress {
    cancelled: AtomicBool,
    processed: AtomicU64,
}

impl Progress {
    fn check(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Export cancelled.",
            ))
        } else {
            Ok(())
        }
    }

    fn set(&self, n: u64) {
        self.processed.store(n, Ordering::Relaxed);
    }
}

fn copy_bytes(
    file: &File,
    offset: u64,
    len: u64,
    writer: &mut impl Write,
    progress: &Progress,
    base: u64,
) -> io::Result<()> {
    let mut buffer = vec![0; CHUNK];
    let mut done = 0;
    while done < len {
        progress.check()?;
        let amount = (len - done).min(CHUNK as u64) as usize;
        read_at(file, offset + done, &mut buffer[..amount])?;
        writer.write_all(&buffer[..amount])?;
        done += amount as u64;
        progress.set(base + done);
    }
    Ok(())
}

fn changed() -> io::Error {
    io::Error::other("The source changed. Refresh the log and export again.")
}

impl Rows {
    fn total(&self) -> u64 {
        match self {
            Self::Matches(stamp, ..) => stamp.len,
            Self::Selected(_, span) => span.len,
            Self::Bookmarks(rows) => rows.len() as u64,
        }
    }

    fn write(&self, writer: &mut impl Write, progress: &Progress) -> io::Result<u64> {
        let stamp = match self {
            Self::Matches(stamp, ..) | Self::Selected(stamp, _) => stamp,
            Self::Bookmarks(rows) => {
                for (i, row) in rows.iter().enumerate() {
                    progress.check()?;
                    writer.write_all(row.raw.as_bytes())?;
                    writer.write_all(b"\r\n")?;
                    progress.set(i as u64 + 1);
                }
                return Ok(rows.len() as u64);
            }
        };
        let file = Source::open(&stamp.path)?.file;
        if !stamp.still_matches(&file)? {
            return Err(changed());
        }
        let count = match self {
            Self::Selected(_, span) => {
                if span.end() > stamp.len {
                    return Err(changed());
                }
                copy_bytes(&file, span.offset, span.len, writer, progress, 0)?;
                1
            }
            Self::Matches(_, filter, expected) => {
                if filter.all() {
                    copy_bytes(&file, 0, stamp.len, writer, progress, 0)?;
                } else {
                    let mut stream = Stream::new();
                    let mut count = 0;
                    while stream.position < stamp.len {
                        progress.check()?;
                        stream.step(&file, stamp.len, |line| {
                            if filter.matches(line) {
                                if line.span.clipped() {
                                    copy_bytes(
                                        &file,
                                        line.span.offset,
                                        line.span.len,
                                        writer,
                                        progress,
                                        line.span.offset,
                                    )?;
                                } else {
                                    writer.write_all(line.bytes)?;
                                }
                                count += 1;
                            }
                            Ok(())
                        })?;
                        progress.set(stream.position);
                    }
                    if count != *expected {
                        return Err(changed());
                    }
                }
                *expected
            }
            Self::Bookmarks(_) => unreachable!(),
        };
        if !stamp.still_matches(&file)? {
            return Err(changed());
        }
        Ok(count)
    }
}

struct Pending {
    path: PathBuf,
    committed: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn save(path: &Path, rows: &Rows, progress: &Progress) -> io::Result<u64> {
    progress.check()?;
    let _guards = guard_parents(path)?;
    match fs::symlink_metadata(path) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Choose a new name. Existing files are never overwritten.",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pending = path.with_file_name(format!(
        ".rusty-export-{}-{nonce}.pending",
        std::process::id()
    ));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(&pending)?;
    let mut pending = Pending {
        path: pending,
        committed: false,
    };
    let mut writer = BufWriter::with_capacity(CHUNK, file);
    let count = rows.write(&mut writer, progress)?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    drop(writer);
    progress.check()?;
    // MoveFileW commits the neighboring file without replacing a name that
    // appeared after the initial check (including a log that just rotated).
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from = wide(&pending.path);
    let to = wide(path);
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    pending.committed = true;
    Ok(count)
}

pub struct Export {
    pub path: PathBuf,
    total: u64,
    progress: Arc<Progress>,
    task: Option<JoinHandle<io::Result<u64>>>,
}

impl Export {
    pub fn start(path: PathBuf, rows: Rows) -> io::Result<Self> {
        let total = rows.total();
        let progress = Arc::new(Progress::default());
        let state = progress.clone();
        let destination = path.clone();
        let task = thread::Builder::new()
            .name("Log export".into())
            .spawn(move || save(&destination, &rows, &state))?;
        Ok(Self {
            path,
            total,
            progress,
            task: Some(task),
        })
    }

    pub fn fraction(&self) -> f32 {
        self.progress.processed.load(Ordering::Relaxed) as f32 / self.total.max(1) as f32
    }

    pub fn cancel(&self) {
        self.progress.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn result(&mut self) -> Option<io::Result<u64>> {
        if !self.task.as_ref()?.is_finished() {
            return None;
        }
        Some(
            self.task
                .take()?
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("Export stopped unexpectedly."))),
        )
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        self.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{filter::Query, fixture::Fixture};

    #[test]
    fn filtered_export_keeps_complete_bytes_and_snapshot_boundary() {
        let dir = Fixture::new();
        let source = dir.path.join("in.log");
        let out = dir.path.join("filtered.log");
        let huge = format!("WARN {}\r\n", "A".repeat(CHUNK + 16));
        let all = format!("info\n{huge}skip\r\nWARN tail");
        fs::write(&source, &all).unwrap();
        let stamp = Source::open(&source).unwrap().stamp;
        OpenOptions::new()
            .append(true)
            .open(&source)
            .unwrap()
            .write_all(b" newer\n")
            .unwrap();
        let filter = Filter::compile(&Query {
            text: "warn".into(),
            ..Default::default()
        })
        .unwrap();
        let progress = Progress::default();
        let rows = Rows::Matches(stamp.clone(), filter, 2);
        assert_eq!(save(&out, &rows, &progress).unwrap(), 2);
        assert_eq!(
            fs::read_to_string(&out).unwrap(),
            format!("{huge}WARN tail")
        );
        assert!(save(&source, &rows, &progress).is_err());
        assert_eq!(fs::read_to_string(&source).unwrap(), all + " newer\n");
        let single = dir.path.join("selected.log");
        let selected = Rows::Selected(
            stamp,
            Span {
                offset: 5,
                len: huge.len() as u64,
                complete: true,
            },
        );
        save(&single, &selected, &progress).unwrap();
        assert_eq!(fs::read_to_string(&single).unwrap(), huge);
    }

    #[test]
    fn changed_input_and_cancellation_leave_no_output_or_staging_file() {
        let dir = Fixture::new();
        let source = dir.path.join("in.log");
        fs::write(&source, "before").unwrap();
        let stamp = Source::open(&source).unwrap().stamp;
        let rows = Rows::Matches(stamp, Filter::compile(&Query::default()).unwrap(), 1);
        fs::write(&source, "after!").unwrap();
        let progress = Progress::default();
        let path = dir.path.join("out.log");
        assert!(save(&path, &rows, &progress).is_err());
        progress.cancelled.store(true, Ordering::Relaxed);
        assert_eq!(
            save(&path, &rows, &progress).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(fs::read_dir(&dir.path).unwrap().count(), 1);
    }
}
