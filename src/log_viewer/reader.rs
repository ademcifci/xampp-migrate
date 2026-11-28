//! Fixed-size reads and bounded records from an already authorized local file.
use super::{
    files::{AuthorizedFile, FileError},
    records::{self, Entry, Header, MAX_RECORD_BYTES},
    sources::SourceId,
};
use serde::Serialize;
use std::io::{Read, Seek, SeekFrom};

mod follow;
pub use follow::{Cursor, Delta, Poll};

pub const TAIL_BYTES: u64 = 2 * 1024 * 1024;
const CHUNK_BYTES: usize = 16 * 1024;
const LINE_BYTES: usize = 16 * 1024;
const CONTINUATIONS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    Utf8Bom,
    Utf8OrWindows1252,
    Utf16Le,
    Utf16Be,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Gap {
    TailLimit,
    InputLimit,
    PartialTailRecord,
    OmittedRecord,
    IncompleteRecord,
    DecodeError,
    ReadError,
    ChangedDuringRead,
    GenerationBoundary,
    Rewritten,
    FollowStopped,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileCoverage {
    pub source: SourceId,
    pub generation: String,
    pub size_at_open: u64,
    pub start_offset: u64,
    pub bytes_scanned: u64,
    pub entries: usize,
    pub unknown_times: usize,
    pub truncated_records: usize,
    pub incomplete_records: usize,
    pub encoding: Encoding,
    pub windows1252_fallback: bool,
    pub gaps: Vec<Gap>,
}

impl FileCoverage {
    fn gap(&mut self, gap: Gap) {
        if !self.gaps.contains(&gap) {
            self.gaps.push(gap);
        }
    }
}

/// The callback receives redacted entries only. At most one file handle and
/// one raw logical record are retained; the caller bounds its retained dataset.
pub fn scan_file(
    authorized: &AuthorizedFile,
    source: SourceId,
    input_budget: u64,
    mut emit: impl FnMut(Entry),
) -> Result<FileCoverage, FileError> {
    scan_sources(authorized, source, &[source], input_budget, &mut emit)
}

pub fn scan_sources(
    authorized: &AuthorizedFile,
    source: SourceId,
    formats: &[SourceId],
    input_budget: u64,
    mut emit: impl FnMut(Entry),
) -> Result<FileCoverage, FileError> {
    let mut opened = open_stream(
        authorized,
        source,
        formats,
        input_budget,
        true,
        0,
        &mut emit,
    )?;
    opened
        .stream
        .finish(&mut |entry| count_entry(&mut opened.coverage, entry, &mut emit));
    Ok(opened.coverage)
}

struct Opened {
    file: super::files::ReadFile,
    stream: Stream,
    coverage: FileCoverage,
}

fn open_stream(
    authorized: &AuthorizedFile,
    source: SourceId,
    formats: &[SourceId],
    input_budget: u64,
    tail: bool,
    epoch: u64,
    emit: &mut impl FnMut(Entry),
) -> Result<Opened, FileError> {
    if formats.len() > SourceId::ALL.len() {
        return Err(FileError::Unsupported);
    }
    let mut file = authorized.open()?;
    let meta = file.metadata().map_err(|_| FileError::Unreadable)?;
    let size = meta.len();
    let mut prefix = [0u8; 3];
    let probe = size.min(3).min(input_budget) as usize;
    file.read_exact(&mut prefix[..probe])
        .map_err(|_| FileError::Unreadable)?;
    let (encoding, bom) = if prefix[..probe].starts_with(&[0xff, 0xfe]) {
        (Encoding::Utf16Le, 2)
    } else if prefix[..probe].starts_with(&[0xfe, 0xff]) {
        (Encoding::Utf16Be, 2)
    } else if prefix[..probe].starts_with(&[0xef, 0xbb, 0xbf]) {
        (Encoding::Utf8Bom, 3)
    } else {
        (Encoding::Utf8OrWindows1252, 0)
    };
    let allowance = input_budget.saturating_sub(probe as u64).min(TAIL_BYTES);
    let mut start = if tail {
        size.saturating_sub(allowance).max(bom)
    } else {
        bom
    };
    if matches!(encoding, Encoding::Utf16Le | Encoding::Utf16Be) && start % 2 != 0 {
        start += 1;
    }
    let mut coverage = FileCoverage {
        source,
        generation: if epoch == 0 {
            authorized.identity().key()
        } else {
            format!("{}-{epoch}", authorized.identity().key())
        },
        size_at_open: size,
        start_offset: start,
        bytes_scanned: probe as u64,
        entries: 0,
        unknown_times: 0,
        truncated_records: 0,
        incomplete_records: 0,
        encoding,
        windows1252_fallback: false,
        gaps: Vec::new(),
    };
    if tail && size.saturating_sub(bom) > TAIL_BYTES {
        coverage.gap(Gap::TailLimit);
    }
    if input_budget.saturating_sub(probe as u64) < size.saturating_sub(bom).min(TAIL_BYTES) {
        coverage.gap(Gap::InputLimit);
    }
    if start > bom {
        coverage.gap(Gap::PartialTailRecord);
    }
    file.seek(SeekFrom::Start(start))
        .map_err(|_| FileError::Unreadable)?;
    let mut stream = Stream::new(
        source,
        coverage.generation.clone(),
        encoding,
        start,
        start > bom,
    );
    for format in formats {
        if !stream.formats.contains(format) {
            stream.formats.push(*format);
        }
    }
    stream.seek_header = start > bom && stream.formats.iter().any(|source| structured(*source));
    let mut buffer = [0u8; CHUNK_BYTES];
    let mut remaining = size.saturating_sub(start).min(allowance);
    while remaining > 0 {
        let wanted = remaining.min(CHUNK_BYTES as u64) as usize;
        match file.read(&mut buffer[..wanted]) {
            Ok(0) => {
                coverage.gap(Gap::ChangedDuringRead);
                break;
            }
            Ok(count) => {
                coverage.bytes_scanned += count as u64;
                remaining -= count as u64;
                stream.feed(&buffer[..count], &mut |entry| {
                    count_entry(&mut coverage, entry, emit)
                });
            }
            Err(_) => {
                coverage.gap(Gap::ReadError);
                break;
            }
        }
    }
    coverage.windows1252_fallback = stream.windows1252;
    if stream.decode_error {
        coverage.gap(Gap::DecodeError);
    }
    match file.metadata() {
        Ok(after) if after.len() != size || after.modified().ok() != meta.modified().ok() => {
            coverage.gap(Gap::ChangedDuringRead)
        }
        Err(_) => coverage.gap(Gap::ReadError),
        _ => {}
    }
    Ok(Opened {
        file,
        stream,
        coverage,
    })
}

fn count_entry(coverage: &mut FileCoverage, entry: Entry, emit: &mut impl FnMut(Entry)) {
    coverage.entries += 1;
    if entry.utc.is_none() {
        coverage.unknown_times += 1;
    }
    if entry.truncated {
        coverage.truncated_records += 1;
        coverage.gap(Gap::OmittedRecord);
    }
    if entry.incomplete {
        coverage.incomplete_records += 1;
        coverage.gap(Gap::IncompleteRecord);
    }
    emit(entry);
}

struct Pending {
    format: SourceId,
    header: Header,
    offset: u64,
    raw: String,
    continuations: usize,
    omitted: bool,
}

struct Stream {
    source: SourceId,
    formats: Vec<SourceId>,
    generation: String,
    encoding: Encoding,
    offset: u64,
    line_start: u64,
    line: Vec<u8>,
    wide_first: Option<u8>,
    oversized: bool,
    discard_line: bool,
    seek_header: bool,
    pending: Option<Pending>,
    windows1252: bool,
    decode_error: bool,
    overlap: Vec<u8>,
}

impl Stream {
    fn new(
        source: SourceId,
        generation: String,
        encoding: Encoding,
        offset: u64,
        tail: bool,
    ) -> Self {
        Self {
            source,
            formats: vec![source],
            generation,
            encoding,
            offset,
            line_start: offset,
            line: Vec::new(),
            wide_first: None,
            oversized: false,
            discard_line: tail,
            seek_header: tail && structured(source),
            pending: None,
            windows1252: false,
            decode_error: false,
            overlap: Vec::new(),
        }
    }

    fn feed(&mut self, bytes: &[u8], emit: &mut impl FnMut(Entry)) {
        if bytes.len() >= 256 {
            self.overlap.clear();
            self.overlap.extend_from_slice(&bytes[bytes.len() - 256..]);
        } else {
            let discard = (self.overlap.len() + bytes.len()).saturating_sub(256);
            self.overlap.drain(..discard);
            self.overlap.extend_from_slice(bytes);
        }
        for byte in bytes {
            self.offset += 1;
            if !self.oversized && !self.discard_line {
                if self.line.len() == LINE_BYTES {
                    self.line.clear();
                    self.oversized = true;
                } else {
                    self.line.push(*byte);
                }
            }
            let newline = match self.encoding {
                Encoding::Utf16Le | Encoding::Utf16Be => match self.wide_first.take() {
                    None => {
                        self.wide_first = Some(*byte);
                        false
                    }
                    Some(first) => {
                        if self.encoding == Encoding::Utf16Le {
                            u16::from_le_bytes([first, *byte]) == 10
                        } else {
                            u16::from_be_bytes([first, *byte]) == 10
                        }
                    }
                },
                _ => *byte == b'\n',
            };
            if !newline {
                continue;
            }
            if self.discard_line {
                self.discard_line = false;
            } else if self.oversized {
                self.omit_line();
            } else {
                let width = if matches!(self.encoding, Encoding::Utf16Le | Encoding::Utf16Be) {
                    2
                } else {
                    1
                };
                self.line.truncate(self.line.len().saturating_sub(width));
                let raw = std::mem::take(&mut self.line);
                match self.decode(&raw) {
                    Some(line) => self.accept(line.trim_end_matches('\r'), emit),
                    None => {
                        self.decode_error = true;
                        self.omit_line();
                    }
                }
            }
            self.line.clear();
            self.oversized = false;
            self.line_start = self.offset;
        }
    }

    fn decode(&mut self, raw: &[u8]) -> Option<String> {
        match self.encoding {
            Encoding::Utf8Bom => String::from_utf8(raw.to_vec()).ok(),
            Encoding::Utf8OrWindows1252 => {
                let (text, encoding) = crate::error::TextEncoding::decode(raw);
                self.windows1252 |= encoding == crate::error::TextEncoding::Windows1252;
                Some(text)
            }
            Encoding::Utf16Le | Encoding::Utf16Be => {
                if !raw.len().is_multiple_of(2) {
                    return None;
                }
                let units: Vec<_> = raw
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| {
                        if self.encoding == Encoding::Utf16Le {
                            u16::from_le_bytes(*pair)
                        } else {
                            u16::from_be_bytes(*pair)
                        }
                    })
                    .collect();
                String::from_utf16(&units).ok()
            }
        }
    }

    fn accept(&mut self, raw: &str, emit: &mut impl FnMut(Entry)) {
        if raw.is_empty() {
            return;
        }
        let plain = records::plain_text(raw);
        let parsed = self
            .formats
            .iter()
            .find_map(|format| records::header(*format, &plain).map(|header| (*format, header)));
        let recognized = parsed.is_some();
        if self.seek_header && !recognized {
            return;
        }
        if recognized {
            self.seek_header = false;
        }
        if !recognized
            && self
                .pending
                .as_ref()
                .is_some_and(|pending| records::continuation(pending.format, &plain))
        {
            if let Some(pending) = &mut self.pending {
                pending.continuations += 1;
                if pending.continuations > CONTINUATIONS
                    || pending.raw.len() + raw.len() + 1 > MAX_RECORD_BYTES
                {
                    pending.omitted = true;
                    pending.raw.clear();
                }
                if !pending.omitted {
                    pending.raw.push('\n');
                    pending.raw.push_str(raw);
                }
                return;
            }
        }
        self.flush(false, emit);
        let (format, mut header) = parsed.unwrap_or_else(|| (self.source, Header::unknown()));
        let unsupported_json = !recognized && self.formats.contains(&SourceId::Toolbox);
        if unsupported_json {
            header.display = Some("[Unrecognized Toolbox record omitted]".into());
        }
        self.pending = Some(Pending {
            format,
            header,
            offset: self.line_start,
            raw: if unsupported_json {
                String::new()
            } else {
                raw.to_owned()
            },
            continuations: 0,
            omitted: unsupported_json,
        });
    }

    fn omit_line(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.omitted = true;
            pending.raw.clear();
        } else {
            self.pending = Some(Pending {
                format: self.source,
                header: Header::unknown(),
                offset: self.line_start,
                raw: String::new(),
                continuations: 0,
                omitted: true,
            });
        }
        self.seek_header = self.formats.iter().any(|source| structured(*source));
    }

    fn flush(&mut self, incomplete: bool, emit: &mut impl FnMut(Entry)) {
        if let Some(pending) = self.pending.take() {
            let mut entry = pending.header.entry(
                self.source,
                &self.generation,
                pending.offset,
                &pending.raw,
                pending.omitted,
                incomplete,
            );
            entry.aliases = self.formats.clone();
            emit(entry);
        }
    }

    fn finish(&mut self, emit: &mut impl FnMut(Entry)) {
        let incomplete = !self.line.is_empty() || self.oversized || self.wide_first.is_some();
        if incomplete && !self.discard_line {
            self.omit_line();
        }
        self.flush(incomplete, emit);
    }

    fn preview(&self) -> Option<Entry> {
        if !self.line.is_empty() || self.oversized || self.wide_first.is_some() || self.discard_line
        {
            return None;
        }
        let pending = self.pending.as_ref()?;
        let mut entry = pending.header.clone().entry(
            self.source,
            &self.generation,
            pending.offset,
            &pending.raw,
            pending.omitted,
            false,
        );
        entry.aliases = self.formats.clone();
        Some(entry)
    }
}

fn structured(source: SourceId) -> bool {
    !matches!(
        source,
        SourceId::Mercury | SourceId::Filezilla | SourceId::ApacheAccess
    )
}

#[cfg(test)]
mod tests;
