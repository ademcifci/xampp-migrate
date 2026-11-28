//! One desktop viewer. Reads serialize here without reserving a mutation job.
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, TryLockError, Weak,
    },
    time::{Duration, Instant},
};
use xampp_toolbox::log_viewer::{
    files::{AuthorizedFile, ExportTarget, FileError, HandleBudget, Roots},
    snapshot::{
        Copied, ExportError, ExportFormat, LiveSnapshot, Page, PollSummary, Query, QueryError,
        Selection,
    },
    sources,
};

const IDLE: Duration = Duration::from_secs(5 * 60);
const DISCOVERY: Duration = Duration::from_secs(5);
const APPROVALS: usize = 320;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelectedRoots {
    pub install: PathBuf,
    pub work: PathBuf,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub(crate) enum ViewerError {
    Busy,
    StaleSession,
    Expired,
    StaleRoots,
    NoRoot,
    File(FileError),
    Query(QueryError),
    Export(ExportError),
}

#[derive(Serialize)]
pub(crate) struct Opened {
    pub session: String,
    pub page: Page,
}

struct Session {
    id: u64,
    selected: SelectedRoots,
    roots: Roots,
    budget: HandleBudget,
    dataset: LiveSnapshot,
    touched: Instant,
    discovered: Instant,
    approvals: Vec<AuthorizedFile>,
}

#[derive(Default)]
pub(crate) struct Viewer {
    inner: Mutex<Option<Session>>,
    active: AtomicU64,
    next: AtomicU64,
    expired: AtomicU64,
}

impl Viewer {
    fn lock(&self) -> Result<MutexGuard<'_, Option<Session>>, ViewerError> {
        match self.inner.try_lock() {
            Ok(guard) => Ok(guard),
            Err(TryLockError::WouldBlock) => Err(ViewerError::Busy),
            Err(TryLockError::Poisoned(poison)) => {
                let mut guard = poison.into_inner();
                guard.take();
                self.active.store(0, Ordering::Release);
                self.inner.clear_poison();
                Ok(guard)
            }
        }
    }

    pub fn open(
        &self,
        selected: SelectedRoots,
        selection: Selection,
        validate: impl Fn() -> Result<(), ViewerError>,
    ) -> Result<Opened, ViewerError> {
        self.invalidate();
        let mut guard = self.lock()?;
        guard.take();
        validate()?;
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        self.active.store(id, Ordering::Release);
        let budget = HandleBudget::default();
        let captured = budget.run(|| {
            let roots = Roots::new(&selected.install, &selected.work).map_err(ViewerError::File)?;
            let catalog = sources::discover(&roots);
            self.check(id, &validate)?;
            let dataset = LiveSnapshot::capture(&roots, &catalog, selection, &[]);
            self.check(id, &validate)?;
            let page = dataset
                .snapshot()
                .query(&roots, &Query::new(dataset.snapshot().revision()))
                .map_err(ViewerError::Query)?;
            Ok((roots, dataset, page))
        });
        match captured {
            Ok((roots, dataset, page)) => {
                *guard = Some(Session {
                    id,
                    selected,
                    roots,
                    budget,
                    dataset,
                    touched: Instant::now(),
                    discovered: Instant::now(),
                    approvals: Vec::new(),
                });
                Ok(Opened {
                    session: format!("{id:016x}"),
                    page,
                })
            }
            Err(error) => {
                self.active
                    .compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire)
                    .ok();
                Err(error)
            }
        }
    }

    fn check(
        &self,
        id: u64,
        validate: &impl Fn() -> Result<(), ViewerError>,
    ) -> Result<(), ViewerError> {
        validate()?;
        if self.active.load(Ordering::Acquire) != id {
            return Err(ViewerError::StaleSession);
        }
        Ok(())
    }

    fn request<T>(
        &self,
        id: &str,
        selected: SelectedRoots,
        validate: impl Fn() -> Result<(), ViewerError>,
        read: impl FnOnce(&mut Session) -> Result<T, ViewerError>,
    ) -> Result<T, ViewerError> {
        let id = parse_id(id).ok_or(ViewerError::StaleSession)?;
        let mut guard = self.lock()?;
        self.expire_locked(&mut guard, Instant::now());
        let stale = if self.expired.load(Ordering::Acquire) == id {
            ViewerError::Expired
        } else {
            ViewerError::StaleSession
        };
        let session = guard
            .as_mut()
            .filter(|session| session.id == id)
            .ok_or(stale)?;
        let result = (|| {
            self.check(id, &validate)?;
            if session.selected != selected {
                return Err(ViewerError::StaleRoots);
            }
            let budget = session.budget.clone();
            // Recheck the directories under the same handle cap as retained logs.
            let roots = budget
                .run(|| Roots::new(&selected.install, &selected.work))
                .map_err(ViewerError::File)?;
            if roots.install() != session.roots.install() || roots.work() != session.roots.work() {
                return Err(ViewerError::StaleRoots);
            }
            let result = budget.run(|| read(session));
            self.check(id, &validate)?;
            if result.is_ok() {
                session.touched = Instant::now();
            }
            result
        })();
        // Invalid queries and stale approvals can be reviewed without losing the dataset.
        if result.is_err()
            && !matches!(&result, Err(ViewerError::Query(_) | ViewerError::Export(_)))
        {
            guard.take();
            self.active
                .compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire)
                .ok();
        }
        result
    }

    pub fn query(
        &self,
        id: &str,
        selected: SelectedRoots,
        query: Query,
        validate: impl Fn() -> Result<(), ViewerError>,
    ) -> Result<Page, ViewerError> {
        self.request(id, selected, validate, |session| {
            session
                .dataset
                .snapshot()
                .query(&session.roots, &query)
                .map_err(ViewerError::Query)
        })
    }

    pub fn copy_filtered(
        &self,
        id: &str,
        selected: SelectedRoots,
        query: Query,
        validate: impl Fn() -> Result<(), ViewerError>,
    ) -> Result<Copied, ViewerError> {
        self.request(id, selected, validate, |session| {
            session
                .dataset
                .snapshot()
                .copy_filtered(&session.roots, &query)
                .map_err(ViewerError::Query)
        })
    }

    pub fn export_target(
        &self,
        id: &str,
        selected: SelectedRoots,
        query: &Query,
        path: &std::path::Path,
        validate: impl Fn() -> Result<(), ViewerError>,
    ) -> Result<ExportTarget, ViewerError> {
        self.request(id, selected, validate, |session| {
            session
                .dataset
                .snapshot()
                .query(&session.roots, query)
                .map_err(ViewerError::Query)?;
            let catalog = sources::discover(&session.roots);
            session
                .dataset
                .snapshot()
                .export_target(path, &catalog)
                .map_err(ViewerError::Export)
        })
    }

    pub fn export(
        &self,
        id: &str,
        selected: SelectedRoots,
        query: &Query,
        format: ExportFormat,
        target: &ExportTarget,
        validate: impl Fn() -> Result<(), ViewerError>,
    ) -> Result<usize, ViewerError> {
        self.request(id, selected, &validate, |session| {
            let copied = session
                .dataset
                .snapshot()
                .export_filtered(&session.roots, query, format)
                .map_err(|error| {
                    if error == QueryError::CopyLimit {
                        ViewerError::Export(ExportError::OutputLimit)
                    } else {
                        ViewerError::Query(error)
                    }
                })?;
            let catalog = sources::discover(&session.roots);
            session
                .dataset
                .snapshot()
                .export_target(target.path(), &catalog)
                .map_err(ViewerError::Export)?;
            // A root change, close or reserved job during serialization cancels the write.
            self.check(session.id, &validate)?;
            target
                .write_private(copied.text.as_bytes())
                .map_err(|_| ViewerError::Export(ExportError::Destination))?;
            Ok(copied.entries)
        })
    }

    pub fn poll(
        &self,
        id: &str,
        selected: SelectedRoots,
        validate: impl Fn() -> Result<(), ViewerError>,
    ) -> Result<PollSummary, ViewerError> {
        self.request(id, selected, validate, |session| {
            if session.discovered.elapsed() >= DISCOVERY {
                let result = session
                    .dataset
                    .poll_with_discovery(&session.roots, &session.approvals)
                    .map_err(ViewerError::Query);
                if result.is_ok() {
                    session.discovered = Instant::now();
                }
                result
            } else {
                session
                    .dataset
                    .poll(&session.roots, &session.approvals)
                    .map_err(ViewerError::Query)
            }
        })
    }

    pub fn approve(
        &self,
        id: &str,
        selected: SelectedRoots,
        reference: &str,
        validate: impl Fn() -> Result<(), ViewerError>,
    ) -> Result<PollSummary, ViewerError> {
        self.request(id, selected, validate, |session| {
            let allowed = match session
                .dataset
                .snapshot()
                .approve_external(&session.roots, reference)
            {
                Ok(allowed) => allowed,
                Err(error) => {
                    session.discovered = Instant::now() - DISCOVERY;
                    return Err(ViewerError::Query(error));
                }
            };
            if !session
                .approvals
                .iter()
                .any(|old| old.path() == allowed.path())
                && session.approvals.len() >= APPROVALS
            {
                return Err(ViewerError::Query(QueryError::ApprovalLimit));
            }
            session.approvals.retain(|old| old.path() != allowed.path());
            session.approvals.push(allowed);
            let result = session
                .dataset
                .poll_with_discovery(&session.roots, &session.approvals)
                .map_err(ViewerError::Query);
            if result.is_ok() {
                session.discovered = Instant::now();
            }
            result
        })
    }

    pub fn close(&self, id: &str) -> bool {
        let Some(id) = parse_id(id) else {
            return false;
        };
        let was_active = self
            .active
            .compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if guard.as_ref().is_some_and(|session| session.id == id) {
            guard.take();
        }
        self.inner.clear_poison();
        was_active
    }

    pub fn invalidate(&self) {
        self.active.store(0, Ordering::Release);
        if let Ok(mut guard) = self.lock() {
            if guard
                .as_ref()
                .is_some_and(|session| session.id != self.active.load(Ordering::Acquire))
            {
                guard.take();
            }
        }
    }

    /// The job slot must be reserved before waiting; readers validate that slot
    /// while holding this mutex, so no new read can race the mutation.
    pub fn invalidate_and_wait(&self) {
        self.active.store(0, Ordering::Release);
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.take();
        self.inner.clear_poison();
    }

    fn expire_locked(&self, guard: &mut Option<Session>, now: Instant) {
        if guard
            .as_ref()
            .is_some_and(|session| session.id != self.active.load(Ordering::Acquire))
        {
            guard.take();
        }
        if let Some(session) = guard
            .as_ref()
            .filter(|session| now.saturating_duration_since(session.touched) >= IDLE)
        {
            self.expired.store(session.id, Ordering::Release);
            self.active
                .compare_exchange(session.id, 0, Ordering::AcqRel, Ordering::Acquire)
                .ok();
            guard.take();
        }
    }

    pub fn start_idle_cleanup(viewer: &Arc<Self>) -> std::io::Result<()> {
        let weak: Weak<Self> = Arc::downgrade(viewer);
        std::thread::Builder::new()
            .name("log-viewer-expiry".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_secs(5));
                let Some(viewer) = weak.upgrade() else {
                    break;
                };
                if let Ok(mut guard) = viewer.lock() {
                    viewer.expire_locked(&mut guard, Instant::now());
                };
            })?;
        Ok(())
    }
}

fn parse_id(value: &str) -> Option<u64> {
    if value.len() != 16 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(value, 16).ok().filter(|id| *id != 0)
}

#[cfg(test)]
mod tests;
