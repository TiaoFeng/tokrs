# tokrs

**English** | [简体中文](README.md)

[![Latest Release](https://img.shields.io/github/v/release/TiaoFeng/tokrs)](https://github.com/TiaoFeng/tokrs/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/language-Rust-orange.svg)](https://www.rust-lang.org/)

A local token usage statistics CLI written in Rust. It reads log and database files left on the local machine by Claude Code, Codex, OpenCode V2 (V1), Gemini CLI, Grok Build, Pi, Kimi Code, Deepseek Harness, and VS Code Copilot Chat to track token consumption and costs by app, model, and date. It has no daemon processes, makes no network requests, and accesses data sources in read-only mode.

> This tool only scans logs and databases at runtime; it does not save logs or persist records. Therefore, the statistics represent only the total number of tokens currently in the local logs and databases. The results may be lower than those from cc-switch due to the deletion of some conversations.

## Features

- Supports 9 agents: Claude / Codex / OpenCode / Gemini / Grok / Pi / Kimi / Deepseek Harness / Copilot
- Grouped statistics by three dimensions: app, model, and date
- Supports filtering by start and end dates (`--since` / `--until`)
- Cost estimation priority:
  - Pricing table override > Upstream self-reported costs > Pricing table estimates > Unpriced (counted as a warning, not as 0)
- The `pricing.json` pricing table supports time-based pricing per model, long-context surcharges, and peak-hour surcharges
- During statistics generation, automatically adds an empty template for missing models in the pricing table without overwriting existing entries
- Supports multithreading: use `--threads N` to specify the number of parallel threads per app (default = min(number of CPU cores, 16, number of files); `--threads 1` runs in series)
- Token numbers in the table are folded to K/M/B/T by default (two decimal places); `--raw` restores thousands separators. `--json` always outputs raw integers
- Supports `--json` format output
- Optional WebDAV multi-device sync: the server only stores ciphertext, and `--merged` shows local and merged totals together

## Installation

Download the latest precompiled version:
[![Latest Release](https://img.shields.io/github/v/release/TiaoFeng/tokrs)](https://github.com/TiaoFeng/tokrs/releases/latest)

Or build from source (see the “Building from Source” section below).

## Quick Start (Example)

```
$ tokrs

--------------------------------------------------------------------------------------------------
 Key        Requests   Input      Output     Cache Read   Cache Write   Total        Cost
==================================================================================================
 Today      128        18.43K     96.51K     1.20M        88.00K        1.41M         $4.21
--------------------------------------------------------------------------------------------------
 claude     3,412      1.20M      2.89M      88.31M       6.50M         98.91M        $156.20
--------------------------------------------------------------------------------------------------
 codex      1,208      601.22K    1.10M      40.12M       0             41.82M        $61.03
--------------------------------------------------------------------------------------------------
 opencode   875        320.11K    441.03K    12.09M       1.02M         13.87M        $21.55
--------------------------------------------------------------------------------------------------
 gemini     642        220.48K    310.22K    18.20M       0             18.73M        $12.77*
--------------------------------------------------------------------------------------------------
 Total      6,137      2.35M      4.84M      159.93M      7.61M         174.73M       $251.55*
--------------------------------------------------------------------------------------------------
  * 64 request(s) unpriced, cost not counted

$ tokrs --by model --app claude --since 2026-09-01

-------------------------------------------------------------------------------------------------------------
 Key                          Requests   Input      Output     Cache Read   Cache Write   Total      Cost
=============================================================================================================
 Today                        128        18.43K     96.51K     1.20M        88.00K        1.41M      $4.21
-------------------------------------------------------------------------------------------------------------
 claude/claude-sonnet-4-5     96         18.22K     88.43K     1.20M        88.00K        1.40M      $4.19
-------------------------------------------------------------------------------------------------------------
 claude/claude-opus-4-6       32         212        7.94K      0            0             8.15K      $0.13
-------------------------------------------------------------------------------------------------------------
 Total                        128        18.43K     96.51K     1.20M        88.00K        1.41M      $4.21
-------------------------------------------------------------------------------------------------------------
$ tokrs --by day

------------------------------------------------------------------------------------------------------
 Key          Requests   Input      Output     Cache Read   Cache Write   Total        Cost
======================================================================================================
 Today        128        18.43K     96.51K     1.20M        88.00K        1.41M        $4.21
------------------------------------------------------------------------------------------------------
 2026-08-30   210        40.11K     122.01K    3.11M        210.00K       3.48M        $9.88
------------------------------------------------------------------------------------------------------
 2026-08-31   165        22.88K     90.22K     2.01M        88.00K        2.21M        $6.42
------------------------------------------------------------------------------------------------------
 2026-09-01   128        18.43K     96.51K     1.20M        88.00K        1.41M        $4.21
------------------------------------------------------------------------------------------------------

$ tokrs --json
{
  "rows": [
    {
      "key": "claude",
      "totals": {
        "requests": 3412,
        "input_tokens": 1204553,
        "output_tokens": 2891004,
        "cache_read_tokens": 88312440,
        "cache_creation_tokens": 6501220,
        "total_tokens": 98909217,
        "cost_usd": 156.2,
        "unpriced": 0
      }
    }
  ],
  "total": { "...": "..." },
  "today": { "...": "..." }
}
```

## CLI Command Description

tokrs has only one entry point; parameters are used to control the scope of the statistics and the output:

```
tokrs [--app <APPS>] [--by <GROUP>] [--since <DATE>] [--until <DATE>] [--json] [--raw] [--price] [--threads <N>] [--merged] [sync ...]
```

| Parameter | Description |
|---|---|
| `--app <a,b,c>` | Count only the specified apps (comma-separated); available values: `claude`, `codex`, `opencode`, `gemini`, `grok`, `pi`, `kimi` `dsh` `copilot`; by default, count all |
| `--by <GROUP>` | Grouping method: `app` (default) / `model` / `day` |
| `-s, --since <YYYY-MM-DD>` | Start date (inclusive), based on local time zone |
| `-u, --until <YYYY-MM-DD>` | End date (inclusive), based on local time zone |
| `--json` | Output in JSON format for easy processing by scripts (always raw integers; unaffected by `--raw`) |
| `--raw` | Show token numbers in the table with thousands separators instead of K/M/B/T folding; the Requests column is unaffected |
| `--price` | Open `pricing.json` in `$VISUAL`/`$EDITOR` (split on whitespace, quotes unsupported; falls back to nano/vim/vi on Unix and Notepad on Windows) and validate it on exit; no statistics are computed and other options are ignored |
| `--threads <N>` | Parallel scan threads per app; default = min(CPU cores, 16, file count), 0 = default, 1 = serial; values above 16 are clamped to 16 with a warning; invalid values are rejected with an error |
| `--merged` | Include usage cached from other devices (run `tokrs sync` first) and append a per-device summary to the report (the last row is the all-device total) |
| `sync` | WebDAV sync subcommand: `tokrs sync` (pull then push), `sync init` (create the config), `sync status`, `sync devices`, `sync rename <name>` |

Example:

```bash
tokrs                                # All apps, grouped by app
tokrs --by day                       # Grouped by date
tokrs --app claude,opencode          # Count only Claude and OpenCode
tokrs -s 2026-09-01 -u 2026-09-30    # Count for September
tokrs --by model --json              # Grouped by model and output as JSON
tokrs --raw                          # Show token numbers with thousands separators
tokrs --price                        # Open the pricing table for editing
```

The first row of the output table, **Today**, shows the subtotal for the current day (regardless of whether date filtering is used), and the last row, **Total**, shows the grand total for the filtered range; entries in the Cost column marked with `*` indicate pending pricing requests (whose costs are not included in the totals). Token fields are folded to K/M/B/T with two decimal places by default (e.g. `10.00M`); `--raw` restores thousands separators. The Requests column always uses thousands separators.

## Pricing Table

> Cost Source Priority: **force (override) > self-reported costs from upstream > pricing table estimates > unpriced**.

- Self-reported costs currently come from the `cost` field in OpenCode, `costUsdTicks` in Grok (ignored when `costIsPartial=true`), and `usage.cost.total` in Pi;
- Requests with an empty pricing table (all `null` values) and no self-reported costs are classified as `unpriced`; they are counted but not billed.
- The pricing table is located at `~/.config/tokrs/pricing.json` (following `$XDG_CONFIG_HOME`); run `tokrs --price` to edit it directly (honors `$VISUAL`/`$EDITOR`, split on whitespace with no quote support; for VS Code set `EDITOR='code --wait'`, or `code.cmd --wait` on Windows, otherwise the editor returns before saving).

When run for the first time, it automatically scans all existing models and adds `null` template entries (skipping the `unknown` catch-all name); simply enter the price to calculate the cost.

> The `./pricing.json` file in the repository is based on [opencode](https://opencode.ai/docs/zen/) sample pricing table and is provided for reference.
> If you need to use it, run the following command:
```bash
mkdir -p ~/.config/tokrs && cp pricing.json ~/.config/tokrs/
```

Examples (all unit prices are in **USD per million tokens**):

```json
{
  "version": 1,
  "models": {
    "deepseek-v4-flash": [
      {
        "since": "2026-01-01",
        "input": 0,
        "output": 0,
        "cache_read": 0,
        "cache_write": 0
      },
      {
        "since": "2026-08-01",
        "input": 0.14,
        "output": 0.28,
        "cache_read": 0.028,
        "cache_write": 0
      }
    ],
    "gpt-5.6-sol": [
      {
        "since": "2026-01-01",
        "input": 2.00,
        "output": 10.00,
        "cache_read": 0.20,
        "cache_write": 2.50,
        "long_context": {
          "above": 252000,
          "input": 4.00,
          "output": 15.00,
          "cache_read": 0.40,
          "cache_write": 5.00
        }
      }
    ],
    "deepseek-v4-pro": [
      {
        "input": 0.66,
        "output": 1.98,
        "cache_read": 0.022,
        "cache_write": 0,
        "peak": {
          "hours": [[9, 12], [14, 18]],
          "utc_offset": 8,
          "input": 1.32,
          "output": 3.96,
          "cache_read": 0.044,
          "cache_write": 0
        }
      }
    ]
  }
}
```

Field Descriptions:

| Field | Description |
|---|---|
| `version` | Price list format version; currently `1`; a mismatch results in an error |
| `models` | Model name -> list of price versions (array; may contain multiple time-based versions) |
| `since` | Effective date for this version (`YYYY-MM-DD`, local time zone); a missing value indicates it is always effective; for the same model, the latest entry where `since` ≤ the usage date is used |
| `force` | If `true` and a base price has been entered for this version, upstream self-reported costs are ignored, and pricing is always based on this table |
| `input` / `output` / `cache_read` / `cache_write` | Base unit price; if all are `null`, the price is considered unset, and no estimate is generated |
| `long_context` | Context-based surcharge: When `input + cache_read + cache_write >= above`, non-empty fields within the block override the base price |
| `peak` | Peak-hour surcharge: `hours` is a list of hour intervals `[start, end)` (`start > end` supports wrapping across midnight), and `utc_offset` is the time zone offset used to interpret the intervals; when the time period is hit, non-empty fields within the block override the base price |

Model Name Lookup Rules: **Exact matches take precedence, followed by the longest prefix matches** (prefix boundaries must consist of non-alphanumeric characters). For example, the key `gpt-5` matches `gpt-5-codex` and `gpt-5.1-2026`, but does not falsely match `gpt-51x`.

## Multi-device Sync (WebDAV)

tokrs can sync per-device usage records to a WebDAV directory. `--merged` reports show local and other-device subtotals together, with the all-device total as the last row of the per-device summary. The server only stores ciphertext; merging happens on the client.

### Setup

1. Initialize `~/.config/tokrs/sync.json` (mode 0600):

```bash
tokrs sync init
# prompts for WebDAV URL, account and device name
# or pass flags: tokrs sync init --url https://dav.example.com/dav/ \
#   --account you@example.com --device-name laptop
```

Without a config, `tokrs sync` tells you to run `tokrs sync init` first. If the file already exists, a TTY is asked before overwriting; non-interactive runs need `--force`.

2. Provide the secrets through environment variables (required in non-interactive environments):

```bash
export TOKRS_WEBDAV_PASSWORD='WebDAV app password'
export TOKRS_SYNC_PASSPHRASE='sync encryption passphrase'
```

Both can also be prompted for on a TTY; they are **never written to disk**.

### Usage

```bash
tokrs sync              # pull from the server, then push local changes
tokrs sync status       # last sync time, cached devices
tokrs sync devices      # list known devices
tokrs sync rename <n>   # rename this device (applied on the next sync)
tokrs --merged          # local + cached usage from other devices
```

### Upgrade and migration

The cross-device dedup key is now based on the upstream stable message id (falling back to the content key only when there is no id). Keys of records written by older versions cannot be recognized, so after upgrading you must clear the remote and the local cache and rebuild:

1. Delete the whole remote `tokrs/` directory;
2. Delete local `~/.local/state/tokrs/sync/state.json` and `~/.cache/tokrs/sync/`;
3. Run `tokrs sync` once on each device.

Without this, old and new records coexist and `--merged` counts them twice.

### Privacy and security

- Every remote file is ChaCha20-Poly1305 ciphertext; the key is derived from the passphrase with Argon2id.
- Only app, model, timestamp and token counters are synced. No prompts, paths or session ids. The dedup key is primarily the upstream stable message id (hashed together with the app), falling back to a content key (a stable hash, not a cryptographic one) when no id exists.
- Each device writes only its own directory, so there is no shared mutable file and no sync conflict.
- The server still sees metadata: device count, which dates have activity, file sizes.
- Device ids must be unique: do not copy `state.json` to another machine. Changing the passphrase is not supported (old files become unreadable), and there is no complete rollback protection against a malicious server.
- The first sync that creates the vault fixes the passphrase: it becomes the only passphrase and cannot be changed later. TTY input is asked a second time for confirmation; when the passphrase comes from the environment a warning is printed. If it was mistyped, delete the remote `tokrs/` and start over.
- Day files are append-only: cleaning up local logs never erases remote history.
- Decrypted remote records are cached under `~/.cache/tokrs/sync/` so `--merged` does not need the passphrase every time; like the original local logs, that cache is plaintext.
- A wrong passphrase aborts before any write, so it cannot create a split device namespace.

### Merge trade-offs

- **Per-field max**: records sharing a key keep the maximum of each field. When a parser fix *lowers* a value, the old remote value is kept (it may overestimate) until you rebuild with the migration steps above; in exchange, parser changes no longer double count.
- **Day attribution**: a record stays in the UTC day file it was first written to; a corrected timestamp for the same key does not move it (`ts` keeps the first value).
- **Codex positional key**: Codex has no per-event id, so it uses "thread + in-file event index + timestamp". If fork-prefix filtering changes and shifts indices, that file duplicates once (visible, never a silent wrong merge).
- **Kimi**: two calls from the same agent in the same millisecond merge into one (practically impossible).
- **Records without an id**: still use the content key; the collision chance is very small but non-zero.

## Supported Data Sources

| App | Data Location | Description |
|---|---|---|
| Claude | `<root>/projects/**/*.jsonl` (root overridable via `$CLAUDE_CONFIG_DIR`, default `~/.claude`) | Dedupe by `message.id` |
| Codex | `<root>/{sessions/**,archived_sessions/*.jsonl}` (root overridable via `$CODEX_HOME`, default `~/.codex`) | `token_count` events; in-file same-source/adjacent snapshot repeats zeroed, fork replays filtered via parent-chain prefix match, same-name archived copies deduplicated (longest wins) |
| OpenCode | `<root>/opencode.db`: `$OPENCODE_DB` > `$XDG_DATA_HOME/opencode` > `~/.local/share/opencode` (read-only access to SQLite) | `OPENCODE_DB` accepts an absolute path directly; relative paths resolve against the data directory |
| Gemini | `~/.gemini/tmp/*/chats/session-*.json` | Single JSON object, streamed message-by-message (peak memory O(one message)); corrupted files are warned and skipped |
| Grok | `~/.grok/{sessions,archived_sessions}/**/updates.jsonl` | Check `turn_completed` value per round |
| Pi | `$PI_CODING_AGENT_SESSION_DIR` > `$PI_CODING_AGENT_DIR/sessions` > `~/.pi/agent/sessions` (legacy `~/.pi/sessions` as fallback) | Deduped by `entry.id` / content hash |
| Kimi | `<root>/sessions/**/agents/*/wire.jsonl` (root overridable via `$KIMI_CODE_HOME`, default `~/.kimi-code`) | `usage.record`: For each call, models are normalized uniformly (provider prefix stripped, lowercased; same for all apps), and duplicates are removed from the content signatures (fork copies are not counted twice) |
| dsh | `$DSH_HOME` (default `~/.dsh`)/sessions/**/session-*/session.jsonl.zstd | zstd-compressed JSONL, streamed line-by-line; `assistant/message` event; The first line must be a `type:“session”` header; deduplicate using `message.id` (fallback to content hash if missing) on a first-in, first-out basis |
| Copilot | `<user dir>/workspaceStorage/*/chatSessions/*.jsonl` (empty window: `<user dir>/globalStorage/emptyWindowChatSessions/*.jsonl`; user dir defaults to `~/.config/Code/User`) | VS Code chat session operation log counted as per-request `promptTokens`/`completionTokens` face values; deduplicated by `requestId`; no cache breakdown (input is `promptTokens`); extension model-id decorations (namespace/`::` variant) are stripped to align with the unified model names; Auto mode is resolved via `autoModeResolution`, falling back to `result.metadata.resolvedModel` (explicit `modelId` is never overridden; falls back to `auto` when both are absent) |

> Environment variable paths support `~` prefix expansion and must be absolute; invalid values (e.g. relative paths) produce a warning and fall back to the default.

## Build from Source Code

> Rust ≥ 1.88

```bash
git clone https://github.com/TiaoFeng/tokrs.git
cd tokrs
cargo build --release
# Output: target/release/tokrs
```

## Project Structure

```
src/
├── main.rs           # Program entry point
├── commands.rs       # CLI argument parsing and command dispatching
├── model.rs          # Shared types (AppKind / UsageEntry / TokenTotals)
├── tokens.rs         # Core statistics: date filtering, grouping by app/model/day, total counts
├── error.rs          # AppError custom error type
├── apps/
│   ├── mod.rs        # Unified collection from various data sources + standardization of “fresh input” and “provider” prefixes
│   ├── claude.rs     # ~/.claude/projects/**/*.jsonl
│   ├── codex.rs      # ~/.codex/{sessions,archived_sessions}
│   ├── opencode.rs   # ~/.local/share/opencode/opencode.db (SQLite read-only)
│   ├── gemini.rs     # ~/.gemini/tmp/*/chats/session-*.json
│   ├── grok.rs       # ~/.grok/{sessions,archived_sessions}/**/updates.jsonl
│   ├── pi.rs         # ~/.pi/agent/sessions/*.jsonl
│   ├── kimi.rs       # ~/.kimi-code/sessions/**/agents/*/wire.jsonl
│   ├── dsh.rs        # ~/.dsh/sessions/**/session-*/session.jsonl.zstd
│   ├── copilot.rs    # ~/.config/Code/User/workspaceStorage/*/chatSessions/*.jsonl
│   ├── prince.rs     # pricing.json (version pricing / long context / peak hours / force)
│   └── tests/        # Unit tests
├── io/
│   ├── load.rs       # JSON/JSONL decoding, timestamp normalization (epoch seconds)
│   ├── cli_print.rs  # Terminal tables and JSON output
│   └── progress.rs   # Draw a progress bar showing the scanning and reading progress
├── sync/
│   ├── mod.rs        # Sync orchestration: pull → merge → push
│   ├── config.rs     # sync.json, XDG paths, secret sources (env / TTY)
│   ├── crypto.rs     # Encrypted envelope (Argon2id + ChaCha20-Poly1305)
│   ├── webdav.rs     # Minimal WebDAV client (PROPFIND/GET/PUT/MKCOL)
│   ├── remote.rs     # Remote layout and read/write
│   ├── state.rs      # Device id, ETag index, decrypted cache
│   └── merge.rs      # Cross-device dedup and merging
└── tests/            # Unit tests
```

## License

This project is licensed under the [MIT License](LICENSE).

## Statement and Acknowledgments

- The project is built using GLM-5.3-Flash and Qwen3.8 Flash
- Implementation reference: [cc-switch](https://github.com/farion1231/cc-switch)
- [opencode](https://github.com/anomalyco/opencode) provides excellent, open-source tools
- Translated with DeepL.com (free version)
