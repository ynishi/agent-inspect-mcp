use serde::Deserialize;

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
#[derive(Debug, Clone, Deserialize)]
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
}
