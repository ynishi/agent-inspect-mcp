use rmcp::{handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use super::InspectServer;
use crate::domain::analysis;
use crate::infra::log_reader;

// ─── Request types ────────────────────────────────────────

#[derive(Debug, Deserialize, JsonSchema)]
struct ListProjectsRequest {
    /// Sort order: "recent" (default, by latest activity) | "name" (alphabetical)
    sort: Option<String>,
    /// Maximum number of projects to return (default: 50)
    limit: Option<usize>,
    /// Number of recent user messages to preview per project (default: 2, max: 5)
    preview_lines: Option<usize>,
    /// Output format: "text" (default) | "json"
    format: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ListSessionsRequest {
    /// Project slug (e.g. "-Users-foo-projects-myproject"). Defaults to derived from CWD.
    project_slug: Option<String>,
    /// Output format: "text" (default) | "json"
    format: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ListAgentsRequest {
    /// Project slug (e.g. "-Users-foo-projects-myproject"). Defaults to derived from CWD.
    project_slug: Option<String>,
    /// Session ID (UUID). Defaults to the current session (detected via mtime).
    session_id: Option<String>,
    /// Output format: "text" (default) | "json"
    format: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct InspectAgentRequest {
    /// Project slug (e.g. "-Users-foo-projects-myproject"). Defaults to derived from CWD.
    project_slug: Option<String>,
    /// Session ID (UUID). Defaults to the current session (detected via mtime).
    session_id: Option<String>,
    /// Agent ID to inspect. If omitted, returns stats for ALL agents in the session.
    agent_id: Option<String>,
    /// If true, include timeline and duplicate detection (default: false).
    detail: Option<bool>,
    /// Output format: "text" (default) | "json"
    format: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct InspectAgentIndexRequest {
    /// Project slug (e.g. "-Users-foo-projects-myproject"). Defaults to derived from CWD.
    project_slug: Option<String>,
    /// Session ID (UUID). Defaults to the current session (detected via mtime).
    session_id: Option<String>,
    /// Agent ID to inspect.
    agent_id: String,
    /// Include preview column in table (default: true).
    include_preview: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct InspectAgentFetchRequest {
    /// Project slug (e.g. "-Users-foo-projects-myproject"). Defaults to derived from CWD.
    project_slug: Option<String>,
    /// Session ID (UUID). Defaults to the current session (detected via mtime).
    session_id: Option<String>,
    /// Agent ID to inspect.
    agent_id: String,
    /// Start line number (1-based, inclusive). Use inspect_agent_index to find line numbers.
    start_line: usize,
    /// End line number (1-based, inclusive).
    end_line: usize,
    /// Max bytes to return (default: 200_000).
    max_bytes: Option<usize>,
    /// Elide tool_result blocks larger than this many bytes (default: 8_192).
    elide_over_bytes: Option<usize>,
    /// If true, include full tool_result content (default: false).
    include_tool_results: Option<bool>,
    /// Filter entries by content type: "text", "tool_use", "tool_result", "thinking".
    include_types: Option<Vec<String>>,
}

// ─── Tools ───────────────────────────────────────────────

#[tool_router(vis = "pub(super)")]
impl InspectServer {
    #[tool(
        name = "list_projects",
        description = "List all projects that have Claude Code session logs. Returns project_slug, session_count, latest_activity timestamp, and recent user messages as preview.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn list_projects(
        &self,
        Parameters(req): Parameters<ListProjectsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let base_dir = log_reader::claude_projects_dir().ok_or_else(|| {
            rmcp::ErrorData::internal_error("could not determine home directory", None)
        })?;

        let sort = req.sort.as_deref().unwrap_or("recent");
        let limit = req.limit.unwrap_or(50);
        let preview_lines = req.preview_lines.unwrap_or(2).min(5);
        let is_json = req.format.as_deref() == Some("json");

        let projects = log_reader::list_projects(&base_dir, sort, limit, preview_lines)
            .map_err(InspectServer::to_mcp_error)?;

        if is_json {
            let json = serde_json::to_string_pretty(&projects)
                .map_err(|e| rmcp::ErrorData::internal_error(format!("serialize: {e}"), None))?;
            return Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                json,
            )]));
        }

        if projects.is_empty() {
            return Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                "No projects found.".to_string(),
            )]));
        }

        let mut output = format!("## Projects ({} found)\n\n", projects.len());
        for (i, p) in projects.iter().enumerate() {
            let activity = p.latest_activity.as_deref().unwrap_or("unknown");
            output.push_str(&format!(
                "{}. **{}**\n   sessions: {} | last active: {}\n",
                i + 1,
                p.project_slug,
                p.session_count,
                activity,
            ));
            for msg in &p.recent_messages {
                output.push_str(&format!("   > {msg}\n"));
            }
            if !p.recent_messages.is_empty() {
                output.push('\n');
            }
        }

        Ok(CallToolResult::success(vec![rmcp::model::Content::text(
            output,
        )]))
    }

    #[tool(
        name = "list_sessions",
        description = "List all subagent sessions for a project. Returns session_id, agent_count, and timestamps. project_slug defaults to the current working directory.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn list_sessions(
        &self,
        Parameters(req): Parameters<ListSessionsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let base_dir = log_reader::claude_projects_dir().ok_or_else(|| {
            rmcp::ErrorData::internal_error("could not determine home directory", None)
        })?;

        let slug = match req.project_slug {
            Some(s) => s,
            None => log_reader::project_slug_from_cwd().map_err(InspectServer::to_mcp_error)?,
        };

        let is_json = req.format.as_deref() == Some("json");

        if is_json {
            let data = log_reader::list_sessions(&base_dir, &slug, true)
                .map_err(InspectServer::to_mcp_error)?;
            let json = serde_json::to_string_pretty(&data)
                .map_err(|e| rmcp::ErrorData::internal_error(format!("serialize: {e}"), None))?;
            return Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                json,
            )]));
        }

        let sessions = log_reader::list_sessions(&base_dir, &slug, false)
            .map_err(InspectServer::to_mcp_error)?;

        if sessions.is_empty() {
            return Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                format!("No sessions found for project: {slug}"),
            )]));
        }

        let mut output = format!("## Sessions (project: {slug})\n\n");
        for (i, session) in sessions.iter().enumerate() {
            let earliest = session.earliest_timestamp.as_deref().unwrap_or("unknown");
            let latest = session.latest_timestamp.as_deref().unwrap_or("unknown");
            output.push_str(&format!(
                "{}. {}\n   agents: {} | from: {} | to: {}\n",
                i + 1,
                session.session_id,
                session.agent_count,
                earliest,
                latest,
            ));
        }

        Ok(CallToolResult::success(vec![rmcp::model::Content::text(
            output,
        )]))
    }

    #[tool(
        name = "list_agents",
        description = "List all agents in a session with context stats. The main thread (top-level session JSONL) is included as a pseudo-agent with agent_id = session_uuid and agent_type = \"main-thread\". session_id defaults to the current session.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn list_agents(
        &self,
        Parameters(req): Parameters<ListAgentsRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let base_dir = log_reader::claude_projects_dir().ok_or_else(|| {
            rmcp::ErrorData::internal_error("could not determine home directory", None)
        })?;

        let slug = match req.project_slug {
            Some(s) => s,
            None => log_reader::project_slug_from_cwd().map_err(InspectServer::to_mcp_error)?,
        };

        let session_id = resolve_session_id(req.session_id, &base_dir, &slug)?;

        let is_json = req.format.as_deref() == Some("json");

        if is_json {
            let data = log_reader::list_agents(&base_dir, &slug, &session_id, true)
                .map_err(InspectServer::to_mcp_error)?;
            let json = serde_json::to_string_pretty(&data)
                .map_err(|e| rmcp::ErrorData::internal_error(format!("serialize: {e}"), None))?;
            return Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                json,
            )]));
        }

        let agents = log_reader::list_agents(&base_dir, &slug, &session_id, false)
            .map_err(InspectServer::to_mcp_error)?;

        if agents.is_empty() {
            return Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                format!("No agents found in session: {session_id}"),
            )]));
        }

        let mut output = format!("## Agents (session: {session_id})\n\n");
        output.push_str(&format!(
            " {:<3} | {:<26} | {:<18} | {:>4} | {:>5} | {:>9} | {:>6} | {:>5}\n",
            "#", "agent_id", "type", "msgs", "tools", "ctx peak", "out", "cache"
        ));
        output.push_str(&format!("{}\n", "-".repeat(100)));

        for (i, a) in agents.iter().enumerate() {
            output.push_str(&format!(
                " {:<3} | {:<26} | {:<18} | {:>4} | {:>5} | {:>9} | {:>6} | {:>4.0}%\n",
                i + 1,
                crate::domain::index::truncate_str(&a.agent_id, 26),
                crate::domain::index::truncate_str(&a.agent_type, 18),
                a.message_count,
                a.tool_use_count,
                format_tokens(a.peak_context_tokens),
                format_tokens(a.total_output_tokens),
                a.cache_hit_rate * 100.0,
            ));
        }

        Ok(CallToolResult::success(vec![rmcp::model::Content::text(
            output,
        )]))
    }

    #[tool(
        name = "inspect_agent",
        description = "Inspect agent logs. If agent_id is omitted, returns stats for ALL agents in the current session. Pass session_uuid as agent_id to inspect the main thread. Set detail=true for timeline and duplicate detection.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn inspect_agent(
        &self,
        Parameters(req): Parameters<InspectAgentRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let base_dir = log_reader::claude_projects_dir().ok_or_else(|| {
            rmcp::ErrorData::internal_error("could not determine home directory", None)
        })?;

        let slug = match req.project_slug {
            Some(s) => s,
            None => log_reader::project_slug_from_cwd().map_err(InspectServer::to_mcp_error)?,
        };

        let session_id = resolve_session_id(req.session_id, &base_dir, &slug)?;
        let detail = req.detail.unwrap_or(false);
        let is_json = req.format.as_deref() == Some("json");

        match req.agent_id {
            Some(agent_id) => {
                // 単一Agent
                let (entries, meta) =
                    log_reader::read_agent_log(&base_dir, &slug, &session_id, &agent_id)
                        .map_err(InspectServer::to_mcp_error)?;
                let mut result = analysis::analyze_agent(&entries, &meta);

                // MainThread JSONL には agentId フィールドがないため agent_id が空になる。
                // req.agent_id（= session_uuid）で補完する。
                if result.agent_id.is_empty() {
                    result.agent_id = agent_id.clone();
                }

                if is_json {
                    let json = serde_json::to_string_pretty(&result).map_err(|e| {
                        rmcp::ErrorData::internal_error(format!("serialize: {e}"), None)
                    })?;
                    return Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                        json,
                    )]));
                }

                let output = format_report(&result, detail);
                Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                    output,
                )]))
            }
            None => {
                // 全Agent stats
                let agents = log_reader::list_agents(&base_dir, &slug, &session_id, is_json)
                    .map_err(InspectServer::to_mcp_error)?;

                if agents.is_empty() {
                    return Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                        format!("No agents found in session: {session_id}"),
                    )]));
                }

                if is_json {
                    let json = serde_json::to_string_pretty(&agents).map_err(|e| {
                        rmcp::ErrorData::internal_error(format!("serialize: {e}"), None)
                    })?;
                    return Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                        json,
                    )]));
                }

                let mut output = format!("## Session Stats: {session_id}\n\n");
                let mut total_tool_uses: usize = 0;
                let mut total_messages: usize = 0;
                let mut total_output_tokens: u64 = 0;

                for a in &agents {
                    total_tool_uses += a.tool_use_count;
                    total_messages += a.message_count;
                    total_output_tokens += a.total_output_tokens;

                    let desc = a.description.as_deref().unwrap_or("-");
                    let first = a.first_timestamp.as_deref().unwrap_or("?");
                    let last = a.last_timestamp.as_deref().unwrap_or("?");
                    output.push_str(&format!(
                        "### {} [{}]\n- {}\n- msgs: {} | tools: {} | ctx: {} peak | out: {} | cache: {:.0}%\n- from: {} | to: {}\n\n",
                        a.agent_id,
                        a.agent_type,
                        desc,
                        a.message_count,
                        a.tool_use_count,
                        format_tokens(a.peak_context_tokens),
                        format_tokens(a.total_output_tokens),
                        a.cache_hit_rate * 100.0,
                        first,
                        last,
                    ));
                }

                output.push_str(&format!(
                    "---\n**Totals**: {} agents | {} msgs | {} tools | {} out\n",
                    agents.len(),
                    total_messages,
                    total_tool_uses,
                    format_tokens(total_output_tokens),
                ));

                Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                    output,
                )]))
            }
        }
    }

    #[tool(
        name = "inspect_agent_index",
        description = "Return a line-level table of contents for an agent log. Shows role, kind, bytes, timestamp, and preview for each JSONL line. Use the line numbers with inspect_agent_fetch to retrieve raw content. Pass session_uuid as agent_id to index the main thread log.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn inspect_agent_index(
        &self,
        Parameters(req): Parameters<InspectAgentIndexRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let base_dir = log_reader::claude_projects_dir().ok_or_else(|| {
            rmcp::ErrorData::internal_error("could not determine home directory", None)
        })?;

        let slug = match req.project_slug {
            Some(s) => s,
            None => log_reader::project_slug_from_cwd().map_err(InspectServer::to_mcp_error)?,
        };

        let session_id = resolve_session_id(req.session_id, &base_dir, &slug)?;
        let include_preview = req.include_preview.unwrap_or(true);

        let (path, entries, _meta) =
            log_reader::read_agent_log_with_lines(&base_dir, &slug, &session_id, &req.agent_id)
                .map_err(InspectServer::to_mcp_error)?;

        let index_entries = crate::domain::index::build_index(&entries, include_preview);
        let total_bytes: usize = entries.iter().map(|e| e.raw_line_bytes).sum();
        let table = crate::domain::index::format_index_table(
            &path.to_string_lossy(),
            &req.agent_id,
            &session_id,
            total_bytes,
            &index_entries,
            include_preview,
        );

        Ok(CallToolResult::success(vec![rmcp::model::Content::text(
            table,
        )]))
    }

    #[tool(
        name = "inspect_agent_fetch",
        description = "Fetch raw agent log lines as Markdown. Specify start_line and end_line from inspect_agent_index output. Supports budget control via max_bytes and tool_result elision. Pass session_uuid as agent_id to fetch from the main thread log.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn inspect_agent_fetch(
        &self,
        Parameters(req): Parameters<InspectAgentFetchRequest>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        if req.start_line == 0 || req.start_line > req.end_line {
            return Err(rmcp::ErrorData::invalid_params(
                "start_line must be >= 1 and <= end_line",
                None,
            ));
        }

        let base_dir = log_reader::claude_projects_dir().ok_or_else(|| {
            rmcp::ErrorData::internal_error("could not determine home directory", None)
        })?;

        let slug = match req.project_slug {
            Some(s) => s,
            None => log_reader::project_slug_from_cwd().map_err(InspectServer::to_mcp_error)?,
        };

        let session_id = resolve_session_id(req.session_id, &base_dir, &slug)?;

        let (path, entries, _meta) =
            log_reader::read_agent_log_with_lines(&base_dir, &slug, &session_id, &req.agent_id)
                .map_err(InspectServer::to_mcp_error)?;

        let params = crate::domain::fetch::FetchParams {
            start_line: req.start_line,
            end_line: req.end_line,
            max_bytes: req.max_bytes.unwrap_or(200_000),
            elide_over_bytes: req.elide_over_bytes.unwrap_or(8_192),
            include_tool_results: req.include_tool_results.unwrap_or(false),
            include_types: req.include_types,
        };

        let result = crate::domain::fetch::build_fetch_markdown(
            &entries,
            &path.to_string_lossy(),
            &req.agent_id,
            &params,
        );

        Ok(CallToolResult::success(vec![rmcp::model::Content::text(
            result.markdown,
        )]))
    }
}

// ─── Helpers ──────────────────────────────────────────────

fn resolve_session_id(
    session_id: Option<String>,
    base_dir: &std::path::Path,
    slug: &str,
) -> Result<String, rmcp::ErrorData> {
    match session_id {
        Some(id) => Ok(id),
        None => log_reader::current_session_id(base_dir, slug).map_err(InspectServer::to_mcp_error),
    }
}

/// トークン数を k 単位で表示（1000未満はそのまま）
fn format_tokens(tokens: u64) -> String {
    if tokens >= 1000 {
        format!("{:.1}k", tokens as f64 / 1000.0)
    } else {
        format!("{tokens}")
    }
}

// ─── Report formatter ─────────────────────────────────────

fn format_report(a: &analysis::AgentAnalysis, detail: bool) -> String {
    let mut out = String::new();

    out.push_str(&format!("## Agent: {}\n", a.agent_id));
    out.push_str(&format!("- Type: {}\n", a.agent_type));

    if let Some(desc) = &a.description {
        out.push_str(&format!("- Description: {desc}\n"));
    }

    match a.duration_ms {
        Some(ms) => out.push_str(&format!("- Duration: {ms}ms\n")),
        None => out.push_str("- Duration: unknown\n"),
    }

    out.push_str(&format!("- Messages: {}\n", a.total_messages));

    // Context stats（常に表示）
    let cs = &a.context_stats;
    out.push_str(&format!(
        "- Context: {} peak (cache hit: {:.0}%)\n",
        format_tokens(cs.peak_context_tokens),
        cs.cache_hit_rate * 100.0,
    ));
    out.push_str(&format!(
        "- Output: {} tokens\n",
        format_tokens(cs.total_output_tokens)
    ));

    // Tool Usage（常に表示）
    let unique_tools = a.tool_summary.len();
    let total_calls: usize = a.tool_summary.iter().map(|t| t.call_count).sum();

    out.push_str(&format!(
        "\n### Tool Usage ({unique_tools} unique, {total_calls} total)\n"
    ));

    for t in &a.tool_summary {
        out.push_str(&format!("  {:<14}{}\n", t.tool_name, t.call_count));
    }

    // detail=true のときのみ
    if detail {
        out.push_str(&format!(
            "\n### Duplicates ({} detected)\n",
            a.duplicates.len()
        ));
        if a.duplicates.is_empty() {
            out.push_str("  (none)\n");
        } else {
            for d in &a.duplicates {
                out.push_str(&format!(
                    "  {}: {} ({} times)\n",
                    d.tool_name, d.key, d.count
                ));
            }
        }

        out.push_str("\n### Timeline\n");
        for e in &a.timeline {
            out.push_str(&format!(
                "  {} {}: {}\n",
                e.timestamp, e.event_type, e.detail
            ));
        }
    }

    out
}

// ─── Tests ───────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_tokens_below_thousand() {
        assert_eq!(format_tokens(999), "999");
    }

    #[test]
    fn test_format_tokens_at_thousand() {
        assert_eq!(format_tokens(1000), "1.0k");
    }

    #[test]
    fn test_format_tokens_large() {
        assert_eq!(format_tokens(12345), "12.3k");
    }
}
