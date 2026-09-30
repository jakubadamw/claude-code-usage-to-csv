# claude-code-usage-to-csv

A CLI tool that exports Claude Code's local usage statistics to hourly CSV files. Inspired by [ccusage](https://github.com/ryoppippi/ccusage) but focused purely on CSV export — no visual output, no aggregation. Use your preferred tools for visualisation and analysis on top of the generated CSV data.

## Features

- Reads Claude Code's local JSONL usage logs from `~/.config/claude/projects/` and `~/.claude/projects/`.
- Writes one CSV file per hour (named `YYYY-MM-DDTHH.csv`) with one row per API interaction step — the most granular level available.
- **Merge-aware**: by default the latest existing file is merged with the data points found in the local database: new ones are added and ones already present are updated. Older files are left untouched. Pass `--merge-all` to merge into every existing file.
- Fetches current model pricing from the [LiteLLM pricing database](https://github.com/BerriAI/litellm) to compute costs. Uses Claude Code's pre-calculated `costUSD` when available (only written by older Claude Code versions).
- Prices 1-hour prompt cache writes separately from 5-minute ones.
- Supports tiered pricing (200k-token threshold for Claude models with 1M context windows).
- Deduplicates entries by `(message_id, request_id)` when loading from JSONL, keeping the final token counts of responses logged over several lines, and by `(timestamp, session_id)` when merging with existing CSV files.
- Attributes subagent usage to the session that started the subagent.
- Respects the `CLAUDE_CONFIG_DIR` environment variable for custom data directory locations.

## Installation

```sh
cargo install --path .
```

## Usage

```sh
claude-code-usage-to-csv <OUTPUT_DIR>
```

For example:

```sh
claude-code-usage-to-csv ./usage-data
```

This will create files like `./usage-data/2025-06-15T09.csv`, `./usage-data/2025-06-15T14.csv`, etc.

Re-running the command will:
1. **Create** new files for hours that have no CSV yet.
2. **Merge** data points into the latest existing file (entries already present are updated, for instance if they were exported while Claude Code was still logging them) or backfill any older files if `--merge-all` is passed.
3. **Leave** all other existing files untouched.

I personally run this as a cron job and use a Git repository as the output directory.

### Merging all files

To merge new data points into *every* existing file (not just the latest):

```sh
claude-code-usage-to-csv --merge-all ./usage-data
```

This is useful after a one-off re-import or when backfilling data.

## CSV schema

Each CSV file contains the following columns:

| Column | Description |
|---|---|
| `timestamp` | ISO 8601 timestamp of the API interaction |
| `session_id` | Claude Code session identifier (for subagents, the session that started them) |
| `cwd` | Working directory of the session (from the JSONL data) |
| `model` | Model used (e.g. `claude-sonnet-4-20250514`) |
| `version` | Claude Code version |
| `input_tokens` | Number of input tokens |
| `output_tokens` | Number of output tokens |
| `cache_creation_input_tokens` | Tokens written to the prompt cache, regardless of the cache lifetime |
| `cache_read_input_tokens` | Tokens read from the prompt cache |
| `cost_usd` | Cost in USD |
| `cache_creation_1h_input_tokens` | The subset of `cache_creation_input_tokens` written with a 1-hour lifetime |
| `agent_id` | Identifier of the subagent that made the API call, empty for the main agent |

The last two columns were added later, so files written by older versions of this tool lack them. Such files gain them once new data is merged into them.

## Pricing notes

Cost is determined as follows:

1. If Claude Code recorded a `costUSD` value in the JSONL entry, that value is used directly. This is the most accurate since it reflects the pricing at the time the API call was made.
2. Otherwise, the cost is calculated from token counts using the current LiteLLM pricing database. This may not perfectly reflect historical pricing if Anthropic has changed their rates since the API call was made. Cache writes with a 1-hour lifetime are priced at LiteLLM's `cache_creation_input_token_cost_above_1hr`, or at twice the input price if it is not listed.

## Acknowledgements

Based on the data model and approach of [ccusage](https://github.com/ryoppippi/ccusage) by [@ryoppippi](https://github.com/ryoppippi).
