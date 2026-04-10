use crate::domain::log_entry::{ContentBlock, LogEntry, MessageContent};

/// fetch の入力パラメータ
pub struct FetchParams {
    pub start_line: usize,
    pub end_line: usize,
    /// 予算バイト数（呼び出し側で default 200_000 を設定）
    pub max_bytes: usize,
    /// これを超える tool_result block を elide する（呼び出し側で default 8_192）
    pub elide_over_bytes: usize,
    pub include_tool_results: bool,
    /// None = すべての type を返す。Some の場合は一致する type を持つ entry のみ返す
    pub include_types: Option<Vec<String>>,
}

/// fetch の出力。returned_bytes / truncated / next_cursor は Markdown ヘッダに埋め込み済み。
/// 呼び出し側テストからも参照される。
#[allow(dead_code)]
pub struct FetchResult {
    pub markdown: String,
    pub returned_bytes: usize,
    pub truncated: bool,
    pub next_cursor: Option<usize>,
}

/// 指定 line 範囲の entries を Markdown 整形して返す（純粋関数、I/O なし）
pub fn build_fetch_markdown(
    entries: &[LogEntry],
    file_path: &str,
    agent_id: &str,
    params: &FetchParams,
) -> FetchResult {
    // 1. line_no 範囲フィルタ
    let range_filtered: Vec<&LogEntry> = entries
        .iter()
        .filter(|e| e.line_no >= params.start_line && e.line_no <= params.end_line)
        .collect();

    let mut body = String::new();
    let mut used_bytes: usize = 0;
    let mut truncated = false;
    let mut next_cursor: Option<usize> = None;

    for entry in &range_filtered {
        // 2. include_types フィルタ（entry 粒度: 1 つでも該当すれば通す）
        if let Some(ref types) = params.include_types
            && !entry_matches_types(entry, types)
        {
            continue;
        }

        // 3. budget チェック
        let over_budget = used_bytes + entry.raw_line_bytes > params.max_bytes;
        if over_budget && used_bytes > 0 {
            // 既に1件以上取り込み済み: ここで打ち切る
            truncated = true;
            next_cursor = Some(entry.line_no);
            break;
        }
        // over_budget && used_bytes == 0 の場合: 単一エントリが budget を超えるケース。
        // 呼び出し側が next_cursor で再フェッチしても同じエントリを返す無限ループを
        // 防ぐため、このエントリを1件だけ取り込んで前進する（ステップ4で処理）。

        // 4. エントリを Markdown に追加
        let kind = crate::domain::index::compute_kind(entry);
        let ts = entry.timestamp.as_deref().unwrap_or("-");
        body.push_str(&format!(
            "## line {} — {} / {} ({}B, {})\n\n",
            entry.line_no, entry.entry_type, kind, entry.raw_line_bytes, ts
        ));
        body.push_str(&entry_body(entry, params));
        body.push_str("\n\n");

        used_bytes += entry.raw_line_bytes;

        if over_budget {
            // used_bytes == 0 だったケース: 1件取り込み済み。次のカーソルで前進。
            truncated = true;
            next_cursor = Some(entry.line_no + 1);
            break;
        }
    }

    let next_cursor_str = match next_cursor {
        Some(n) => n.to_string(),
        None => "none".to_string(),
    };

    let header = format!(
        "# agent-inspect fetch: {agent_id} (lines {}-{})\n\n**file**: `{file_path}`\n**returned_bytes**: {used_bytes} / **truncated**: {truncated}\n\n---\n\n",
        params.start_line, params.end_line
    );
    let footer = format!("---\n\n**next_cursor**: {next_cursor_str}\n");
    let markdown = format!("{header}{body}{footer}");

    FetchResult {
        markdown,
        returned_bytes: used_bytes,
        truncated,
        next_cursor,
    }
}

// ----------------------------------------------------------------
// Internal helpers
// ----------------------------------------------------------------

/// entry が include_types のいずれかに一致する block を持つか判定する
fn entry_matches_types(entry: &LogEntry, types: &[String]) -> bool {
    let content = entry.message.as_ref().and_then(|m| m.content.as_ref());
    match content {
        None => false,
        Some(MessageContent::Text(_)) => types.iter().any(|t| t == "text"),
        Some(MessageContent::Blocks(blocks)) => blocks.iter().any(|b| {
            let label = block_type_key(b);
            types.iter().any(|t| t == label)
        }),
    }
}

/// ContentBlock の type キー（include_types 照合用、name prefix なし）
fn block_type_key(block: &ContentBlock) -> &'static str {
    match block {
        ContentBlock::Text { .. } => "text",
        ContentBlock::ToolUse { .. } => "tool_use",
        ContentBlock::ToolResult { .. } => "tool_result",
        ContentBlock::Thinking { .. } => "thinking",
    }
}

/// entry の本文を Markdown 文字列として生成する
fn entry_body(entry: &LogEntry, params: &FetchParams) -> String {
    let content = entry.message.as_ref().and_then(|m| m.content.as_ref());
    match content {
        None => String::new(),
        Some(MessageContent::Text(s)) => s.clone(),
        Some(MessageContent::Blocks(blocks)) => {
            let mut parts: Vec<String> = Vec::new();
            for block in blocks {
                parts.push(format_block(block, entry.line_no, params));
            }
            parts.join("\n")
        }
    }
}

/// 1つの ContentBlock を Markdown 文字列に変換する
fn format_block(block: &ContentBlock, line_no: usize, params: &FetchParams) -> String {
    match block {
        ContentBlock::Text { text } => text.clone(),
        ContentBlock::ToolUse { input, .. } => {
            let pretty = serde_json::to_string_pretty(input).unwrap_or_default();
            wrap_with_fence(&pretty, "json")
        }
        ContentBlock::ToolResult { content, .. } => {
            let block_size = block.block_bytes();
            let should_elide = !params.include_tool_results || block_size > params.elide_over_bytes;
            if should_elide {
                let content_str = serde_json::to_string(content).unwrap_or_default();
                let preview: String = content_str.chars().take(80).collect();
                format!(
                    "> **Preview**: `{preview}`\n> Full body omitted (elide_over_bytes={}).\n> Re-fetch with `include_tool_results=true start_line={line_no} end_line={line_no}` to retrieve.",
                    params.elide_over_bytes
                )
            } else {
                let content_str = serde_json::to_string(content).unwrap_or_default();
                wrap_with_fence(&content_str, "")
            }
        }
        ContentBlock::Thinking { thinking, .. } => wrap_with_fence(thinking, ""),
    }
}

/// 本文に含まれる backtick の最長連続数 +1（最低3）で code fence を生成する
pub(crate) fn wrap_with_fence(body: &str, lang: &str) -> String {
    let max_run = longest_backtick_run(body);
    let fence_len = max_run.max(2) + 1; // 最低 3
    let fence = "`".repeat(fence_len);
    format!("{fence}{lang}\n{body}\n{fence}")
}

/// 文字列中の backtick の最長連続数を返す
pub(crate) fn longest_backtick_run(s: &str) -> usize {
    let mut max = 0usize;
    let mut cur = 0usize;
    for c in s.chars() {
        if c == '`' {
            cur += 1;
            if cur > max {
                max = cur;
            }
        } else {
            cur = 0;
        }
    }
    max
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::log_entry::{ContentBlock, LogEntry, Message, MessageContent};

    fn make_entry(line_no: usize, raw_bytes: usize, blocks: Vec<ContentBlock>) -> LogEntry {
        LogEntry {
            entry_type: "assistant".to_string(),
            message: Some(Message {
                role: Some("assistant".to_string()),
                content: Some(MessageContent::Blocks(blocks)),
                usage: None,
            }),
            uuid: None,
            timestamp: Some("2026-04-10T00:00:00Z".to_string()),
            session_id: None,
            parent_uuid: None,
            agent_id: None,
            line_no,
            raw_line_bytes: raw_bytes,
        }
    }

    fn make_text_entry(line_no: usize, raw_bytes: usize, text: &str) -> LogEntry {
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
            raw_line_bytes: raw_bytes,
        }
    }

    fn default_params() -> FetchParams {
        FetchParams {
            start_line: 1,
            end_line: 100,
            max_bytes: 200_000,
            elide_over_bytes: 8_192,
            include_tool_results: true,
            include_types: None,
        }
    }

    // --- 範囲フィルタ ---

    #[test]
    fn test_range_filter_returns_only_specified_lines() {
        let entries = vec![
            make_text_entry(1, 50, "line1"),
            make_text_entry(2, 50, "line2"),
            make_text_entry(3, 50, "line3"),
            make_text_entry(4, 50, "line4"),
            make_text_entry(5, 50, "line5"),
        ];
        let params = FetchParams {
            start_line: 2,
            end_line: 4,
            ..default_params()
        };
        let result = build_fetch_markdown(&entries, "file.jsonl", "agent1", &params);
        assert!(result.markdown.contains("## line 2"));
        assert!(result.markdown.contains("## line 3"));
        assert!(result.markdown.contains("## line 4"));
        assert!(!result.markdown.contains("## line 1"));
        assert!(!result.markdown.contains("## line 5"));
    }

    // --- budget 超過 ---

    #[test]
    fn test_budget_exceeded_sets_truncated_and_next_cursor() {
        let entries = vec![
            make_text_entry(1, 300, "entry1"),
            make_text_entry(2, 300, "entry2"),
            make_text_entry(3, 300, "entry3"),
        ];
        let params = FetchParams {
            max_bytes: 500,
            ..default_params()
        };
        let result = build_fetch_markdown(&entries, "file.jsonl", "agent1", &params);
        assert!(result.truncated);
        assert_eq!(result.next_cursor, Some(2));
        assert!(result.returned_bytes <= 500);
    }

    #[test]
    fn test_no_truncation_within_budget() {
        let entries = vec![
            make_text_entry(1, 100, "entry1"),
            make_text_entry(2, 100, "entry2"),
        ];
        let params = FetchParams {
            max_bytes: 500,
            ..default_params()
        };
        let result = build_fetch_markdown(&entries, "file.jsonl", "agent1", &params);
        assert!(!result.truncated);
        assert!(result.next_cursor.is_none());
    }

    // --- include_tool_results=false ---

    #[test]
    fn test_tool_result_elided_when_include_false() {
        let block = ContentBlock::ToolResult {
            tool_use_id: "id1".to_string(),
            content: serde_json::json!("some result"),
        };
        let entry = make_entry(1, 100, vec![block]);
        let params = FetchParams {
            include_tool_results: false,
            ..default_params()
        };
        let result = build_fetch_markdown(&[entry], "file.jsonl", "agent1", &params);
        assert!(result.markdown.contains("Full body omitted"));
    }

    // --- elide_over_bytes 境界テスト ---

    #[test]
    fn test_tool_result_not_elided_at_exact_threshold() {
        // block_bytes() ちょうどの場合は elide しない（> のみ elide）
        let block = ContentBlock::ToolResult {
            tool_use_id: "id1".to_string(),
            content: serde_json::json!("x"),
        };
        let block_size = block.block_bytes();
        let entry = make_entry(1, 200, vec![block]);
        let params = FetchParams {
            include_tool_results: true,
            elide_over_bytes: block_size, // ちょうど = elide しない
            ..default_params()
        };
        let result = build_fetch_markdown(&[entry], "file.jsonl", "agent1", &params);
        assert!(!result.markdown.contains("Full body omitted"));
    }

    #[test]
    fn test_tool_result_elided_at_threshold_plus_one() {
        let block = ContentBlock::ToolResult {
            tool_use_id: "id1".to_string(),
            content: serde_json::json!("x"),
        };
        let block_size = block.block_bytes();
        let entry = make_entry(1, 200, vec![block]);
        let params = FetchParams {
            include_tool_results: true,
            elide_over_bytes: block_size - 1, // block_size > threshold → elide
            ..default_params()
        };
        let result = build_fetch_markdown(&[entry], "file.jsonl", "agent1", &params);
        assert!(result.markdown.contains("Full body omitted"));
    }

    // --- include_types フィルタ ---

    #[test]
    fn test_include_types_text_only_excludes_tool_use() {
        let entries = vec![
            make_text_entry(1, 50, "text entry"),
            make_entry(
                2,
                100,
                vec![ContentBlock::ToolUse {
                    name: "Bash".to_string(),
                    input: serde_json::json!({}),
                    id: "id1".to_string(),
                }],
            ),
        ];
        let params = FetchParams {
            include_types: Some(vec!["text".to_string()]),
            ..default_params()
        };
        let result = build_fetch_markdown(&entries, "file.jsonl", "agent1", &params);
        assert!(result.markdown.contains("## line 1"));
        assert!(!result.markdown.contains("## line 2"));
    }

    // --- code fence 動的生成 ---

    #[test]
    fn test_wrap_with_fence_no_backticks() {
        let result = wrap_with_fence("hello world", "");
        assert!(result.starts_with("```\n"));
        assert!(result.ends_with("\n```"));
    }

    #[test]
    fn test_wrap_with_fence_three_backtick_run_in_body() {
        // 本文に ``` (3連) があれば fence は4連になる
        let body = "some ```code``` here";
        let result = wrap_with_fence(body, "");
        assert!(
            result.starts_with("````\n"),
            "fence should be 4 backticks, got: {result}"
        );
        assert!(result.ends_with("\n````"));
    }

    #[test]
    fn test_wrap_with_fence_four_backtick_run_in_body() {
        // 本文に ```` (4連) があれば fence は5連になる
        let body = "some ````code```` here";
        let result = wrap_with_fence(body, "");
        assert!(
            result.starts_with("`````\n"),
            "fence should be 5 backticks, got: {result}"
        );
        assert!(result.ends_with("\n`````"));
    }

    #[test]
    fn test_wrap_with_fence_with_lang() {
        let result = wrap_with_fence("{}", "json");
        assert!(result.starts_with("```json\n"));
    }

    // --- longest_backtick_run ---

    #[test]
    fn test_longest_backtick_run_empty() {
        assert_eq!(longest_backtick_run(""), 0);
    }

    #[test]
    fn test_longest_backtick_run_none() {
        assert_eq!(longest_backtick_run("hello"), 0);
    }

    #[test]
    fn test_longest_backtick_run_three() {
        assert_eq!(longest_backtick_run("```"), 3);
    }

    #[test]
    fn test_longest_backtick_run_mixed() {
        // "``" then "````" → max is 4
        assert_eq!(longest_backtick_run("``foo````bar`"), 4);
    }

    // --- 単一エントリが budget を超えるケース ---

    #[test]
    fn test_single_entry_exceeds_budget_still_returned() {
        // 単一エントリが max_bytes を超える場合でも1件取り込まれ、next_cursor が前進する
        let entries = vec![make_text_entry(1, 10000, "big entry")];
        let params = FetchParams {
            max_bytes: 500,
            ..default_params()
        };
        let result = build_fetch_markdown(&entries, "file.jsonl", "agent1", &params);
        assert!(
            result.markdown.contains("## line 1"),
            "1件のエントリが取り込まれるべき"
        );
        assert!(result.truncated, "truncated が true であるべき");
        assert_eq!(
            result.next_cursor,
            Some(2),
            "next_cursor は line_no + 1 = 2 であるべき"
        );
        assert_eq!(
            result.returned_bytes, 10000,
            "returned_bytes はエントリのバイト数と一致するべき"
        );
    }

    #[test]
    fn test_single_entry_exceeds_budget_then_next_is_blocked() {
        // 最初のエントリが budget 超過: line 1 のみ取り込まれ、line 2 は含まれない
        let entries = vec![
            make_text_entry(1, 10000, "big"),
            make_text_entry(2, 100, "small"),
        ];
        let params = FetchParams {
            max_bytes: 500,
            ..default_params()
        };
        let result = build_fetch_markdown(&entries, "file.jsonl", "agent1", &params);
        assert!(
            result.markdown.contains("## line 1"),
            "line 1 は取り込まれるべき"
        );
        assert!(
            !result.markdown.contains("## line 2"),
            "line 2 は取り込まれないべき"
        );
        assert_eq!(
            result.next_cursor,
            Some(2),
            "next_cursor は 2 (line 2 の取得を促す)"
        );
    }

    // --- Markdown ヘッダ構造テスト ---

    #[test]
    fn test_markdown_header_structure() {
        let entries = vec![make_text_entry(1, 50, "hello")];
        let params = FetchParams {
            start_line: 1,
            end_line: 10,
            ..default_params()
        };
        let result = build_fetch_markdown(&entries, "path/to/file", "myagent", &params);
        assert!(
            result
                .markdown
                .contains("# agent-inspect fetch: myagent (lines 1-10)")
        );
        assert!(result.markdown.contains("**file**: `path/to/file`"));
        assert!(result.markdown.contains("**truncated**: false"));
        assert!(result.markdown.contains("**next_cursor**: none"));
    }
}
