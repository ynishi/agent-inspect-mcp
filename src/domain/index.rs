use crate::domain::log_entry::{ContentBlock, LogEntry, MessageContent};

/// インデックスの1行エントリ
pub struct IndexEntry {
    pub line_no: usize,
    /// LogEntry.entry_type そのまま
    pub role: String,
    /// kind ラベル
    pub kind: String,
    /// LogEntry.raw_line_bytes
    pub bytes: usize,
    pub timestamp: Option<String>,
    pub preview: Option<String>,
}

/// LogEntry のスライスからインデックスを生成する（純粋関数、I/O なし）
pub fn build_index(entries: &[LogEntry], include_preview: bool) -> Vec<IndexEntry> {
    entries
        .iter()
        .map(|e| {
            let kind = compute_kind(e);
            let preview = if include_preview {
                compute_preview(e)
            } else {
                None
            };
            IndexEntry {
                line_no: e.line_no,
                role: e.entry_type.clone(),
                kind,
                bytes: e.raw_line_bytes,
                timestamp: e.timestamp.clone(),
                preview,
            }
        })
        .collect()
}

/// インデックスを固定幅テキストテーブルとして整形する（純粋関数）
pub fn format_index_table(
    file_path: &str,
    agent_id: &str,
    session_id: &str,
    total_bytes: usize,
    entries: &[IndexEntry],
    include_preview: bool,
) -> String {
    let total_lines = entries.len();
    let mut out = String::new();
    out.push_str(&format!("agent: {agent_id}\n"));
    out.push_str(&format!("session: {session_id}\n"));
    out.push_str(&format!("file: {file_path}\n"));
    out.push_str(&format!("total_lines: {total_lines}\n"));
    out.push_str(&format!("total_bytes: {total_bytes}\n"));
    out.push('\n');

    // 列幅定義
    const W_LINE: usize = 6;
    const W_ROLE: usize = 10;
    const W_KIND: usize = 22;
    const W_BYTES: usize = 9;
    const W_TS: usize = 24;
    const W_PREVIEW: usize = 60;

    if include_preview {
        out.push_str(&format!(
            "{:<W_LINE$}  {:<W_ROLE$}  {:<W_KIND$}  {:<W_BYTES$}  {:<W_TS$}  preview\n",
            "line", "role", "kind", "bytes", "timestamp"
        ));
    } else {
        out.push_str(&format!(
            "{:<W_LINE$}  {:<W_ROLE$}  {:<W_KIND$}  {:<W_BYTES$}  timestamp\n",
            "line", "role", "kind", "bytes"
        ));
    }

    for e in entries {
        let line_s = e.line_no.to_string();
        let role_s = truncate_str(&e.role, W_ROLE);
        let kind_s = truncate_str(&e.kind, W_KIND);
        let bytes_s = e.bytes.to_string();
        let ts_s = e
            .timestamp
            .as_deref()
            .map(|t| truncate_str(t, W_TS))
            .unwrap_or_else(|| "-".to_string());

        if include_preview {
            let preview_s = e
                .preview
                .as_deref()
                .map(|p| truncate_str(p, W_PREVIEW))
                .unwrap_or_default();
            out.push_str(&format!(
                "{:<W_LINE$}  {:<W_ROLE$}  {:<W_KIND$}  {:<W_BYTES$}  {:<W_TS$}  {}\n",
                line_s, role_s, kind_s, bytes_s, ts_s, preview_s
            ));
        } else {
            out.push_str(&format!(
                "{:<W_LINE$}  {:<W_ROLE$}  {:<W_KIND$}  {:<W_BYTES$}  {}\n",
                line_s, role_s, kind_s, bytes_s, ts_s
            ));
        }
    }

    out
}

// ----------------------------------------------------------------
// Internal helpers
// ----------------------------------------------------------------

/// LogEntry の message.content から kind ラベルを決定する
pub(crate) fn compute_kind(entry: &LogEntry) -> String {
    let content = entry.message.as_ref().and_then(|m| m.content.as_ref());

    match content {
        None => "-".to_string(),
        Some(MessageContent::Text(_)) => "text".to_string(),
        Some(MessageContent::Blocks(blocks)) => classify_blocks(blocks),
    }
}

/// ブロック列を kind 文字列に変換する
fn classify_blocks(blocks: &[ContentBlock]) -> String {
    match blocks.len() {
        0 => "empty".to_string(),
        1 => blocks[0].kind_label(),
        n => {
            // 全ブロックが text だけかチェック
            if blocks
                .iter()
                .all(|b| matches!(b, ContentBlock::Text { .. }))
            {
                return format!("text x{n}");
            }
            // 全ブロックが tool_use かつ name が同一かチェック
            if let Some(first_name) = tool_use_name(blocks.first())
                && blocks
                    .iter()
                    .all(|b| tool_use_name(Some(b)) == Some(first_name))
            {
                return format!("tool_use:{first_name} x{n}");
            }
            format!("mixed x{n}")
        }
    }
}

/// ContentBlock が ToolUse のとき name を返す
fn tool_use_name(block: Option<&ContentBlock>) -> Option<&str> {
    match block {
        Some(ContentBlock::ToolUse { name, .. }) => Some(name.as_str()),
        _ => None,
    }
}

/// entry の先頭ブロックから preview テキストを生成する（chars().take(80) で Unicode 安全）
fn compute_preview(entry: &LogEntry) -> Option<String> {
    let content = entry.message.as_ref()?.content.as_ref()?;
    let raw = match content {
        MessageContent::Text(s) => s.clone(),
        MessageContent::Blocks(blocks) => {
            if blocks.is_empty() {
                return None;
            }
            match &blocks[0] {
                ContentBlock::Text { text } => text.clone(),
                ContentBlock::ToolUse { input, .. } => {
                    serde_json::to_string(input).unwrap_or_default()
                }
                ContentBlock::ToolResult { content, .. } => {
                    serde_json::to_string(content).unwrap_or_default()
                }
                ContentBlock::Thinking { thinking, .. } => thinking.clone(),
            }
        }
    };
    let preview: String = raw
        .chars()
        .take(80)
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .collect();
    Some(preview)
}

/// 文字列を最大 max_chars 文字で truncate し、超過時は末尾 `…` を付ける
pub(crate) fn truncate_str(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        // max_chars - 1 文字 + `…`
        let truncated: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        format!("{truncated}…")
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::log_entry::{ContentBlock, LogEntry, Message, MessageContent};

    fn make_entry_with_blocks(line_no: usize, blocks: Vec<ContentBlock>) -> LogEntry {
        LogEntry {
            entry_type: "assistant".to_string(),
            message: Some(Message {
                role: Some("assistant".to_string()),
                content: Some(MessageContent::Blocks(blocks)),
                usage: None,
            }),
            uuid: None,
            timestamp: None,
            session_id: None,
            parent_uuid: None,
            agent_id: None,
            line_no,
            raw_line_bytes: 100,
        }
    }

    fn make_entry_text_content(line_no: usize, text: &str) -> LogEntry {
        LogEntry {
            entry_type: "user".to_string(),
            message: Some(Message {
                role: Some("user".to_string()),
                content: Some(MessageContent::Text(text.to_string())),
                usage: None,
            }),
            uuid: None,
            timestamp: None,
            session_id: None,
            parent_uuid: None,
            agent_id: None,
            line_no,
            raw_line_bytes: 50,
        }
    }

    fn make_entry_no_message(line_no: usize) -> LogEntry {
        LogEntry {
            entry_type: "progress".to_string(),
            message: None,
            uuid: None,
            timestamp: None,
            session_id: None,
            parent_uuid: None,
            agent_id: None,
            line_no,
            raw_line_bytes: 30,
        }
    }

    // --- kind 判定テスト ---

    #[test]
    fn test_kind_no_message() {
        let entry = make_entry_no_message(1);
        let idx = build_index(&[entry], false);
        assert_eq!(idx[0].kind, "-");
    }

    #[test]
    fn test_kind_message_content_text() {
        let entry = make_entry_text_content(1, "hello");
        let idx = build_index(&[entry], false);
        assert_eq!(idx[0].kind, "text");
    }

    #[test]
    fn test_kind_single_text_block() {
        let entry = make_entry_with_blocks(
            1,
            vec![ContentBlock::Text {
                text: "hi".to_string(),
            }],
        );
        let idx = build_index(&[entry], false);
        assert_eq!(idx[0].kind, "text");
    }

    #[test]
    fn test_kind_single_tool_use_block() {
        let entry = make_entry_with_blocks(
            1,
            vec![ContentBlock::ToolUse {
                name: "Bash".to_string(),
                input: serde_json::json!({"command": "ls"}),
                id: "id1".to_string(),
            }],
        );
        let idx = build_index(&[entry], false);
        assert_eq!(idx[0].kind, "tool_use:Bash");
    }

    #[test]
    fn test_kind_multiple_same_type_text() {
        let entry = make_entry_with_blocks(
            1,
            vec![
                ContentBlock::Text {
                    text: "a".to_string(),
                },
                ContentBlock::Text {
                    text: "b".to_string(),
                },
                ContentBlock::Text {
                    text: "c".to_string(),
                },
            ],
        );
        let idx = build_index(&[entry], false);
        assert_eq!(idx[0].kind, "text x3");
    }

    #[test]
    fn test_kind_multiple_same_tool_use_same_name() {
        let entry = make_entry_with_blocks(
            1,
            vec![
                ContentBlock::ToolUse {
                    name: "Read".to_string(),
                    input: serde_json::json!({}),
                    id: "id1".to_string(),
                },
                ContentBlock::ToolUse {
                    name: "Read".to_string(),
                    input: serde_json::json!({}),
                    id: "id2".to_string(),
                },
            ],
        );
        let idx = build_index(&[entry], false);
        assert_eq!(idx[0].kind, "tool_use:Read x2");
    }

    #[test]
    fn test_kind_multiple_tool_use_different_names() {
        let entry = make_entry_with_blocks(
            1,
            vec![
                ContentBlock::ToolUse {
                    name: "Bash".to_string(),
                    input: serde_json::json!({}),
                    id: "id1".to_string(),
                },
                ContentBlock::ToolUse {
                    name: "Read".to_string(),
                    input: serde_json::json!({}),
                    id: "id2".to_string(),
                },
            ],
        );
        let idx = build_index(&[entry], false);
        assert_eq!(idx[0].kind, "mixed x2");
    }

    #[test]
    fn test_kind_mixed_types() {
        let entry = make_entry_with_blocks(
            1,
            vec![
                ContentBlock::Text {
                    text: "a".to_string(),
                },
                ContentBlock::ToolUse {
                    name: "Bash".to_string(),
                    input: serde_json::json!({}),
                    id: "id1".to_string(),
                },
            ],
        );
        let idx = build_index(&[entry], false);
        assert_eq!(idx[0].kind, "mixed x2");
    }

    #[test]
    fn test_kind_empty_blocks() {
        let entry = make_entry_with_blocks(1, vec![]);
        let idx = build_index(&[entry], false);
        assert_eq!(idx[0].kind, "empty");
    }

    // --- preview テスト ---

    #[test]
    fn test_preview_disabled_returns_none() {
        let entry = make_entry_text_content(1, "hello world");
        let idx = build_index(&[entry], false);
        assert!(idx[0].preview.is_none());
    }

    #[test]
    fn test_preview_short_text() {
        let entry = make_entry_text_content(1, "hello");
        let idx = build_index(&[entry], true);
        assert_eq!(idx[0].preview.as_deref(), Some("hello"));
    }

    #[test]
    fn test_preview_truncates_at_80_chars_unicode() {
        // 100文字の日本語 → 先頭80文字のみ
        let long_text: String = "あ".repeat(100);
        let entry = make_entry_text_content(1, &long_text);
        let idx = build_index(&[entry], true);
        let preview = idx[0].preview.as_deref().unwrap();
        assert_eq!(preview.chars().count(), 80);
    }

    #[test]
    fn test_preview_newline_replaced_with_space() {
        let entry = make_entry_text_content(1, "line1\nline2");
        let idx = build_index(&[entry], true);
        assert_eq!(idx[0].preview.as_deref(), Some("line1 line2"));
    }

    #[test]
    fn test_preview_no_message_returns_none() {
        let entry = make_entry_no_message(1);
        let idx = build_index(&[entry], true);
        assert!(idx[0].preview.is_none());
    }

    // --- format_index_table テスト ---

    #[test]
    fn test_format_index_table_header_present() {
        let entries = build_index(&[make_entry_text_content(1, "hello")], true);
        let table = format_index_table("path/to/file", "agent1", "sess1", 1000, &entries, true);
        assert!(table.contains("agent: agent1"));
        assert!(table.contains("session: sess1"));
        assert!(table.contains("file: path/to/file"));
        assert!(table.contains("total_lines: 1"));
        assert!(table.contains("total_bytes: 1000"));
        assert!(table.contains("line"));
        assert!(table.contains("role"));
        assert!(table.contains("kind"));
        assert!(table.contains("preview"));
    }

    #[test]
    fn test_format_index_table_no_preview_column() {
        let entries = build_index(&[make_entry_text_content(1, "hello")], false);
        let table = format_index_table("path/to/file", "agent1", "sess1", 1000, &entries, false);
        // preview 列のヘッダが含まれていないこと
        assert!(!table.contains("preview"));
    }

    #[test]
    fn test_truncate_str_no_truncate_needed() {
        assert_eq!(truncate_str("abc", 10), "abc");
    }

    #[test]
    fn test_truncate_str_exact_length() {
        assert_eq!(truncate_str("abcde", 5), "abcde");
    }

    #[test]
    fn test_truncate_str_over_length() {
        let result = truncate_str("abcdefgh", 5);
        assert_eq!(result.chars().count(), 5);
        assert!(result.ends_with('…'));
    }

    #[test]
    fn test_truncate_str_multibyte_no_panic() {
        // agent_type に日本語が含まれても panic しないこと
        let s = "日本語エージェント種別";
        let result = truncate_str(s, 5);
        // 5文字以内に収まり、末尾が '…' になること
        assert_eq!(result.chars().count(), 5);
        assert!(result.ends_with('…'));
        // 短い場合はそのまま返ること
        let short = "日本語";
        assert_eq!(truncate_str(short, 10), short);
    }
}
