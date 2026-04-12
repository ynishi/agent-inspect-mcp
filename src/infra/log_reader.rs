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

/// プロジェクト情報
#[derive(Debug, Clone, Serialize, Default)]
pub struct ProjectInfo {
    pub project_slug: String,
    pub session_count: usize,
    pub latest_activity: Option<String>,
    #[serde(skip)]
    pub latest_mtime: Option<SystemTime>,
    /// 最新セッションの直近ユーザーメッセージ（プレビュー用）
    pub recent_messages: Vec<String>,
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

/// プロジェクト一覧を取得する
/// `~/.claude/projects/` 直下のディレクトリを列挙し、セッション数・最新アクティビティ・直近メッセージを返す。
pub fn list_projects(
    base_dir: &Path,
    sort_by: &str,
    limit: usize,
    preview_lines: usize,
) -> Result<Vec<ProjectInfo>, DomainError> {
    if !base_dir.exists() {
        return Ok(Vec::new());
    }

    let mut projects = Vec::new();

    for entry in std::fs::read_dir(base_dir)?.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let slug = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if slug.is_empty() {
            continue;
        }

        // セッション数: UUID形式の .jsonl ファイルまたは UUID ディレクトリを数える
        let mut session_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut latest_mtime: Option<SystemTime> = None;
        let mut latest_jsonl: Option<PathBuf> = None;

        for child in std::fs::read_dir(&path).into_iter().flatten().flatten() {
            let child_path = child.path();
            let name = child_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();

            if child_path.is_dir() && is_uuid_format(&name) {
                session_ids.insert(name);
            } else if child_path.is_file()
                && child_path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            {
                if let Some(stem) = child_path.file_stem().and_then(|s| s.to_str()) {
                    if is_uuid_format(stem) {
                        session_ids.insert(stem.to_string());

                        // mtime 追跡
                        if let Ok(meta) = child.metadata() {
                            if let Ok(mt) = meta.modified() {
                                let is_newer = latest_mtime.map_or(true, |prev| mt > prev);
                                if is_newer {
                                    latest_mtime = Some(mt);
                                    latest_jsonl = Some(child_path.clone());
                                }
                            }
                        }
                    }
                }
            }
        }

        if session_ids.is_empty() {
            continue;
        }

        // 最新 mtime がディレクトリ側にしかない場合も考慮
        // ディレクトリの mtime は内部ファイル更新で変わらないため、
        // 最新の JSONL の mtime をディレクトリ配下からも探す
        if latest_mtime.is_none() {
            // UUID ディレクトリ内の .jsonl ファイルから探す
            for sid in &session_ids {
                let session_dir = path.join(sid);
                let main_jsonl = path.join(format!("{sid}.jsonl"));
                for candidate in [main_jsonl, session_dir] {
                    if candidate.is_file() {
                        if let Ok(meta) = candidate.metadata() {
                            if let Ok(mt) = meta.modified() {
                                let is_newer = latest_mtime.map_or(true, |prev| mt > prev);
                                if is_newer {
                                    latest_mtime = Some(mt);
                                    if candidate.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                                        latest_jsonl = Some(candidate.clone());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // latest_activity: mtime を ISO8601 に変換
        let latest_activity = latest_mtime.map(|mt| {
            let datetime: chrono::DateTime<chrono::Utc> = mt.into();
            datetime.format("%Y-%m-%dT%H:%M:%SZ").to_string()
        });

        // 直近のユーザーメッセージをプレビュー用に抽出
        let recent_messages = if preview_lines > 0 {
            latest_jsonl
                .as_ref()
                .map(|p| extract_recent_user_messages(p, preview_lines))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        projects.push(ProjectInfo {
            project_slug: slug,
            session_count: session_ids.len(),
            latest_activity: latest_activity,
            latest_mtime,
            recent_messages,
        });
    }

    // ソート
    match sort_by {
        "name" => projects.sort_by(|a, b| a.project_slug.cmp(&b.project_slug)),
        _ => projects.sort_by(|a, b| b.latest_mtime.cmp(&a.latest_mtime)), // "recent" (default)
    }

    projects.truncate(limit);

    Ok(projects)
}

/// JSONL ファイルの末尾から直近の user メッセージテキストを最大 n 件抽出する（軽量）
fn extract_recent_user_messages(path: &Path, n: usize) -> Vec<String> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let reader = BufReader::new(file);
    let mut user_texts: Vec<String> = Vec::new();

    for line in reader.lines().flatten() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<LogEntry>(&line) else {
            continue;
        };
        if entry.entry_type != "user" {
            continue;
        }
        let Some(msg) = entry.message else {
            continue;
        };
        let Some(content) = msg.content else {
            continue;
        };
        let text = match content {
            crate::domain::log_entry::MessageContent::Text(s) => s,
            crate::domain::log_entry::MessageContent::Blocks(blocks) => {
                blocks
                    .iter()
                    .filter_map(|b| match b {
                        crate::domain::log_entry::ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            }
        };
        let trimmed = text.trim().to_string();
        if !trimmed.is_empty() {
            // 長すぎるメッセージは切り詰める
            let truncated = if trimmed.chars().count() > 120 {
                format!("{}…", trimmed.chars().take(120).collect::<String>())
            } else {
                trimmed
            };
            user_texts.push(truncated);
        }
    }

    // 末尾 n 件を返す
    let skip = user_texts.len().saturating_sub(n);
    user_texts.into_iter().skip(skip).collect()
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
    // session_id を追跡して第2パスでの重複を避ける
    let mut seen_session_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    // 第1パス: UUID 形式ディレクトリを列挙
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

        // subagents/ サブディレクトリ または トップレベル {session_id}.jsonl のいずれかが存在すればよい
        let subagents_dir = path.join("subagents");
        let main_thread_path = main_thread_log_path(base_dir, project_slug, &dir_name);
        if !subagents_dir.is_dir() && !main_thread_path.exists() {
            continue;
        }

        seen_session_ids.insert(dir_name.clone());

        // mtime取得
        let modified = entry.metadata().ok().and_then(|m| m.modified().ok());

        // エージェント一覧を取得（MainThread 含む）して agent_count / タイムスタンプを集計する
        let agent_list = list_agents(base_dir, project_slug, &dir_name, false).unwrap_or_default();
        let agent_count = agent_list.len();

        // タイムスタンプは全エージェントの first/last から min/max を取る
        let mut all_timestamps: Vec<String> = Vec::new();
        for a in &agent_list {
            if let Some(ts) = &a.first_timestamp {
                all_timestamps.push(ts.clone());
            }
            if let Some(ts) = &a.last_timestamp {
                all_timestamps.push(ts.clone());
            }
        }
        all_timestamps.sort();
        let earliest = all_timestamps.first().cloned();
        let latest = all_timestamps.last().cloned();

        let (
            detail_agents,
            total_bytes,
            total_lines,
            total_messages,
            total_output_tokens,
            peak_context_tokens,
        ) = if with_detail {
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

    // 第2パス: セッションディレクトリが存在しない {uuid}.jsonl を列挙（dir-less セッション）
    let entries2 = std::fs::read_dir(&project_dir)?;
    for entry in entries2 {
        let entry = entry?;
        let path = entry.path();

        // ファイルのみを対象とする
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
        // 第1パスで既に処理済みのセッション ID はスキップ
        if seen_session_ids.contains(stem) {
            continue;
        }

        let session_id_str = stem.to_string();
        let modified = entry.metadata().ok().and_then(|m| m.modified().ok());

        // list_agents はセッションディレクトリ不在でも main_thread_path 存在なら成功する
        let agent_list =
            list_agents(base_dir, project_slug, &session_id_str, false).unwrap_or_default();
        let agent_count = agent_list.len();

        let mut all_timestamps: Vec<String> = Vec::new();
        for a in &agent_list {
            if let Some(ts) = &a.first_timestamp {
                all_timestamps.push(ts.clone());
            }
            if let Some(ts) = &a.last_timestamp {
                all_timestamps.push(ts.clone());
            }
        }
        all_timestamps.sort();
        let earliest = all_timestamps.first().cloned();
        let latest = all_timestamps.last().cloned();

        let (
            detail_agents,
            total_bytes,
            total_lines,
            total_messages,
            total_output_tokens,
            peak_context_tokens,
        ) = if with_detail {
            let detail_list =
                list_agents(base_dir, project_slug, &session_id_str, false).unwrap_or_default();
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
            session_id: session_id_str,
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
    let subagents_dir = session_dir.join("subagents");
    let main_thread_path = main_thread_log_path(base_dir, project_slug, session_id);

    // session_dir も subagents/ も MainThread JSONL も存在しない場合は SessionNotFound を返す
    if !session_dir.exists() && !main_thread_path.exists() {
        return Err(DomainError::SessionNotFound(session_id.to_string()));
    }

    // subagents/ も MainThread JSONL も存在しない場合も SessionNotFound を返す
    if session_dir.exists() && !subagents_dir.is_dir() && !main_thread_path.exists() {
        return Err(DomainError::SessionNotFound(session_id.to_string()));
    }

    let mut agents = Vec::new();

    // SubAgent 列挙（subagents/ が存在する場合のみ）
    if subagents_dir.is_dir() {
        let agent_ids = list_agents_in_dir(&subagents_dir);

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

            agents.push(build_agent_info(
                &agent_id,
                &agent_type,
                description,
                &jsonl_path,
                with_detail,
            ));
        }
    }

    // MainThread JSONL が存在すれば擬似 AgentInfo を先頭に挿入
    if main_thread_path.exists() {
        let main_thread_info = build_agent_info(
            session_id,
            "main-thread",
            Some("Main thread (top-level session log)".to_string()),
            &main_thread_path,
            with_detail,
        );
        agents.insert(0, main_thread_info);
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
    let jsonl_path = agent_log_path(base_dir, project_slug, session_id, agent_id)?;
    let entries = read_log(&jsonl_path)?;

    let meta = if is_subagent_path(&jsonl_path) {
        let meta_path = jsonl_path
            .parent()
            .map(|p| p.join(format!("{agent_id}.meta.json")))
            .filter(|p| p.exists());
        match meta_path {
            Some(p) => std::fs::read_to_string(&p)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default(),
            None => AgentMeta::default(),
        }
    } else {
        AgentMeta {
            agent_type: "main-thread".to_string(),
            description: Some("Main thread (top-level session log)".to_string()),
        }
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
/// SubAgent（`subagents/{agent_id}.jsonl`）を優先する。
/// 不在かつ `agent_id == session_id` であればトップレベル `{session_id}.jsonl` へフォールバックする。
pub fn agent_log_path(
    base_dir: &Path,
    project_slug: &str,
    session_id: &str,
    agent_id: &str,
) -> Result<PathBuf, DomainError> {
    validate_agent_id(agent_id)?;

    // SubAgent パスを優先して確認する
    let subagent_path = base_dir
        .join(project_slug)
        .join(session_id)
        .join("subagents")
        .join(format!("{agent_id}.jsonl"));
    if subagent_path.exists() {
        return Ok(subagent_path);
    }

    // agent_id が session_id と一致する場合はトップレベル JSONL へフォールバック
    if agent_id == session_id {
        let main_thread_path = main_thread_log_path(base_dir, project_slug, session_id);
        if main_thread_path.exists() {
            return Ok(main_thread_path);
        }
    }

    Err(DomainError::AgentNotFound(agent_id.to_string()))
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

    let meta = if is_subagent_path(&path) {
        let meta_path = path
            .parent()
            .map(|p| p.join(format!("{agent_id}.meta.json")))
            .filter(|p| p.exists());
        match meta_path {
            Some(p) => std::fs::read_to_string(&p)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default(),
            None => AgentMeta::default(),
        }
    } else {
        AgentMeta {
            agent_type: "main-thread".to_string(),
            description: Some("Main thread (top-level session log)".to_string()),
        }
    };

    Ok((path, entries, meta))
}

// ─── Internal helpers ─────────────────────────────────────

/// MainThread の JSONL パスを返す（`{base_dir}/{project_slug}/{session_id}.jsonl`）
fn main_thread_log_path(base_dir: &Path, project_slug: &str, session_id: &str) -> PathBuf {
    base_dir
        .join(project_slug)
        .join(format!("{session_id}.jsonl"))
}

/// パスが `subagents/` ディレクトリ配下かどうかを確認する
fn is_subagent_path(path: &Path) -> bool {
    path.parent()
        .and_then(|p| p.file_name())
        .map(|n| n == "subagents")
        .unwrap_or(false)
}

/// JSONL ファイルから AgentInfo を構築するヘルパー。
/// SubAgent と MainThread の両方から利用する。
fn build_agent_info(
    agent_id: &str,
    agent_type: &str,
    description: Option<String>,
    jsonl_path: &Path,
    with_detail: bool,
) -> AgentInfo {
    let entries = if jsonl_path.exists() {
        read_log(jsonl_path).unwrap_or_default()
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

    let file_path_opt = Some(jsonl_path.to_string_lossy().to_string());
    let file_bytes_opt = std::fs::metadata(jsonl_path).ok().map(|m| m.len());
    let line_count_opt = Some(entries.len());

    let (block_stats_opt, large_blocks_opt) = if with_detail {
        let (stats, large) = compute_agent_detail_stats(&entries);
        (Some(stats), Some(large))
    } else {
        (None, None)
    };

    AgentInfo {
        agent_id: agent_id.to_string(),
        agent_type: agent_type.to_string(),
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
    }
}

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

    // ─── MainThread テスト ─────────────────────────────────────────

    /// MainThread-only 構造（セッションディレクトリも subagents/ も作らない）を構築するヘルパー
    /// 実際の `~/.claude/projects/{slug}/{session_id}.jsonl` 単独ケースを模倣する。
    /// 返値: (base_dir, project_slug, session_id)
    fn setup_main_thread_only(jsonl_content: &str) -> (PathBuf, String, String) {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!(
            "agent_inspect_mt_{:?}",
            std::thread::current().id()
        ));
        let project_slug = "test-project-mt".to_string();
        let session_id = "aabbccdd-1234-1234-1234-aabbccddeeff".to_string();

        let project_dir = base.join(&project_slug);
        std::fs::create_dir_all(&project_dir).expect("create_dir_all failed");

        // セッションディレクトリは作成しない（dir-less ケースを検証するため）
        // トップレベル {session_id}.jsonl のみ書き込む
        let jsonl_path = project_dir.join(format!("{session_id}.jsonl"));
        let mut f = std::fs::File::create(&jsonl_path).expect("create jsonl failed");
        writeln!(f, "{jsonl_content}").expect("write failed");

        (base, project_slug, session_id)
    }

    #[test]
    fn test_list_agents_includes_main_thread() {
        // subagents/ 不在状態で list_agents を呼んだとき、
        // トップレベル JSONL が agent_type="main-thread" として結果[0] に現れること
        let line = r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z"}"#;
        let (base, project_slug, session_id) = setup_main_thread_only(line);

        let result = list_agents(&base, &project_slug, &session_id, false);

        let _ = std::fs::remove_dir_all(&base);

        let agents = result.expect("list_agents should succeed");
        assert_eq!(agents.len(), 1, "MainThread 1件のみ返るべき");
        assert_eq!(agents[0].agent_type, "main-thread");
        assert_eq!(agents[0].agent_id, session_id);
    }

    #[test]
    fn test_list_agents_main_thread_stats() {
        // JSONL に tool_use を含む entry を書き込み、stats が正しく計算されること
        use std::io::Write;
        let base = std::env::temp_dir().join(format!(
            "agent_inspect_mt_stats_{:?}",
            std::thread::current().id()
        ));
        let project_slug = "test-project-mt-stats".to_string();
        let session_id = "11223344-1234-1234-1234-112233445566".to_string();

        let project_dir = base.join(&project_slug);
        std::fs::create_dir_all(&project_dir).expect("create_dir_all failed");
        let session_dir = project_dir.join(&session_id);
        std::fs::create_dir_all(&session_dir).expect("create session_dir failed");

        let jsonl_path = project_dir.join(format!("{session_id}.jsonl"));
        let mut f = std::fs::File::create(&jsonl_path).expect("create jsonl failed");
        // user メッセージ
        writeln!(f, r#"{{"type":"user","timestamp":"2026-01-01T00:00:00Z"}}"#)
            .expect("write failed");
        // tool_use を含む assistant メッセージ
        writeln!(
            f,
            r#"{{"type":"assistant","timestamp":"2026-01-01T00:00:01Z","message":{{"role":"assistant","content":[{{"type":"tool_use","id":"t1","name":"Bash","input":{{}}}}]}}}}"#
        )
        .expect("write failed");

        let result = list_agents(&base, &project_slug, &session_id, false);

        let _ = std::fs::remove_dir_all(&base);

        let agents = result.expect("list_agents should succeed");
        assert_eq!(agents.len(), 1);
        let agent = &agents[0];
        assert_eq!(agent.agent_type, "main-thread");
        assert_eq!(agent.message_count, 2, "user + assistant で 2");
        assert_eq!(agent.tool_use_count, 1, "tool_use が 1 件");
        assert!(agent.file_bytes.is_some());
        assert!(agent.line_count.is_some());
    }

    #[test]
    fn test_list_sessions_without_subagents() {
        // subagents/ 不在でも {uuid}.jsonl が存在すればセッションとして enumerate される
        let line = r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z"}"#;
        let (base, project_slug, session_id) = setup_main_thread_only(line);

        let result = list_sessions(&base, &project_slug, false);

        let _ = std::fs::remove_dir_all(&base);

        let sessions = result.expect("list_sessions should succeed");
        assert!(
            sessions.iter().any(|s| s.session_id == session_id),
            "MainThread-only セッションが含まれるべき"
        );
        // agent_count は MainThread 1 件
        let sess = sessions
            .iter()
            .find(|s| s.session_id == session_id)
            .unwrap();
        assert_eq!(sess.agent_count, 1);
    }

    #[test]
    fn test_read_agent_log_main_thread_meta() {
        // read_agent_log_with_lines(base, slug, session_id, session_id) で
        // トップレベル JSONL が読め、meta.agent_type が "main-thread" であること（Fix-1 検証）
        let line = r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z"}"#;
        let (base, project_slug, session_id) = setup_main_thread_only(line);

        let result = read_agent_log_with_lines(&base, &project_slug, &session_id, &session_id);

        let _ = std::fs::remove_dir_all(&base);

        let (path, entries, meta) = result.expect("read_agent_log_with_lines should succeed");
        assert!(!path.to_string_lossy().contains("subagents"));
        assert_eq!(entries.len(), 1);
        // MainThread パスでは agent_type="main-thread" が合成される
        assert_eq!(meta.agent_type, "main-thread");
        assert!(
            meta.description.is_some(),
            "MainThread meta に description が設定されるべき"
        );
    }

    #[test]
    fn test_read_agent_log_main_thread_meta_non_lines() {
        // read_agent_log（_with_lines でない版）でも meta.agent_type が "main-thread" であること
        let line = r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z"}"#;
        let (base, project_slug, session_id) = setup_main_thread_only(line);

        let result = read_agent_log(&base, &project_slug, &session_id, &session_id);

        let _ = std::fs::remove_dir_all(&base);

        let (entries, meta) = result.expect("read_agent_log should succeed");
        assert_eq!(entries.len(), 1);
        assert_eq!(meta.agent_type, "main-thread");
    }

    #[test]
    fn test_agent_log_path_prefers_subagent_when_both_exist() {
        // subagents/{uuid}.jsonl と {uuid}.jsonl 両方を用意したとき
        // agent_log_path が subagents 側を返すこと
        use std::io::Write;
        let base = std::env::temp_dir().join(format!(
            "agent_inspect_mt_priority_{:?}",
            std::thread::current().id()
        ));
        let project_slug = "test-project-mt-priority".to_string();
        let session_id = "99887766-1234-1234-1234-998877665544".to_string();

        let project_dir = base.join(&project_slug);
        let subagents_dir = project_dir.join(&session_id).join("subagents");
        std::fs::create_dir_all(&subagents_dir).expect("create subagents_dir failed");

        // subagents/{session_id}.jsonl を作成
        let subagent_path = subagents_dir.join(format!("{session_id}.jsonl"));
        let mut f = std::fs::File::create(&subagent_path).expect("create subagent jsonl failed");
        writeln!(f, r#"{{"type":"user"}}"#).expect("write failed");

        // トップレベル {session_id}.jsonl も作成
        let toplevel_path = project_dir.join(format!("{session_id}.jsonl"));
        let mut f2 = std::fs::File::create(&toplevel_path).expect("create toplevel jsonl failed");
        writeln!(f2, r#"{{"type":"assistant"}}"#).expect("write failed");

        let result = agent_log_path(&base, &project_slug, &session_id, &session_id);

        let _ = std::fs::remove_dir_all(&base);

        let path = result.expect("agent_log_path should succeed");
        assert!(
            path.to_string_lossy().contains("subagents"),
            "subagents 側が優先されるべき: {path:?}"
        );
    }

    #[test]
    fn test_list_agents_no_session_dir_only_jsonl() {
        // セッションディレクトリが一切存在せず、{uuid}.jsonl のみ存在する場合でも
        // list_agents が成功し agent_type="main-thread" を返すこと
        let line = r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z"}"#;
        let (base, project_slug, session_id) = setup_main_thread_only(line);

        // session_dir が存在しないことを確認
        let session_dir = base.join(&project_slug).join(&session_id);
        assert!(
            !session_dir.exists(),
            "setup_main_thread_only はセッションディレクトリを作らない前提"
        );

        let result = list_agents(&base, &project_slug, &session_id, false);

        let _ = std::fs::remove_dir_all(&base);

        let agents = result.expect("list_agents should succeed even without session_dir");
        assert_eq!(agents.len(), 1, "MainThread 1件のみ返るべき");
        assert_eq!(agents[0].agent_type, "main-thread");
        assert_eq!(agents[0].agent_id, session_id);
    }

    #[test]
    fn test_list_sessions_no_session_dir_only_jsonl() {
        // セッションディレクトリが一切存在せず、{uuid}.jsonl のみ存在する場合でも
        // list_sessions がそのセッションを enumerate すること
        let line = r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z"}"#;
        let (base, project_slug, session_id) = setup_main_thread_only(line);

        let result = list_sessions(&base, &project_slug, false);

        let _ = std::fs::remove_dir_all(&base);

        let sessions = result.expect("list_sessions should succeed");
        assert!(
            sessions.iter().any(|s| s.session_id == session_id),
            "dir-less セッションが含まれるべき"
        );
        let sess = sessions
            .iter()
            .find(|s| s.session_id == session_id)
            .unwrap();
        assert_eq!(sess.agent_count, 1, "agent_count は MainThread 1 件");
    }
}
