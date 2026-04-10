use std::collections::HashMap;

use serde::Serialize;

use crate::domain::log_entry::{AgentMeta, ContentBlock, LogEntry, MessageContent, Usage};

#[derive(Serialize)]
pub struct AgentAnalysis {
    pub agent_id: String,
    pub agent_type: String,
    pub description: Option<String>,
    pub duration_ms: Option<i64>,
    pub total_messages: usize,
    pub context_stats: ContextStats,
    pub tool_summary: Vec<ToolSummary>,
    pub duplicates: Vec<Duplicate>,
    pub timeline: Vec<TimelineEntry>,
}

#[derive(Serialize)]
pub struct ContextStats {
    /// 最大コンテキスト量（input_tokens + cache_creation + cache_read）
    pub peak_context_tokens: u64,
    /// 累計output tokens
    pub total_output_tokens: u64,
    /// cache hit率（0.0〜1.0）
    pub cache_hit_rate: f64,
}

#[derive(Serialize)]
pub struct ToolSummary {
    pub tool_name: String,
    pub call_count: usize,
}

#[derive(Serialize)]
pub struct Duplicate {
    pub tool_name: String,
    pub key: String,
    pub count: usize,
}

#[derive(Serialize)]
pub struct TimelineEntry {
    pub timestamp: String,
    pub event_type: String,
    pub detail: String,
}

pub fn analyze_agent(entries: &[LogEntry], meta: &AgentMeta) -> AgentAnalysis {
    let agent_id = entries
        .iter()
        .find_map(|e| e.agent_id.as_deref())
        .unwrap_or("")
        .to_string();

    let agent_type = if meta.agent_type.is_empty() {
        "unknown".to_string()
    } else {
        meta.agent_type.clone()
    };

    let total_messages = entries
        .iter()
        .filter(|e| e.entry_type == "user" || e.entry_type == "assistant")
        .count();

    let duration_ms = calculate_duration_ms(entries);

    let context_stats = calculate_context_stats(entries);
    let tool_uses = collect_tool_uses(entries);
    let tool_summary = build_tool_summary(&tool_uses);
    let duplicates = detect_duplicates(&tool_uses);
    let timeline = build_timeline(entries);

    AgentAnalysis {
        agent_id,
        agent_type,
        description: meta.description.clone(),
        duration_ms,
        total_messages,
        context_stats,
        tool_summary,
        duplicates,
        timeline,
    }
}

// ─── Internal helpers ─────────────────────────────────────

/// usage フィールドからコンテキスト統計を計算する
fn calculate_context_stats(entries: &[LogEntry]) -> ContextStats {
    let usages: Vec<&Usage> = entries
        .iter()
        .filter(|e| e.entry_type == "assistant")
        .filter_map(|e| e.message.as_ref())
        .filter_map(|m| m.usage.as_ref())
        .collect();

    if usages.is_empty() {
        return ContextStats {
            peak_context_tokens: 0,
            total_output_tokens: 0,
            cache_hit_rate: 0.0,
        };
    }

    let mut peak_context: u64 = 0;
    let mut total_output: u64 = 0;
    let mut total_cache_read: u64 = 0;
    let mut total_cache_all: u64 = 0; // cache_read + cache_creation の合計

    for u in &usages {
        let ctx = u.input_tokens + u.cache_creation_input_tokens + u.cache_read_input_tokens;
        if ctx > peak_context {
            peak_context = ctx;
        }
        total_output += u.output_tokens;
        total_cache_read += u.cache_read_input_tokens;
        total_cache_all += u.cache_read_input_tokens + u.cache_creation_input_tokens;
    }

    let cache_hit_rate = if total_cache_all > 0 {
        total_cache_read as f64 / total_cache_all as f64
    } else {
        0.0
    };

    ContextStats {
        peak_context_tokens: peak_context,
        total_output_tokens: total_output,
        cache_hit_rate,
    }
}

/// (tool_name, key_input) のリストを収集する
fn collect_tool_uses(entries: &[LogEntry]) -> Vec<(String, String)> {
    entries
        .iter()
        .filter(|e| e.entry_type == "assistant")
        .filter_map(|e| e.message.as_ref())
        .filter_map(|m| m.content.as_ref())
        .flat_map(|content| match content {
            MessageContent::Blocks(blocks) => blocks
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolUse { name, input, .. } => {
                        let key = extract_key_input(name, input);
                        Some((name.clone(), key))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>(),
            MessageContent::Text(_) => vec![],
        })
        .collect()
}

/// ツール名に応じて重複検出キーを抽出する
fn extract_key_input(name: &str, input: &serde_json::Value) -> String {
    match name {
        "Read" => input
            .get("file_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        "Grep" => {
            let pattern = input.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
            let path = input.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if path.is_empty() {
                pattern.to_string()
            } else {
                format!("{pattern} in {path}")
            }
        }
        "Glob" => {
            let pattern = input.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
            let path = input.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if path.is_empty() {
                pattern.to_string()
            } else {
                format!("{pattern} in {path}")
            }
        }
        "Bash" => input
            .get("command")
            .and_then(|v| v.as_str())
            .map(|s| s.chars().take(100).collect())
            .unwrap_or_default(),
        "WebSearch" => input
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        "WebFetch" => input
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        _ => serde_json::to_string(input)
            .unwrap_or_default()
            .chars()
            .take(100)
            .collect(),
    }
}

/// tool_use リストからツール別集計を生成する（count降順）
fn build_tool_summary(tool_uses: &[(String, String)]) -> Vec<ToolSummary> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (name, _) in tool_uses {
        *counts.entry(name.clone()).or_insert(0) += 1;
    }

    let mut summary: Vec<ToolSummary> = counts
        .into_iter()
        .map(|(tool_name, call_count)| ToolSummary {
            tool_name,
            call_count,
        })
        .collect();

    summary.sort_by(|a, b| b.call_count.cmp(&a.call_count));
    summary
}

/// 同一 (name, key_input) で2回以上呼ばれたものを重複として返す
fn detect_duplicates(tool_uses: &[(String, String)]) -> Vec<Duplicate> {
    let mut counts: HashMap<(String, String), usize> = HashMap::new();
    for (name, key) in tool_uses {
        *counts.entry((name.clone(), key.clone())).or_insert(0) += 1;
    }

    let mut duplicates: Vec<Duplicate> = counts
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .map(|((tool_name, key), count)| Duplicate {
            tool_name,
            key,
            count,
        })
        .collect();

    duplicates.sort_by(|a, b| b.count.cmp(&a.count).then(a.tool_name.cmp(&b.tool_name)));
    duplicates
}

/// タイムライン生成：全エントリをtimestamp順にソートし、assistant の tool_use/text のみ記録
fn build_timeline(entries: &[LogEntry]) -> Vec<TimelineEntry> {
    let mut sorted: Vec<&LogEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| {
        let ts_a = a.timestamp.as_deref().unwrap_or("");
        let ts_b = b.timestamp.as_deref().unwrap_or("");
        ts_a.cmp(ts_b)
    });

    let mut timeline = Vec::new();

    for entry in sorted {
        if entry.entry_type != "assistant" {
            continue;
        }
        let ts = entry.timestamp.as_deref().unwrap_or("").to_string();
        // タイムスタンプから時刻部分だけ取り出す (HH:MM:SS)
        let time_part = extract_time_part(&ts);

        let Some(message) = entry.message.as_ref() else {
            continue;
        };
        let Some(content) = message.content.as_ref() else {
            continue;
        };

        match content {
            MessageContent::Blocks(blocks) => {
                for block in blocks {
                    match block {
                        ContentBlock::ToolUse { name, .. } => {
                            timeline.push(TimelineEntry {
                                timestamp: time_part.clone(),
                                event_type: "tool_use".to_string(),
                                detail: name.clone(),
                            });
                        }
                        ContentBlock::Text { text } => {
                            let detail: String = text.chars().take(50).collect();
                            timeline.push(TimelineEntry {
                                timestamp: time_part.clone(),
                                event_type: "text".to_string(),
                                detail,
                            });
                        }
                        ContentBlock::ToolResult { .. } => {}
                        ContentBlock::Thinking { .. } => {}
                    }
                }
            }
            MessageContent::Text(text) => {
                let detail: String = text.chars().take(50).collect();
                timeline.push(TimelineEntry {
                    timestamp: time_part.clone(),
                    event_type: "text".to_string(),
                    detail,
                });
            }
        }
    }

    timeline
}

/// ISO 8601 タイムスタンプから HH:MM:SS を取り出す
fn extract_time_part(ts: &str) -> String {
    // "2026-03-23T13:34:47.042Z" → "13:34:47"
    ts.find('T')
        .and_then(|t_pos| {
            let time_str = &ts[t_pos + 1..];
            // 最低 8文字 (HH:MM:SS) 必要
            if time_str.len() >= 8 {
                Some(time_str[..8].to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| ts.to_string())
}

/// 全エントリの timestamp から duration_ms を計算する
fn calculate_duration_ms(entries: &[LogEntry]) -> Option<i64> {
    let timestamps: Vec<&str> = entries
        .iter()
        .filter_map(|e| e.timestamp.as_deref())
        .collect();

    if timestamps.is_empty() {
        return None;
    }

    let mut min_ts: Option<chrono::DateTime<chrono::FixedOffset>> = None;
    let mut max_ts: Option<chrono::DateTime<chrono::FixedOffset>> = None;

    for ts in timestamps {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) {
            min_ts = Some(match min_ts {
                None => dt,
                Some(prev) => prev.min(dt),
            });
            max_ts = Some(match max_ts {
                None => dt,
                Some(prev) => prev.max(dt),
            });
        }
    }

    match (min_ts, max_ts) {
        (Some(min), Some(max)) => Some((max - min).num_milliseconds()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::log_entry::{AgentMeta, ContentBlock, LogEntry, Message, MessageContent};

    fn make_tool_use_entry(tool_name: &str, input: serde_json::Value, ts: &str) -> LogEntry {
        LogEntry {
            entry_type: "assistant".to_string(),
            message: Some(Message {
                role: Some("assistant".to_string()),
                content: Some(MessageContent::Blocks(vec![ContentBlock::ToolUse {
                    name: tool_name.to_string(),
                    input,
                    id: "id-001".to_string(),
                }])),
                usage: None,
            }),
            timestamp: Some(ts.to_string()),
            ..Default::default()
        }
    }

    fn default_meta() -> AgentMeta {
        AgentMeta {
            agent_type: "claude-code-guide".to_string(),
            description: Some("test agent".to_string()),
        }
    }

    #[test]
    fn test_analyze_empty_entries() {
        let meta = default_meta();
        let result = analyze_agent(&[], &meta);
        assert_eq!(result.total_messages, 0);
        assert!(result.tool_summary.is_empty());
        assert!(result.duplicates.is_empty());
        assert!(result.timeline.is_empty());
        assert!(result.duration_ms.is_none());
    }

    #[test]
    fn test_tool_summary_counts() {
        let meta = default_meta();
        let entries = vec![
            make_tool_use_entry(
                "Read",
                serde_json::json!({"file_path": "/a.rs"}),
                "2026-03-23T10:00:00.000Z",
            ),
            make_tool_use_entry(
                "Read",
                serde_json::json!({"file_path": "/b.rs"}),
                "2026-03-23T10:00:01.000Z",
            ),
            make_tool_use_entry(
                "Grep",
                serde_json::json!({"pattern": "foo", "path": "src/"}),
                "2026-03-23T10:00:02.000Z",
            ),
        ];
        let result = analyze_agent(&entries, &meta);
        // Read x2, Grep x1
        assert_eq!(result.tool_summary.len(), 2);
        assert_eq!(result.tool_summary[0].tool_name, "Read");
        assert_eq!(result.tool_summary[0].call_count, 2);
        assert_eq!(result.tool_summary[1].tool_name, "Grep");
        assert_eq!(result.tool_summary[1].call_count, 1);
    }

    #[test]
    fn test_duplicate_detection() {
        let meta = default_meta();
        let entries = vec![
            make_tool_use_entry(
                "Read",
                serde_json::json!({"file_path": "/same.rs"}),
                "2026-03-23T10:00:00.000Z",
            ),
            make_tool_use_entry(
                "Read",
                serde_json::json!({"file_path": "/same.rs"}),
                "2026-03-23T10:00:01.000Z",
            ),
            make_tool_use_entry(
                "Read",
                serde_json::json!({"file_path": "/different.rs"}),
                "2026-03-23T10:00:02.000Z",
            ),
        ];
        let result = analyze_agent(&entries, &meta);
        assert_eq!(result.duplicates.len(), 1);
        assert_eq!(result.duplicates[0].tool_name, "Read");
        assert_eq!(result.duplicates[0].key, "/same.rs");
        assert_eq!(result.duplicates[0].count, 2);
    }

    #[test]
    fn test_duration_calculation() {
        let meta = default_meta();
        let entries = vec![
            make_tool_use_entry(
                "Read",
                serde_json::json!({"file_path": "/a.rs"}),
                "2026-03-23T10:00:00.000Z",
            ),
            make_tool_use_entry(
                "Read",
                serde_json::json!({"file_path": "/b.rs"}),
                "2026-03-23T10:00:12.340Z",
            ),
        ];
        let result = analyze_agent(&entries, &meta);
        assert_eq!(result.duration_ms, Some(12340));
    }
}
