use super::{Query, QueryError, Roots, Snapshot};
use serde::Serialize;
use std::io::{self, Write};

const COPY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub struct Copied {
    pub text: String,
    pub entries: usize,
}

impl Snapshot {
    /// Copy all matching retained entries at this revision, regardless of paging.
    pub fn copy_filtered(&self, roots: &Roots, request: &Query) -> Result<Copied, QueryError> {
        let mut request = request.clone();
        request.offset = 0;
        let mut page = self.query(roots, &request)?;
        let entries = page.matching_entries;
        let mut output = BoundedText(Vec::new());
        let first_entries = std::mem::take(&mut page.entries);
        let next_offset = page.next_offset.take();
        // Approval references are session capabilities, not exported metadata.
        for file in &mut page.coverage.files {
            file.approval = None;
        }
        output.write_all(b"XAMPP Toolbox logs: filtered retained result\nHistory is incomplete. Logs can contain private operational details.\n\nMetadata (JSON):\n").map_err(|_| QueryError::CopyLimit)?;
        serde_json::to_writer_pretty(&mut output, &page).map_err(|_| QueryError::CopyLimit)?;
        page.entries = first_entries;
        page.next_offset = next_offset;
        output
            .write_all(b"\n\nEntries:\n")
            .map_err(|_| QueryError::CopyLimit)?;
        loop {
            for entry in &page.entries {
                let timestamp = entry
                    .utc
                    .map(|utc| format!("{utc} (UTC)"))
                    .unwrap_or_else(|| {
                        entry
                            .time_text
                            .as_ref()
                            .map(|time| format!("{time} (unresolved local time)"))
                            .unwrap_or_else(|| "Unknown time".into())
                    });
                writeln!(
                    output,
                    "\n{} | {} | {:?}\n{}",
                    timestamp,
                    entry
                        .aliases
                        .iter()
                        .map(|source| source.as_str())
                        .collect::<Vec<_>>()
                        .join(" / "),
                    entry.severity,
                    entry.message
                )
                .map_err(|_| QueryError::CopyLimit)?;
            }
            let Some(offset) = page.next_offset else {
                break;
            };
            request.offset = offset;
            page = self.query(roots, &request)?;
        }
        Ok(Copied {
            text: String::from_utf8(output.0).map_err(|_| QueryError::CopyLimit)?,
            entries,
        })
    }
}

pub(super) struct BoundedText(pub(super) Vec<u8>);
impl Write for BoundedText {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > COPY_BYTES.saturating_sub(self.0.len()) {
            return Err(io::Error::other("filtered clipboard limit"));
        }
        let required = self.0.len() + bytes.len();
        if required > self.0.capacity() {
            let capacity = required
                .max(self.0.capacity().saturating_mul(2))
                .min(COPY_BYTES);
            self.0.reserve_exact(capacity - self.0.len());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_output_limit_rejects_overflow_without_partial_writes() {
        let mut text = BoundedText(vec![b'x'; COPY_BYTES - 2]);
        assert!(text.write_all(b"abc").is_err());
        assert_eq!(text.0.len(), COPY_BYTES - 2);
        text.write_all(b"ab").unwrap();
        assert_eq!(text.0.len(), COPY_BYTES);
        assert!(text.write_all(b"c").is_err());
        assert_eq!(text.0.len(), COPY_BYTES);
        assert!(text.0.capacity() <= COPY_BYTES);
    }
}
