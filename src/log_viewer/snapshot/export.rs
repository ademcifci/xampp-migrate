use super::{copy::BoundedText, Copied, Query, QueryError, Roots, Snapshot};
use crate::log_viewer::{files::ExportTarget, sources::Source};
use serde::{
    ser::{SerializeSeq, SerializeStruct},
    Deserialize, Serialize, Serializer,
};
use std::path::Path;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Text,
    Json,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportError {
    #[error("Choose a destination other than a source log")]
    SourceFile,
    #[error("The export exceeds 16 MiB; narrow the filters")]
    OutputLimit,
    #[error("The destination is unsafe, changed, or could not be written")]
    Destination,
}

impl Snapshot {
    pub fn filtered_json<'a>(&'a self, roots: &'a Roots, query: &'a Query) -> impl Serialize + 'a {
        Filtered {
            snapshot: self,
            roots,
            query,
        }
    }
    pub fn export_target(
        &self,
        path: &Path,
        catalog: &[Source],
    ) -> Result<ExportTarget, ExportError> {
        let target = ExportTarget::inspect(path).map_err(|_| ExportError::Destination)?;
        let same_path = |source: &Path| {
            // Resolve aliases only through the local/reparse-safe file boundary.
            // Generic canonicalization could probe rejected UNC/network paths.
            crate::log_viewer::files::same_path(source, target.path())
                || ExportTarget::inspect(source).is_ok_and(|source| {
                    crate::log_viewer::files::same_path(source.path(), target.path())
                })
        };
        let same_identity = |identity| target.identity().is_some() && target.identity() == identity;
        if self.coverage.files.iter().any(|file| {
            file.path.as_ref().is_some_and(|path| same_path(path)) || same_identity(file.identity)
        }) || catalog.iter().flat_map(|source| &source.files).any(|file| {
            same_path(&file.discovered_path)
                || same_identity(file.candidate.as_ref().map(|file| file.identity()))
        }) {
            return Err(ExportError::SourceFile);
        }
        Ok(target)
    }

    pub fn export_filtered(
        &self,
        roots: &Roots,
        query: &Query,
        format: ExportFormat,
    ) -> Result<Copied, QueryError> {
        if matches!(format, ExportFormat::Text) {
            return self.copy_filtered(roots, query);
        }
        let mut query = query.clone();
        query.offset = 0;
        let entries = self.query(roots, &query)?.matching_entries;
        let mut output = BoundedText(Vec::new());
        serde_json::to_writer(&mut output, &self.filtered_json(roots, &query))
            .map_err(|_| QueryError::CopyLimit)?;
        Ok(Copied {
            text: String::from_utf8(output.0).map_err(|_| QueryError::CopyLimit)?,
            entries,
        })
    }
}

struct Filtered<'a> {
    snapshot: &'a Snapshot,
    roots: &'a Roots,
    query: &'a Query,
}
impl Serialize for Filtered<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut page = self
            .snapshot
            .query(self.roots, self.query)
            .map_err(serde::ser::Error::custom)?;
        for file in &mut page.coverage.files {
            file.approval = None;
        }
        let mut object = serializer.serialize_struct("LogSnapshot", 10)?;
        object.serialize_field(
            "notice",
            "History is incomplete. Logs can contain private operational details.",
        )?;
        object.serialize_field("revision", &page.revision)?;
        object.serialize_field("query_time", &page.query_time)?;
        object.serialize_field("filters", &page.filters)?;
        object.serialize_field("matching_entries", &page.matching_entries)?;
        object.serialize_field("counts", &page.counts)?;
        object.serialize_field("timeline", &page.timeline)?;
        object.serialize_field("timeline_clipped", &page.timeline_clipped)?;
        object.serialize_field("coverage", &page.coverage)?;
        object.serialize_field("entries", &Entries(self))?;
        object.end()
    }
}
struct Entries<'a, 'b>(&'a Filtered<'b>);
impl Serialize for Entries<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(None)?;
        let mut query = self.0.query.clone();
        loop {
            let page = self
                .0
                .snapshot
                .query(self.0.roots, &query)
                .map_err(serde::ser::Error::custom)?;
            for entry in &page.entries {
                sequence.serialize_element(entry)?;
            }
            let Some(offset) = page.next_offset else {
                break;
            };
            query.offset = offset;
        }
        sequence.end()
    }
}
