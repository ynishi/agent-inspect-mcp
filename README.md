# agent-inspect-mcp

An [MCP (Model Context Protocol)](https://modelcontextprotocol.io/) server for inspecting Claude Code subagent execution logs.

Analyze subagent sessions stored in `~/.claude/projects/` — view session lists, agent stats, tool usage, context consumption, duplicate detection, and execution timelines.

## Tools

| Tool | Description |
|---|---|
| `list_sessions` | List all subagent sessions for a project |
| `list_agents` | List agents in a session with context stats |
| `inspect_agent` | Detailed analysis of a single agent or all agents in a session |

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

Once configured, the tools are available in your Claude Code session:

- **`list_sessions`** — Browse sessions by project. Defaults to the current working directory.
- **`list_agents`** — See all agents in a session with message counts, tool usage, context peak, output tokens, and cache hit rates.
- **`inspect_agent`** — Deep dive into a specific agent. Set `detail=true` for timeline and duplicate tool call detection.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT License ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.
