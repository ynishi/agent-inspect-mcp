# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

## [Unreleased]

## [0.2.0] - 2026-04-10

### Added

- Main thread support across all inspection tools. The top-level session JSONL (`~/.claude/projects/{slug}/{session_uuid}.jsonl`) is now exposed as a pseudo-agent with `agent_id = session_uuid` and `agent_type = "main-thread"`. `list_agents` places it first, and `inspect_agent` / `inspect_agent_index` / `inspect_agent_fetch` accept the session UUID as `agent_id` to operate on the main thread log transparently.
- `list_sessions` now enumerates sessions that consist only of a top-level `{session_uuid}.jsonl` file with no corresponding `{session_uuid}/` directory (dir-less main-thread-only sessions).
- `inspect_agent_index` tool: line-level table of contents for a raw agent log. Returns a plain-text table with line number, role, kind (e.g. `text`, `tool_use:Bash`, `tool_result`, `thinking x2`), byte size, timestamp, and an optional 50-char preview.
- `inspect_agent_fetch` tool: fetch a slice of raw log lines rendered as Markdown. Supports `start_line`/`end_line` range, `max_bytes` budget, `elide_over_bytes` elision for large tool-result blocks, `include_tool_results` toggle, and `include_types` filter. Code fences are escaped dynamically (longest backtick run + 1).
- `format="json"` option on `list_sessions`, `list_agents`, and `inspect_agent`. When `format="json"` is set, each tool returns structured JSON instead of the default plain-text output. `list_agents` JSON includes per-agent content-block stats and top-5 large blocks. `list_sessions` JSON includes per-session byte/line/token aggregates.
- `ContentBlock::Thinking` variant in the domain model. Logs that contain `"type":"thinking"` blocks are now parsed correctly instead of being silently skipped.
- `LogEntry` fields `line_no` and `raw_line_bytes` for precise byte-level addressing used by index/fetch.
- `read_log_with_lines` infra function that preserves physical line numbers across parse-skipped lines.
- `domain/index.rs`: `build_index` and `format_index_table` for the index tool.
- `domain/fetch.rs`: `build_fetch_markdown` with budget/elision logic for the fetch tool.

### Changed

- `list_sessions` no longer requires a `subagents/` subdirectory to enumerate a session. Sessions with only a top-level `.jsonl` file are now included.
- `agent_log_path` accepts `agent_id == session_id` as a resolution for the main thread log (with SubAgent taking precedence when both paths exist).
