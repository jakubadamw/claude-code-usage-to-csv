mod config;
mod loader;
mod pricing;
mod writer;

use std::path::PathBuf;

use anyhow::Context as _;
use clap::Parser;

/// Export Claude Code usage statistics to hourly CSV files.
///
/// Reads Claude Code's local JSONL usage data, fetches current model pricing
/// from LiteLLM, and writes one CSV file per hour (named `YYYY-MM-DDTHH.csv`).
///
/// By default only the chronologically latest existing file is eligible for
/// merging in new data points; all older files are left untouched. Pass
/// `--merge-all` to merge into every existing file.
#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Directory to write CSV files to.
    #[arg(value_name = "OUTPUT_DIR")]
    output_dir: PathBuf,

    /// Merge new data points into all existing files, not just the latest one.
    #[arg(long)]
    merge_all: bool,
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    // 1. Discover Claude data directories.
    let data_dirs = config::find_claude_data_dirs()?;
    eprintln!(
        "Found {} Claude data director{}.",
        data_dirs.len(),
        if data_dirs.len() == 1 { "y" } else { "ies" }
    );

    // 2. Discover JSONL files.
    let files = loader::discover_jsonl_files(&data_dirs)?;
    if files.is_empty() {
        eprintln!("No JSONL usage files found.");
        return Ok(());
    }
    eprintln!("Discovered {} JSONL file(s).", files.len());

    // 3. Scan existing CSV files in the output directory.
    let existing = writer::find_existing_files(&args.output_dir)
        .context("Failed to scan existing CSV files")?;
    if !existing.is_empty() {
        eprintln!(
            "Found {} existing hourly CSV file(s).",
            existing.len()
        );
    }

    // 4. Parse all entries from JSONL files.
    let mut entries = loader::load_entries(&files)?;
    eprintln!("Loaded {} usage entries.", entries.len());

    if entries.is_empty() {
        eprintln!("No usage entries found.");
        return Ok(());
    }

    // 5. Drop entries that fall in frozen (non-mergeable) hour slots early
    //    so we can skip the pricing fetch when there is nothing to write.
    let frozen = existing.frozen_slots(args.merge_all);
    if !frozen.is_empty() {
        let before = entries.len();
        entries.retain(|entry| {
            let slot = entry.timestamp.format("%Y-%m-%dT%H").to_string();
            !frozen.contains(slot.as_str())
        });
        let skipped = before - entries.len();
        if skipped > 0 {
            eprintln!("Skipped {skipped} entries in frozen hour slots.");
        }
    }

    if entries.is_empty() {
        eprintln!("No new entries to write.");
        return Ok(());
    }

    // 6. Fetch pricing data and resolve costs.
    eprintln!("Fetching model pricing from LiteLLM…");
    let pricing_db = pricing::fetch_pricing().context("Failed to fetch pricing data")?;
    eprintln!("Loaded pricing for {} models.", pricing_db.len());

    pricing::resolve_costs(&mut entries, &pricing_db);

    // 7. Write CSV files.
    let (created, merged) =
        writer::write_csv_files(&args.output_dir, &entries, &existing, args.merge_all)?;
    eprintln!(
        "Done: {created} file(s) created, {merged} file(s) merged in {}.",
        args.output_dir.display()
    );

    Ok(())
}
