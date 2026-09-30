use std::collections::HashSet;
use std::collections::hash_map::{Entry, HashMap};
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
struct RawCacheCreation {
    ephemeral_1h_input_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct RawUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    /// Breakdown of `cache_creation_input_tokens` by cache lifetime.
    cache_creation: Option<RawCacheCreation>,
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
    session_id: Option<String>,
    /// Set on entries written by subagents, which live in their own files.
    agent_id: Option<String>,
}

// -- Public output type ----------------------------------------------------

/// Token counts of a single API interaction step.
#[derive(Debug, Clone, Copy)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// All tokens written to the prompt cache, regardless of the cache lifetime.
    pub cache_creation_input_tokens: u64,
    /// The subset of `cache_creation_input_tokens` written with a 1-hour lifetime.
    pub cache_creation_1h_input_tokens: u64,
    pub cache_read_input_tokens: u64,
}

/// A single parsed usage entry representing one API interaction step.
#[derive(Debug, Clone)]
pub struct UsageEntry {
    pub timestamp: DateTime<Utc>,
    pub session_id: String,
    /// The subagent that made the API call, or empty for the main agent.
    pub agent_id: String,
    pub cwd: String,
    pub model: String,
    pub version: String,
    pub usage: TokenUsage,
    /// Pre-calculated cost from Claude Code, if available.
    pub cost_usd: Option<f64>,
}

impl UsageEntry {
    /// Take over the token counts of a later line logged for the same API response.
    ///
    /// Claude Code writes one line per content block of a response. Some versions
    /// write the early lines while the response is still streaming, so only the
    /// last line carries the final output token count. The counts only ever grow,
    /// so the line with the most output tokens is the complete one. The rest of the
    /// entry, including its timestamp, stays that of the first line so that the
    /// entry keeps a stable identity when merging with existing CSV files.
    fn absorb_later_line(&mut self, later: &Self) {
        if later.usage.output_tokens > self.usage.output_tokens {
            self.usage = later.usage;
            self.cost_usd = later.cost_usd.or(self.cost_usd);
        }
    }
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
        for entry in
            glob::glob(pattern).with_context(|| format!("Invalid glob pattern: {pattern}"))?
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
///
/// Only used as a fallback for entries without a `sessionId` field, as subagent
/// files are named after the agent rather than the session.
fn extract_session_id(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".to_string())
}

// -- Parsing ---------------------------------------------------------------

/// Parse a single JSONL line into a `UsageEntry`, if valid.
fn parse_line(line: &str, fallback_session_id: &str) -> Option<(UsageEntry, String)> {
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
        session_id: raw
            .session_id
            .unwrap_or_else(|| fallback_session_id.to_string()),
        agent_id: raw.agent_id.unwrap_or_default(),
        cwd: raw.cwd.unwrap_or_default(),
        model,
        version: raw.version.unwrap_or_default(),
        usage: TokenUsage {
            input_tokens: usage.input_tokens.unwrap_or(0),
            output_tokens: usage.output_tokens.unwrap_or(0),
            cache_creation_input_tokens: usage.cache_creation_input_tokens.unwrap_or(0),
            cache_creation_1h_input_tokens: usage
                .cache_creation
                .and_then(|cache_creation| cache_creation.ephemeral_1h_input_tokens)
                .unwrap_or(0),
            cache_read_input_tokens: usage.cache_read_input_tokens.unwrap_or(0),
        },
        cost_usd: raw.cost_usd,
    };

    Some((entry, dedup_key))
}

/// Load and parse all usage entries from the discovered JSONL files.
///
/// Deduplicates entries by (message_id, request_id), keeping the final token
/// counts of each API response, and shows a progress bar.
pub fn load_entries(files: &[PathBuf]) -> anyhow::Result<Vec<UsageEntry>> {
    let progress = ProgressBar::new(files.len() as u64);
    progress.set_style(
        ProgressStyle::default_bar()
            .template("{msg} [{bar:40.cyan/blue}] {pos}/{len} files")?
            .progress_chars("=> "),
    );
    progress.set_message("Parsing JSONL files");

    let mut entries: Vec<UsageEntry> = Vec::new();
    let mut entry_index_by_key: HashMap<String, usize> = HashMap::new();

    for file_path in files {
        let fallback_session_id = extract_session_id(file_path);

        let file = match File::open(file_path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!("Warning: could not open {}: {error}", file_path.display());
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

            let Some((entry, dedup_key)) = parse_line(line, &fallback_session_id) else {
                continue;
            };

            match entry_index_by_key.entry(dedup_key) {
                Entry::Occupied(occupied) => entries[*occupied.get()].absorb_later_line(&entry),
                Entry::Vacant(vacant) => {
                    vacant.insert(entries.len());
                    entries.push(entry);
                }
            }
        }

        progress.inc(1);
    }

    progress.finish_with_message("Parsed JSONL files");

    // Sort by timestamp ascending.
    entries.sort_by_key(|entry| entry.timestamp);

    Ok(entries)
}
