use crate::compress::compress_text;
use crate::log::{SessionLogEntry, default_sessions_dir, sha256_hex};
use crate::tokens::{count_tokens, estimate_cost_usd};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct BloatBreakdown {
    pub dead_whitespace_tokens: u64,
    pub noise_and_ansi_tokens: u64,
    pub duplicate_context_tokens: u64,
}

impl BloatBreakdown {
    pub fn total_bloat_tokens(&self) -> u64 {
        self.dead_whitespace_tokens + self.noise_and_ansi_tokens + self.duplicate_context_tokens
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionReport {
    pub source: String,
    pub session_name: String,
    pub path: PathBuf,
    pub turns: usize,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub estimated_usd: f64,
    pub bloat: BloatBreakdown,
    pub compressible_tokens: u64,
    pub estimated_savings_usd: f64,
    /// True when token counts came from re-estimation rather than provider usage.
    pub usage_is_estimate: bool,
}

impl SessionReport {
    pub fn bloat_pct(&self) -> f64 {
        if self.total_tokens == 0 {
            0.0
        } else {
            ((self.bloat.total_bloat_tokens() as f64 / self.total_tokens as f64) * 100.0).min(100.0)
        }
    }
}

/// Candidate source directories for Claude Code, Cursor, and Shiv-CLI sessions.
///
/// Pure and testable: paths are derived from the supplied home directory and a
/// closure for environment variables, so tests can use synthetic Windows-like
/// roots without touching the real environment.
///
/// Documented behavior:
/// - Claude Code: `~/.claude/projects` on every platform (`%USERPROFILE%\.claude\projects`
///   on Windows); relocated by `CLAUDE_CONFIG_DIR`.
/// - Cursor CLI: `~/.cursor/projects` (includes `agent-transcripts/**/*.jsonl`).
/// - Cursor IDE: `%APPDATA%\Cursor\User\workspaceStorage` (Windows),
///   `~/Library/Application Support/Cursor/User/workspaceStorage` (macOS),
///   `~/.config/Cursor/User/workspaceStorage` (Linux). IDE chats live mostly in
///   SQLite databases (`state.vscdb`) and are NOT parsed; only loose `.jsonl`/`.json`
///   files found here are scanned.
/// - Shiv-CLI proxy logs: `~/.shiv-cli/sessions` (or `$SHIV_CLI_HOME/sessions`).
fn session_source_paths(
    home: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Vec<(&'static str, PathBuf, usize, &'static [&'static str])> {
    let mut out: Vec<(&'static str, PathBuf, usize, &'static [&'static str])> = Vec::new();

    // 1. Claude Code transcripts (`~/.claude/projects/**/*.jsonl`)
    let claude_base = env("CLAUDE_CONFIG_DIR")
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"));
    out.push(("claude-code", claude_base.join("projects"), 4, &["jsonl"]));

    // 2. Cursor CLI transcripts (`~/.cursor/projects/**` — includes agent-transcripts)
    out.push((
        "cursor",
        home.join(".cursor").join("projects"),
        6,
        &["jsonl", "json"],
    ));

    // 2b. Cursor IDE storage (JSONL under workspace/global storage; SQLite is not parsed)
    if let Some(appdata) = env("APPDATA").filter(|s| !s.trim().is_empty()) {
        let cursor_user = PathBuf::from(appdata).join("Cursor").join("User");
        out.push((
            "cursor",
            cursor_user.join("workspaceStorage"),
            4,
            &["jsonl", "json"],
        ));
        out.push((
            "cursor",
            cursor_user.join("globalStorage"),
            2,
            &["jsonl", "json"],
        ));
    }
    out.push((
        "cursor",
        home.join("Library")
            .join("Application Support")
            .join("Cursor")
            .join("User")
            .join("workspaceStorage"),
        5,
        &["jsonl", "json"],
    ));
    // Respect XDG if set (Linux)
    let xdg = env("XDG_CONFIG_HOME").filter(|s| !s.trim().is_empty());
    let cursor_linux_base = xdg
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    out.push((
        "cursor",
        cursor_linux_base
            .join("Cursor")
            .join("User")
            .join("workspaceStorage"),
        5,
        &["jsonl", "json"],
    ));

    // 3. Shiv-CLI local proxy logs (`~/.shiv-cli/sessions/*.jsonl`)
    out.push(("shiv-cli", default_sessions_dir(), 2, &["jsonl"]));

    out
}

/// Walks source directories for Claude Code, Cursor, and Shiv-CLI sessions.
/// `home` and `env` are injectable so the path resolution logic is unit-testable
/// on any platform; the default caller uses the real environment.
pub fn discover_sessions_for(
    home: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();

    for (source, dir, depth, exts) in session_source_paths(home, env) {
        if !dir.is_dir() {
            continue;
        }
        let canon = dir.canonicalize().unwrap_or_else(|_| dir.clone());
        if !seen_dirs.insert(canon) {
            continue;
        }
        walk_files(&dir, depth, exts, &mut |p| {
            found.push((source.to_string(), p));
        });
    }

    // Newest modified first
    found.sort_by_key(|(_, p)| {
        fs::metadata(p)
            .and_then(|m| m.modified())
            .map(std::cmp::Reverse)
            .unwrap_or(std::cmp::Reverse(std::time::SystemTime::UNIX_EPOCH))
    });
    found
}

/// Discovers local Claude Code, Cursor, and Shiv-CLI session logs in standard home directories.
pub fn discover_local_sessions() -> Vec<(String, PathBuf)> {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    discover_sessions_for(home.as_path(), &|k| std::env::var(k).ok())
}

fn walk_files(dir: &Path, max_depth: usize, exts: &[&str], out: &mut dyn FnMut(PathBuf)) {
    if max_depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_files(&path, max_depth - 1, exts, out);
        } else if path.is_file() {
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if exts.iter().any(|allowed| ext.eq_ignore_ascii_case(allowed)) {
                    out(path);
                }
            }
        }
    }
}

/// Inspects an individual text block and accumulates whitespace/noise/duplicate bloat metrics.
fn inspect_block_bloat(
    text: &str,
    seen_large_hashes: &mut HashSet<String>,
    bloat: &mut BloatBreakdown,
    compressible_tokens: &mut u64,
) {
    if text.trim().is_empty() {
        return;
    }
    let (compressed, stats) = compress_text(text);
    let saved = stats.tokens_saved();
    if saved > 0 {
        *compressible_tokens += saved;
        if stats.ansi_chars_removed > 0 || stats.noise_lines_collapsed > 0 {
            let ws_part = (stats.whitespace_chars_removed / 4) as u64;
            let ws_capped = ws_part.min(saved);
            bloat.dead_whitespace_tokens += ws_capped;
            bloat.noise_and_ansi_tokens += saved.saturating_sub(ws_capped);
        } else {
            bloat.dead_whitespace_tokens += saved;
        }
    }

    // Track repeated large context blocks (>= 300 chars) sent across turns
    if text.len() >= 300 && compressed.len() >= 60 {
        let digest = sha256_hex(compressed.as_bytes());
        if !seen_large_hashes.insert(digest) {
            let dup_tok = count_tokens(text).max(count_tokens(&compressed));
            bloat.duplicate_context_tokens += dup_tok;
            *compressible_tokens += dup_tok.saturating_sub(20);
        }
    }
}

/// Extracts all text segments from an Anthropic or OpenAI `content` JSON value.
pub fn extract_content_blocks(content: &Value, out: &mut Vec<String>) {
    match content {
        Value::String(s) if !s.is_empty() => out.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                if let Some(t) = item.get("text").and_then(Value::as_str) {
                    out.push(t.to_string());
                } else if let Some(inner) = item.get("content") {
                    extract_content_blocks(inner, out);
                } else if let Some(input) = item.get("input") {
                    if let Ok(s) = serde_json::to_string(input) {
                        out.push(s);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Analyzes an Anthropic/OpenAI JSON request payload in real time (used by `shiv proxy`).
pub fn analyze_request_bloat(payload: &Value) -> (u64, BloatBreakdown) {
    let mut bloat = BloatBreakdown::default();
    let mut compressible = 0u64;
    let mut seen = HashSet::new();
    let mut total_in = 0u64;

    if let Some(sys) = payload.get("system") {
        let mut blocks = Vec::new();
        extract_content_blocks(sys, &mut blocks);
        for b in blocks {
            total_in += count_tokens(&b);
            inspect_block_bloat(&b, &mut seen, &mut bloat, &mut compressible);
        }
    }

    if let Some(msgs) = payload.get("messages").and_then(Value::as_array) {
        for m in msgs {
            if let Some(content) = m.get("content") {
                let mut blocks = Vec::new();
                extract_content_blocks(content, &mut blocks);
                for b in blocks {
                    total_in += count_tokens(&b);
                    inspect_block_bloat(&b, &mut seen, &mut bloat, &mut compressible);
                }
            }
        }
    }

    (total_in, bloat)
}

/// Analyzes a Claude Code JSONL, Cursor JSON/JSONL, or Shiv-CLI JSONL session file.
pub fn analyze_session_file(source: &str, path: &Path) -> Result<SessionReport> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read session file {}", path.display()))?;
    let session_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("session")
        .to_string();

    let mut turns = 0usize;
    let mut model = String::new();
    let mut reported_in = 0u64;
    let mut reported_out = 0u64;
    let mut estimated_in = 0u64;
    let mut estimated_out = 0u64;
    let mut bloat = BloatBreakdown::default();
    let mut compressible_tokens = 0u64;
    let mut seen_large_hashes: HashSet<String> = HashSet::new();

    // Check if the whole file is a single JSON object (e.g. Cursor chatSession JSON)
    // A file with newlines is JSONL, even if it has only one line after trimming
    let trimmed = raw.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') && !raw.contains('\n') {
        if let Ok(doc) = serde_json::from_str::<Value>(trimmed) {
            if let Some(reqs) = doc.get("requests").and_then(Value::as_array) {
                for req in reqs {
                    turns += 1;
                    if model.is_empty() {
                        if let Some(m) = req.get("modelId").and_then(Value::as_str) {
                            model = m.to_string();
                        }
                    }
                    if let Some(msg) = req
                        .get("message")
                        .and_then(|m| m.get("text"))
                        .and_then(Value::as_str)
                    {
                        estimated_in += count_tokens(msg);
                        inspect_block_bloat(
                            msg,
                            &mut seen_large_hashes,
                            &mut bloat,
                            &mut compressible_tokens,
                        );
                    }
                    if let Some(resp) = req.get("response").and_then(Value::as_array) {
                        for part in resp {
                            if let Some(val) = part.get("value").and_then(Value::as_str) {
                                estimated_out += count_tokens(val);
                                inspect_block_bloat(
                                    val,
                                    &mut seen_large_hashes,
                                    &mut bloat,
                                    &mut compressible_tokens,
                                );
                            }
                        }
                    }
                }
            } else if let Some(msgs) = doc.get("messages").and_then(Value::as_array) {
                for m in msgs {
                    turns += 1;
                    let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
                    let mut blocks = Vec::new();
                    if let Some(c) = m.get("content") {
                        extract_content_blocks(c, &mut blocks);
                    }
                    for b in blocks {
                        let tok = count_tokens(&b);
                        if role == "assistant" {
                            estimated_out += tok;
                        } else {
                            estimated_in += tok;
                        }
                        inspect_block_bloat(
                            &b,
                            &mut seen_large_hashes,
                            &mut bloat,
                            &mut compressible_tokens,
                        );
                    }
                }
            }
        }
    } else {
        // Line-delimited JSONL (Claude Code, Shiv-CLI, generic JSONL)
        for line in raw.lines().filter(|l| !l.trim().is_empty()) {
            // Fast path: Shiv-CLI own JSONL log format
            if let Ok(entry) = serde_json::from_str::<SessionLogEntry>(line) {
                turns += 1;
                if model.is_empty() {
                    model = entry.model.clone();
                }
                reported_in +=
                    entry.input_tokens + entry.cache_read_tokens + entry.cache_creation_tokens;
                reported_out += entry.output_tokens;
                bloat.noise_and_ansi_tokens += entry.bloat_tokens;
                compressible_tokens += entry.saved_tokens;
                continue;
            }

            let Ok(obj) = serde_json::from_str::<Value>(line) else {
                continue;
            };

            // Claude Code format nests `{ "message": { "role": ..., "model": ..., "content": ..., "usage": ... } }`
            let msg_obj = obj.get("message").unwrap_or(&obj);
            if model.is_empty() {
                if let Some(m) = msg_obj
                    .get("model")
                    .or_else(|| obj.get("model"))
                    .and_then(Value::as_str)
                {
                    model = m.to_string();
                }
            }

            if let Some(usage) = msg_obj.get("usage").or_else(|| obj.get("usage")) {
                let in_t = usage
                    .get("input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    + usage
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                    + usage
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                    + usage
                        .get("prompt_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                let out_t = usage
                    .get("output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    + usage
                        .get("completion_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                reported_in += in_t;
                reported_out += out_t;
            }

            let role = msg_obj
                .get("role")
                .or_else(|| obj.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !role.is_empty() {
                turns += 1;
            }

            let mut blocks = Vec::new();
            if let Some(c) = msg_obj.get("content") {
                extract_content_blocks(c, &mut blocks);
            } else if let Some(t) = obj.get("text").and_then(Value::as_str) {
                blocks.push(t.to_string());
            }

            for b in blocks {
                let tok = count_tokens(&b);
                if role == "assistant" {
                    estimated_out += tok;
                } else {
                    estimated_in += tok;
                }
                inspect_block_bloat(
                    &b,
                    &mut seen_large_hashes,
                    &mut bloat,
                    &mut compressible_tokens,
                );
            }
        }
    }

    if model.is_empty() {
        model = "claude-sonnet-4-6".to_string();
    }

    let usage_is_estimate = reported_in == 0 && reported_out == 0;
    let input_tokens = if reported_in > 0 {
        reported_in
    } else {
        estimated_in
    };
    let output_tokens = if reported_out > 0 {
        reported_out
    } else {
        estimated_out
    };
    let total_tokens = input_tokens + output_tokens;
    let estimated_usd = estimate_cost_usd(&model, input_tokens, output_tokens);
    let capped_compressible = compressible_tokens.min(input_tokens);
    let estimated_savings_usd = estimate_cost_usd(&model, capped_compressible, 0);

    Ok(SessionReport {
        source: source.to_string(),
        session_name,
        path: path.to_path_buf(),
        turns,
        model,
        input_tokens,
        output_tokens,
        total_tokens,
        estimated_usd,
        bloat,
        compressible_tokens: capped_compressible,
        estimated_savings_usd,
        usage_is_estimate,
    })
}

pub fn render_xray_report(reports: &[SessionReport]) -> String {
    if reports.is_empty() {
        return "No local Claude Code, Cursor, or Shiv-CLI session logs found.\n\
                Tip: Pass an explicit file/folder (`shiv scan ./session.jsonl`) or run `shiv proxy` to X-Ray live traffic."
            .to_string();
    }

    let mut out = String::new();
    out.push_str("\x1b[1;33m</> SHIV-CLI · LOCAL TOKEN & BLOAT X-RAY\x1b[0m\n");
    out.push_str("──────────────────────────────────────────────────────────────────────────────────────────\n");
    out.push_str(&format!(
        "{:<12} {:<20} {:>6} {:>10} {:>10} {:>7} {:>9} {:>9}\n",
        "SOURCE", "SESSION", "TURNS", "TOKENS", "BLOAT", "BLOAT%", "EST USD", "SAVABLE"
    ));
    out.push_str("──────────────────────────────────────────────────────────────────────────────────────────\n");

    let mut sum_tokens = 0u64;
    let mut sum_bloat = 0u64;
    let mut sum_ws = 0u64;
    let mut sum_noise = 0u64;
    let mut sum_dup = 0u64;
    let mut sum_usd = 0.0f64;
    let mut sum_save_usd = 0.0f64;
    let any_estimate = reports.iter().any(|r| r.usage_is_estimate);

    for r in reports {
        let name: String = r.session_name.chars().take(19).collect();
        let bloat_tok = r.bloat.total_bloat_tokens();
        let pct = r.bloat_pct();
        out.push_str(&format!(
            "{:<12} {:<20} {:>6} {:>10} {:>10} {:>6.1}% {:>8.4}$ {:>8.4}$\n",
            r.source,
            name,
            r.turns,
            r.total_tokens,
            bloat_tok,
            pct,
            r.estimated_usd,
            r.estimated_savings_usd
        ));
        sum_tokens += r.total_tokens;
        sum_bloat += bloat_tok;
        sum_ws += r.bloat.dead_whitespace_tokens;
        sum_noise += r.bloat.noise_and_ansi_tokens;
        sum_dup += r.bloat.duplicate_context_tokens;
        sum_usd += r.estimated_usd;
        sum_save_usd += r.estimated_savings_usd;
    }

    let agg_pct = if sum_tokens > 0 {
        ((sum_bloat as f64 / sum_tokens as f64) * 100.0).min(100.0)
    } else {
        0.0
    };
    out.push_str("──────────────────────────────────────────────────────────────────────────────────────────\n");
    out.push_str(&format!(
        "\x1b[1mTOTAL ({} sessions)\x1b[0m  ·  Tokens: {}  ·  Redundant Bloat: {} ({:.1}%)  ·  Est Spend: ${:.4}  ·  Compressible: ~${:.4}\n",
        reports.len(),
        sum_tokens,
        sum_bloat,
        agg_pct,
        sum_usd,
        sum_save_usd
    ));
    out.push_str(&format!(
        "  Bloat Breakdown -> Dead Whitespace: {} tok | ANSI/Tool Noise: {} tok | Duplicate Context: {} tok\n",
        sum_ws, sum_noise, sum_dup
    ));
    out.push_str(&format!(
        "  Usage source: {}  |  Pricing table: {} (estimate, not invoice)\n",
        if any_estimate {
            "mixed (some sessions re-estimated)"
        } else {
            "provider (reported usage)"
        },
        crate::tokens::PRICING_TABLE_VERSION
    ));
    out.push_str("\nLive proxy pass-through + spend alerts (compression is opt-in):\n");
    out.push_str("  shiv proxy --budget 0.50 --warn-at 0.80\n");
    out.push_str("  shiv proxy --compress   # opt-in context compression\n");
    out.push_str("  ANTHROPIC_BASE_URL=http://127.0.0.1:8788 claude\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_claude_code_jsonl_and_flags_duplicate_and_noise_bloat() {
        let dir = std::env::temp_dir().join(format!("shiv_xray_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("claude_session.jsonl");

        let big_log = format!(
            "\x1b[32mCompiling a v1\x1b[0m\nCompiling b v1\nCompiling c v1\nCompiling d v1\nCompiling e v1\n{}\n\n\n\n",
            "fn important_logic() { let x = 42; }\n".repeat(15)
        );
        let line1 = serde_json::json!({
            "type": "user",
            "message": {
                "role": "user",
                "model": "claude-sonnet-4-6",
                "content": [{ "type": "tool_result", "content": big_log }]
            }
        });
        let line2 = serde_json::json!({
            "type": "user",
            "message": {
                "role": "user",
                "model": "claude-sonnet-4-6",
                "content": [{ "type": "tool_result", "content": big_log }]
            }
        });
        let line3 = serde_json::json!({
            "type": "assistant",
            "message": {
                "role": "assistant",
                "model": "claude-sonnet-4-6",
                "content": "Fixed.",
                "usage": { "input_tokens": 2400, "output_tokens": 150 }
            }
        });

        fs::write(&file, format!("{line1}\n{line2}\n{line3}\n")).unwrap();
        let report = analyze_session_file("claude-code", &file).unwrap();
        assert_eq!(report.turns, 3);
        assert_eq!(report.input_tokens, 2400);
        assert_eq!(report.output_tokens, 150);
        assert!(report.bloat.duplicate_context_tokens > 50);
        assert!(report.bloat.noise_and_ansi_tokens > 0);
        assert!(report.estimated_usd > 0.0);

        let rendered = render_xray_report(&[report]);
        assert!(rendered.contains("LOCAL TOKEN & BLOAT X-RAY"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_source_paths_include_appdata_cursor_locations() {
        let home = PathBuf::from("C:/Users/someone");
        let env: std::collections::HashMap<&'static str, &'static str> =
            std::collections::HashMap::from([("APPDATA", "C:/Users/someone/AppData/Roaming")]);
        let paths = session_source_paths(&home, &|k| env.get(k).map(|s| s.to_string()));

        // Claude Code lives under %USERPROFILE%\.claude\projects on Windows
        let claude = paths
            .iter()
            .find(|(src, _, _, _)| *src == "claude-code")
            .unwrap()
            .1
            .clone();
        let claude_str = claude.to_string_lossy().replace('\\', "/");
        assert!(
            claude_str.contains(".claude") && claude_str.ends_with("projects"),
            "got: {claude_str}"
        );

        // Cursor IDE storage under %APPDATA%\Cursor\User\...
        let cursor: Vec<PathBuf> = paths
            .iter()
            .filter(|(src, _, _, _)| *src == "cursor")
            .map(|(_, p, _, _)| p.clone())
            .collect();
        let cursor_strs: Vec<String> = cursor
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        assert!(
            cursor_strs.iter().any(|s| s.contains("AppData/Roaming")),
            "got: {cursor_strs:?}"
        );
        assert!(
            cursor_strs
                .iter()
                .any(|s| s.contains("Cursor/User/workspaceStorage")),
            "got: {cursor_strs:?}"
        );

        // Cursor CLI storage under ~/.cursor/projects
        assert!(
            cursor_strs.iter().any(|s| s.ends_with(".cursor/projects")),
            "got: {cursor_strs:?}"
        );
    }

    #[test]
    fn claude_config_dir_overrides_claude_source() {
        let home = PathBuf::from("/home/someone");
        let env: std::collections::HashMap<&'static str, &'static str> =
            std::collections::HashMap::from([("CLAUDE_CONFIG_DIR", "/srv/tenant-a/.claude")]);
        let paths = session_source_paths(&home, &|k| env.get(k).map(|s| s.to_string()));
        let claude = paths
            .iter()
            .find(|(src, _, _, _)| *src == "claude-code")
            .unwrap()
            .1
            .clone();
        let claude_str = claude.to_string_lossy().replace('\\', "/");
        assert_eq!(claude_str, "/srv/tenant-a/.claude/projects");
    }

    #[test]
    fn discovery_uses_existing_dirs_and_dedupes() {
        let dir = std::env::temp_dir().join(format!("shiv_discover_{}", uuid::Uuid::new_v4()));
        let home = dir.join("home");
        let claude_projects = home.join(".claude").join("projects").join("-proj");
        fs::create_dir_all(&claude_projects).unwrap();
        let transcript = claude_projects.join("session.jsonl");
        fs::write(
            &transcript,
            "{\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
        )
        .unwrap();

        let env = |_: &str| None;
        let found = discover_sessions_for(&home, &env);

        assert!(
            found
                .iter()
                .any(|(src, p)| src == "claude-code" && p == &transcript),
            "got: {found:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shiv_logs_are_reported_with_cache_aware_tokens() {
        let dir = std::env::temp_dir().join(format!("shiv_xray_shivlog_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let entry = serde_json::json!({
            "index": 0,
            "timestamp_epoch": 1_700_000_000u64,
            "provider": "anthropic",
            "endpoint": "/v1/messages",
            "model": "claude-sonnet-4-6",
            "prompt": null,
            "response": null,
            "prompt_sha256": "a".repeat(64),
            "response_sha256": "b".repeat(64),
            "prompt_chars": 12,
            "response_chars": 7,
            "content_saved": false,
            "usage_source": "provider",
            "input_tokens": 100,
            "cache_read_tokens": 50,
            "cache_creation_tokens": 10,
            "output_tokens": 20,
            "bloat_tokens": 5,
            "saved_tokens": 2,
            "estimated_usd": 0.001,
            "prev_hash": "GENESIS",
            "entry_hash": "c".repeat(64),
            "hash_version": 2
        });
        let file = dir.join("session-abc.jsonl");
        fs::write(&file, format!("{entry}\n")).unwrap();

        let report = analyze_session_file("shiv-cli", &file).unwrap();
        assert_eq!(report.input_tokens, 160); // 100 non-cached + 50 cache read + 10 cache creation
        assert_eq!(report.output_tokens, 20);
        assert_eq!(report.turns, 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
