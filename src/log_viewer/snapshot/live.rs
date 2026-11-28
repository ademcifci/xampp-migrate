//! Bounded follow updates applied to the same dataset used by pages and counts.
use super::*;
use crate::log_viewer::{
    files::HandleBudget,
    reader::{Cursor, Delta},
};

const CURSORS: usize = 16;
const PENDING_BYTES: usize = 2 * 1024 * 1024;
// Room for a growing logical String, decoded header, physical line and overlap.
const CURSOR_RESERVATION: usize = 256 * 1024;
mod discovery;

struct Followed {
    cursor: Cursor,
    report: usize,
    catching_up: bool,
}

/// The desktop host must serialize requests, expire idle instances and drop this
/// dataset on close/root changes, and periodically request bounded rediscovery.
pub struct LiveSnapshot {
    snapshot: Snapshot,
    cursors: Vec<Followed>,
    handles: HandleBudget,
    next_cursor: usize,
    selection: Selection,
    seen: VecDeque<(FileIdentity, FileCoverage)>,
}

#[derive(Debug, Serialize)]
pub struct PollSummary {
    pub revision: u64,
    pub bytes_read: u64,
    pub polled_files: usize,
    pub catching_up: bool,
    pub discovered_files: usize,
}

impl LiveSnapshot {
    pub fn capture(
        roots: &Roots,
        catalog: &[Source],
        selection: Selection,
        approvals: &[AuthorizedFile],
    ) -> Self {
        let handles = HandleBudget::current_or_new();
        let mut opened = Vec::new();
        let mut cursor_limit = false;
        let mut pending_limit = false;
        let mut snapshot = handles.run(|| {
            Snapshot::capture_with(
                roots,
                catalog,
                selection,
                approvals,
                |allowed, source, formats, budget, emit| {
                    if opened.len() == CURSORS {
                        cursor_limit = true;
                        return reader::scan_sources(allowed, source, formats, budget, emit);
                    }
                    let pending: usize = opened
                        .iter()
                        .map(|(cursor, _, _): &(Cursor, String, bool)| cursor.pending_bytes())
                        .sum();
                    if pending + CURSOR_RESERVATION > PENDING_BYTES {
                        pending_limit = true;
                        return reader::scan_sources(allowed, source, formats, budget, emit);
                    }
                    let (cursor, poll) =
                        Cursor::open_sources(roots, allowed, source, formats, budget, |delta| {
                            match delta {
                                Delta::Append(entry) | Delta::Replace(entry) => emit(entry),
                            }
                        })?;
                    if pending + cursor.pending_bytes() > PENDING_BYTES {
                        pending_limit = true;
                    } else {
                        opened.push((cursor, poll.coverage.generation.clone(), poll.catching_up));
                    }
                    Ok(poll.coverage)
                },
            )
        });
        let cursors: Vec<_> = opened
            .into_iter()
            .filter_map(|(cursor, generation, catching_up)| {
                snapshot
                    .coverage
                    .files
                    .iter()
                    .position(|report| {
                        report
                            .scan
                            .as_ref()
                            .is_some_and(|scan| scan.generation == generation)
                    })
                    .map(|report| Followed {
                        cursor,
                        report,
                        catching_up,
                    })
            })
            .collect();
        for followed in &cursors {
            snapshot.coverage.files[followed.report].following = true;
        }
        let mut result = Self {
            snapshot,
            cursors,
            handles,
            next_cursor: 0,
            selection,
            seen: VecDeque::new(),
        };
        for report in result.snapshot.coverage.files.clone() {
            if let (Some(identity), Some(scan)) = (report.identity, report.scan) {
                result.remember(identity, scan);
            }
        }
        if cursor_limit {
            result.snapshot.limit(Limit::FollowCursors);
        }
        if pending_limit {
            result.snapshot.limit(Limit::PendingBytes);
        }
        result
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn live_handles(&self) -> usize {
        self.handles.live_handles()
    }

    pub fn pending_bytes(&self) -> usize {
        self.cursors
            .iter()
            .map(|followed| followed.cursor.pending_bytes())
            .sum()
    }

    pub fn poll(
        &mut self,
        roots: &Roots,
        approvals: &[AuthorizedFile],
    ) -> Result<PollSummary, QueryError> {
        self.poll_request(roots, approvals, false)
    }

    pub fn poll_with_discovery(
        &mut self,
        roots: &Roots,
        approvals: &[AuthorizedFile],
    ) -> Result<PollSummary, QueryError> {
        self.poll_request(roots, approvals, true)
    }

    fn poll_request(
        &mut self,
        roots: &Roots,
        approvals: &[AuthorizedFile],
        discover: bool,
    ) -> Result<PollSummary, QueryError> {
        if self.snapshot.install != roots.install() || self.snapshot.work != roots.work() {
            // Release old-root handles even when a caller forgets to discard us.
            self.cursors.clear();
            for report in &mut self.snapshot.coverage.files {
                report.following = false;
            }
            self.snapshot.revision = REVISION.fetch_add(1, Ordering::Relaxed);
            self.snapshot.query_time = Utc::now();
            return Err(QueryError::StaleRoots);
        }
        let handles = self.handles.clone();
        handles.run(|| self.poll_checked(roots, approvals, discover))
    }

    fn poll_checked(
        &mut self,
        roots: &Roots,
        approvals: &[AuthorizedFile],
        discover: bool,
    ) -> Result<PollSummary, QueryError> {
        let mut summary = PollSummary {
            revision: 0,
            bytes_read: 0,
            polled_files: 0,
            catching_up: false,
            discovered_files: 0,
        };
        let count = self.cursors.len();
        for step in 0..count {
            if summary.bytes_read + 3 > INPUT_BYTES {
                summary.catching_up = true;
                break;
            }
            let index = (self.next_cursor + step) % count;
            if self.pending_bytes() - self.cursors[index].cursor.pending_bytes()
                + CURSOR_RESERVATION
                > PENDING_BYTES
            {
                self.snapshot.limit(Limit::PendingBytes);
                summary.catching_up = true;
                continue;
            }
            let followed = &mut self.cursors[index];
            let previous_identity = followed.cursor.identity();
            let aliases = self.snapshot.coverage.files[followed.report]
                .aliases
                .clone();
            let snapshot = &mut self.snapshot;
            let result = followed.cursor.poll(
                roots,
                approvals,
                INPUT_BYTES - summary.bytes_read,
                |delta| {
                    snapshot.apply(delta, &aliases);
                },
            );
            summary.polled_files += 1;
            let identity = followed.cursor.identity();
            let report = &mut self.snapshot.coverage.files[followed.report];
            match result {
                Ok(mut poll) => {
                    followed.catching_up = poll.catching_up;
                    summary.bytes_read += poll.bytes_read;
                    summary.catching_up |= poll.catching_up;
                    // Keep gap evidence without accumulating generation reports.
                    for previous in report.scan.iter().chain(poll.previous.iter()) {
                        for gap in &previous.gaps {
                            if !poll.coverage.gaps.contains(gap) {
                                poll.coverage.gaps.push(*gap);
                            }
                        }
                    }
                    report.status = poll.error.map(Status::from).unwrap_or(Status::Available);
                    report.identity = Some(identity);
                    report.scan = Some(poll.coverage.clone());
                    if let Some(previous) = poll.previous {
                        self.remember(previous_identity, previous);
                    }
                    self.remember(identity, poll.coverage);
                }
                Err(error) => report.status = error.into(),
            }
        }
        if count != 0 {
            self.next_cursor = (self.next_cursor + summary.polled_files) % count;
        }
        if discover {
            let catalog = crate::log_viewer::sources::discover(roots);
            self.reconcile(roots, &catalog, approvals, &mut summary);
        }
        // A cursor that cannot fit stops following; the retained snapshot remains
        // queryable and coverage explicitly records the lost follow capacity.
        while self.pending_bytes() > PENDING_BYTES {
            if let Some(followed) = self.cursors.pop() {
                self.snapshot.coverage.files[followed.report].following = false;
            }
            self.snapshot.limit(Limit::PendingBytes);
        }
        if !self.cursors.is_empty() {
            self.next_cursor %= self.cursors.len();
        }
        self.snapshot.revision = REVISION.fetch_add(1, Ordering::Relaxed);
        self.snapshot.query_time = Utc::now();
        self.snapshot.coverage.input_bytes = self
            .snapshot
            .coverage
            .input_bytes
            .saturating_add(summary.bytes_read);
        self.snapshot.refresh_sources();
        summary.revision = self.snapshot.revision;
        Ok(summary)
    }
}

impl Snapshot {
    pub(super) fn apply(&mut self, delta: Delta, aliases: &[SourceId]) {
        match delta {
            Delta::Append(mut entry) => {
                entry.aliases = aliases.to_vec();
                self.retain(entry);
            }
            Delta::Replace(mut entry) => {
                let Some(index) = self.entries.iter().position(|old| old.id == entry.id) else {
                    return;
                };
                entry.aliases = self.entries[index].aliases.clone();
                self.payload_bytes -= payload_size(&self.entries[index]);
                self.payload_bytes += payload_size(&entry);
                self.entries[index] = entry;
                while self.retained_memory() > RETAINED_BYTES {
                    self.limit(Limit::RetainedBytes);
                    if let Some(old) = self.entries.pop_front() {
                        self.payload_bytes -= payload_size(&old);
                        self.coverage.evicted_entries += 1;
                    } else {
                        break;
                    }
                }
                self.coverage.retained_entries = self.entries.len();
                self.coverage.retained_bytes = self.retained_memory();
            }
        }
    }
}
