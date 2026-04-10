use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;

use crate::domain::error::DomainError;
use crate::domain::log_entry::{AgentMeta, LogEntry};
use crate::domain::stats::{ContentBlockStats, LargeBlock, compute_agent_detail_stats};

/// セッション情報
#[derive(Debug, Clone, Serialize, Default)]
pub struct SessionInfo {
    pub session_id: String,
    pub agent_count: usize,
    pub earliest_timestamp: Option<String>,
    pub latest_timestamp: Option<String>,
    #[serde(skip)]
    pub modified: Option<SystemTime>,
    // JSON 拡張 Option fields (text format 時は None)
    pub total_bytes: Option<u64>,
    pub total_lines: Option<usize>,
    pub total_messages: Option<usize>,
    pub total_output_tokens: Option<u64>,
    pub peak_context_tokens: Option<u64>,
    pub agents: Option<Vec<AgentInfo>>,
}

/// エージェント情報
#[derive(Debug, Clone, Serialize, Default)]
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
    // JSON 拡張 Option fields (text format 時は None)
    pub file_path: Option<String>,
    pub file_bytes: Option<u64>,
    pub line_count: Option<usize>,
    pub content_block_stats: Option<ContentBlockStats>,
    pub top_large_blocks: Option<Vec<LargeBlock>>,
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
/// with_detail=true の場合、各セッションの拡張統計を計算する（I/O コスト増加）
pub fn list_sessions(
    base_dir: &Path,
    project_slug: &str,
    with_detail: bool,
) -> Result<Vec<SessionInfo>, DomainError> {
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
        let agent_ids = list_agents_in_dir(&subagents_dir);
        let agent_count = agent_ids.len();

        // mtime取得
        let modified = entry.metadata().ok().and_then(|m| m.modified().ok());

        // タイムスタンプ収集
        let (earliest, latest) = collect_timestamps_for_session(&subagents_dir);

        let (
            detail_agents,
            total_bytes,
            total_lines,
            total_messages,
            total_output_tokens,
            peak_context_tokens,
        ) = if with_detail {
            // with_detail=false でも file_bytes / line_count は常に Some(...) になった
            let detail_list =
                list_agents(base_dir, project_slug, &dir_name, false).unwrap_or_default();
            let tb: u64 = detail_list.iter().filter_map(|a| a.file_bytes).sum();
            let tl: usize = detail_list.iter().filter_map(|a| a.line_count).sum();
            let tm: usize = detail_list.iter().map(|a| a.message_count).sum();
            let tot: u64 = detail_list.iter().map(|a| a.total_output_tokens).sum();
            let peak: u64 = detail_list
                .iter()
                .map(|a| a.peak_context_tokens)
                .max()
                .unwrap_or(0);
            (
                Some(detail_list),
                Some(tb),
                Some(tl),
                Some(tm),
                Some(tot),
                Some(peak),
            )
        } else {
            (None, None, None, None, None, None)
        };

        sessions.push(SessionInfo {
            session_id: dir_name,
            agent_count,
            earliest_timestamp: earliest,
            latest_timestamp: latest,
            modified,
            total_bytes,
            total_lines,
            total_messages,
            total_output_tokens,
            peak_context_tokens,
            agents: detail_agents,
        });
    }

    // 最新順にソート
    sessions.sort_by(|a, b| b.modified.cmp(&a.modified));

    Ok(sessions)
}

/// セッション内のエージェント一覧を取得する
/// file_path / file_bytes / line_count は常に Some(...) で返す（軽量計算）。
/// with_detail=true の場合は追加で content_block_stats / top_large_blocks も計算する（重い計算）。
pub fn list_agents(
    base_dir: &Path,
    project_slug: &str,
    session_id: &str,
    with_detail: bool,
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

        // file_path / file_bytes / line_count は軽量計算のため with_detail に関係なく常に埋める
        let file_path_opt = Some(jsonl_path.to_string_lossy().to_string());
        let file_bytes_opt = std::fs::metadata(&jsonl_path).ok().map(|m| m.len());
        let line_count_opt = Some(entries.len());

        // block-level statistics は重い計算のため with_detail でのみ計算する
        let (block_stats_opt, large_blocks_opt) = if with_detail {
            let (stats, large) = compute_agent_detail_stats(&entries);
            (Some(stats), Some(large))
        } else {
            (None, None)
        };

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
            file_path: file_path_opt,
            file_bytes: file_bytes_opt,
            line_count: line_count_opt,
            content_block_stats: block_stats_opt,
            top_large_blocks: large_blocks_opt,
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

/// JSONL ファイルを line_no / raw_line_bytes 付きで読み込む。
/// パースエラー行はスキップするが、line_no は物理行番号（1-based）を維持する。
pub fn read_log_with_lines(path: &Path) -> Result<Vec<LogEntry>, DomainError> {
    let file = std::fs::File::open(path)?;
    let reader = BufReader::new(file);
    let mut out = Vec::new();
    for (idx, line_result) in reader.lines().enumerate() {
        let line = line_result?;
        if line.trim().is_empty() {
            continue;
        }
        let line_no = idx + 1; // 1-based
        let raw_bytes = line.len(); // BufReader::lines は trailing \n を除去済み
        if let Ok(mut entry) = serde_json::from_str::<LogEntry>(&line) {
            entry.line_no = line_no;
            entry.raw_line_bytes = raw_bytes;
            out.push(entry);
        }
        // パース失敗行は飛ばす（line_no は飛び番になる）
    }
    Ok(out)
}

/// JSONL ファイルを読み込む。パースエラー行はスキップする（後方互換 thin wrapper）
pub fn read_log(path: &Path) -> Result<Vec<LogEntry>, DomainError> {
    read_log_with_lines(path)
}

/// エージェントの JSONL ファイルパスを検証して返す
pub fn agent_log_path(
    base_dir: &Path,
    project_slug: &str,
    session_id: &str,
    agent_id: &str,
) -> Result<PathBuf, DomainError> {
    validate_agent_id(agent_id)?;
    let path = base_dir
        .join(project_slug)
        .join(session_id)
        .join("subagents")
        .join(format!("{agent_id}.jsonl"));
    if !path.exists() {
        return Err(DomainError::AgentNotFound(agent_id.to_string()));
    }
    Ok(path)
}

/// エージェントのログ（PathBuf, LogEntry 列, AgentMeta）を line_no 付きで読み込む
pub fn read_agent_log_with_lines(
    base_dir: &Path,
    project_slug: &str,
    session_id: &str,
    agent_id: &str,
) -> Result<(PathBuf, Vec<LogEntry>, AgentMeta), DomainError> {
    let path = agent_log_path(base_dir, project_slug, session_id, agent_id)?;
    let entries = read_log_with_lines(&path)?;

    let subagents_dir = base_dir
        .join(project_slug)
        .join(session_id)
        .join("subagents");
    let meta_path = subagents_dir.join(format!("{agent_id}.meta.json"));
    let meta = if meta_path.exists() {
        std::fs::read_to_string(&meta_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    } else {
        AgentMeta::default()
    };

    Ok((path, entries, meta))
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
    use std::io::Write;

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

    // ─── read_log_with_lines テスト ─────────────────────────────

    /// 一時 JSONL ファイルを作成し、パスを返す。テスト終了時に呼び出し側で削除すること。
    fn write_temp_jsonl(lines: &[&str]) -> PathBuf {
        use std::env::temp_dir;
        // スレッドごとに一意なファイル名を生成
        let id = std::thread::current().id();
        let path = temp_dir().join(format!("test_log_{id:?}.jsonl"));
        let mut f = std::fs::File::create(&path).expect("tempfile creation failed");
        for line in lines {
            writeln!(f, "{line}").expect("write failed");
        }
        path
    }

    #[test]
    fn test_read_log_with_lines_line_no_continuous() {
        // 空行なし・全行パース成功の場合、line_no が 1-based で連続する
        let lines = [
            r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z"}"#,
            r#"{"type":"assistant","timestamp":"2026-01-01T00:00:01Z"}"#,
            r#"{"type":"user","timestamp":"2026-01-01T00:00:02Z"}"#,
        ];
        let path = write_temp_jsonl(&lines);
        let entries = read_log_with_lines(&path).expect("read failed");
        let _ = std::fs::remove_file(&path);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].line_no, 1);
        assert_eq!(entries[1].line_no, 2);
        assert_eq!(entries[2].line_no, 3);
    }

    #[test]
    fn test_read_log_with_lines_skip_empty_lines() {
        // 空行があっても後続行の line_no は物理行番号を維持する
        let lines = [r#"{"type":"user"}"#, "", r#"{"type":"assistant"}"#];
        let path = write_temp_jsonl(&lines);
        let entries = read_log_with_lines(&path).expect("read failed");
        let _ = std::fs::remove_file(&path);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].line_no, 1);
        // 空行（物理行2）はスキップ。次の行は物理行3
        assert_eq!(entries[1].line_no, 3);
    }

    #[test]
    fn test_read_log_with_lines_raw_line_bytes_ascii() {
        // ASCII のみの行でバイト数が文字数と一致する
        let line = r#"{"type":"user"}"#;
        let lines = [line];
        let path = write_temp_jsonl(&lines);
        let entries = read_log_with_lines(&path).expect("read failed");
        let _ = std::fs::remove_file(&path);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].raw_line_bytes, line.len());
    }

    #[test]
    fn test_read_log_with_lines_raw_line_bytes_multibyte() {
        // マルチバイト文字（日本語）を含む行でバイト数が正確に計算される
        let line = r#"{"type":"user","uuid":"日本語テスト"}"#;
        let lines = [line];
        let path = write_temp_jsonl(&lines);
        let entries = read_log_with_lines(&path).expect("read failed");
        let _ = std::fs::remove_file(&path);
        assert_eq!(entries.len(), 1);
        // line.len() は UTF-8 バイト長
        assert_eq!(entries[0].raw_line_bytes, line.len());
    }

    #[test]
    fn test_read_log_with_lines_parse_fail_preserves_line_no() {
        // パース失敗行があっても後続行の line_no は物理行番号を維持する
        let lines = [
            r#"{"type":"user"}"#,      // 物理行 1: パース成功
            r#"NOT_VALID_JSON"#,       // 物理行 2: パース失敗（スキップ）
            r#"{"type":"assistant"}"#, // 物理行 3: パース成功
        ];
        let path = write_temp_jsonl(&lines);
        let entries = read_log_with_lines(&path).expect("read failed");
        let _ = std::fs::remove_file(&path);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].line_no, 1);
        assert_eq!(entries[1].line_no, 3);
    }

    #[test]
    fn test_read_log_backward_compatible() {
        // read_log (thin wrapper) が read_log_with_lines と同じ件数を返す
        let lines = [r#"{"type":"user"}"#, r#"{"type":"assistant"}"#];
        let path = write_temp_jsonl(&lines);
        let entries_new = read_log_with_lines(&path).expect("read_log_with_lines failed");
        let entries_old = read_log(&path).expect("read_log failed");
        let _ = std::fs::remove_file(&path);
        assert_eq!(entries_new.len(), entries_old.len());
    }

    #[test]
    fn test_agent_log_path_invalid_id() {
        // path traversal や特殊文字を含む agent_id はエラーになる
        let base = PathBuf::from("/tmp");
        let result = agent_log_path(&base, "proj", "sess", "../evil");
        assert!(
            matches!(result, Err(DomainError::InvalidAgentId(_))),
            "path traversal in agent_id should return InvalidAgentId"
        );
    }

    #[test]
    fn test_agent_log_path_not_found() {
        // 存在しないファイルは AgentNotFound を返す
        let base = PathBuf::from("/tmp");
        let result = agent_log_path(&base, "proj", "sess", "nonexistent-agent");
        assert!(
            matches!(result, Err(DomainError::AgentNotFound(_))),
            "nonexistent agent should return AgentNotFound"
        );
    }

    // ─── Serialize smoke テスト ────────────────────────────────────────

    #[test]
    fn test_serialize_agent_info_default() {
        let info = AgentInfo::default();
        let json = serde_json::to_string(&info).expect("serialize AgentInfo failed");
        assert!(json.contains("agent_id"));
    }

    #[test]
    fn test_serialize_session_info_default() {
        let info = SessionInfo::default();
        let json = serde_json::to_string(&info).expect("serialize SessionInfo failed");
        assert!(json.contains("session_id"));
    }

    // ─── list_agents file_path / file_bytes / line_count テスト ──────────

    /// テスト用の project ディレクトリ構造を一時ディレクトリに構築する
    /// 返値: (tempdir の PathBuf, project_slug, session_id)
    fn setup_temp_project(jsonl_content: &str) -> (PathBuf, String, String) {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!(
            "agent_inspect_test_{:?}",
            std::thread::current().id()
        ));
        let project_slug = "test-project".to_string();
        let session_id = "12345678-1234-1234-1234-123456789abc".to_string();
        let agent_id = "agent-0001";

        let subagents_dir = base.join(&project_slug).join(&session_id).join("subagents");
        std::fs::create_dir_all(&subagents_dir).expect("create_dir_all failed");

        let jsonl_path = subagents_dir.join(format!("{agent_id}.jsonl"));
        let mut f = std::fs::File::create(&jsonl_path).expect("create jsonl failed");
        writeln!(f, "{jsonl_content}").expect("write failed");

        (base, project_slug, session_id)
    }

    #[test]
    fn test_list_agents_includes_file_stats_without_detail() {
        // with_detail=false でも file_path / file_bytes / line_count が Some(...) であること
        let line = r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z"}"#;
        let (base, project_slug, session_id) = setup_temp_project(line);

        let agents =
            list_agents(&base, &project_slug, &session_id, false).expect("list_agents failed");

        // クリーンアップ
        let _ = std::fs::remove_dir_all(&base);

        assert!(!agents.is_empty(), "エージェントが1件以上あるべき");
        let agent = &agents[0];
        assert!(
            agent.file_path.is_some(),
            "file_path は Some であるべき（with_detail=false でも）"
        );
        assert!(
            agent.file_bytes.is_some(),
            "file_bytes は Some であるべき（with_detail=false でも）"
        );
        assert!(
            agent.line_count.is_some(),
            "line_count は Some であるべき（with_detail=false でも）"
        );
        assert!(
            agent.content_block_stats.is_none(),
            "content_block_stats は None であるべき（with_detail=false のとき）"
        );
        assert!(
            agent.top_large_blocks.is_none(),
            "top_large_blocks は None であるべき（with_detail=false のとき）"
        );
    }

    #[test]
    fn test_serialize_agent_info_modified_field_skipped() {
        // modified: Option<SystemTime> は serde(skip) により JSON に含まれない
        let info = SessionInfo {
            session_id: "test-session".to_string(),
            modified: Some(SystemTime::now()),
            ..Default::default()
        };
        let json = serde_json::to_string(&info).expect("serialize failed");
        assert!(
            !json.contains("modified"),
            "modified field should be skipped in JSON"
        );
        assert!(json.contains("test-session"));
    }
}
