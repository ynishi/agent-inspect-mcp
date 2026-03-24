use rmcp::{handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use super::InspectServer;
use crate::domain::analysis;
use crate::infra::log_reader;

// ─── Request types ────────────────────────────────────────

#[derive(Debug, Deserialize, JsonSchema)]
struct ListSessionsRequest {
    /// Project slug (e.g. "-Users-foo-projects-myproject"). Defaults to derived from CWD.
    project_slug: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ListAgentsRequest {
    /// Project slug (e.g. "-Users-foo-projects-myproject"). Defaults to derived from CWD.
    project_slug: Option<String>,
    /// Session ID (UUID). Defaults to the current session (detected via mtime).
    session_id: Option<String>,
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
}

// ─── Tools ───────────────────────────────────────────────

#[tool_router(vis = "pub(super)")]
impl InspectServer {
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

        let sessions =
            log_reader::list_sessions(&base_dir, &slug).map_err(InspectServer::to_mcp_error)?;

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
        description = "List all subagents in a session with context stats. session_id defaults to the current session.",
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

        let agents = log_reader::list_agents(&base_dir, &slug, &session_id)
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
                truncate(&a.agent_id, 26),
                truncate(&a.agent_type, 18),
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
        description = "Inspect subagent logs. If agent_id is omitted, returns stats for ALL agents in the current session. Set detail=true for timeline and duplicate detection.",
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

        match req.agent_id {
            Some(agent_id) => {
                // 単一Agent
                let (entries, meta) =
                    log_reader::read_agent_log(&base_dir, &slug, &session_id, &agent_id)
                        .map_err(InspectServer::to_mcp_error)?;
                let result = analysis::analyze_agent(&entries, &meta);
                let output = format_report(&result, detail);
                Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                    output,
                )]))
            }
            None => {
                // 全Agent stats
                let agents = log_reader::list_agents(&base_dir, &slug, &session_id)
                    .map_err(InspectServer::to_mcp_error)?;

                if agents.is_empty() {
                    return Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                        format!("No agents found in session: {session_id}"),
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

/// 文字列を最大幅に切り詰める
fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}…", &s[..max - 1])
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
