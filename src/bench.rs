//! Offline benchmark: evaluate how much context a saved coding-agent session
//! would save under compression.
//!
//! Runs the exact same compression logic the opt-in proxy uses, on a copy —
//! the input file is never modified. Everything is local and deterministic:
//! no timestamps, no network, no uploads. Nothing here is invoice data.

use crate::compress::{CompressionStats, compress_text};
use crate::tokens::{PricingTable, TOKEN_ESTIMATOR_LABEL, estimate_cost_usd_detailed};
use crate::xray::extract_content_blocks;
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The benchmark result, fully printable and reproducible.
#[derive(Debug)]
pub struct BenchReport {
    pub input_path: PathBuf,
    pub input_kind: String,
    /// Extracted text before compression. Kept for programmatic consumers
    /// (e.g. tests) — the renderer derives everything else from `stats`.
    #[allow(dead_code)]
    pub original_text: String,
    pub stats: CompressionStats,
    pub model: String,
    pub pricing: PricingTable,
    pub before_usd: f64,
    pub after_usd: f64,
    /// Model used for the cost estimate (may be the input's own `model` field or the default).
    pub model_source: &'static str,
    pub warnings: Vec<String>,
    /// True when the extracted text was empty.
    pub empty: bool,
}

/// Infer the input kind from the file contents.
fn detect_kind(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "empty";
    }
    if trimmed.starts_with('{')
        && trimmed.ends_with('}')
        && !trimmed.contains("\n{")
        && serde_json::from_str::<Value>(trimmed).is_ok()
    {
        return "json";
    }
    // Otherwise, count how many non-empty lines parse as JSON.
    let mut total = 0usize;
    let mut parseable = 0usize;
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        total += 1;
        if serde_json::from_str::<Value>(line).is_ok() {
            parseable += 1;
        }
    }
    if total > 0 && parseable as f64 / total as f64 >= 0.5 {
        "jsonl"
    } else {
        "plain-text"
    }
}

/// Extract text from a single-JSON document. Returns an empty string when nothing
/// could be extracted — the caller falls back to raw text in that case.
fn extract_json_text(doc: &Value) -> String {
    let mut blocks = Vec::new();

    if let Some(sys) = doc.get("system") {
        extract_content_blocks(sys, &mut blocks);
    }
    if let Some(msgs) = doc.get("messages").and_then(Value::as_array) {
        for m in msgs {
            if let Some(c) = m.get("content") {
                extract_content_blocks(c, &mut blocks);
            }
        }
    }
    if blocks.is_empty() {
        if let Some(t) = doc.get("text").and_then(Value::as_str) {
            blocks.push(t.to_string());
        }
    }
    blocks.join("\n")
}

/// Extract text from a JSONL document (one JSON object per line).
fn extract_jsonl_text(raw: &str) -> String {
    let mut out = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        // Claude Code transcripts nest the message under "message".
        let msg = obj.get("message").cloned().unwrap_or_else(|| obj.clone());
        let mut blocks = Vec::new();
        if let Some(c) = msg.get("content") {
            extract_content_blocks(c, &mut blocks);
        }
        if blocks.is_empty() {
            if let Some(t) = obj.get("text").and_then(Value::as_str) {
                blocks.push(t.to_string());
            }
        }
        out.extend(blocks);
    }
    out.join("\n")
}

/// Detect the model claimed by the input, if any.
fn detect_model(raw: &str, kind: &str) -> Option<String> {
    if kind == "json" {
        if let Ok(v) = serde_json::from_str::<Value>(raw) {
            if let Some(m) = v.get("model").and_then(Value::as_str) {
                return Some(m.to_string());
            }
        }
    }
    if kind == "jsonl" {
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if let Some(m) = v.get("model").and_then(Value::as_str) {
                    return Some(m.to_string());
                }
                if let Some(msg) = v.get("message") {
                    if let Some(m) = msg.get("model").and_then(Value::as_str) {
                        return Some(m.to_string());
                    }
                }
            }
        }
    }
    None
}

/// Build the lossy-transformation warnings for a compression run.
fn build_warnings(stats: &CompressionStats) -> Vec<String> {
    let mut warnings = Vec::new();
    if stats.noise_lines_collapsed > 0 {
        warnings.push(format!(
            "Repeated/noise lines collapsed ({} lines removed for brevity)",
            stats.noise_lines_collapsed
        ));
    }
    if stats.duplicate_blocks_collapsed > 0 {
        warnings.push(format!(
            "Duplicate large blocks omitted (keeping only the newest copy; {} block(s))",
            stats.duplicate_blocks_collapsed
        ));
    }
    if stats.ansi_chars_removed > 0 {
        warnings.push(format!(
            "ANSI escape sequences and terminal overwrites removed ({} bytes)",
            stats.ansi_chars_removed
        ));
    }
    if stats.blank_lines_removed > 0 {
        warnings.push(format!(
            "Blank-line runs collapsed ({} blank lines removed)",
            stats.blank_lines_removed
        ));
    }
    if stats.whitespace_chars_removed > 0 {
        warnings.push(format!(
            "Trailing whitespace trimmed ({} bytes)",
            stats.whitespace_chars_removed
        ));
    }
    warnings
}

/// Run the benchmark for one input file. The input is never modified.
pub fn run_bench(
    input: &Path,
    model_flag: Option<String>,
    pricing_file: Option<&Path>,
) -> Result<BenchReport> {
    let raw = std::fs::read_to_string(input)
        .with_context(|| format!("failed to read input file {}", input.display()))?;

    let kind = detect_kind(&raw);
    let mut text = match kind {
        "json" => extract_json_text(
            &serde_json::from_str::<Value>(raw.trim())
                .with_context(|| "input is not valid JSON")?,
        ),
        "jsonl" => extract_jsonl_text(&raw),
        "plain-text" | "empty" => raw.clone(),
        _ => raw.clone(),
    };
    let mut raw_fallback = false;
    if kind != "plain-text" && kind != "empty" && text.trim().is_empty() {
        // Nothing extractable — treat the file as raw text rather than crashing.
        text = raw.clone();
        raw_fallback = true;
    }

    let (model, model_source) = match model_flag {
        Some(m) => (m, "--model flag"),
        None => match detect_model(&raw, kind) {
            Some(m) => (m, "input file"),
            None => ("claude-sonnet-4-6".to_string(), "default"),
        },
    };
    let pricing = match pricing_file {
        Some(p) => crate::tokens::load_pricing_file(p)?,
        None => PricingTable::builtin(),
    };

    let (_compressed, stats) = compress_text(&text);
    let before_usd = estimate_cost_usd_detailed(&pricing, &model, stats.original_tokens, 0, 0, 0);
    let after_usd = estimate_cost_usd_detailed(&pricing, &model, stats.compressed_tokens, 0, 0, 0);

    let mut warnings = build_warnings(&stats);
    if raw_fallback {
        warnings.push(
            "no text content could be extracted; the file was treated as raw text".to_string(),
        );
    }

    let empty = stats.original_chars == 0;
    Ok(BenchReport {
        input_path: input.to_path_buf(),
        input_kind: kind.to_string(),
        original_text: text,
        stats,
        model,
        pricing,
        before_usd,
        after_usd,
        model_source,
        warnings,
        empty,
    })
}

/// Full, deterministic rendering of a benchmark report (no timestamps, no RNG).
pub fn render_bench(report: &BenchReport) -> String {
    let mut out = String::new();

    out.push_str("SHIV BENCH\n\n");

    if report.empty {
        out.push_str(&format!(
            "Input: {} (empty)\n\nThe input is empty — nothing to benchmark.\n\nOriginal input preserved (the file was never modified).\nEstimates are not provider invoices.\n",
            report.input_path.display()
        ));
        return out;
    }

    let saved_pct = if report.stats.original_tokens > 0 {
        (report.stats.tokens_saved() as f64 / report.stats.original_tokens as f64) * 100.0
    } else {
        0.0
    };

    out.push_str(&format!(
        "Input: {} ({})\n",
        report.input_path.display(),
        report.input_kind
    ));
    out.push_str(&format!(
        "Model : {} ({})\n",
        report.model, report.model_source
    ));
    out.push_str(&format!("Pricing: {}\n", report.pricing.label()));
    out.push_str(&format!("Estimation: {}\n\n", TOKEN_ESTIMATOR_LABEL));

    out.push_str(&format!(
        "Original estimated tokens: {}\n",
        report.stats.original_tokens
    ));
    out.push_str(&format!(
        "Compressed estimated tokens: {}\n",
        report.stats.compressed_tokens
    ));
    out.push_str(&format!("Estimated difference: {:.1}%\n\n", saved_pct));

    let cost_diff = report.before_usd - report.after_usd;
    out.push_str("Estimated cost difference:\n");
    out.push_str(&format!(
        "  before: ~${:.4}   after: ~${:.4}   difference: ~${:.4}\n",
        report.before_usd, report.after_usd, cost_diff
    ));
    out.push_str("  (estimate, not provider invoice — cache-aware rates where available)\n\n");

    out.push_str("Transformations:\n");
    let mut any_transform = false;
    if report.stats.ansi_chars_removed > 0 {
        out.push_str(&format!(
            "  ANSI escapes / terminal overwrites: {} bytes\n",
            report.stats.ansi_chars_removed
        ));
        any_transform = true;
    }
    if report.stats.whitespace_chars_removed > 0 {
        out.push_str(&format!(
            "  Trailing whitespace: {} bytes\n",
            report.stats.whitespace_chars_removed
        ));
        any_transform = true;
    }
    if report.stats.blank_lines_removed > 0 {
        out.push_str(&format!(
            "  Blank lines collapsed: {}\n",
            report.stats.blank_lines_removed
        ));
        any_transform = true;
    }
    if report.stats.noise_lines_collapsed > 0 {
        out.push_str(&format!(
            "  Repeated/noise lines collapsed: {}\n",
            report.stats.noise_lines_collapsed
        ));
        any_transform = true;
    }
    if report.stats.duplicate_blocks_collapsed > 0 {
        out.push_str(&format!(
            "  Duplicate large blocks omitted: {}\n",
            report.stats.duplicate_blocks_collapsed
        ));
        any_transform = true;
    }
    if !any_transform {
        out.push_str("  none (text was already clean)\n");
    }
    out.push('\n');

    out.push_str("Warnings:\n");
    if report.warnings.is_empty() {
        out.push_str("  - No lossy transformations were detected.\n");
    }
    for w in &report.warnings {
        out.push_str(&format!("  - {w}\n"));
    }
    out.push_str(
        "  - Compression may change semantics: repeated or duplicate output is merged. Review the compressed text before sending it to a model.\n",
    );
    out.push_str("  - Original input preserved (the input file was never modified).\n");
    out.push_str("  - Estimates are not provider invoices.\n");

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_input(name: &str, contents: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shiv_bench_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn bench_on_plain_text_reports_and_preserves_input() {
        let input = temp_input(
            "tool.log",
            "\x1b[32mCompiling foo\x1b[0m\nCompiling bar\nCompiling baz\n\n\n\nfn main() {\n    let x = 1;\n}\n",
        );
        let before_bytes = std::fs::read(&input).unwrap();
        let report = run_bench(&input, None, None).unwrap();
        let after_bytes = std::fs::read(&input).unwrap();

        assert_eq!(before_bytes, after_bytes);
        assert_ne!(report.input_kind, "empty");
        assert!(report.stats.original_tokens > 0);
        assert!(report.stats.compressed_tokens <= report.stats.original_tokens);
        assert_eq!(report.model, "claude-sonnet-4-6");

        let rendered = render_bench(&report);
        assert!(rendered.contains("SHIV BENCH"));
        assert!(rendered.contains("Estimated difference:"));
        assert!(rendered.contains("Pricing:"));
        assert!(rendered.contains("Warnings:"));
        assert!(rendered.contains("not provider invoices"));

        let _ = std::fs::remove_dir_all(input.parent().unwrap());
    }

    #[test]
    fn bench_is_deterministic_across_runs() {
        let input = temp_input("det.log", "line A\nline A\nline A\nline A\nline A\n");
        let r1 = run_bench(&input, None, None).unwrap();
        let r2 = run_bench(&input, None, None).unwrap();
        assert_eq!(render_bench(&r1), render_bench(&r2));
        let _ = std::fs::remove_dir_all(input.parent().unwrap());
    }

    #[test]
    fn empty_input_reports_cleanly() {
        let input = temp_input("empty.log", "");
        let report = run_bench(&input, None, None).unwrap();
        let rendered = render_bench(&report);
        assert!(report.empty);
        assert!(rendered.contains("nothing to benchmark"));
        let _ = std::fs::remove_dir_all(input.parent().unwrap());
    }

    #[test]
    fn jsonl_input_extracts_text_and_detects_model() {
        let contents = "{\"message\":{\"role\":\"assistant\",\"model\":\"claude-sonnet-4-6\",\"content\":\"hello there\"}}\n{\"message\":{\"role\":\"user\",\"content\":\"next question\"}}\n";
        let input = temp_input("session.jsonl", contents);
        let report = run_bench(&input, None, None).unwrap();
        assert_eq!(report.input_kind, "jsonl");
        assert_eq!(report.model, "claude-sonnet-4-6");
        assert!(report.original_text.contains("hello there"));
        assert!(report.original_text.contains("next question"));
        let _ = std::fs::remove_dir_all(input.parent().unwrap());
    }

    #[test]
    fn single_json_input_extracts_messages_and_model() {
        let contents = "{\"model\":\"claude-opus-4-6\",\"messages\":[{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"hello\"}]}]}";
        let input = temp_input("payload.json", contents);
        let report = run_bench(&input, None, None).unwrap();
        assert_eq!(report.input_kind, "json");
        assert_eq!(report.model, "claude-opus-4-6");
        assert!(report.original_text.contains("hello"));
        let _ = std::fs::remove_dir_all(input.parent().unwrap());
    }

    #[test]
    fn model_flag_overrides_detected_model() {
        let input = temp_input(
            "payload.json",
            "{\"model\":\"claude-sonnet-4-6\",\"messages\":[]}",
        );
        let report = run_bench(&input, Some("gpt-5".to_string()), None).unwrap();
        assert_eq!(report.model, "gpt-5");
        assert_eq!(report.model_source, "--model flag");
        let _ = std::fs::remove_dir_all(input.parent().unwrap());
    }

    #[test]
    fn missing_input_file_is_an_error() {
        let err = run_bench(Path::new("/nonexistent/path/to/file.log"), None, None).unwrap_err();
        assert!(err.to_string().contains("failed to read input"));
    }

    #[test]
    fn lossy_transformations_are_reported_as_warnings() {
        let input = temp_input(
            "noise.log",
            "Compiling foo\nCompiling bar\nCompiling baz\nCompiling qux\nCompiling quux\nCompiling corge\n",
        );
        let report = run_bench(&input, None, None).unwrap();
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("Repeated/noise") || w.contains("repeated"))
        );
        let _ = std::fs::remove_dir_all(input.parent().unwrap());
    }

    #[test]
    fn fixture_files_benchmark_without_failing() {
        // Sanitized sample fixtures must be parseable and deterministic.
        let fixture =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/bench/sample-tool-output.log");
        let report = run_bench(&fixture, None, None).unwrap();
        assert!(report.stats.original_tokens > 0);
        let rendered = render_bench(&report);
        assert!(rendered.contains("SHIV BENCH"));
    }
}
