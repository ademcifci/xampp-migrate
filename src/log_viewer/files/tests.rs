use super::*;
use std::io::Read;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        // The sandbox can deny opening profile ancestors of the OS temp folder.
        let dir = std::env::current_dir()
            .unwrap()
            .join(".local-work")
            .join(format!("xt-log-trust-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(dir.join("install")).unwrap();
        std::fs::create_dir_all(dir.join("work")).unwrap();
        Self(dir)
    }
    fn roots(&self) -> Roots {
        Roots::new(&self.0.join("install"), &self.0.join("work")).unwrap()
    }
    fn file(&self, relative: &str) -> PathBuf {
        let path = self.0.join(relative);
        std::fs::write(&path, "original\n").unwrap();
        path
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn handle_budget_counts_retained_files_across_worker_requests() {
    let s = Scratch::new();
    let path = s.file("install/error.log");
    let budget = HandleBudget::default();
    let worker_budget = budget.clone();
    let file = std::thread::spawn(move || {
        worker_budget.run(|| {
            let candidate = Candidate::inspect(&path).unwrap();
            AuthorizedFile::approve_external(&candidate).open().unwrap()
        })
    })
    .join()
    .unwrap();
    assert_eq!(budget.live_handles(), 1);
    budget.run(|| {
        let file = s
            .roots()
            .authorize(&Candidate::inspect(&s.0.join("install/error.log")).unwrap())
            .unwrap()
            .open()
            .unwrap();
        assert_eq!(budget.live_handles(), 2);
        drop(file);
    });
    assert_eq!(budget.live_handles(), 1);
    drop(file);
    assert_eq!(budget.live_handles(), 0);
}

#[test]
fn directory_enumeration_and_failed_path_checks_release_permits() {
    let s = Scratch::new();
    let budget = HandleBudget::default();
    budget.run(|| {
        let count = s.0.ancestors().count();
        let held: Vec<_> = (0..HandleBudget::LIMIT - count)
            .map(|_| HandlePermit::acquire().unwrap())
            .collect();
        // The directory's checked handles fit, but ReadDir's extra handle does not.
        assert_eq!(
            directory_entries(&s.0, 10).unwrap_err(),
            FileError::HandleLimit
        );
        assert_eq!(budget.live_handles(), held.len());
        drop(held);
        assert_eq!(
            Candidate::inspect(&s.0.join("missing.log")).unwrap_err(),
            FileError::Missing
        );
        assert_eq!(budget.live_handles(), 0);
        assert!(directory_entries(&s.0, 10).is_ok());
        assert_eq!(budget.live_handles(), 0);
    });
}

#[test]
fn handle_budget_cannot_be_bypassed_by_nesting_and_restores_after_panic() {
    let budget = HandleBudget::default();
    let other = HandleBudget::default();
    assert!(std::panic::catch_unwind(|| budget.run(|| {
        let _held: Vec<_> = (0..HandleBudget::LIMIT)
            .map(|_| HandlePermit::acquire().unwrap())
            .collect();
        other.run(|| assert_eq!(HandlePermit::acquire().unwrap_err(), FileError::HandleLimit));
        assert_eq!(other.live_handles(), 0);
        panic!("exercise request cleanup");
    }))
    .is_err());
    assert_eq!(budget.live_handles(), 0);
    let outside = HandlePermit::acquire().unwrap();
    assert!(outside.0.is_none());
}

#[test]
fn reads_authorized_local_files_and_shares_with_writers() {
    let s = Scratch::new();
    for relative in ["install/error.log", "work/session.log"] {
        let path = s.file(relative);
        let candidate = Candidate::inspect(&path).unwrap();
        let authorized = s.roots().authorize(&candidate).unwrap();
        let mut file = authorized.open().unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        assert_eq!(text, "original\n");
        let _writer = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    }
}

#[test]
fn external_approval_is_exact_and_does_not_authorize_a_sibling() {
    let s = Scratch::new();
    let candidate = Candidate::inspect(&s.file("external.log")).unwrap();
    assert_eq!(
        s.roots().authorize(&candidate).unwrap_err(),
        FileError::ApprovalRequired
    );
    assert!(AuthorizedFile::approve_external(&candidate).open().is_ok());
    let sibling = Candidate::inspect(&s.file("other.log")).unwrap();
    assert_eq!(
        s.roots().authorize(&sibling).unwrap_err(),
        FileError::ApprovalRequired
    );
}

#[test]
fn replacement_invalidates_discovery_even_after_external_approval() {
    let s = Scratch::new();
    let path = s.file("external.log");
    let candidate = Candidate::inspect(&path).unwrap();
    let authorized = AuthorizedFile::approve_external(&candidate);
    // Retain the original to prevent filesystem ID reuse.
    std::fs::rename(&path, s.0.join("old.log")).unwrap();
    std::fs::write(&path, "replacement").unwrap();
    assert_eq!(authorized.open().unwrap_err(), FileError::Changed);
}

#[test]
fn identities_deduplicate_hard_links() {
    let s = Scratch::new();
    let first = s.file("install/error.log");
    let alias = s.0.join("work/alias.log");
    std::fs::hard_link(&first, &alias).unwrap();
    assert_eq!(
        Candidate::inspect(&first).unwrap().identity(),
        Candidate::inspect(&alias).unwrap().identity()
    );
}

#[test]
fn refuses_directories_missing_files_and_nonlocal_or_ambiguous_paths() {
    let s = Scratch::new();
    assert_eq!(Candidate::inspect(&s.0).unwrap_err(), FileError::UnsafePath);
    assert_eq!(
        Candidate::inspect(&s.0.join("missing.log")).unwrap_err(),
        FileError::Missing
    );
    for path in [
        r"\\server\share\file.log",
        r"\\?\C:\file.log",
        r"\\.\NUL",
        r"C:relative.log",
        r"C:\file.log:secret",
        r"C:\dir\..\file.log",
        r"C:\NUL.txt",
        r"C:\file.log.",
    ] {
        assert_eq!(
            validate_path(Path::new(path)),
            Err(FileError::UnsafePath),
            "{path}"
        );
    }
}

#[test]
fn refuses_a_junction_in_any_ancestor_and_in_roots() {
    let s = Scratch::new();
    let target = s.0.join("install");
    s.file("install/error.log");
    let junction = s.0.join("redirected");
    let status = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&junction)
        .arg(&target)
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    assert_eq!(
        Candidate::inspect(&junction.join("error.log")).unwrap_err(),
        FileError::UnsafePath
    );
    assert_eq!(
        Roots::new(&junction, &s.0.join("work")).unwrap_err(),
        FileError::UnsafePath
    );
    std::fs::remove_dir(junction).unwrap();
}
