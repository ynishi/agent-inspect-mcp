use thiserror::Error;

#[derive(Debug, Error)]
pub enum DomainError {
    #[error("project not found: {0}")]
    ProjectNotFound(String),

    #[error("session not found: {0}")]
    SessionNotFound(String),

    #[error("agent not found: {0}")]
    AgentNotFound(String),

    #[error("invalid agent_id: {0}")]
    InvalidAgentId(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json parse error: {0}")]
    Json(String),
}
