# agent-inspect-mcp

An [MCP (Model Context Protocol)](https://modelcontextprotocol.io/) server for inspecting Claude Code subagent execution logs.

Analyze subagent sessions stored in `~/.claude/projects/` — view session lists, agent stats, tool usage, context consumption, duplicate detection, and execution timelines. For deep inspection, fetch raw log slices with line-level addressing.

## Tools

| Tool | Description |
|---|---|
| `list_sessions` | List all subagent sessions for a project |
| `list_agents` | List agents in a session with context stats |
| `inspect_agent` | Detailed analysis of a single agent or all agents in a session |
| `inspect_agent_index` | Line-level table of contents for a raw agent log |
| `inspect_agent_fetch` | Fetch a slice of raw log lines rendered as Markdown |

## Installation

```bash
cargo install agent-inspect-mcp
```

## Configuration

Add to your Claude Code MCP settings (`~/.claude/settings.json`):

```json
{
  "mcpServers": {
    "agent-inspect": {
      "command": "agent-inspect-mcp",
      "args": []
    }
  }
}
```

## Usage

### Typical workflow

```
list_sessions → list_agents → inspect_agent → inspect_agent_index → inspect_agent_fetch
```

- **`list_sessions`** — Browse sessions by project. Defaults to the current working directory.
- **`list_agents`** — See all agents in a session with message counts, tool usage, context peak, output tokens, and cache hit rates.
- **`inspect_agent`** — Deep dive into a specific agent. Set `detail=true` for timeline and duplicate tool call detection.
- **`inspect_agent_index`** — Get a line-level table of contents for an agent's raw log. Each row shows line number, role, content kind (e.g. `text`, `tool_use:Bash`, `tool_result`, `thinking x2`), byte size, timestamp, and an optional 50-character preview.
- **`inspect_agent_fetch`** — Fetch a slice of raw log lines as Markdown. Use `start_line`/`end_line` (from the index output) to target a specific range. Supports byte budget (`max_bytes`), large-block elision (`elide_over_bytes`), a `include_tool_results` toggle, and an `include_types` filter (`text`, `tool_use`, `tool_result`, `thinking`).

### JSON output

`list_sessions`, `list_agents`, and `inspect_agent` all accept a `format` parameter. Set `format="json"` to receive structured JSON instead of plain text:

- `list_sessions` JSON includes per-session byte/line/token aggregates and an agents summary.
- `list_agents` JSON includes per-agent content-block stats and the top-5 largest blocks.
- `inspect_agent` JSON returns the full `AgentAnalysis` structure.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT License ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.
