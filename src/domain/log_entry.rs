use serde::{Deserialize, Serialize};

/// JSONL 1行のトップレベル型
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct LogEntry {
    #[serde(rename = "type")]
    pub entry_type: String,
    pub message: Option<Message>,
    pub uuid: Option<String>,
    pub timestamp: Option<String>,
    #[serde(rename = "sessionId")]
    pub session_id: Option<String>,
    #[serde(rename = "parentUuid")]
    pub parent_uuid: Option<String>,
    #[serde(rename = "agentId")]
    pub agent_id: Option<String>,
    /// 1-based JSONL physical line number (not persisted via serde)
    #[serde(skip, default)]
    pub line_no: usize,
    /// UTF-8 byte length of the raw line, excluding trailing \n (not persisted via serde)
    #[serde(skip, default)]
    pub raw_line_bytes: usize,
}

/// API usage（assistantエントリに付属）
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub output_tokens: u64,
}

/// messageフィールドの型
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Message {
    pub role: Option<String>,
    pub content: Option<MessageContent>,
    pub usage: Option<Usage>,
}

/// content フィールドの union型
/// Blocks を先に定義すること（String は何でもマッチするため）
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Blocks(Vec<ContentBlock>),
    Text(String),
}

impl Default for MessageContent {
    fn default() -> Self {
        MessageContent::Text(String::new())
    }
}

/// content配列の各要素
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "type")]
pub enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "tool_use")]
    ToolUse {
        name: String,
        input: serde_json::Value,
        #[allow(dead_code)]
        id: String,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        #[allow(dead_code)]
        tool_use_id: String,
        #[allow(dead_code)]
        content: serde_json::Value,
    },
    #[serde(rename = "thinking")]
    Thinking {
        thinking: String,
        #[serde(default)]
        #[allow(dead_code)]
        signature: Option<String>,
    },
}

impl ContentBlock {
    /// JSON表現としてのバイト数を返す（serde_json::to_vec による計算）
    #[allow(dead_code)]
    pub fn block_bytes(&self) -> usize {
        serde_json::to_vec(self).map(|v| v.len()).unwrap_or(0)
    }

    /// block の種別ラベルを返す
    /// - Text → "text"
    /// - ToolUse → "tool_use:<name>"
    /// - ToolResult → "tool_result"
    /// - Thinking → "thinking"
    #[allow(dead_code)]
    pub fn kind_label(&self) -> String {
        match self {
            ContentBlock::Text { .. } => "text".to_string(),
            ContentBlock::ToolUse { name, .. } => format!("tool_use:{name}"),
            ContentBlock::ToolResult { .. } => "tool_result".to_string(),
            ContentBlock::Thinking { .. } => "thinking".to_string(),
        }
    }
}

/// meta.json 用型
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct AgentMeta {
    #[serde(rename = "agentType")]
    pub agent_type: String,
    pub description: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_message_content_blocks_priority() {
        // JSON配列はBlocksとして解析されることを確認（Textより先に試行）
        let json = r#"[{"type":"text","text":"hello"}]"#;
        let result: MessageContent = serde_json::from_str(json).expect("parse failed");
        assert!(
            matches!(result, MessageContent::Blocks(_)),
            "Vec<ContentBlock> should be parsed as Blocks variant"
        );
        if let MessageContent::Blocks(blocks) = result {
            assert_eq!(blocks.len(), 1);
            assert!(matches!(&blocks[0], ContentBlock::Text { text } if text == "hello"));
        }
    }

    #[test]
    fn test_message_content_text_fallback() {
        // プレーンStringがText variantにデシリアライズされることを確認
        let json = r#""plain text content""#;
        let result: MessageContent = serde_json::from_str(json).expect("parse failed");
        assert!(
            matches!(result, MessageContent::Text(_)),
            "plain string should be parsed as Text variant"
        );
        if let MessageContent::Text(s) = result {
            assert_eq!(s, "plain text content");
        }
    }

    #[test]
    fn test_progress_entry_has_no_message() {
        // type=progressの行がmessage=Noneでパースされることを確認
        let json = r#"{
            "type": "progress",
            "data": {"type": "hook_progress", "hookEvent": "PostToolUse"},
            "parentToolUseID": "abc123",
            "toolUseID": "def456",
            "timestamp": "2026-03-23T13:34:47.042Z"
        }"#;
        let entry: LogEntry = serde_json::from_str(json).expect("parse failed");
        assert_eq!(entry.entry_type, "progress");
        assert!(
            entry.message.is_none(),
            "progress entry should have no message field"
        );
    }

    #[test]
    fn test_thinking_variant_parse() {
        // thinking blockを含むJSONLがContentBlock::Thinkingとしてパースされることを確認
        let json = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"sample thinking text","signature":"abc123"}]}}"#;
        let entry: LogEntry = serde_json::from_str(json).expect("parse failed");
        assert_eq!(entry.entry_type, "assistant");
        let message = entry.message.expect("message should be present");
        let content = message.content.expect("content should be present");
        if let MessageContent::Blocks(blocks) = content {
            assert_eq!(blocks.len(), 1);
            assert!(
                matches!(&blocks[0], ContentBlock::Thinking { thinking, .. } if thinking == "sample thinking text"),
                "block should be Thinking variant with correct text"
            );
        } else {
            panic!("content should be Blocks variant");
        }
    }

    #[test]
    fn test_thinking_variant_parse_without_signature() {
        // signature フィールドが省略されていても正しくパースされること
        let json = r#"{"type":"thinking","thinking":"no sig text"}"#;
        let block: ContentBlock = serde_json::from_str(json).expect("parse failed");
        assert!(
            matches!(&block, ContentBlock::Thinking { thinking, signature } if thinking == "no sig text" && signature.is_none()),
            "Thinking block without signature should parse correctly"
        );
    }

    #[test]
    fn test_kind_label() {
        assert_eq!(
            ContentBlock::Text {
                text: "hello".to_string()
            }
            .kind_label(),
            "text"
        );
        assert_eq!(
            ContentBlock::ToolUse {
                name: "Bash".to_string(),
                input: serde_json::Value::Null,
                id: "id1".to_string(),
            }
            .kind_label(),
            "tool_use:Bash"
        );
        assert_eq!(
            ContentBlock::ToolResult {
                tool_use_id: "id1".to_string(),
                content: serde_json::Value::Null,
            }
            .kind_label(),
            "tool_result"
        );
        assert_eq!(
            ContentBlock::Thinking {
                thinking: "t".to_string(),
                signature: None,
            }
            .kind_label(),
            "thinking"
        );
    }

    #[test]
    fn test_block_bytes_text() {
        let block = ContentBlock::Text {
            text: "hello".to_string(),
        };
        let bytes = block.block_bytes();
        // {"type":"text","text":"hello"} のバイト数
        let expected = serde_json::to_vec(&block).unwrap().len();
        assert_eq!(bytes, expected);
        assert!(bytes > 0);
    }

    #[test]
    fn test_block_bytes_tool_use() {
        let block = ContentBlock::ToolUse {
            name: "Bash".to_string(),
            input: serde_json::json!({"command": "ls -la"}),
            id: "toolu_01".to_string(),
        };
        let bytes = block.block_bytes();
        let expected = serde_json::to_vec(&block).unwrap().len();
        assert_eq!(bytes, expected);
        assert!(bytes > 0);
    }

    #[test]
    fn test_log_entry_line_fields_default_zero() {
        // serde で LogEntry をデシリアライズしても line_no / raw_line_bytes は 0 のまま
        let json = r#"{"type":"user"}"#;
        let entry: LogEntry = serde_json::from_str(json).expect("parse failed");
        assert_eq!(entry.line_no, 0);
        assert_eq!(entry.raw_line_bytes, 0);
    }
}
