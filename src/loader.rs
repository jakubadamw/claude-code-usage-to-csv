use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use chrono::{DateTime, Utc};
use indicatif::{ProgressBar, ProgressStyle};
use serde::Deserialize;

use crate::config;

// -- Raw JSONL schema types ------------------------------------------------

#[derive(Debug, Deserialize)]
struct RawUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct RawMessage {
    usage: Option<RawUsage>,
    model: Option<String>,
    id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawJsonlEntry {
    timestamp: Option<String>,
    version: Option<String>,
    message: Option<RawMessage>,
    #[serde(rename = "costUSD")]
    cost_usd: Option<f64>,
    request_id: Option<String>,
    cwd: Option<String>,
}

// -- Public output type ----------------------------------------------------

/// A single parsed usage entry representing one API interaction step.
#[derive(Debug, Clone)]
pub struct UsageEntry {
    pub timestamp: DateTime<Utc>,
    pub session_id: String,
    pub cwd: String,
    pub model: String,
    pub version: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    /// Pre-calculated cost from Claude Code, if available.
    pub cost_usd: Option<f64>,
}

// -- File discovery --------------------------------------------------------

/// Discover all `.jsonl` files under the given Claude data directories.
pub fn discover_jsonl_files(data_dirs: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
    let patterns: Vec<String> = data_dirs
        .iter()
        .map(|dir| {
            config::projects_dir(dir)
                .join("**/*.jsonl")
                .to_string_lossy()
                .into_owned()
        })
        .collect();

    let mut files: Vec<PathBuf> = Vec::new();
    for pattern in &patterns {
        for entry in glob::glob(pattern)
            .with_context(|| format!("Invalid glob pattern: {pattern}"))?
        {
            let path = entry.with_context(|| format!("Error reading glob entry for {pattern}"))?;
            if path.is_file() {
                files.push(path);
            }
        }
    }

    // Deduplicate by canonical path.
    let mut seen = HashSet::new();
    files.retain(|path| {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        seen.insert(canonical)
    });

    Ok(files)
}

/// Extract the session ID from a JSONL filename (the stem without extension).
fn extract_session_id(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".to_string())
}

// -- Parsing ---------------------------------------------------------------

/// Parse a single JSONL line into a `UsageEntry`, if valid.
fn parse_line(line: &str, session_id: &str) -> Option<(UsageEntry, String)> {
    let raw: RawJsonlEntry = serde_json::from_str(line).ok()?;

    let timestamp_str = raw.timestamp.as_deref()?;
    let timestamp: DateTime<Utc> = timestamp_str.parse().ok()?;

    let message = raw.message?;
    let usage = message.usage?;

    // Must have at least input_tokens or output_tokens to be a valid usage entry.
    if usage.input_tokens.is_none() && usage.output_tokens.is_none() {
        return None;
    }

    let model = message.model.unwrap_or_default();
    let message_id = message.id.unwrap_or_default();
    let request_id = raw.request_id.unwrap_or_default();

    // Build deduplication key from message ID and request ID.
    let dedup_key = format!("{message_id}:{request_id}");

    let entry = UsageEntry {
        timestamp,
        session_id: session_id.to_string(),
        cwd: raw.cwd.unwrap_or_default(),
        model,
        version: raw.version.unwrap_or_default(),
        input_tokens: usage.input_tokens.unwrap_or(0),
        output_tokens: usage.output_tokens.unwrap_or(0),
        cache_creation_input_tokens: usage.cache_creation_input_tokens.unwrap_or(0),
        cache_read_input_tokens: usage.cache_read_input_tokens.unwrap_or(0),
        cost_usd: raw.cost_usd,
    };

    Some((entry, dedup_key))
}

/// Load and parse all usage entries from the discovered JSONL files.
///
/// Deduplicates entries by (message_id, request_id) and shows a progress bar.
pub fn load_entries(files: &[PathBuf]) -> anyhow::Result<Vec<UsageEntry>> {
    let progress = ProgressBar::new(files.len() as u64);
    progress.set_style(
        ProgressStyle::default_bar()
            .template("{msg} [{bar:40.cyan/blue}] {pos}/{len} files")?
            .progress_chars("=> "),
    );
    progress.set_message("Parsing JSONL files");

    let mut entries = Vec::new();
    let mut seen_hashes = HashSet::new();

    for file_path in files {
        let session_id = extract_session_id(file_path);

        let file = match File::open(file_path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!(
                    "Warning: could not open {}: {error}",
                    file_path.display()
                );
                progress.inc(1);
                continue;
            }
        };

        let reader = BufReader::new(file);
        for line in reader.lines() {
            let line = match line {
                Ok(line) => line,
                Err(_) => continue,
            };

            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            if let Some((entry, dedup_key)) = parse_line(line, &session_id)
                && seen_hashes.insert(dedup_key)
            {
                entries.push(entry);
            }
        }

        progress.inc(1);
    }

    progress.finish_with_message("Parsed JSONL files");

    // Sort by timestamp ascending.
    entries.sort_by_key(|entry| entry.timestamp);

    Ok(entries)
}
