mod tools;

use rmcp::{
    ErrorData as McpError, ServerHandler, ServiceExt,
    handler::server::tool::ToolRouter,
    model::{
        CallToolRequestParams, CallToolResult, Implementation, ListToolsResult,
        PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerInfo,
    },
    service::{RequestContext, RoleServer},
    transport::stdio,
};

pub async fn run() -> anyhow::Result<()> {
    let server = InspectServer::new();
    let service = server.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}

#[derive(Clone)]
pub(super) struct InspectServer {
    tool_router: ToolRouter<Self>,
}

impl InspectServer {
    fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
        }
    }

    pub(super) fn to_mcp_error(e: crate::domain::error::DomainError) -> McpError {
        McpError::internal_error(format!("{e}"), None)
    }
}

impl ServerHandler for InspectServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            protocol_version: ProtocolVersion::V_2025_03_26,
            capabilities: ServerCapabilities::builder().enable_tools().build(),
            server_info: Implementation {
                name: "agent-inspect-mcp".to_string(),
                title: Some("Agent Inspect MCP — Subagent Log Analyzer".to_string()),
                description: Some(
                    "MCP server for analyzing Claude Code subagent execution logs. \
                     Supports bottleneck detection, duplicate tool call analysis, and session comparison."
                        .to_string(),
                ),
                version: env!("CARGO_PKG_VERSION").to_string(),
                icons: None,
                website_url: None,
            },
            instructions: Some(
                "Analyze Claude Code subagent execution logs stored in ~/.claude/projects/.\n\
                 \n\
                 Typical workflow:\n\
                 1. list_sessions(project_slug?) — list sessions for a project\n\
                 2. list_agents(project_slug?, session_id?) — list agents in a session\n\
                 3. inspect_agent(project_slug?, session_id?, agent_id) — high-level stats for a single agent\n\
                 4. inspect_agent_index(agent_id, ...) — line-level table of contents for an agent log\n\
                 5. inspect_agent_fetch(agent_id, start_line, end_line, ...) — fetch raw log lines as Markdown\n\
                 \n\
                 project_slug defaults to the current working directory.\n\
                 session_id defaults to the latest session.\n\
                 All list/inspect tools accept format=\"json\" for structured output."
                    .to_string(),
            ),
        }
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult {
            tools: self.tool_router.list_all(),
            next_cursor: None,
            meta: None,
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let tool_ctx = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        self.tool_router.call(tool_ctx).await
    }
}
