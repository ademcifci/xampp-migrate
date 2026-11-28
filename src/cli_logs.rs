use chrono::{DateTime, Duration, Utc};
use clap::Subcommand;
use serde::{
    ser::{SerializeSeq, SerializeStruct},
    Serialize, Serializer,
};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};
use xampp_toolbox::log_viewer::{
    files::{AuthorizedFile, Roots},
    records::Severity,
    snapshot::{LevelFilter, Query, Selection, Snapshot, TimeFilter},
    sources::{self, SourceId, Status},
};

#[derive(Subcommand)]
pub enum Commands {
    /// List configured sources, paths and unresolved settings (no log contents)
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show a bounded snapshot. Use a source ID from list, php, or all
    Show {
        #[arg(value_parser = parse_selection)]
        source: Selection,
        #[arg(long, default_value = "all", value_parser = parse_level)]
        level: LevelFilter,
        /// Positive duration (15m, 24h, 7d), RFC3339, or unknown
        #[arg(long)]
        since: Option<String>,
        /// Case-insensitive literal search of redacted text
        #[arg(long, default_value = "")]
        grep: String,
        /// Approve an exact discovered canonical external file for this command
        #[arg(long)]
        allow_external: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

fn parse_selection(value: &str) -> Result<Selection, String> {
    if value == "all" {
        return Ok(Selection::All);
    }
    if value == "php" {
        return Ok(Selection::Source(SourceId::PhpError));
    }
    SourceId::ALL
        .into_iter()
        .find(|id| id.as_str() == value)
        .map(Selection::Source)
        .ok_or_else(|| "Unknown log source; use logs list for the supported IDs".into())
}

fn parse_level(value: &str) -> Result<LevelFilter, String> {
    Ok(match value {
        "all" => LevelFilter::All,
        "problems" => LevelFilter::Problems,
        "error" => LevelFilter::Level(Severity::Error),
        "warning" => LevelFilter::Level(Severity::Warning),
        "notice" => LevelFilter::Level(Severity::Notice),
        "info" => LevelFilter::Level(Severity::Info),
        "unknown" => LevelFilter::Level(Severity::Unknown),
        _ => return Err("Use all, problems, error, warning, notice, info or unknown".into()),
    })
}

fn parse_since(value: Option<&str>, at: DateTime<Utc>) -> anyhow::Result<TimeFilter> {
    let Some(value) = value else {
        return Ok(TimeFilter::All);
    };
    if value == "unknown" {
        return Ok(TimeFilter::Unknown);
    }
    if let Ok(time) = DateTime::parse_from_rfc3339(value) {
        return Ok(TimeFilter::Since(time.with_timezone(&Utc)));
    }
    let duration = (|| {
        let (number, unit) = value.split_at_checked(value.len().checked_sub(1)?)?;
        let multiplier = match unit {
            "s" => 1,
            "m" => 60,
            "h" => 3600,
            "d" => 86400,
            _ => return None,
        };
        let number: i64 = number.parse().ok()?;
        if number <= 0 {
            return None;
        }
        Duration::try_seconds(number.checked_mul(multiplier)?)
    })();
    let lower = duration
        .and_then(|duration| at.checked_sub_signed(duration))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Invalid --since; use a positive duration (15m, 24h, 7d), RFC3339 or unknown"
            )
        })?;
    Ok(TimeFilter::Since(lower))
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.components().count() == b.components().count()
        && a.components().zip(b.components()).all(|(a, b)| {
            a.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
        })
}

pub fn run(root: Option<&Path>, work: &Path, command: Commands) -> anyhow::Result<()> {
    let root = xampp_toolbox::mariadb_update::resolve_root(root)?;
    let roots = Roots::new(&root, work)?;
    let catalog = sources::discover(&roots);
    match command {
        Commands::List { json } => {
            if json {
                #[derive(Serialize)]
                struct List<'a> {
                    configured_paths_only: bool,
                    sources: &'a [sources::Source],
                }
                serde_json::to_writer(
                    io::stdout().lock(),
                    &List {
                        configured_paths_only: true,
                        sources: &catalog,
                    },
                )?;
                println!();
            } else {
                println!("Configured log sources (service/runtime overrides are not verified):");
                for source in &catalog {
                    println!(
                        "{}: {:?}{}",
                        source.id.as_str(),
                        source.status,
                        if source.included_by_default {
                            ""
                        } else {
                            " (opt-in)"
                        }
                    );
                    for file in &source.files {
                        println!("  {:?}: {}", file.status, file.path_label);
                    }
                    for note in &source.notes {
                        println!("  {note}");
                    }
                }
            }
        }
        Commands::Show {
            source,
            level,
            since,
            grep,
            allow_external,
            json,
        } => {
            let _ = parse_since(since.as_deref(), Utc::now())?;
            anyhow::ensure!(grep.len() <= 4096, "Search text exceeds 4096 bytes");
            let mut approvals = Vec::new();
            for path in allow_external {
                let candidate = catalog.iter().flat_map(|source| &source.files).filter_map(|file| file.candidate.as_ref()).find(|candidate| same_path(&path, candidate.path())).ok_or_else(|| anyhow::anyhow!("--allow-external must match an exact canonical file discovered by logs list"))?;
                approvals.push(AuthorizedFile::approve_external(candidate));
            }
            let snapshot = Snapshot::capture(&roots, &catalog, source, &approvals);
            let mut query = Query::new(snapshot.revision());
            query.level = level;
            query.time = parse_since(since.as_deref(), snapshot.query_time())?;
            query.text = grep;
            let readable = snapshot.coverage().scanned_files > 0;
            let disabled = snapshot
                .coverage()
                .sources
                .iter()
                .filter(|source| source.selected)
                .all(|source| source.status == Status::Disabled);
            if json {
                serde_json::to_writer(
                    io::stdout().lock(),
                    &Output {
                        snapshot: &snapshot,
                        roots: &roots,
                        query: &query,
                    },
                )?;
                println!();
            } else {
                println!(
                    "Scanned logs (configured destinations; runtime overrides are not verified):"
                );
                let mut first = true;
                loop {
                    let page = snapshot.query(&roots, &query)?;
                    if first {
                        println!(
                            "{} matching retained records; {} files, {} bytes scanned",
                            page.matching_entries,
                            page.coverage.scanned_files,
                            page.coverage.input_bytes
                        );
                        first = false;
                    }
                    for entry in &page.entries {
                        let time = entry.utc.map(|time| time.to_rfc3339()).unwrap_or_else(|| {
                            entry
                                .time_text
                                .as_ref()
                                .map(|text| format!("{text} (timezone unresolved)"))
                                .unwrap_or_else(|| "unknown time".into())
                        });
                        println!(
                            "{time} [{:?}] {}: {}",
                            entry.severity,
                            entry.source.as_str(),
                            entry.message
                        );
                    }
                    if let Some(offset) = page.next_offset {
                        query.offset = offset;
                    } else {
                        break;
                    }
                }
                for source in snapshot.coverage().sources.iter().filter(|source| {
                    source.selected && (source.partial || source.status != Status::Available)
                }) {
                    println!(
                        "{}: {:?} (partial or unavailable)",
                        source.source.as_str(),
                        source.status
                    );
                }
                for limit in &snapshot.coverage().limits {
                    println!("Limit reached: {limit:?}");
                }
            }
            anyhow::ensure!(readable || disabled, "The requested log source has no readable files; run logs list for status and paths");
        }
    }
    io::stdout().flush()?;
    Ok(())
}

struct Output<'a> {
    snapshot: &'a Snapshot,
    roots: &'a Roots,
    query: &'a Query,
}
impl Serialize for Output<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut page = self
            .snapshot
            .query(self.roots, self.query)
            .map_err(serde::ser::Error::custom)?;
        // Entries are streamed page by page, with one copy of shared metadata.
        page.entries.clear();
        let mut object = serializer.serialize_struct("LogSnapshot", 9)?;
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
struct Entries<'a, 'b>(&'a Output<'b>);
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
            if let Some(offset) = page.next_offset {
                query.offset = offset;
            } else {
                break;
            }
        }
        sequence.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_sources_levels_and_time_windows() {
        assert!(parse_selection("unknown-source").is_err());
        assert!(matches!(
            parse_selection("php").unwrap(),
            Selection::Source(SourceId::PhpError)
        ));
        assert!(parse_level("ERROR inside message").is_err());
        let at = DateTime::parse_from_rfc3339("2026-11-28T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert!(
            matches!(parse_since(Some("24h"), at).unwrap(), TimeFilter::Since(time) if time == at - Duration::hours(24))
        );
        assert!(
            matches!(parse_since(Some("2026-11-28T12:00:00+11:00"), at).unwrap(), TimeFilter::Since(time) if time.to_rfc3339() == "2026-11-28T01:00:00+00:00")
        );
        for invalid in [
            "",
            "0h",
            "-1d",
            "1.5h",
            "yesterday",
            "9999999999999999999d",
            "é",
        ] {
            assert!(parse_since(Some(invalid), at).is_err(), "{invalid}");
        }
    }
}
