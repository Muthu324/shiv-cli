#![allow(clippy::collapsible_if)]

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
    version = "1.0.0",
    about = "Shiv-Cli: Local Token & Bloat X-Ray, Context Compressor, Soft Spend Alert & SHA-256 Session Logger"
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

    /// Localhost transparent proxy with live Token X-Ray, Basic Context Compression, Soft Spend Alerts & SHA-256 logging.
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
        /// Disable basic context compression (run proxy in X-Ray + logging pass-through mode only).
        #[arg(long)]
        no_compress: bool,
        /// Disable automatic secret redaction in local SHA-256 JSONL session logs.
        #[arg(long)]
        no_redact: bool,
        /// Custom output path for the local SHA-256 JSONL session log.
        #[arg(long)]
        log_file: Option<PathBuf>,
    },

    /// Compress dead whitespace, ANSI escapes, and repetitive tool noise from a file or stdin.
    Compress {
        /// Input file path (reads from stdin if omitted).
        file: Option<PathBuf>,
        /// Print before/after token savings summary to stderr.
        #[arg(long)]
        stats: bool,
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
    /// Show recent turns from a session log file.
    Show {
        path: PathBuf,
        #[arg(long, default_value_t = 10)]
        last: usize,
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
            no_compress,
            no_redact,
            log_file,
        } => {
            let upstream_url = upstream.unwrap_or_else(|| target.upstream_url().to_string());
            let log_path = log_file.unwrap_or_else(|| {
                let sid_full = uuid::Uuid::new_v4().to_string();
                let sid = &sid_full[..8];
                log::default_sessions_dir().join(format!("session-{sid}.jsonl"))
            });
            proxy::run_proxy(proxy::ProxyConfig {
                port,
                provider_label: target.label().to_string(),
                upstream: upstream_url,
                budget_usd: budget,
                warn_ratio: warn_at,
                compress: !no_compress,
                redact_logs: !no_redact,
                log_path,
            })
            .await
        }
        Commands::Compress { file, stats } => run_compress(file, stats),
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
            "▎ Tokens: {} -> {} (saved {} · {:.1}%) · ANSI stripped: {}B · Noise collapsed: {} lines",
            st.original_tokens,
            st.compressed_tokens,
            st.tokens_saved(),
            pct,
            st.ansi_chars_removed,
            st.noise_lines_collapsed
        );
    }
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
        LogAction::Show { path, last } => {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let entries: Vec<log::SessionLogEntry> = raw
                .lines()
                .filter(|l| !l.trim().is_empty())
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            let start = entries.len().saturating_sub(last);
            for e in &entries[start..] {
                let p_preview: String = e.prompt.chars().take(120).collect();
                let r_preview: String = e.response.chars().take(160).collect();
                println!(
                    "▎ #{} [{} · {}] in:{} out:{} saved:{} ${:.4} sha256:{}",
                    e.index,
                    e.provider,
                    e.model,
                    e.input_tokens,
                    e.output_tokens,
                    e.saved_tokens,
                    e.estimated_usd,
                    &e.entry_hash[..10.min(e.entry_hash.len())]
                );
                println!("  Prompt  : {}", p_preview.replace('\n', " "));
                println!("  Response: {}\n", r_preview.replace('\n', " "));
            }
            Ok(())
        }
    }
}
