use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::domain::error::DomainError;
use crate::domain::log_entry::{AgentMeta, LogEntry};

/// セッション情報
#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub session_id: String,
    pub agent_count: usize,
    pub earliest_timestamp: Option<String>,
    pub latest_timestamp: Option<String>,
    pub modified: Option<SystemTime>,
}

/// エージェント情報
#[derive(Debug, Clone)]
pub struct AgentInfo {
    pub agent_id: String,
    pub agent_type: String,
    pub description: Option<String>,
    pub tool_use_count: usize,
    pub message_count: usize,
    pub first_timestamp: Option<String>,
    pub last_timestamp: Option<String>,
    pub peak_context_tokens: u64,
    pub total_output_tokens: u64,
    pub cache_hit_rate: f64,
}

/// ~/.claude/projects ディレクトリのパスを返す
pub fn claude_projects_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude").join("projects"))
}

/// CWD から project_slug を導出する
/// '/' を '-' に、'.' を '-' に置換
pub fn project_slug_from_cwd() -> Result<String, DomainError> {
    let cwd = std::env::current_dir()?;
    let canonical = cwd.canonicalize()?;
    Ok(slug_from_path(&canonical))
}

fn slug_from_path(path: &Path) -> String {
    path.to_string_lossy().replace(['/', '.'], "-")
}

/// current session を特定する（mtime最新の .jsonl ファイルから）
/// MCP serverは1セッションにつき1プロセスなので、mtime最新で確実に特定できる
pub fn current_session_id(base_dir: &Path, project_slug: &str) -> Result<String, DomainError> {
    let project_dir = base_dir.join(project_slug);
    if !project_dir.exists() {
        return Err(DomainError::ProjectNotFound(project_slug.to_string()));
    }

    let entries = std::fs::read_dir(&project_dir)?;
    let mut best: Option<(String, SystemTime)> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_uuid_format(stem) {
            continue;
        }
        let mtime = entry.metadata().ok().and_then(|m| m.modified().ok());
        if let Some(mt) = mtime {
            match &best {
                None => best = Some((stem.to_string(), mt)),
                Some((_, prev_mt)) if mt > *prev_mt => best = Some((stem.to_string(), mt)),
                _ => {}
            }
        }
    }

    best.map(|(id, _)| id)
        .ok_or_else(|| DomainError::SessionNotFound("no sessions found".to_string()))
}

/// セッション一覧を取得する
/// subagents/ サブディレクトリを持つ UUID形式ディレクトリのみ対象
pub fn list_sessions(base_dir: &Path, project_slug: &str) -> Result<Vec<SessionInfo>, DomainError> {
    let project_dir = base_dir.join(project_slug);
    if !project_dir.exists() {
        return Err(DomainError::ProjectNotFound(project_slug.to_string()));
    }

    let mut sessions = Vec::new();

    let entries = std::fs::read_dir(&project_dir)?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();

        // ディレクトリのみを対象とする
        if !path.is_dir() {
            continue;
        }

        let dir_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();

        // UUID形式チェック（{8}-{4}-{4}-{4}-{12}）
        if !is_uuid_format(&dir_name) {
            continue;
        }

        // subagents/ サブディレクトリを持つかチェック
        let subagents_dir = path.join("subagents");
        if !subagents_dir.is_dir() {
            continue;
        }

        // エージェント数を取得
        let agents = list_agents_in_dir(&subagents_dir);
        let agent_count = agents.len();

        // mtime取得
        let modified = entry.metadata().ok().and_then(|m| m.modified().ok());

        // タイムスタンプ収集
        let (earliest, latest) = collect_timestamps_for_session(&subagents_dir);

        sessions.push(SessionInfo {
            session_id: dir_name,
            agent_count,
            earliest_timestamp: earliest,
            latest_timestamp: latest,
            modified,
        });
    }

    // 最新順にソート
    sessions.sort_by(|a, b| b.modified.cmp(&a.modified));

    Ok(sessions)
}

/// セッション内のエージェント一覧を取得する
pub fn list_agents(
    base_dir: &Path,
    project_slug: &str,
    session_id: &str,
) -> Result<Vec<AgentInfo>, DomainError> {
    let project_dir = base_dir.join(project_slug);
    if !project_dir.exists() {
        return Err(DomainError::ProjectNotFound(project_slug.to_string()));
    }

    let session_dir = project_dir.join(session_id);
    if !session_dir.exists() {
        return Err(DomainError::SessionNotFound(session_id.to_string()));
    }

    let subagents_dir = session_dir.join("subagents");
    if !subagents_dir.is_dir() {
        return Err(DomainError::SessionNotFound(session_id.to_string()));
    }

    let agent_ids = list_agents_in_dir(&subagents_dir);
    let mut agents = Vec::new();

    for agent_id in agent_ids {
        let jsonl_path = subagents_dir.join(format!("{agent_id}.jsonl"));
        let meta_path = subagents_dir.join(format!("{agent_id}.meta.json"));

        // meta.json読み込み（存在しない場合はデフォルト値）
        let (agent_type, description) = if meta_path.exists() {
            match read_meta(&meta_path) {
                Ok(meta) => {
                    let at = if meta.agent_type.is_empty() {
                        "unknown".to_string()
                    } else {
                        meta.agent_type
                    };
                    (at, meta.description)
                }
                Err(_) => ("unknown".to_string(), None),
            }
        } else {
            ("unknown".to_string(), None)
        };

        // JSONL読み込み（パースエラー行はスキップ）
        let entries = if jsonl_path.exists() {
            read_log(&jsonl_path).unwrap_or_default()
        } else {
            Vec::new()
        };

        let message_count = entries
            .iter()
            .filter(|e| e.entry_type == "user" || e.entry_type == "assistant")
            .count();

        let tool_use_count = count_tool_uses(&entries);

        let timestamps: Vec<&str> = entries
            .iter()
            .filter_map(|e| e.timestamp.as_deref())
            .collect();

        let first_timestamp = timestamps.first().map(|s| s.to_string());
        let last_timestamp = timestamps.last().map(|s| s.to_string());

        let (peak_ctx, total_out, cache_rate) = compute_usage_summary(&entries);

        agents.push(AgentInfo {
            agent_id,
            agent_type,
            description,
            tool_use_count,
            message_count,
            first_timestamp,
            last_timestamp,
            peak_context_tokens: peak_ctx,
            total_output_tokens: total_out,
            cache_hit_rate: cache_rate,
        });
    }

    Ok(agents)
}

/// agent_id のバリデーション: 英数字・ハイフン・アンダースコアのみ許可
fn validate_agent_id(agent_id: &str) -> Result<(), DomainError> {
    if agent_id.is_empty()
        || agent_id
            .chars()
            .any(|c| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
    {
        return Err(DomainError::InvalidAgentId(agent_id.to_string()));
    }
    Ok(())
}

/// エージェントのログ（LogEntry 列）と AgentMeta を読み込む
pub fn read_agent_log(
    base_dir: &Path,
    project_slug: &str,
    session_id: &str,
    agent_id: &str,
) -> Result<(Vec<LogEntry>, AgentMeta), DomainError> {
    validate_agent_id(agent_id)?;

    let subagents_dir = base_dir
        .join(project_slug)
        .join(session_id)
        .join("subagents");

    let jsonl_path = subagents_dir.join(format!("{agent_id}.jsonl"));
    if !jsonl_path.exists() {
        return Err(DomainError::AgentNotFound(agent_id.to_string()));
    }

    let entries = read_log(&jsonl_path)?;

    let meta_path = subagents_dir.join(format!("{agent_id}.meta.json"));
    let meta = if meta_path.exists() {
        std::fs::read_to_string(&meta_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    } else {
        AgentMeta::default()
    };

    Ok((entries, meta))
}

/// JSONL ファイルを読み込む。パースエラー行はスキップする
pub fn read_log(path: &Path) -> Result<Vec<LogEntry>, DomainError> {
    let content = std::fs::read_to_string(path)?;
    let entries = content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<LogEntry>(line).ok())
        .collect();
    Ok(entries)
}

// ─── Internal helpers ─────────────────────────────────────

/// UUID形式かどうかを確認する（{8}-{4}-{4}-{4}-{12}）
fn is_uuid_format(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5 {
        return false;
    }
    let lengths = [8, 4, 4, 4, 12];
    parts
        .iter()
        .zip(lengths.iter())
        .all(|(p, &len)| p.len() == len && p.chars().all(|c| c.is_ascii_hexdigit()))
}

/// subagents ディレクトリ内の agent_id 一覧を返す（.jsonlから取得）
fn list_agents_in_dir(subagents_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(subagents_dir) else {
        return Vec::new();
    };

    let mut agent_ids = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            agent_ids.push(stem.to_string());
        }
    }
    agent_ids
}

/// セッション内の全エージェントのタイムスタンプを収集し、最古・最新を返す
fn collect_timestamps_for_session(subagents_dir: &Path) -> (Option<String>, Option<String>) {
    let agent_ids = list_agents_in_dir(subagents_dir);
    let mut all_timestamps: Vec<String> = Vec::new();

    for agent_id in agent_ids {
        let jsonl_path = subagents_dir.join(format!("{agent_id}.jsonl"));
        if let Ok(entries) = read_log(&jsonl_path) {
            for entry in entries {
                if let Some(ts) = entry.timestamp {
                    all_timestamps.push(ts);
                }
            }
        }
    }

    all_timestamps.sort();
    let earliest = all_timestamps.first().cloned();
    let latest = all_timestamps.last().cloned();
    (earliest, latest)
}

/// meta.json を読み込む
fn read_meta(path: &Path) -> Result<AgentMeta, DomainError> {
    let content = std::fs::read_to_string(path)?;
    serde_json::from_str(&content).map_err(|e| DomainError::Json(e.to_string()))
}

/// usage フィールドから (peak_context, total_output, cache_hit_rate) を計算する
fn compute_usage_summary(entries: &[LogEntry]) -> (u64, u64, f64) {
    let mut peak_context: u64 = 0;
    let mut total_output: u64 = 0;
    let mut total_cache_read: u64 = 0;
    let mut total_cache_all: u64 = 0;

    for entry in entries.iter().filter(|e| e.entry_type == "assistant") {
        let Some(usage) = entry.message.as_ref().and_then(|m| m.usage.as_ref()) else {
            continue;
        };
        let ctx =
            usage.input_tokens + usage.cache_creation_input_tokens + usage.cache_read_input_tokens;
        if ctx > peak_context {
            peak_context = ctx;
        }
        total_output += usage.output_tokens;
        total_cache_read += usage.cache_read_input_tokens;
        total_cache_all += usage.cache_read_input_tokens + usage.cache_creation_input_tokens;
    }

    let cache_hit_rate = if total_cache_all > 0 {
        total_cache_read as f64 / total_cache_all as f64
    } else {
        0.0
    };

    (peak_context, total_output, cache_hit_rate)
}

/// ログエントリ群からtool_useの数を数える
fn count_tool_uses(entries: &[LogEntry]) -> usize {
    use crate::domain::log_entry::{ContentBlock, MessageContent};

    entries
        .iter()
        .filter(|e| e.entry_type == "assistant")
        .filter_map(|e| e.message.as_ref())
        .filter_map(|m| m.content.as_ref())
        .map(|content| match content {
            MessageContent::Blocks(blocks) => blocks
                .iter()
                .filter(|b| matches!(b, ContentBlock::ToolUse { .. }))
                .count(),
            MessageContent::Text(_) => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_project_slug_from_path() {
        // 実測パターン: /Users/foo/.claude → -Users-foo--claude
        let path = PathBuf::from("/Users/foo/.claude");
        let slug = slug_from_path(&path);
        assert_eq!(slug, "-Users-foo--claude");

        // 実測パターン: /Users/yutakanishimura/projects/cc-x → -Users-yutakanishimura-projects-cc-x
        let path2 = PathBuf::from("/Users/yutakanishimura/projects/cc-x");
        let slug2 = slug_from_path(&path2);
        assert_eq!(slug2, "-Users-yutakanishimura-projects-cc-x");
    }

    #[test]
    fn test_is_uuid_format() {
        assert!(is_uuid_format("121a57c5-f09a-422a-9918-0438a6e3c15d"));
        assert!(!is_uuid_format("not-a-uuid"));
        assert!(!is_uuid_format("121a57c5-f09a-422a-9918"));
        assert!(!is_uuid_format("agent-aa15707e3a06dfe65"));
    }
}
