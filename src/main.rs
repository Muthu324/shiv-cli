//! SHIV CLI — local-first CLI for understanding and improving coding-agent sessions.
//!
//! Positioning: this tool is for *understanding* what your coding agents consume —
//! tokens, bloat, costs, and what was recorded — not a universal "agent control
//! plane", runtime authorization gateway, or tool-execution security enforcement system.
#![forbid(unsafe_code)]
#![allow(clippy::collapsible_if)]

mod bench;
mod budget;
mod compress;
mod log;
mod proxy;
mod tokens;
mod xray;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "shiv",
    version = "1.1.0",
    about = "Local Token & Bloat X-Ray, optional context compression, soft spend alerts & SHA-256 session logging"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum TargetProvider {
    Anthropic,
    Openai,
    Openrouter,
}

impl TargetProvider {
    fn upstream_url(self) -> &'static str {
        match self {
            TargetProvider::Anthropic => "https://api.anthropic.com",
            TargetProvider::Openai => "https://api.openai.com",
            TargetProvider::Openrouter => "https://openrouter.ai/api",
        }
    }

    fn label(self) -> &'static str {
        match self {
            TargetProvider::Anthropic => "anthropic",
            TargetProvider::Openai => "openai",
            TargetProvider::Openrouter => "openrouter",
        }
    }
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Local Token & Bloat X-Ray: scan Claude Code, Cursor, or Shiv session logs for token waste.
    Scan {
        /// Optional path to a specific session file or directory (auto-discovers Claude Code & Cursor if omitted).
        path: Option<PathBuf>,
        /// Maximum number of sessions to display.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Emit machine-readable JSON instead of the terminal table.
        #[arg(long)]
        json: bool,
    },

    /// Localhost transparent proxy with live Token X-Ray, optional context compression, Soft Spend Alerts & SHA-256 logging.
    ///
    /// Privacy defaults: raw prompt/response content is NOT stored (metadata + content hashes
    /// only); compression is OFF; known-secret redaction applies to stored content when enabled.
    Proxy {
        /// Target upstream provider preset.
        #[arg(long, value_enum, default_value_t = TargetProvider::Anthropic)]
        target: TargetProvider,
        /// Override upstream base URL explicitly (e.g. https://openrouter.ai/api).
        #[arg(long)]
        upstream: Option<String>,
        /// Localhost port to bind (`127.0.0.1:<port>`).
        #[arg(long, default_value_t = 8788)]
        port: u16,
        /// Single-session soft spend budget in USD (displays live bar + warning when crossed).
        #[arg(long, default_value_t = 0.50)]
        budget: f64,
        /// Soft warning threshold ratio (0.1 - 1.0; default 0.80 = warn at 80% of budget).
        #[arg(long, default_value_t = 0.80)]
        warn_at: f64,
        /// Enable context compression (whitespace + tool noise + duplicate dedup). OFF by default;
        /// compression can change what the model sees and removes information.
        #[arg(long)]
        compress: bool,
        /// Store raw prompt/response content in session logs (redacted when redaction is on).
        /// Off by default: logs keep metadata + content hashes only.
        #[arg(long)]
        log_content: bool,
        /// Disable automatic secret redaction in stored session log content.
        #[arg(long)]
        no_redact: bool,
        /// Custom output path for the local SHA-256 JSONL session log.
        /// Existing intact logs are verified and appended to; damaged logs are refused.
        #[arg(long)]
        log_file: Option<PathBuf>,
        /// Local JSON pricing file to override built-in per-million USD rates (never leaves the machine).
        #[arg(long)]
        pricing_file: Option<PathBuf>,
        /// Deprecated: compression is opt-in via --compress; this flag is ignored for compatibility.
        #[arg(long, hide = true)]
        no_compress: bool,
    },

    /// Compress dead whitespace, ANSI escapes, and repetitive tool noise from a file or stdin.
    Compress {
        /// Input file path (reads from stdin if omitted).
        file: Option<PathBuf>,
        /// Print before/after token savings summary to stderr.
        #[arg(long)]
        stats: bool,
    },

    /// Offline benchmark: evaluate how much context a saved coding-agent session would save under compression.
    /// Never modifies the input, never uploads anything.
    Bench {
        /// Input file: plain text, or a JSON/JSONL session transcript (text content is extracted).
        input: PathBuf,
        /// Model used for the cost estimate (default: model from the input if present, otherwise claude-sonnet-4-6).
        #[arg(long)]
        model: Option<String>,
        /// Local JSON pricing file to override built-in per-million USD rates.
        #[arg(long)]
        pricing_file: Option<PathBuf>,
    },

    /// Inspect and cryptographically verify local SHA-256 JSONL session logs.
    Log {
        #[command(subcommand)]
        action: LogAction,
    },
}

#[derive(Subcommand, Debug)]
enum LogAction {
    /// List saved local SHA-256 session logs.
    List,
    /// Verify SHA-256 hash chain integrity of a session log file.
    Verify { path: PathBuf },
    /// Show recent turns from a session log file (metadata + content hashes).
    /// Raw prompt/response content prints only with --show-content (and only if the log
    /// was saved with --log-content).
    Show {
        path: PathBuf,
        #[arg(long, default_value_t = 10)]
        last: usize,
        /// Show raw prompt/response content (requires the log to have been saved with --log-content).
        #[arg(long)]
        show_content: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Scan { path, limit, json } => run_scan(path, limit, json),
        Commands::Proxy {
            target,
            upstream,
            port,
            budget,
            warn_at,
            compress,
            no_compress,
            log_content,
            no_redact,
            log_file,
            pricing_file,
        } => {
            let _ = no_compress; // deprecated no-op (compression was opt-in only from v1.1)
            let upstream_url = upstream.unwrap_or_else(|| target.upstream_url().to_string());
            let log_path = log_file.unwrap_or_else(|| {
                let sid_full = uuid::Uuid::new_v4().to_string();
                let sid = &sid_full[..8];
                log::default_sessions_dir().join(format!("session-{sid}.jsonl"))
            });
            let pricing = match pricing_file {
                Some(p) => tokens::load_pricing_file(&p)?,
                None => tokens::PricingTable::builtin(),
            };
            proxy::run_proxy(proxy::ProxyConfig {
                port,
                provider_label: target.label().to_string(),
                upstream: upstream_url,
                budget_usd: budget,
                warn_ratio: warn_at,
                compress,
                redact_logs: !no_redact,
                log_content,
                log_path,
                pricing,
            })
            .await
        }
        Commands::Compress { file, stats } => run_compress(file, stats),
        Commands::Bench {
            input,
            model,
            pricing_file,
        } => run_bench(input, model, pricing_file),
        Commands::Log { action } => run_log(action),
    }
}

fn run_scan(path: Option<PathBuf>, limit: usize, json_out: bool) -> Result<()> {
    let targets: Vec<(String, PathBuf)> = match path {
        Some(p) if p.is_file() => vec![("local".to_string(), p)],
        Some(p) if p.is_dir() => {
            let mut list = Vec::new();
            for entry in fs::read_dir(&p)
                .with_context(|| format!("failed to read directory {}", p.display()))?
                .flatten()
            {
                let ep = entry.path();
                if ep.is_file() {
                    if let Some(ext) = ep.extension().and_then(|e| e.to_str()) {
                        if matches!(ext, "jsonl" | "json") {
                            list.push(("local".to_string(), ep));
                        }
                    }
                }
            }
            list
        }
        Some(p) => anyhow::bail!("Path does not exist: {}", p.display()),
        None => xray::discover_local_sessions(),
    };

    let mut reports = Vec::new();
    for (src, file_path) in targets.into_iter().take(limit) {
        if let Ok(rep) = xray::analyze_session_file(&src, &file_path) {
            if rep.total_tokens > 0 || rep.turns > 0 {
                reports.push(rep);
            }
        }
    }

    if json_out {
        println!("{}", serde_json::to_string_pretty(&reports)?);
    } else {
        print!("{}", xray::render_xray_report(&reports));
    }
    Ok(())
}

fn run_compress(file: Option<PathBuf>, show_stats: bool) -> Result<()> {
    let input = match file {
        Some(p) => fs::read_to_string(&p)
            .with_context(|| format!("failed to read {}", p.display()))?,
        None => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf)?;
            buf
        }
    };
    let (compressed, st) = compress::compress_text(&input);
    println!("{compressed}");
    if show_stats {
        let pct = if st.original_tokens > 0 {
            (st.tokens_saved() as f64 / st.original_tokens as f64) * 100.0
        } else {
            0.0
        };
        eprintln!(
            "▎ Tokens: {} -> {} (saved {} · {:.1}%) · ANSI stripped: {}B · noise collapsed: {} lines · blank lines removed: {}",
            st.original_tokens,
            st.compressed_tokens,
            st.tokens_saved(),
            pct,
            st.ansi_chars_removed,
            st.noise_lines_collapsed,
            st.blank_lines_removed
        );
    }
    Ok(())
}

fn run_bench(input: PathBuf, model: Option<String>, pricing_file: Option<PathBuf>) -> Result<()> {
    let report = bench::run_bench(&input, model, pricing_file.as_deref())?;
    print!("{}", bench::render_bench(&report));
    Ok(())
}

fn run_log(action: LogAction) -> Result<()> {
    match action {
        LogAction::List => {
            let dir = log::default_sessions_dir();
            if !dir.exists() {
                println!("No session logs yet in {}.", dir.display());
                return Ok(());
            }
            let mut paths: Vec<PathBuf> = fs::read_dir(&dir)?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
                .collect();
            paths.sort();
            if paths.is_empty() {
                println!("No session logs yet in {}.", dir.display());
                return Ok(());
            }
            for p in paths {
                match log::verify_log_file(&p) {
                    Ok(v) => println!(
                        "✓ {}  |  {} turns  |  {} tok  |  ${:.4}  |  head:{}",
                        p.display(),
                        v.entries,
                        v.total_tokens,
                        v.total_usd,
                        &v.head_hash[..8.min(v.head_hash.len())]
                    ),
                    Err(e) => println!("✗ {}  |  INVALID ({e})", p.display()),
                }
            }
            Ok(())
        }
        LogAction::Verify { path } => {
            let summary = log::verify_log_file(&path)?;
            println!(
                "✓ VERIFIED: {} ({} entries · {} tokens · ${:.4} · head sha256:{})",
                path.display(),
                summary.entries,
                summary.total_tokens,
                summary.total_usd,
                summary.head_hash
            );
            Ok(())
        }
        LogAction::Show {
            path,
            last,
            show_content,
        } => {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let entries: Vec<log::SessionLogEntry> = raw
                .lines()
                .filter(|l| !l.trim().is_empty())
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            let start = entries.len().saturating_sub(last);
            for e in &entries[start..] {
                let content_note = if e.content_saved {
                    if show_content {
                        "content stored"
                    } else {
                        "content stored (hidden — pass --show-content to print)"
                    }
                } else {
                    "metadata only (no content stored)"
                };
                println!(
                    "▎ #{} [{} · {}] in:{} (cache r:{} c:{}) out:{} saved:{} ~${:.4} usage:{} sha256:{}",
                    e.index,
                    e.provider,
                    e.model,
                    e.input_tokens,
                    e.cache_read_tokens,
                    e.cache_creation_tokens,
                    e.output_tokens,
                    e.saved_tokens,
                    e.estimated_usd,
                    if e.usage_source.is_empty() { "unknown" } else { &e.usage_source },
                    &e.entry_hash[..10.min(e.entry_hash.len())]
                );
                println!(
                    "  endpoint:{}",
                    if e.endpoint.is_empty() { "(unknown)" } else { &e.endpoint }
                );
                println!("  content: {}", content_note);
                if show_content && e.content_saved {
                    if let Some(p) = &e.prompt {
                        let preview: String = p.chars().take(120).collect();
                        println!("  Prompt  : {}", preview.replace('\n', " "));
                    }
                    if let Some(r) = &e.response {
                        let preview: String = r.chars().take(160).collect();
                        println!("  Response: {}\n", preview.replace('\n', " "));
                    }
                }
            }
            Ok(())
        }
    }
}
