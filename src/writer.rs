use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use chrono::{DateTime, Utc};
use itertools::Itertools as _;
use serde::{Deserialize, Serialize};

use crate::loader::UsageEntry;

/// Prefix of the subagent file names, which older versions of this tool used
/// as the session ID of subagent entries.
const LEGACY_AGENT_SESSION_ID_PREFIX: &str = "agent-";

/// A single CSV row representing one API interaction step.
///
/// Columns added after the initial release are appended at the end and default
/// to empty values when reading CSV files written by older versions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CsvRecord {
    timestamp: String,
    session_id: String,
    cwd: String,
    model: String,
    version: String,
    input_tokens: u64,
    output_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    cost_usd: f64,
    #[serde(default)]
    cache_creation_1h_input_tokens: u64,
    #[serde(default)]
    agent_id: String,
}

impl CsvRecord {
    /// The key identifying a row when merging with an existing CSV file.
    fn merge_key(&self) -> (&str, &str) {
        (self.timestamp.as_str(), self.session_id.as_str())
    }

    /// The `(timestamp, agent_id)` key of a subagent row.
    fn agent_key(&self) -> Option<(&str, &str)> {
        (!self.agent_id.is_empty()).then_some((self.timestamp.as_str(), self.agent_id.as_str()))
    }

    /// The `(timestamp, agent_id)` key of a subagent row written by an older
    /// version of this tool, which used the subagent's file name as the session ID.
    fn legacy_agent_key(&self) -> Option<(&str, &str)> {
        self.session_id
            .strip_prefix(LEGACY_AGENT_SESSION_ID_PREFIX)
            .map(|agent_id| (self.timestamp.as_str(), agent_id))
    }
}

impl From<&UsageEntry> for CsvRecord {
    fn from(entry: &UsageEntry) -> Self {
        Self {
            timestamp: entry.timestamp.to_rfc3339(),
            session_id: entry.session_id.clone(),
            cwd: entry.cwd.clone(),
            model: entry.model.clone(),
            version: entry.version.clone(),
            input_tokens: entry.usage.input_tokens,
            output_tokens: entry.usage.output_tokens,
            cache_creation_input_tokens: entry.usage.cache_creation_input_tokens,
            cache_read_input_tokens: entry.usage.cache_read_input_tokens,
            cost_usd: entry.cost_usd.unwrap_or(0.0),
            cache_creation_1h_input_tokens: entry.usage.cache_creation_1h_input_tokens,
            agent_id: entry.agent_id.clone(),
        }
    }
}

/// Format a timestamp as an hour-slot key: `YYYY-MM-DDTHH`.
fn hour_slot(timestamp: &DateTime<Utc>) -> String {
    timestamp.format("%Y-%m-%dT%H").to_string()
}

/// Index of existing CSV files in the output directory, keyed by hour slot.
pub struct ExistingFiles {
    /// Map from hour-slot key (`YYYY-MM-DDTHH`) to file path, sorted chronologically.
    files: BTreeMap<String, PathBuf>,
}

impl ExistingFiles {
    /// Hour slots that must NOT be touched (frozen).
    ///
    /// When `merge_all` is true nothing is frozen. Otherwise every file except
    /// the chronologically latest one is frozen.
    pub fn frozen_slots(&self, merge_all: bool) -> HashSet<&str> {
        if merge_all || self.files.is_empty() {
            return HashSet::new();
        }

        let latest = self.files.keys().next_back().unwrap();
        self.files
            .keys()
            .filter(|key| *key != latest)
            .map(String::as_str)
            .collect()
    }

    pub fn path_for_slot(&self, slot: &str) -> Option<&Path> {
        self.files.get(slot).map(PathBuf::as_path)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }
}

/// Scan the output directory for existing hourly CSV files (`YYYY-MM-DDTHH.csv`).
pub fn find_existing_files(output_dir: &Path) -> anyhow::Result<ExistingFiles> {
    let mut files = BTreeMap::new();

    if !output_dir.exists() {
        return Ok(ExistingFiles { files });
    }

    let pattern = output_dir.join("*.csv").to_string_lossy().into_owned();
    for entry in glob::glob(&pattern).context("Invalid glob for existing CSV files")? {
        let path = entry?;
        if let Some(stem) = path.file_stem() {
            let stem_str = stem.to_string_lossy();
            // Validate format: exactly `YYYY-MM-DDTHH` (13 chars, T at index 10).
            if stem_str.len() == 13
                && stem_str.as_bytes()[10] == b'T'
                && chrono::NaiveDate::parse_from_str(&stem_str[..10], "%Y-%m-%d").is_ok()
                && stem_str[11..13].parse::<u32>().is_ok_and(|hour| hour < 24)
            {
                files.insert(stem_str.into_owned(), path);
            }
        }
    }

    Ok(ExistingFiles { files })
}

/// Read existing CSV records from a file.
fn read_existing_records(path: &Path) -> anyhow::Result<Vec<CsvRecord>> {
    let mut reader = csv::Reader::from_path(path)
        .with_context(|| format!("Failed to open CSV file: {}", path.display()))?;

    reader
        .deserialize()
        .map(|result| {
            result.with_context(|| format!("Failed to parse CSV record in {}", path.display()))
        })
        .collect()
}

/// Merge freshly loaded records into the records of an existing CSV file.
///
/// Fresh records replace existing ones with the same `(timestamp, session_id)`
/// key, as a row may have been written while its API response was still being
/// logged. Subagent rows written by older versions of this tool under their
/// legacy session ID are replaced as well. Existing rows with no fresh
/// counterpart are kept, since their JSONL data may have been cleaned up since.
fn merge_records(existing: Vec<CsvRecord>, fresh: Vec<CsvRecord>) -> Vec<CsvRecord> {
    let fresh_keys: HashSet<(&str, &str)> = fresh.iter().map(CsvRecord::merge_key).collect();
    let fresh_agent_keys: HashSet<(&str, &str)> =
        fresh.iter().filter_map(CsvRecord::agent_key).collect();

    let kept: Vec<CsvRecord> = existing
        .into_iter()
        .filter(|record| {
            !fresh_keys.contains(&record.merge_key())
                && !record
                    .legacy_agent_key()
                    .is_some_and(|key| fresh_agent_keys.contains(&key))
        })
        .collect();

    kept.into_iter()
        .chain(fresh)
        .sorted_by(compare_records)
        .collect()
}

/// Order records chronologically, breaking ties by session ID.
fn compare_records(left: &CsvRecord, right: &CsvRecord) -> std::cmp::Ordering {
    left.merge_key().cmp(&right.merge_key())
}

/// Write usage entries to hourly CSV files in the output directory.
///
/// - **Frozen slots** (existing files not eligible for merging): new entries
///   for these hours are dropped.
/// - **Mergeable slots** (existing files eligible for merging): the file is
///   read, entries already present are updated, new entries are appended, and
///   the file is rewritten sorted by timestamp if anything changed.
/// - **New slots** (no existing file): a new file is created.
///
/// Returns `(files_created, files_merged)`.
pub fn write_csv_files(
    output_dir: &Path,
    entries: &[UsageEntry],
    existing: &ExistingFiles,
    merge_all: bool,
) -> anyhow::Result<(usize, usize)> {
    fs::create_dir_all(output_dir).context("Failed to create output directory")?;

    let frozen = existing.frozen_slots(merge_all);

    let grouped = entries
        .iter()
        .into_group_map_by(|entry| hour_slot(&entry.timestamp));

    let mut files_created = 0;
    let mut files_merged = 0;

    for (slot, slot_entries) in grouped.iter().sorted_by_key(|(slot, _)| *slot) {
        if frozen.contains(slot.as_str()) {
            continue;
        }

        let file_path = output_dir.join(format!("{slot}.csv"));

        let all_records = if let Some(existing_path) = existing.path_for_slot(slot) {
            // Merge with existing file.
            let existing_records = read_existing_records(existing_path)?;
            let fresh_records = slot_entries
                .iter()
                .map(|entry| CsvRecord::from(*entry))
                .collect();

            let merged = merge_records(existing_records.clone(), fresh_records);
            let unchanged = existing_records
                .into_iter()
                .sorted_by(compare_records)
                .eq(merged.iter().cloned());
            if unchanged {
                continue;
            }

            files_merged += 1;
            merged
        } else {
            // Brand-new file.
            files_created += 1;
            slot_entries
                .iter()
                .map(|entry| CsvRecord::from(*entry))
                .collect()
        };

        write_records(&file_path, &all_records)?;
    }

    Ok((files_created, files_merged))
}

/// Write a sorted list of records to a CSV file (overwrites).
fn write_records(path: &Path, records: &[CsvRecord]) -> anyhow::Result<()> {
    let sorted: Vec<&CsvRecord> = records
        .iter()
        .sorted_by(|left, right| compare_records(left, right))
        .collect();

    let mut csv_writer = csv::Writer::from_path(path)
        .with_context(|| format!("Failed to create CSV file: {}", path.display()))?;

    for record in sorted {
        csv_writer
            .serialize(record)
            .with_context(|| format!("Failed to write record to {}", path.display()))?;
    }

    csv_writer
        .flush()
        .with_context(|| format!("Failed to flush CSV file: {}", path.display()))?;

    Ok(())
}
