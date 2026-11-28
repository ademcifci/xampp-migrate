//! A single bounded follow cursor. Desktop session ownership is separate.
use super::*;
use crate::log_viewer::files::{Candidate, Roots};
use std::path::PathBuf;

#[derive(Debug, Serialize)]
#[serde(tag = "action", content = "entry", rename_all = "snake_case")]
pub enum Delta {
    Append(Entry),
    Replace(Entry),
}

#[derive(Debug, Serialize)]
pub struct Poll {
    pub bytes_read: u64,
    pub generation_changed: bool,
    pub catching_up: bool,
    pub coverage: FileCoverage,
    pub previous: Option<FileCoverage>,
    pub error: Option<FileError>,
}

struct Published {
    id: String,
    truncated: bool,
    incomplete: bool,
}

pub struct Cursor {
    opened: Option<Opened>,
    allowed: AuthorizedFile,
    source: SourceId,
    formats: Vec<SourceId>,
    install: PathBuf,
    work: PathBuf,
    epoch: u64,
    published: Option<Published>,
    last: FileCoverage,
}

impl Cursor {
    pub fn open(
        roots: &Roots,
        allowed: &AuthorizedFile,
        source: SourceId,
        budget: u64,
        mut emit: impl FnMut(Delta),
    ) -> Result<(Self, Poll), FileError> {
        Self::open_sources(roots, allowed, source, &[source], budget, &mut emit)
    }

    pub fn open_sources(
        roots: &Roots,
        allowed: &AuthorizedFile,
        source: SourceId,
        formats: &[SourceId],
        budget: u64,
        emit: impl FnMut(Delta),
    ) -> Result<(Self, Poll), FileError> {
        Self::start(roots, allowed, source, formats, budget, true, emit)
    }

    pub(in crate::log_viewer) fn from_start(
        roots: &Roots,
        allowed: &AuthorizedFile,
        source: SourceId,
        formats: &[SourceId],
        budget: u64,
        emit: impl FnMut(Delta),
    ) -> Result<(Self, Poll), FileError> {
        Self::start(roots, allowed, source, formats, budget, false, emit)
    }

    fn start(
        roots: &Roots,
        allowed: &AuthorizedFile,
        source: SourceId,
        formats: &[SourceId],
        budget: u64,
        tail: bool,
        mut emit: impl FnMut(Delta),
    ) -> Result<(Self, Poll), FileError> {
        if budget < 3 {
            return Err(FileError::Unreadable);
        }
        let mut opened = open_stream(allowed, source, formats, budget, tail, 0, &mut |entry| {
            emit(Delta::Append(entry))
        })?;
        let mut published = None;
        publish(&mut opened, &mut published, &mut emit);
        let bytes_read = opened.coverage.bytes_scanned;
        let catching_up = opened
            .file
            .metadata()
            .map_err(|_| FileError::Unreadable)?
            .len()
            > opened.stream.offset;
        let last = opened.coverage.clone();
        let formats = opened.stream.formats.clone();
        let cursor = Self {
            opened: Some(opened),
            allowed: allowed.clone(),
            source,
            formats,
            install: roots.install().to_owned(),
            work: roots.work().to_owned(),
            epoch: 0,
            published,
            last,
        };
        let report = cursor.report(bytes_read, false, catching_up, None);
        Ok((cursor, report))
    }

    pub fn path(&self) -> &std::path::Path {
        self.allowed.path()
    }

    pub fn identity(&self) -> crate::log_viewer::files::FileIdentity {
        self.allowed.identity()
    }

    pub(in crate::log_viewer) fn rebind(&mut self, allowed: &AuthorizedFile) {
        if allowed.identity() == self.identity() {
            self.allowed = allowed.clone();
        }
    }

    pub(in crate::log_viewer) fn add_formats(&mut self, formats: &[SourceId]) {
        for format in formats {
            if !self.formats.contains(format) {
                self.formats.push(*format);
            }
        }
        if let Some(opened) = &mut self.opened {
            opened.stream.formats.clone_from(&self.formats);
        }
    }

    /// Retirement drains growth first; future writes after closure are a gap.
    pub(in crate::log_viewer) fn finish(
        &mut self,
        mut emit: impl FnMut(Delta),
    ) -> Option<FileCoverage> {
        if let Some(opened) = &mut self.opened {
            match opened.file.metadata() {
                Ok(meta) if meta.len() > opened.stream.offset => return None,
                Err(_) => opened.coverage.gap(Gap::ReadError),
                _ => {}
            }
            opened.stream.finish(&mut |entry| {
                relay(&mut opened.coverage, &mut self.published, entry, &mut emit)
            });
            self.last = stream_coverage(opened);
        }
        self.last.gap(Gap::FollowStopped);
        self.opened = None;
        self.published = None;
        Some(self.last.clone())
    }

    /// Raw pending state is bounded per cursor; the session shares its 2 MiB cap.
    pub fn pending_bytes(&self) -> usize {
        self.opened.as_ref().map_or(0, |opened| {
            let stream = &opened.stream;
            stream.line.capacity()
                + stream.overlap.capacity()
                + stream.pending.as_ref().map_or(0, |pending| {
                    pending.raw.capacity()
                        + pending.header.display.as_ref().map_or(0, String::capacity)
                        + pending
                            .header
                            .time_text
                            .as_ref()
                            .map_or(0, String::capacity)
                })
        })
    }

    /// Only the existing canonical path is inspected. Replacement generations
    /// repeat authorization, so an external file's old approval cannot carry over.
    pub fn poll(
        &mut self,
        roots: &Roots,
        approvals: &[AuthorizedFile],
        budget: u64,
        mut emit: impl FnMut(Delta),
    ) -> Result<Poll, FileError> {
        if self.install != roots.install() || self.work != roots.work() {
            return Err(FileError::Changed);
        }
        let budget = budget.min(TAIL_BYTES);
        if budget < 3 {
            if let Some(opened) = &mut self.opened {
                opened.coverage.gap(Gap::InputLimit);
            }
            return Ok(self.report(0, false, true, None));
        }
        let candidate = Candidate::inspect(self.allowed.path());
        let path_error = candidate.as_ref().err().copied();
        if path_error.is_some_and(|error| error != FileError::Missing) {
            return Ok(self.report(0, false, false, path_error));
        }
        let replacement = candidate
            .as_ref()
            .is_ok_and(|candidate| candidate.identity() != self.allowed.identity());
        let mut bytes_read = 0;
        let mut rewrite = false;
        if let Some(opened) = &mut self.opened {
            let length = match opened.file.metadata() {
                Ok(meta) => meta.len(),
                Err(_) => return Ok(self.report(0, false, false, Some(FileError::Unreadable))),
            };
            rewrite = length < opened.stream.offset;
            let reopen_bom = opened.stream.offset == 0 && length > 0
                || (opened.stream.offset < 3
                    && length > opened.stream.offset
                    && matches!(
                        opened.stream.overlap.as_slice(),
                        [0xff] | [0xfe] | [0xef] | [0xef, 0xbb]
                    ));
            if !rewrite && !reopen_bom && !opened.stream.overlap.is_empty() {
                let sample = opened.stream.overlap.len();
                if budget < sample as u64 {
                    opened.coverage.gap(Gap::InputLimit);
                    return Ok(self.report(0, false, true, None));
                }
                let mut observed = [0u8; 256];
                if opened
                    .file
                    .seek(SeekFrom::Start(opened.stream.offset - sample as u64))
                    .is_err()
                {
                    return Ok(self.report(0, false, false, Some(FileError::Unreadable)));
                }
                let mut read = 0;
                while read < sample {
                    match opened.file.read(&mut observed[read..sample]) {
                        Ok(0) | Err(_) => {
                            return Ok(self.report(
                                bytes_read,
                                false,
                                false,
                                Some(FileError::Unreadable),
                            ))
                        }
                        Ok(count) => {
                            read += count;
                            bytes_read += count as u64;
                            opened.coverage.bytes_scanned += count as u64;
                        }
                    }
                }
                rewrite = observed[..sample] != opened.stream.overlap;
            }
            if !rewrite && !reopen_bom {
                if opened
                    .file
                    .seek(SeekFrom::Start(opened.stream.offset))
                    .is_err()
                {
                    return Ok(self.report(bytes_read, false, false, Some(FileError::Unreadable)));
                }
                let mut remaining = length
                    .saturating_sub(opened.stream.offset)
                    .min(budget - bytes_read);
                let mut buffer = [0u8; CHUNK_BYTES];
                let mut grew = false;
                while remaining > 0 {
                    let wanted = remaining.min(CHUNK_BYTES as u64) as usize;
                    let count = match opened.file.read(&mut buffer[..wanted]) {
                        Ok(0) => {
                            opened.coverage.gap(Gap::ChangedDuringRead);
                            break;
                        }
                        Ok(count) => count,
                        Err(_) => {
                            opened.coverage.gap(Gap::ReadError);
                            break;
                        }
                    };
                    bytes_read += count as u64;
                    grew = true;
                    opened.coverage.bytes_scanned += count as u64;
                    remaining -= count as u64;
                    let Opened {
                        stream, coverage, ..
                    } = opened;
                    stream.feed(&buffer[..count], &mut |entry| {
                        relay(coverage, &mut self.published, entry, &mut emit)
                    });
                }
                if opened.stream.offset < length {
                    opened.coverage.gap(Gap::InputLimit);
                    publish(opened, &mut self.published, &mut emit);
                    return Ok(self.report(bytes_read, false, true, path_error));
                }
                if grew {
                    publish(opened, &mut self.published, &mut emit);
                }
            }
            if !(replacement || rewrite || reopen_bom) {
                opened.coverage.windows1252_fallback |= opened.stream.windows1252;
                if opened.stream.decode_error {
                    opened.coverage.gap(Gap::DecodeError);
                }
                let catching_up = opened
                    .file
                    .metadata()
                    .is_ok_and(|meta| meta.len() > opened.stream.offset);
                return Ok(self.report(bytes_read, false, catching_up, path_error));
            }
            let Opened {
                stream, coverage, ..
            } = opened;
            if !reopen_bom {
                stream.finish(&mut |entry| relay(coverage, &mut self.published, entry, &mut emit));
            }
            coverage.gap(if rewrite {
                Gap::Rewritten
            } else {
                Gap::GenerationBoundary
            });
            self.last = stream_coverage(opened);
            // Close the drained generation before opening another handle.
            self.opened = None;
            self.published = None;
        }
        let Some(remaining) = budget
            .checked_sub(bytes_read)
            .filter(|remaining| *remaining >= 3)
        else {
            return Ok(self.report(bytes_read, false, true, None));
        };
        let candidate = match candidate {
            Ok(candidate) => candidate,
            Err(error) => return Ok(self.report(bytes_read, false, false, Some(error))),
        };
        let allowed = roots.authorize(&candidate).or_else(|error| {
            std::iter::once(&self.allowed)
                .chain(approvals)
                .find(|allowed| {
                    allowed.path() == candidate.path() && allowed.identity() == candidate.identity()
                })
                .cloned()
                .ok_or(error)
        });
        let allowed = match allowed {
            Ok(allowed) => allowed,
            Err(error) => return Ok(self.report(bytes_read, false, false, Some(error))),
        };
        let Some(epoch) = self.epoch.checked_add(1) else {
            return Err(FileError::Changed);
        };
        let mut opened = match open_stream(
            &allowed,
            self.source,
            &self.formats,
            remaining,
            false,
            epoch,
            &mut |entry| emit(Delta::Append(entry)),
        ) {
            Ok(opened) => opened,
            Err(error) => return Ok(self.report(bytes_read, false, false, Some(error))),
        };
        bytes_read += opened.coverage.bytes_scanned;
        opened.coverage.gap(if rewrite {
            Gap::Rewritten
        } else {
            Gap::GenerationBoundary
        });
        publish(&mut opened, &mut self.published, &mut emit);
        let catching_up = opened
            .file
            .metadata()
            .map_err(|_| FileError::Unreadable)?
            .len()
            > opened.stream.offset;
        self.allowed = allowed;
        self.epoch = epoch;
        self.opened = Some(opened);
        Ok(self.report(bytes_read, true, catching_up, None))
    }

    fn report(
        &self,
        bytes_read: u64,
        generation_changed: bool,
        catching_up: bool,
        error: Option<FileError>,
    ) -> Poll {
        Poll {
            bytes_read,
            generation_changed,
            catching_up,
            coverage: self
                .opened
                .as_ref()
                .map_or_else(|| self.last.clone(), stream_coverage),
            previous: generation_changed.then(|| self.last.clone()),
            error,
        }
    }
}

fn relay(
    coverage: &mut FileCoverage,
    published: &mut Option<Published>,
    entry: Entry,
    emit: &mut impl FnMut(Delta),
) {
    if let Some(previous) = published
        .as_mut()
        .filter(|previous| previous.id == entry.id)
    {
        if entry.truncated && !previous.truncated {
            coverage.truncated_records += 1;
            coverage.gap(Gap::OmittedRecord);
        }
        if entry.incomplete && !previous.incomplete {
            coverage.incomplete_records += 1;
            coverage.gap(Gap::IncompleteRecord);
        }
        previous.truncated = entry.truncated;
        previous.incomplete = entry.incomplete;
        emit(Delta::Replace(entry));
    } else {
        count_entry(coverage, entry, &mut |entry| emit(Delta::Append(entry)));
    }
}

fn publish(opened: &mut Opened, published: &mut Option<Published>, emit: &mut impl FnMut(Delta)) {
    if let Some(entry) = opened.stream.preview() {
        let next = Published {
            id: entry.id.clone(),
            truncated: entry.truncated,
            incomplete: entry.incomplete,
        };
        relay(&mut opened.coverage, published, entry, emit);
        *published = Some(next);
    }
}

fn stream_coverage(opened: &Opened) -> FileCoverage {
    let mut coverage = opened.coverage.clone();
    coverage.windows1252_fallback |= opened.stream.windows1252;
    if opened.stream.decode_error {
        coverage.gap(Gap::DecodeError);
    }
    coverage
}

#[cfg(test)]
mod tests;
