use crate::source::read_at;
use memchr::{memchr, memchr_iter};
use std::{borrow::Cow, fs::File, io, ops::Range};

pub const CHUNK: usize = 256 * 1024;
const BLOCK_LINES: u64 = 256;
const MAX_BLOCKS: usize = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub offset: u64,
    pub len: u64,
    pub complete: bool,
}

impl Span {
    pub fn end(self) -> u64 {
        self.offset + self.len
    }

    pub fn clipped(self) -> bool {
        self.len > CHUNK as u64
    }
}

#[derive(Clone, Copy)]
pub struct Line<'a> {
    pub span: Span,
    pub bytes: &'a [u8],
}

impl<'a> Line<'a> {
    pub fn text(self) -> Cow<'a, str> {
        let mut data = self.bytes;
        if self.span.offset == 0 {
            data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
        }
        if !self.span.clipped() {
            data = data.strip_suffix(b"\n").unwrap_or(data);
            data = data.strip_suffix(b"\r").unwrap_or(data);
        }
        String::from_utf8_lossy(data)
    }
}

pub struct Stream {
    pub position: u64,
    start: u64,
    chunk: Vec<u8>,
    fragment: Vec<u8>,
}

impl Stream {
    pub fn new() -> Self {
        Self {
            position: 0,
            start: 0,
            chunk: vec![0; CHUNK],
            fragment: Vec::new(),
        }
    }

    // Keep the undecoded fragment after publishing a provisional final line.
    // A later append may finish a UTF-8 character, CRLF, or the entire record.
    pub fn step(
        &mut self,
        file: &File,
        limit: u64,
        mut visit: impl FnMut(Line<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.position >= limit {
            return Ok(());
        }
        let n = (limit - self.position).min(CHUNK as u64) as usize;
        let buf = &mut self.chunk[..n];
        read_at(file, self.position, buf)?;
        let mut from = 0;
        for at in memchr_iter(b'\n', buf) {
            let end = self.position + at as u64 + 1;
            let piece = &buf[from..=at];
            let bytes = if self.fragment.is_empty() {
                piece
            } else {
                self.fragment
                    .extend_from_slice(&piece[..piece.len().min(CHUNK - self.fragment.len())]);
                &self.fragment
            };
            visit(Line {
                span: Span {
                    offset: self.start,
                    len: end - self.start,
                    complete: true,
                },
                bytes,
            })?;
            self.fragment.clear();
            self.start = end;
            from = at + 1;
        }
        let keep = (n - from).min(CHUNK - self.fragment.len());
        self.fragment.extend_from_slice(&buf[from..from + keep]);
        self.position += n as u64;
        if self.position == limit && self.start < limit {
            visit(Line {
                span: Span {
                    offset: self.start,
                    len: limit - self.start,
                    complete: false,
                },
                bytes: &self.fragment,
            })?;
        }
        Ok(())
    }
}

// One checkpoint and four match words per 256 lines. Each block fits in one
// bounded read, except an oversized single line whose prefix fits instead.
struct Block {
    offset: u64,
    first: u64,
    before: u64,
    matches: [u64; 4],
}

impl Block {
    fn has(&self, slot: usize) -> bool {
        self.matches[slot / 64] & (1 << (slot % 64)) != 0
    }
}

#[derive(Default)]
pub struct Index {
    blocks: Vec<Block>,
    end: u64,
    pub lines: u64,
    pub count: u64,
    pub pending: Option<Span>,
    pub clipped: u64,
}

impl Index {
    pub fn push(&mut self, span: Span, matches: bool) -> io::Result<()> {
        let number = self.lines + 1;
        if self.blocks.last().is_none_or(|block| {
            number - block.first >= BLOCK_LINES || span.end() - block.offset > CHUNK as u64
        }) {
            if self.blocks.len() >= MAX_BLOCKS {
                return Err(io::Error::other(
                    "Index memory limit reached. Choose a smaller log.",
                ));
            }
            self.blocks.try_reserve(1).map_err(io::Error::other)?;
            self.blocks.push(Block {
                offset: span.offset,
                first: number,
                before: self.count,
                matches: [0; 4],
            });
        }
        if matches {
            let block = self
                .blocks
                .last_mut()
                .expect("each indexed row has a block");
            let slot = (number - block.first) as usize;
            block.matches[slot / 64] |= 1 << (slot % 64);
            self.count += 1;
        }
        if !span.complete {
            self.pending = Some(span);
        }
        self.clipped += u64::from(span.clipped());
        self.lines = number;
        self.end = span.end();
        Ok(())
    }

    pub fn retract_pending(&mut self) {
        if let Some(span) = self.pending.take() {
            let block = self.blocks.last_mut().expect("the pending row has a block");
            let slot = (self.lines - block.first) as usize;
            if block.has(slot) {
                block.matches[slot / 64] &= !(1 << (slot % 64));
                self.count -= 1;
            }
            if slot == 0 {
                self.blocks.pop();
            }
            self.lines -= 1;
            self.end = span.offset;
            self.clipped -= u64::from(span.clipped());
        }
    }

    pub fn ordinal(&self, line: u64) -> Option<u64> {
        if line == 0 || line > self.lines {
            return None;
        }
        let index = self.blocks.partition_point(|block| block.first <= line) - 1;
        let block = &self.blocks[index];
        let slot = (line - block.first) as usize;
        if !block.has(slot) {
            return None;
        }
        let previous: u64 = block.matches[..slot / 64]
            .iter()
            .map(|word| u64::from(word.count_ones()))
            .sum();
        let mask = (1u64 << (slot % 64)) - 1;
        Some(block.before + previous + u64::from((block.matches[slot / 64] & mask).count_ones()))
    }

    pub fn visit(
        &self,
        file: &File,
        range: Range<u64>,
        mut visit: impl FnMut(u64, Line<'_>),
    ) -> io::Result<()> {
        let mut buffer = Vec::new();
        let mut target = range.start;
        let limit = range.end.min(self.count);
        while target < limit {
            let i = self.blocks.partition_point(|block| block.before <= target) - 1;
            let block = &self.blocks[i];
            let next = self.blocks.get(i + 1);
            let end = next.map_or(self.end, |b| b.offset);
            let lines = next.map_or(self.lines + 1, |b| b.first) - block.first;
            let size = end - block.offset;
            buffer.resize(size.min(CHUNK as u64) as usize, 0);
            read_at(file, block.offset, &mut buffer)?;
            let mut ordinal = block.before;
            let mut from = 0;
            let old_target = target;
            for slot in 0..lines as usize {
                let number = block.first + slot as u64;
                let complete = number < self.lines || self.pending.is_none();
                let to = memchr(b'\n', &buffer[from..]).map_or(buffer.len(), |n| from + n + 1);
                let bytes = &buffer[from..to];
                if bytes.is_empty() || (size <= CHUNK as u64 && bytes.ends_with(b"\n") != complete)
                {
                    return Err(io::Error::other(
                        "The file changed during a read. Refresh the index.",
                    ));
                }
                if block.has(slot) {
                    if ordinal == target {
                        let len = if size > CHUNK as u64 {
                            size
                        } else {
                            (to - from) as u64
                        };
                        visit(
                            number,
                            Line {
                                span: Span {
                                    offset: block.offset + from as u64,
                                    len,
                                    complete,
                                },
                                bytes,
                            },
                        );
                        target += 1;
                        if target == limit {
                            return Ok(());
                        }
                    }
                    ordinal += 1;
                }
                from = to;
            }
            if target == old_target {
                return Err(io::Error::other(
                    "Cannot read the indexed page. Refresh the index.",
                ));
            }
        }
        Ok(())
    }
}
