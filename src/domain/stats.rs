use serde::Serialize;

use crate::domain::log_entry::{ContentBlock, LogEntry, MessageContent};

/// content block の種別別カウント・バイト集計
#[derive(Debug, Clone, Serialize, Default)]
pub struct ContentBlockStats {
    pub text_count: usize,
    pub tool_use_count: usize,
    pub tool_result_count: usize,
    pub thinking_count: usize,
    pub text_bytes: usize,
    pub tool_use_bytes: usize,
    pub tool_result_bytes: usize,
    pub thinking_bytes: usize,
}

/// バイト数上位のブロック情報
#[derive(Debug, Clone, Serialize)]
pub struct LargeBlock {
    pub line_no: usize,
    pub bytes: usize,
    pub r#type: String,
    pub tool_name: Option<String>,
    pub preview: String,
}

/// (bytes, line_no, type_key, tool_name, preview)
type BlockRecord = (usize, usize, String, Option<String>, String);

/// エントリ群からブロックリストと ContentBlockStats を収集する
fn collect_blocks(entries: &[LogEntry]) -> (ContentBlockStats, Vec<BlockRecord>) {
    let mut stats = ContentBlockStats::default();
    let mut block_list: Vec<BlockRecord> = Vec::new();

    for entry in entries {
        let content = entry.message.as_ref().and_then(|m| m.content.as_ref());
        let blocks = match content {
            None => continue,
            Some(MessageContent::Text(_)) => continue,
            Some(MessageContent::Blocks(b)) => b,
        };

        for block in blocks.iter() {
            let b = block.block_bytes();
            let (type_key, tool_name, preview) = match block {
                ContentBlock::Text { text } => {
                    stats.text_count += 1;
                    stats.text_bytes += b;
                    ("text".to_string(), None, text.chars().take(80).collect())
                }
                ContentBlock::ToolUse { name, input, .. } => {
                    stats.tool_use_count += 1;
                    stats.tool_use_bytes += b;
                    let p: String = serde_json::to_string(input)
                        .unwrap_or_default()
                        .chars()
                        .take(80)
                        .collect();
                    ("tool_use".to_string(), Some(name.clone()), p)
                }
                ContentBlock::ToolResult { content: c, .. } => {
                    stats.tool_result_count += 1;
                    stats.tool_result_bytes += b;
                    let p: String = serde_json::to_string(c)
                        .unwrap_or_default()
                        .chars()
                        .take(80)
                        .collect();
                    ("tool_result".to_string(), None, p)
                }
                ContentBlock::Thinking { thinking, .. } => {
                    stats.thinking_count += 1;
                    stats.thinking_bytes += b;
                    (
                        "thinking".to_string(),
                        None,
                        thinking.chars().take(80).collect(),
                    )
                }
            };
            block_list.push((b, entry.line_no, type_key, tool_name, preview));
        }
    }

    (stats, block_list)
}

/// ブロックリストをバイト降順にソートして top 5 を LargeBlock に変換する
fn build_large_blocks(mut block_list: Vec<BlockRecord>) -> Vec<LargeBlock> {
    block_list.sort_by(|a, b| b.0.cmp(&a.0));
    block_list
        .into_iter()
        .take(5)
        .map(
            |(bytes, line_no, type_key, tool_name, preview)| LargeBlock {
                line_no,
                bytes,
                r#type: type_key,
                tool_name,
                preview,
            },
        )
        .collect()
}

pub fn compute_agent_detail_stats(entries: &[LogEntry]) -> (ContentBlockStats, Vec<LargeBlock>) {
    let (stats, block_list) = collect_blocks(entries);
    let large_blocks = build_large_blocks(block_list);
    (stats, large_blocks)
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::log_entry::{ContentBlock, Message, MessageContent};

    fn make_entries_mixed() -> Vec<LogEntry> {
        vec![
            LogEntry {
                entry_type: "assistant".to_string(),
                message: Some(Message {
                    role: Some("assistant".to_string()),
                    content: Some(MessageContent::Blocks(vec![
                        ContentBlock::Text {
                            text: "hello".to_string(),
                        },
                        ContentBlock::ToolUse {
                            name: "Bash".to_string(),
                            input: serde_json::json!({"command": "ls"}),
                            id: "id1".to_string(),
                        },
                    ])),
                    usage: None,
                }),
                line_no: 1,
                raw_line_bytes: 200,
                ..Default::default()
            },
            LogEntry {
                entry_type: "user".to_string(),
                message: Some(Message {
                    role: Some("user".to_string()),
                    content: Some(MessageContent::Blocks(vec![ContentBlock::ToolResult {
                        tool_use_id: "id1".to_string(),
                        content: serde_json::json!("result output"),
                    }])),
                    usage: None,
                }),
                line_no: 2,
                raw_line_bytes: 100,
                ..Default::default()
            },
        ]
    }

    #[test]
    fn test_compute_agent_detail_stats_counts() {
        let entries = make_entries_mixed();
        let (stats, _) = compute_agent_detail_stats(&entries);
        assert_eq!(stats.text_count, 1);
        assert_eq!(stats.tool_use_count, 1);
        assert_eq!(stats.tool_result_count, 1);
        assert_eq!(stats.thinking_count, 0);
    }

    #[test]
    fn test_compute_agent_detail_stats_top_5_limit() {
        // 6ブロックを生成して top 5 のみ返ることを確認
        let blocks: Vec<ContentBlock> = (0..6)
            .map(|i| ContentBlock::Text {
                text: "x".repeat(i * 10 + 10),
            })
            .collect();

        let entry = LogEntry {
            entry_type: "assistant".to_string(),
            message: Some(Message {
                role: Some("assistant".to_string()),
                content: Some(MessageContent::Blocks(blocks)),
                usage: None,
            }),
            line_no: 1,
            raw_line_bytes: 500,
            ..Default::default()
        };

        let (_, large_blocks) = compute_agent_detail_stats(&[entry]);
        assert_eq!(large_blocks.len(), 5);
        // 先頭は最大バイトのブロック
        assert!(
            large_blocks[0].bytes >= large_blocks[1].bytes,
            "blocks should be sorted by bytes descending"
        );
    }

    #[test]
    fn test_compute_agent_detail_stats_bytes_descending_order() {
        let entries = make_entries_mixed();
        let (_, large_blocks) = compute_agent_detail_stats(&entries);
        // 複数ある場合は降順
        for w in large_blocks.windows(2) {
            assert!(
                w[0].bytes >= w[1].bytes,
                "large_blocks not sorted descending: {} < {}",
                w[0].bytes,
                w[1].bytes
            );
        }
    }
}
