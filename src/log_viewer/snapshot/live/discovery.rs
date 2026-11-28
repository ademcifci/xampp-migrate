use super::*;
use std::collections::HashSet;

// Ten sources each expose at most 32 discovered files. Keep a bounded history
// of drained identities so numbered rotations cannot be counted a second time.
const HISTORY: usize = SourceId::ALL.len() * 32;
const RETIRED: &str =
    "Some followed files were retired; later writes to those generations are not observed";

impl LiveSnapshot {
    pub(super) fn remember(&mut self, identity: FileIdentity, scan: FileCoverage) {
        if let Some(index) = self.seen.iter().position(|(known, _)| *known == identity) {
            self.seen.remove(index);
        }
        if self.seen.len() == HISTORY {
            self.seen.pop_front();
            self.snapshot.limit(Limit::DiscoveryHistory);
        }
        self.seen.push_back((identity, scan));
    }

    fn known(&self, identity: FileIdentity) -> bool {
        let key = identity.key();
        self.seen.iter().any(|(known, _)| *known == identity)
            || self
                .snapshot
                .entries
                .iter()
                .any(|entry| entry.generation.split('-').next() == Some(key.as_str()))
    }

    pub(super) fn reconcile(
        &mut self,
        roots: &Roots,
        catalog: &[Source],
        approvals: &[AuthorizedFile],
        summary: &mut PollSummary,
    ) {
        let (mut sources, mut reports, plan) = Snapshot::plan_catalog(catalog, self.selection);
        for source in &mut sources {
            source.partial |= self
                .snapshot
                .coverage
                .sources
                .iter()
                .any(|old| old.source == source.source && old.partial);
            if self.snapshot.coverage.sources.iter().any(|old| {
                old.source == source.source && old.notes.iter().any(|note| note == RETIRED)
            }) {
                source.notes.push(RETIRED.into());
            }
        }
        // A renamed, already-open generation can follow its discovered name;
        // the original pathname is then free to follow the replacement once.
        for followed in &mut self.cursors {
            if let Some(item) = plan
                .iter()
                .find(|item| item.candidate.identity() == followed.cursor.identity())
            {
                if let Ok(allowed) = authorization(roots, &item.candidate, approvals) {
                    followed.cursor.rebind(&allowed);
                    let report = &mut self.snapshot.coverage.files[followed.report];
                    report.path = Some(item.candidate.path().to_owned());
                    report.path_label.clone_from(&item.label);
                }
                followed
                    .cursor
                    .add_formats(&formats(catalog, item.candidate.identity()));
            }
        }
        let mut wanted = HashSet::new();
        for item in &plan {
            let identity = item.candidate.identity();
            let current = self.cursors.iter().find(|followed| {
                followed.cursor.identity() == identity
                    || followed.cursor.path() == item.candidate.path()
            });
            let desired = if let Some(current) = current {
                Some(current.cursor.identity())
            } else if !self.known(identity)
                && authorization(roots, &item.candidate, approvals).is_ok()
            {
                Some(identity)
            } else {
                None
            };
            if let Some(desired) = desired {
                if wanted.len() < CURSORS {
                    wanted.insert(desired);
                } else if !wanted.contains(&desired) {
                    self.snapshot.limit(Limit::FollowCursors);
                }
            }
        }
        let mut kept = Vec::new();
        for mut followed in std::mem::take(&mut self.cursors) {
            let aliases = self.snapshot.coverage.files[followed.report]
                .aliases
                .clone();
            let uncertain = catalog.iter().any(|source| {
                aliases.contains(&source.id)
                    && (unresolved(source.status)
                        || source
                            .files
                            .iter()
                            .any(|file| file.candidate.is_none() && unresolved(file.status)))
            });
            // An unsuccessful discovery is not evidence that a live file ended.
            if !wanted.contains(&followed.cursor.identity()) && !followed.catching_up && !uncertain
            {
                if let Some(scan) = followed
                    .cursor
                    .finish(|delta| self.snapshot.apply(delta, &aliases))
                {
                    self.snapshot.coverage.files[followed.report].following = false;
                    self.snapshot.coverage.files[followed.report].scan = Some(scan.clone());
                    self.remember(followed.cursor.identity(), scan);
                    for source in sources
                        .iter_mut()
                        .filter(|source| aliases.contains(&source.source))
                    {
                        source.partial = true;
                        if !source.notes.iter().any(|note| note == RETIRED) {
                            source.notes.push(RETIRED.into());
                        }
                    }
                    continue;
                }
            }
            kept.push(followed);
        }
        self.cursors = kept;
        let old = std::mem::take(&mut self.snapshot.coverage.files);
        for item in &plan {
            let identity = item.candidate.identity();
            let current = self.cursors.iter().find(|followed| {
                followed.cursor.identity() == identity
                    && followed.cursor.path() == item.candidate.path()
            });
            let existing = current
                .map(|followed| &old[followed.report])
                .or_else(|| old.iter().find(|report| report.identity == Some(identity)));
            let scan = existing.and_then(|report| report.scan.clone()).or_else(|| {
                self.seen
                    .iter()
                    .find(|(known, _)| *known == identity)
                    .map(|(_, scan)| scan.clone())
            });
            let active = current.is_some();
            let status = if active {
                existing.map_or(Status::Available, |report| report.status)
            } else if let Err(error) = authorization(roots, &item.candidate, approvals) {
                error.into()
            } else if scan.is_some() {
                Status::Available
            } else {
                Status::Unresolved
            };
            reports.push(FileReport {
                identity: Some(identity),
                path: Some(item.candidate.path().to_owned()),
                source: item.source,
                aliases: item.aliases.clone(),
                path_label: item.label.clone(),
                status,
                following: false,
                approval: None,
                scan,
            });
        }
        for followed in &mut self.cursors {
            let previous = &old[followed.report];
            let report = reports
                .iter()
                .position(|report| {
                    report.identity == Some(followed.cursor.identity())
                        && report.path.as_deref() == Some(followed.cursor.path())
                })
                .unwrap_or_else(|| {
                    reports.push(previous.clone());
                    reports.len() - 1
                });
            followed.report = report;
            reports[report].following = true;
        }
        self.snapshot.coverage.files = reports;
        self.snapshot.coverage.sources = sources;
        let mut attempts = 0;
        for item in plan {
            let identity = item.candidate.identity();
            if !wanted.contains(&identity)
                || self.known(identity)
                || self.cursors.iter().any(|followed| {
                    followed.cursor.identity() == identity
                        || followed.cursor.path() == item.candidate.path()
                })
            {
                continue;
            }
            let report = self
                .snapshot
                .coverage
                .files
                .iter()
                .position(|report| report.identity == Some(identity))
                .expect("planned report");
            if self.cursors.len() == CURSORS {
                self.snapshot.limit(Limit::FollowCursors);
                summary.catching_up = true;
                continue;
            }
            if self.pending_bytes() + CURSOR_RESERVATION > PENDING_BYTES {
                self.snapshot.limit(Limit::PendingBytes);
                summary.catching_up = true;
                continue;
            }
            if summary.polled_files + attempts >= FILES {
                self.snapshot.limit(Limit::FileCount);
                summary.catching_up = true;
                break;
            }
            if summary.bytes_read + 3 > INPUT_BYTES {
                self.snapshot.limit(Limit::InputBytes);
                summary.catching_up = true;
                break;
            }
            let allowed = match authorization(roots, &item.candidate, approvals) {
                Ok(allowed) => allowed,
                Err(error) => {
                    self.snapshot.coverage.files[report].status = error.into();
                    continue;
                }
            };
            attempts += 1;
            match Cursor::from_start(
                roots,
                &allowed,
                item.source,
                &formats(catalog, identity),
                INPUT_BYTES - summary.bytes_read,
                |delta| self.snapshot.apply(delta, &item.aliases),
            ) {
                Ok((cursor, poll)) => {
                    summary.bytes_read += poll.bytes_read;
                    summary.catching_up |= poll.catching_up;
                    summary.discovered_files += 1;
                    self.snapshot.coverage.scanned_files =
                        self.snapshot.coverage.scanned_files.saturating_add(1);
                    let file = &mut self.snapshot.coverage.files[report];
                    file.status = Status::Available;
                    file.following = true;
                    file.scan = Some(poll.coverage.clone());
                    self.remember(identity, poll.coverage);
                    self.cursors.push(Followed {
                        cursor,
                        report,
                        catching_up: poll.catching_up,
                    });
                }
                Err(error) => self.snapshot.coverage.files[report].status = error.into(),
            }
        }
    }
}

fn unresolved(status: Status) -> bool {
    matches!(
        status,
        Status::Unresolved | Status::Unreadable | Status::Unsupported
    )
}

fn authorization(
    roots: &Roots,
    candidate: &Candidate,
    approvals: &[AuthorizedFile],
) -> Result<AuthorizedFile, FileError> {
    roots.authorize(candidate).or_else(|error| {
        approvals
            .iter()
            .find(|allowed| {
                allowed.path() == candidate.path() && allowed.identity() == candidate.identity()
            })
            .cloned()
            .ok_or(error)
    })
}

fn formats(catalog: &[Source], identity: FileIdentity) -> Vec<SourceId> {
    catalog
        .iter()
        .filter(|source| {
            source.files.iter().any(|file| {
                file.candidate
                    .as_ref()
                    .is_some_and(|candidate| candidate.identity() == identity)
            })
        })
        .map(|source| source.id)
        .collect()
}
