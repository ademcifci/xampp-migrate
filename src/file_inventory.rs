use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Serialize, Deserialize)]
pub struct InventoryEntry {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FileInventory {
    pub schema_version: u32,
    pub files: Vec<InventoryEntry>,
}

impl FileInventory {
    pub fn capture(root: &Path) -> std::io::Result<Self> {
        let mut files = Vec::new();
        for entry in walkdir::WalkDir::new(root).min_depth(1) {
            crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
            let entry = entry?;
            if entry.path_is_symlink() {
                return Err(std::io::Error::other(format!(
                    "reparse/symlink entry needs explicit review: {}",
                    entry.path().display()
                )));
            }
            if !entry.file_type().is_file() {
                continue;
            }
            files.push(InventoryEntry {
                path: entry
                    .path()
                    .strip_prefix(root)
                    .map_err(std::io::Error::other)?
                    .to_owned(),
                bytes: entry.metadata()?.len(),
                sha256: crate::hash::sha256_file(entry.path())?,
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            schema_version: 1,
            files,
        })
    }

    pub fn verify(&self, root: &Path) -> std::io::Result<()> {
        if self.schema_version != 1 {
            return Err(std::io::Error::other("unsupported file inventory version"));
        }
        for entry in &self.files {
            crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
            if entry.path.as_os_str().is_empty()
                || entry
                    .path
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_)))
            {
                return Err(std::io::Error::other("unsafe relative inventory path"));
            }
            let path = root.join(&entry.path);
            if !crate::safety_io::normalized(&path)?
                .starts_with(crate::safety_io::normalized(root)?)
            {
                return Err(std::io::Error::other("inventory path leaves backup root"));
            }
            if std::fs::metadata(&path)?.len() != entry.bytes
                || crate::hash::sha256_file(&path)? != entry.sha256
            {
                return Err(std::io::Error::other(format!(
                    "backup content changed: {}",
                    entry.path.display()
                )));
            }
        }
        let expected: std::collections::BTreeSet<_> =
            self.files.iter().map(|e| e.path.clone()).collect();
        let mut actual = std::collections::BTreeSet::new();
        for entry in walkdir::WalkDir::new(root).min_depth(1) {
            let entry = entry?;
            if entry.path_is_symlink() {
                return Err(std::io::Error::other("unrecorded reparse point in backup"));
            }
            if entry.file_type().is_file() {
                actual.insert(
                    entry
                        .path()
                        .strip_prefix(root)
                        .map_err(std::io::Error::other)?
                        .to_owned(),
                );
            }
        }
        if expected != actual {
            return Err(std::io::Error::other("backup file inventory changed"));
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::safety_io::atomic_write(path, &serde_json::to_vec_pretty(self)?)
    }
}
