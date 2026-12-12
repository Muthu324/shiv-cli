use crate::tokens::count_tokens;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::OnceLock;

fn ansi_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
            .expect("valid ANSI escape regex")
    })
}

fn noisy_progress_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(?:compiling|downloading|fetching|updating|blocking waiting for file lock|npm warn|npm notice|\[=*>?\s*\]|\d{1,3}%\|)",
        )
        .expect("valid progress noise regex")
    })
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct CompressionStats {
    pub original_chars: usize,
    pub compressed_chars: usize,
    pub original_tokens: u64,
    pub compressed_tokens: u64,
    pub whitespace_chars_removed: usize,
    pub ansi_chars_removed: usize,
    pub noise_lines_collapsed: usize,
    pub blank_lines_removed: usize,
    pub duplicate_blocks_collapsed: usize,
}

impl CompressionStats {
    pub fn tokens_saved(&self) -> u64 {
        self.original_tokens.saturating_sub(self.compressed_tokens)
    }

    pub fn merge(&mut self, other: &CompressionStats) {
        self.original_chars += other.original_chars;
        self.compressed_chars += other.compressed_chars;
        self.original_tokens += other.original_tokens;
        self.compressed_tokens += other.compressed_tokens;
        self.whitespace_chars_removed += other.whitespace_chars_removed;
        self.ansi_chars_removed += other.ansi_chars_removed;
        self.noise_lines_collapsed += other.noise_lines_collapsed;
        self.blank_lines_removed += other.blank_lines_removed;
        self.duplicate_blocks_collapsed += other.duplicate_blocks_collapsed;
    }
}

/// Strips ANSI escape codes, carriage-return progress overwrites, trailing whitespace,
/// excessive blank-line runs, and repetitive consecutive tool noise while preserving
/// leading code indentation intact.
pub fn compress_text(input: &str) -> (String, CompressionStats) {
    let original_chars = input.len();
    let original_tokens = count_tokens(input);

    // 1. Strip ANSI escape sequences
    let no_ansi = ansi_regex().replace_all(input, "");
    let ansi_chars_removed = original_chars.saturating_sub(no_ansi.len());

    // 2. Normalize CRLF and resolve carriage-return progress bar overwrites (`step1\rstep2` -> `step2`)
    let normalized = no_ansi.replace("\r\n", "\n");
    let mut cleaned_lines: Vec<String> = Vec::new();
    let mut whitespace_chars_removed = 0usize;
    let mut blank_run = 0usize;
    let mut blank_lines_removed = 0usize;

    for raw_line in normalized.split('\n') {
        let resolved = if raw_line.contains('\r') {
            raw_line
                .rsplit('\r')
                .find(|seg| !seg.trim().is_empty())
                .unwrap_or("")
        } else {
            raw_line
        };

        let trimmed_end = resolved.trim_end_matches([' ', '\t']);
        whitespace_chars_removed += resolved.len().saturating_sub(trimmed_end.len());

        if trimmed_end.is_empty() {
            blank_run += 1;
            if blank_run <= 1 {
                cleaned_lines.push(String::new());
            } else {
                blank_lines_removed += 1;
            }
        } else {
            blank_run = 0;
            cleaned_lines.push(trimmed_end.to_string());
        }
    }

    // 3. Collapse runs of identical lines (3+ repeats) and noisy build/download progress bursts
    let mut out_lines: Vec<String> = Vec::with_capacity(cleaned_lines.len());
    let mut noise_lines_collapsed = 0usize;
    let mut i = 0usize;

    while i < cleaned_lines.len() {
        let line = &cleaned_lines[i];

        // Identical consecutive non-empty lines
        if !line.is_empty() {
            let mut j = i + 1;
            while j < cleaned_lines.len() && cleaned_lines[j] == *line {
                j += 1;
            }
            let run_len = j - i;
            if run_len >= 3 {
                out_lines.push(line.clone());
                out_lines.push(format!("... [repeated {} more times]", run_len - 1));
                noise_lines_collapsed += run_len - 1;
                i = j;
                continue;
            }
        }

        // Consecutive noisy progress lines (e.g. 40 lines of `Compiling crate v0.1...`)
        if noisy_progress_regex().is_match(line) {
            let mut j = i + 1;
            while j < cleaned_lines.len() && noisy_progress_regex().is_match(&cleaned_lines[j]) {
                j += 1;
            }
            let run_len = j - i;
            if run_len >= 4 {
                out_lines.push(cleaned_lines[i].clone());
                out_lines.push(format!(
                    "... [collapsed {} repetitive build/progress lines]",
                    run_len - 2
                ));
                out_lines.push(cleaned_lines[j - 1].clone());
                noise_lines_collapsed += run_len - 2;
                i = j;
                continue;
            }
        }

        out_lines.push(line.clone());
        i += 1;
    }

    let compressed = out_lines.join("\n").trim().to_string();
    let compressed_chars = compressed.len();
    let compressed_tokens = count_tokens(&compressed);

    let stats = CompressionStats {
        original_chars,
        compressed_chars,
        original_tokens,
        compressed_tokens,
        whitespace_chars_removed,
        ansi_chars_removed,
        noise_lines_collapsed,
        blank_lines_removed,
        duplicate_blocks_collapsed: 0,
    };

    (compressed, stats)
}

fn sha256_str(s: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(s.as_bytes());
    hex::encode(hasher.finalize())
}

/// Compresses dead whitespace, tool noise, and duplicate earlier tool outputs in an
/// Anthropic Messages API or OpenAI/OpenRouter Chat Completions JSON request body.
pub fn compress_api_payload(payload: &mut Value) -> CompressionStats {
    let mut total = CompressionStats::default();

    // Compress system prompt string or block array if whitespace-heavy
    if let Some(sys) = payload.get_mut("system") {
        compress_value_text_fields(sys, &mut total);
    }

    let Some(messages) = payload.get_mut("messages").and_then(Value::as_array_mut) else {
        return total;
    };

    // Walk in reverse so we KEEP the newest copy of any repeated large tool output
    // and collapse identical older duplicates (>= 400 chars).
    let mut seen_large_tool_hashes: HashSet<String> = HashSet::new();

    for msg in messages.iter_mut().rev() {
        let role = msg
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        if role == "tool" {
            if let Some(Value::String(content)) = msg.get_mut("content") {
                let raw_len = content.len();
                let (mut next, mut st) = compress_text(content);
                if raw_len >= 300 && next.len() >= 60 {
                    let h = sha256_str(&next);
                    if seen_large_tool_hashes.contains(&h) {
                        let stub = format!(
                            "[shiv-cli: duplicate tool output ({raw_len} chars) omitted — newer identical copy kept]"
                        );
                        st.compressed_chars = stub.len();
                        st.compressed_tokens = count_tokens(&stub);
                        st.duplicate_blocks_collapsed += 1;
                        next = stub;
                    } else {
                        seen_large_tool_hashes.insert(h);
                    }
                }
                *content = next;
                total.merge(&st);
            }
            continue;
        }

        if let Some(content) = msg.get_mut("content") {
            match content {
                Value::String(s) => {
                    let (next, st) = compress_text(s);
                    *s = next;
                    total.merge(&st);
                }
                Value::Array(blocks) => {
                    for block in blocks.iter_mut().rev() {
                        let btype = block
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if btype == "tool_result" {
                            if let Some(c) = block.get_mut("content") {
                                compress_tool_result_block(
                                    c,
                                    &mut seen_large_tool_hashes,
                                    &mut total,
                                );
                            }
                        } else if btype == "text" {
                            if let Some(text_val) = block.get_mut("text") {
                                if let Some(s) = text_val.as_str() {
                                    let (next, st) = compress_text(s);
                                    *text_val = Value::String(next);
                                    total.merge(&st);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    total
}

fn compress_tool_result_block(
    content: &mut Value,
    seen_hashes: &mut HashSet<String>,
    total: &mut CompressionStats,
) {
    match content {
        Value::String(s) => {
            let raw_len = s.len();
            let (mut next, mut st) = compress_text(s);
            if raw_len >= 300 && next.len() >= 60 {
                let h = sha256_str(&next);
                if seen_hashes.contains(&h) {
                    let stub = format!(
                        "[shiv-cli: duplicate tool_result ({raw_len} chars) omitted — newer identical copy kept]"
                    );
                    st.compressed_chars = stub.len();
                    st.compressed_tokens = count_tokens(&stub);
                    st.duplicate_blocks_collapsed += 1;
                    next = stub;
                } else {
                    seen_hashes.insert(h);
                }
            }
            *s = next;
            total.merge(&st);
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                if let Some(text_val) = item.get_mut("text") {
                    if let Some(s) = text_val.as_str() {
                        let (mut next, mut st) = compress_text(s);
                        let raw_len = s.len();
                        if raw_len >= 300 && next.len() >= 60 {
                            let h = sha256_str(&next);
                            if seen_hashes.contains(&h) {
                                let stub = format!(
                                    "[shiv-cli: duplicate tool_result ({raw_len} chars) omitted — newer identical copy kept]"
                                );
                                st.compressed_chars = stub.len();
                                st.compressed_tokens = count_tokens(&stub);
                                st.duplicate_blocks_collapsed += 1;
                                next = stub;
                            } else {
                                seen_hashes.insert(h);
                            }
                        }
                        *text_val = Value::String(next);
                        total.merge(&st);
                    }
                }
            }
        }
        _ => {}
    }
}

fn compress_value_text_fields(val: &mut Value, total: &mut CompressionStats) {
    match val {
        Value::String(s) => {
            let (next, st) = compress_text(s);
            *s = next;
            total.merge(&st);
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                if let Some(text_val) = item.get_mut("text") {
                    if let Some(s) = text_val.as_str() {
                        let (next, st) = compress_text(s);
                        *text_val = Value::String(next);
                        total.merge(&st);
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strips_ansi_trailing_whitespace_and_progress_noise_while_keeping_indent() {
        let raw = "\x1b[32mCompiling foo v0.1\x1b[0m   \n\
                   Compiling bar v0.2   \n\
                   Compiling baz v0.3\n\
                   Compiling qux v0.4\n\
                   Compiling quux v0.5\n\n\n\n\
                   def add(a, b):\n    return a + b   \n\
                   warn: retrying\nwarn: retrying\nwarn: retrying\nwarn: retrying\n";
        let (out, stats) = compress_text(raw);
        assert!(!out.contains("\x1b["));
        assert!(out.contains("    return a + b"));
        assert!(out.contains("collapsed 3 repetitive build/progress lines"));
        assert!(out.contains("repeated 3 more times"));
        assert!(stats.tokens_saved() > 0);
        assert!(stats.ansi_chars_removed > 0);
        assert!(stats.noise_lines_collapsed >= 6);
    }

    #[test]
    fn deduplicates_older_identical_anthropic_tool_results_and_keeps_latest() {
        let big_file = "fn main() { println!(\"hello\"); }\n".repeat(25);
        let mut req = json!({
            "model": "claude-sonnet-4-6",
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "tool_result", "tool_use_id": "1", "content": big_file }
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        { "type": "tool_result", "tool_use_id": "2", "content": "short ok" }
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        { "type": "tool_result", "tool_use_id": "3", "content": big_file }
                    ]
                }
            ]
        });

        let stats = compress_api_payload(&mut req);
        assert_eq!(stats.duplicate_blocks_collapsed, 1);
        assert!(stats.tokens_saved() > 50);

        let msgs = req["messages"].as_array().unwrap();
        let oldest = msgs[0]["content"][0]["content"].as_str().unwrap();
        let newest = msgs[2]["content"][0]["content"].as_str().unwrap();
        assert!(oldest.contains("duplicate tool_result"));
        assert!(newest.contains("fn main()"));
    }
}
