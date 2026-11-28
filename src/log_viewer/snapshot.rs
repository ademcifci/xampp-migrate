//! One immutable, bounded dataset. Every page and aggregate uses its revision.
use super::{
    files::{AuthorizedFile, Candidate, FileError, FileIdentity, Roots},
    reader::{self, FileCoverage},
    records::{Entry, Severity},
    sources::{Source, SourceId, Status},
};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

const INPUT_BYTES: u64 = 16 * 1024 * 1024;
const FILES: usize = 32;
const ENTRIES: usize = 8000;
const RETAINED_BYTES: usize = 16 * 1024 * 1024;
const PAGE_ENTRIES: usize = 200;
const PAGE_BYTES: usize = 1024 * 1024;
const TIMELINE_HOURS: i64 = 168;
static REVISION: AtomicU64 = AtomicU64::new(1);

mod copy;
mod export;
mod live;
pub use copy::Copied;
pub use export::{ExportError, ExportFormat};
pub use live::{LiveSnapshot, PollSummary};

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Selection {
    All,
    Source(SourceId),
    Server(super::sources::ServerId),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LevelFilter {
    All,
    Problems,
    Level(Severity),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeFilter {
    All,
    Last24Hours,
    Last7Days,
    Since(DateTime<Utc>),
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Query {
    pub revision: u64,
    pub source: Option<SourceId>,
    pub level: LevelFilter,
    pub time: TimeFilter,
    pub text: String,
    pub offset: usize,
}

impl Query {
    pub fn new(revision: u64) -> Self {
        Self {
            revision,
            source: None,
            level: LevelFilter::All,
            time: TimeFilter::All,
            text: String::new(),
            offset: 0,
        }
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryError {
    #[error("This snapshot revision expired; capture the logs again")]
    StaleRevision,
    #[error("The selected folders changed; capture the logs again")]
    StaleRoots,
    #[error("This source was not captured; select it and capture the logs again")]
    SourceNotCaptured,
    #[error("The query or page offset is outside the supported limits")]
    InvalidQuery,
    #[error("The response metadata exceeds the page limit")]
    ResponseLimit,
    #[error("The discovered file changed or no longer awaits approval; review it again")]
    StaleApproval,
    #[error("This session reached its external-file approval limit; start a new session")]
    ApprovalLimit,
    #[error("The filtered clipboard result exceeds 16 MiB; narrow the filters")]
    CopyLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Limit {
    InputBytes,
    FileCount,
    RetainedEntries,
    RetainedBytes,
    FollowCursors,
    PendingBytes,
    DiscoveryHistory,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceCoverage {
    pub source: SourceId,
    pub selected: bool,
    pub status: Status,
    pub partial: bool,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileReport {
    #[serde(skip)]
    identity: Option<FileIdentity>,
    #[serde(skip)]
    path: Option<PathBuf>,
    pub source: SourceId,
    pub aliases: Vec<SourceId>,
    pub path_label: String,
    pub status: Status,
    pub following: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<String>,
    pub scan: Option<FileCoverage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Coverage {
    pub sources: Vec<SourceCoverage>,
    pub files: Vec<FileReport>,
    pub input_bytes: u64,
    pub scanned_files: usize,
    pub retained_entries: usize,
    pub retained_bytes: usize,
    pub evicted_entries: usize,
    pub limits: Vec<Limit>,
    pub history_complete: bool,
    pub configured_paths_only: bool,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Counts {
    pub errors_24h: usize,
    pub warnings_24h: usize,
    pub errors_7d: usize,
    pub warnings_7d: usize,
    pub unknown_times: usize,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HourCoverage {
    ObservedOnly,
    NoVerifiedCoverage,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bucket {
    pub utc: DateTime<Utc>,
    pub errors: usize,
    pub warnings: usize,
    pub other: usize,
    pub coverage: HourCoverage,
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub revision: u64,
    pub query_time: DateTime<Utc>,
    pub filters: Query,
    pub matching_entries: usize,
    pub next_offset: Option<usize>,
    pub entries: Vec<Entry>,
    pub counts: Counts,
    pub timeline: Vec<Bucket>,
    pub timeline_clipped: bool,
    pub coverage: Coverage,
}

struct Planned {
    source: SourceId,
    aliases: Vec<SourceId>,
    label: String,
    candidate: Candidate,
}

pub struct Snapshot {
    approval_salt: [u8; 16],
    revision: u64,
    query_time: DateTime<Utc>,
    install: PathBuf,
    work: PathBuf,
    entries: VecDeque<Entry>,
    payload_bytes: usize,
    coverage: Coverage,
}

impl Snapshot {
    pub fn capture(
        roots: &Roots,
        catalog: &[Source],
        selection: Selection,
        approvals: &[AuthorizedFile],
    ) -> Self {
        Self::capture_with(
            roots,
            catalog,
            selection,
            approvals,
            |allowed, source, formats, budget, emit| {
                reader::scan_sources(allowed, source, formats, budget, emit)
            },
        )
    }

    fn capture_with(
        roots: &Roots,
        catalog: &[Source],
        selection: Selection,
        approvals: &[AuthorizedFile],
        mut scan: impl FnMut(
            &AuthorizedFile,
            SourceId,
            &[SourceId],
            u64,
            &mut dyn FnMut(Entry),
        ) -> Result<FileCoverage, FileError>,
    ) -> Self {
        let mut snapshot = Self::empty(roots);
        let (sources, files, plan) = Self::plan_catalog(catalog, selection);
        snapshot.coverage.sources = sources;
        snapshot.coverage.files = files;
        snapshot.scan_plan(roots, catalog, approvals, plan, &mut scan);
        snapshot.coverage.retained_entries = snapshot.entries.len();
        snapshot.coverage.retained_bytes = snapshot.retained_memory();
        snapshot.refresh_sources();
        snapshot
    }

    fn plan_catalog(
        catalog: &[Source],
        selection: Selection,
    ) -> (Vec<SourceCoverage>, Vec<FileReport>, Vec<Planned>) {
        let mut sources = Vec::new();
        let mut files = Vec::new();
        let selected = |id: SourceId| match selection {
            Selection::All => id.included_by_default(),
            Selection::Source(source) => source == id,
            Selection::Server(server) => {
                id.server_id() == Some(server.as_str()) && id.included_by_default()
            }
        };
        let mut ordered: Vec<_> = catalog.iter().collect();
        ordered.sort_by_key(|source| SourceId::ALL.iter().position(|id| *id == source.id));
        let mut identities = HashMap::new();
        let mut plan: Vec<Planned> = Vec::new();
        for source in ordered {
            sources.push(SourceCoverage {
                source: source.id,
                selected: selected(source.id),
                status: source.status,
                partial: source.partial,
                notes: source.notes.clone(),
            });
            if !selected(source.id) {
                continue;
            }
            for file in &source.files {
                let Some(candidate) = &file.candidate else {
                    files.push(FileReport {
                        identity: None,
                        path: None,
                        source: source.id,
                        aliases: vec![source.id],
                        path_label: file.path_label.clone(),
                        status: file.status,
                        following: false,
                        approval: None,
                        scan: None,
                    });
                    continue;
                };
                if let Some(index) = identities.get(&candidate.identity()) {
                    let item: &mut Planned = &mut plan[*index];
                    if !item.aliases.contains(&source.id) {
                        item.aliases.push(source.id);
                    }
                    continue;
                }
                identities.insert(candidate.identity(), plan.len());
                plan.push(Planned {
                    source: source.id,
                    aliases: vec![source.id],
                    label: file.path_label.clone(),
                    candidate: candidate.clone(),
                });
            }
        }
        (sources, files, plan)
    }

    fn scan_plan(
        &mut self,
        roots: &Roots,
        catalog: &[Source],
        approvals: &[AuthorizedFile],
        plan: Vec<Planned>,
        scan: &mut impl FnMut(
            &AuthorizedFile,
            SourceId,
            &[SourceId],
            u64,
            &mut dyn FnMut(Entry),
        ) -> Result<FileCoverage, FileError>,
    ) {
        let snapshot = self;
        let mut attempts = 0;
        for item in plan {
            let authorization = roots.authorize(&item.candidate).or_else(|error| {
                approvals
                    .iter()
                    .find(|allowed| {
                        allowed.path() == item.candidate.path()
                            && allowed.identity() == item.candidate.identity()
                    })
                    .cloned()
                    .ok_or(error)
            });
            let mut report = FileReport {
                identity: Some(item.candidate.identity()),
                path: Some(item.candidate.path().to_owned()),
                source: item.source,
                aliases: item.aliases,
                path_label: item.label,
                status: Status::Available,
                following: false,
                approval: None,
                scan: None,
            };
            match authorization {
                Err(error) => report.status = error.into(),
                Ok(allowed) => {
                    // Preserve the tail of newer generations already scanned.
                    if snapshot.entries.len() >= ENTRIES
                        || snapshot.coverage.limits.contains(&Limit::RetainedBytes)
                    {
                        snapshot.limit(if snapshot.entries.len() >= ENTRIES {
                            Limit::RetainedEntries
                        } else {
                            Limit::RetainedBytes
                        });
                        report.status = Status::Unresolved;
                    } else if attempts >= FILES {
                        snapshot.limit(Limit::FileCount);
                        report.status = Status::Unresolved;
                    } else if snapshot.coverage.input_bytes >= INPUT_BYTES {
                        snapshot.limit(Limit::InputBytes);
                        report.status = Status::Unresolved;
                    } else {
                        attempts += 1;
                        let formats: Vec<_> = catalog
                            .iter()
                            .filter(|source| {
                                source.files.iter().any(|file| {
                                    file.candidate.as_ref().is_some_and(|candidate| {
                                        candidate.identity() == allowed.identity()
                                    })
                                })
                            })
                            .map(|source| source.id)
                            .collect();
                        match scan(
                            &allowed,
                            item.source,
                            &formats,
                            INPUT_BYTES - snapshot.coverage.input_bytes,
                            &mut |mut entry| {
                                entry.aliases = report.aliases.clone();
                                snapshot.retain(entry);
                            },
                        ) {
                            Ok(scan) => {
                                snapshot.coverage.scanned_files += 1;
                                snapshot.coverage.input_bytes += scan.bytes_scanned;
                                if scan.gaps.contains(&reader::Gap::InputLimit) {
                                    snapshot.limit(Limit::InputBytes);
                                }
                                report.scan = Some(scan);
                            }
                            Err(error) => report.status = error.into(),
                        }
                    }
                }
            }
            snapshot.coverage.files.push(report);
        }
    }

    fn refresh_sources(&mut self) {
        for state in &mut self.coverage.sources {
            if !state.selected {
                continue;
            }
            let reports: Vec<_> = self
                .coverage
                .files
                .iter()
                .filter(|file| file.aliases.contains(&state.source))
                .collect();
            if let Some(available) = reports.iter().find(|file| file.scan.is_some()) {
                state.status = available.status;
            } else if let Some(first) = reports.first() {
                state.status = first.status;
            }
            state.partial |= reports.iter().any(|file| {
                file.status != Status::Available
                    || file.scan.as_ref().is_some_and(|scan| !scan.gaps.is_empty())
            });
        }
    }

    fn empty(roots: &Roots) -> Self {
        Self {
            approval_salt: rand::random(),
            revision: REVISION.fetch_add(1, Ordering::Relaxed),
            query_time: Utc::now(),
            install: roots.install().to_owned(),
            work: roots.work().to_owned(),
            entries: VecDeque::with_capacity(ENTRIES),
            payload_bytes: 0,
            coverage: Coverage {
                sources: Vec::new(),
                files: Vec::new(),
                input_bytes: 0,
                scanned_files: 0,
                retained_entries: 0,
                retained_bytes: 0,
                evicted_entries: 0,
                limits: Vec::new(),
                history_complete: false,
                configured_paths_only: true,
            },
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn query_time(&self) -> DateTime<Utc> {
        self.query_time
    }
    pub fn coverage(&self) -> &Coverage {
        &self.coverage
    }

    fn approval_reference(&self, file: &FileReport) -> Option<String> {
        use sha2::{Digest, Sha256};
        if file.status != Status::ApprovalRequired {
            return None;
        }
        let (identity, path) = (file.identity?, file.path.as_ref()?);
        if self
            .coverage
            .files
            .iter()
            .find(|current| current.path.as_ref() == Some(path))
            .and_then(|current| current.identity)
            != Some(identity)
        {
            return None;
        }
        let mut hash = Sha256::new();
        hash.update(self.approval_salt);
        hash.update(identity.key());
        hash.update(path.to_string_lossy().as_bytes());
        Some(hex::encode(hash.finalize()))
    }

    /// Resolve only a reference emitted by this dataset, then check the exact
    /// canonical file again. No caller-supplied read path crosses this boundary.
    pub fn approve_external(
        &self,
        roots: &Roots,
        reference: &str,
    ) -> Result<AuthorizedFile, QueryError> {
        if self.install != roots.install() || self.work != roots.work() {
            return Err(QueryError::StaleRoots);
        }
        if reference.len() != 64 || !reference.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(QueryError::StaleApproval);
        }
        let file = self
            .coverage
            .files
            .iter()
            .find(|file| self.approval_reference(file).as_deref() == Some(reference))
            .ok_or(QueryError::StaleApproval)?;
        let path = file.path.as_ref().ok_or(QueryError::StaleApproval)?;
        let candidate = Candidate::inspect(path).map_err(|_| QueryError::StaleApproval)?;
        if Some(candidate.identity()) != file.identity
            || candidate.path() != path
            || !matches!(
                roots.authorize(&candidate),
                Err(FileError::ApprovalRequired)
            )
        {
            return Err(QueryError::StaleApproval);
        }
        Ok(AuthorizedFile::approve_external(&candidate))
    }

    fn limit(&mut self, limit: Limit) {
        if !self.coverage.limits.contains(&limit) {
            self.coverage.limits.push(limit);
        }
    }
    fn retained_memory(&self) -> usize {
        self.payload_bytes + self.entries.capacity() * std::mem::size_of::<Entry>()
    }

    fn retain(&mut self, entry: Entry) {
        let bytes = payload_size(&entry);
        while self.entries.len() >= ENTRIES
            || self.retained_memory().saturating_add(bytes) > RETAINED_BYTES
        {
            if self.entries.len() >= ENTRIES {
                self.limit(Limit::RetainedEntries);
            } else {
                self.limit(Limit::RetainedBytes);
            }
            if let Some(old) = self.entries.pop_front() {
                self.payload_bytes -= payload_size(&old);
                self.coverage.evicted_entries += 1;
            } else {
                self.coverage.evicted_entries += 1;
                return;
            }
        }
        self.payload_bytes += bytes;
        self.entries.push_back(entry);
        self.coverage.retained_entries = self.entries.len();
        self.coverage.retained_bytes = self.retained_memory();
    }

    pub fn query(&self, roots: &Roots, request: &Query) -> Result<Page, QueryError> {
        if self.install != roots.install() || self.work != roots.work() {
            return Err(QueryError::StaleRoots);
        }
        if request.revision != self.revision {
            return Err(QueryError::StaleRevision);
        }
        if request.text.len() > 4096 {
            return Err(QueryError::InvalidQuery);
        }
        if request.source.is_some_and(|id| {
            !self
                .coverage
                .sources
                .iter()
                .any(|source| source.source == id && source.selected)
        }) {
            return Err(QueryError::SourceNotCaptured);
        }
        let text = request.text.to_lowercase();
        let scope = |entry: &&Entry| {
            let source_matches = request
                .source
                .is_none_or(|source| entry.aliases.contains(&source));
            source_matches && entry.message.to_lowercase().contains(&text)
        };
        let scoped: Vec<_> = self.entries.iter().filter(scope).collect();
        let counts = self.counts(&scoped);
        let mut matching: Vec<_> = scoped
            .into_iter()
            .filter(|entry| {
                matches_level(request.level, entry.severity)
                    && matches_time(request.time, entry, self.query_time)
            })
            .collect();
        matching.sort_by(|a, b| {
            b.utc
                .cmp(&a.utc)
                .then_with(|| {
                    if a.utc.is_none() && b.utc.is_none() {
                        a.generation
                            .cmp(&b.generation)
                            .then_with(|| b.byte_offset.cmp(&a.byte_offset))
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| a.id.cmp(&b.id))
        });
        if request.offset > matching.len() {
            return Err(QueryError::InvalidQuery);
        }
        let (timeline, timeline_clipped) = timeline(&matching);
        let mut filters = request.clone();
        filters.text = crate::diagnostics::sanitize_bounded(&filters.text, 4096)
            .ok_or(QueryError::InvalidQuery)?;
        let mut page = Page {
            revision: self.revision,
            query_time: self.query_time,
            filters,
            matching_entries: matching.len(),
            next_offset: None,
            entries: Vec::new(),
            counts,
            timeline,
            timeline_clipped,
            coverage: self.coverage.clone(),
        };
        for file in &mut page.coverage.files {
            file.approval = self.approval_reference(file);
        }
        let mut response_bytes = serde_json::to_vec(&page)
            .map_err(|_| QueryError::ResponseLimit)?
            .len()
            + 256;
        if response_bytes > PAGE_BYTES {
            return Err(QueryError::ResponseLimit);
        }
        for entry in matching.iter().skip(request.offset).take(PAGE_ENTRIES) {
            let bytes = serde_json::to_vec(entry)
                .map_err(|_| QueryError::ResponseLimit)?
                .len()
                + 1;
            if response_bytes + bytes > PAGE_BYTES {
                break;
            }
            response_bytes += bytes;
            page.entries.push((**entry).clone());
        }
        let next = request.offset + page.entries.len();
        if next < matching.len() {
            if page.entries.is_empty() {
                return Err(QueryError::ResponseLimit);
            }
            page.next_offset = Some(next);
        }
        Ok(page)
    }

    fn counts(&self, entries: &[&Entry]) -> Counts {
        let mut counts = Counts::default();
        for entry in entries {
            let Some(utc) = entry.utc else {
                counts.unknown_times += 1;
                continue;
            };
            if utc > self.query_time || utc < self.query_time - Duration::days(7) {
                continue;
            }
            let recent = utc >= self.query_time - Duration::hours(24);
            match entry.severity {
                Severity::Error => {
                    counts.errors_7d += 1;
                    counts.errors_24h += usize::from(recent);
                }
                Severity::Warning => {
                    counts.warnings_7d += 1;
                    counts.warnings_24h += usize::from(recent);
                }
                _ => {}
            }
        }
        counts
    }
}

fn payload_size(entry: &Entry) -> usize {
    entry.aliases.capacity() * std::mem::size_of::<SourceId>()
        + entry.id.capacity()
        + entry.generation.capacity()
        + entry.message.capacity()
        + entry.time_text.as_ref().map_or(0, String::capacity)
}

fn matches_level(filter: LevelFilter, severity: Severity) -> bool {
    match filter {
        LevelFilter::All => true,
        LevelFilter::Problems => matches!(severity, Severity::Error | Severity::Warning),
        LevelFilter::Level(level) => severity == level,
    }
}

fn matches_time(filter: TimeFilter, entry: &Entry, now: DateTime<Utc>) -> bool {
    let lower = match filter {
        TimeFilter::All => return true,
        TimeFilter::Unknown => return entry.utc.is_none(),
        TimeFilter::Last24Hours => now - Duration::hours(24),
        TimeFilter::Last7Days => now - Duration::days(7),
        TimeFilter::Since(lower) => lower,
    };
    entry.utc.is_some_and(|time| time >= lower && time <= now)
}

fn timeline(entries: &[&Entry]) -> (Vec<Bucket>, bool) {
    let mut hours = BTreeMap::<i64, (usize, usize, usize)>::new();
    for entry in entries {
        if let Some(utc) = entry.utc {
            let count = hours.entry(utc.timestamp().div_euclid(3600)).or_default();
            match entry.severity {
                Severity::Error => count.0 += 1,
                Severity::Warning => count.1 += 1,
                _ => count.2 += 1,
            }
        }
    }
    let Some((&first, _)) = hours.first_key_value() else {
        return (Vec::new(), false);
    };
    let last = *hours.last_key_value().unwrap().0;
    let start = first.max(last - TIMELINE_HOURS + 1);
    let buckets = (start..=last)
        .filter_map(|hour| {
            let utc = DateTime::from_timestamp(hour * 3600, 0)?;
            let (errors, warnings, other) = hours.get(&hour).copied().unwrap_or_default();
            Some(Bucket {
                utc,
                errors,
                warnings,
                other,
                coverage: if hours.contains_key(&hour) {
                    HourCoverage::ObservedOnly
                } else {
                    HourCoverage::NoVerifiedCoverage
                },
            })
        })
        .collect();
    (buckets, start != first)
}

#[cfg(test)]
mod tests;
