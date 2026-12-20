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
mod postgres;
mod proxy;
mod queue;
mod share;
mod snapshot;
mod tokens;
mod xray;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[derive(Parser, Debug)]
#[command(
    name = "shiv",
    version = "2.0.0",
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
        /// [EXPERIMENTAL] Enable content-addressed file snapshots of tool calls.
        /// Writes blobs to ~/.shiv-cli/objects/ and manifests to ~/.shiv-cli/snapshots/.
        /// Capture happens before the LLM response reaches the agent; post-state is
        /// recorded when the matching tool result arrives. Opt-in: off by default.
        /// Cannot be undone for Bash/MCP side effects (see `shiv snapshot rollback`).
        /// WARNING: This feature is experimental and may have edge cases.
        #[arg(long)]
        snapshot: bool,
        /// Enable HTTP mutation hold queue (Phase 3). POST/PUT/PATCH/DELETE are held
        /// until approved via `shiv approve` or dropped via `shiv drop`.
        #[arg(long)]
        hold_queue: bool,
        /// Path to the hold queue SQLite database (default: shiv-queue.db).
        #[arg(long, default_value = "shiv-queue.db")]
        queue_db: Option<PathBuf>,
        /// Timeout in seconds for held mutations (default: 300).
        #[arg(long, default_value_t = 300)]
        queue_timeout: u64,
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

    /// Content-addressed file snapshots of tool calls recorded by the proxy (opt-in via `--snapshot`).
    Snapshot {
        #[command(subcommand)]
        action: SnapshotAction,
    },

    /// Generate a redacted near-miss receipt from a session log entry (Phase 1).
    Share {
        /// Session log file path.
        path: PathBuf,
        /// Entry id (from `shiv log show`).
        #[arg(long)]
        entry: u64,
        /// Output format: html or svg.
        #[arg(long, default_value = "html")]
        format: String,
        /// Output file path (stdout if omitted).
        #[arg(long, short)]
        output: Option<PathBuf>,
    },

    /// Verify a near-miss receipt's redacted chain integrity (Phase 1).
    Verify {
        /// Receipt file path (JSON or HTML).
        path: PathBuf,
    },

    /// Postgres dry-run proxy: intercept SQL and execute in BEGIN...ROLLBACK (Phase 2).
    Pgproxy {
        /// Port to listen on for agent connections.
        #[arg(long, default_value_t = 5433)]
        port: u16,
        /// Upstream Postgres connection string.
        #[arg(long)]
        upstream: String,
        /// Maximum rows to sample in dry-run results.
        #[arg(long, default_value_t = 5)]
        sample_limit: usize,
        /// Statement timeout in seconds.
        #[arg(long, default_value_t = 30)]
        statement_timeout: u64,
        /// Lock timeout in seconds.
        #[arg(long, default_value_t = 10)]
        lock_timeout: u64,
        /// Row cap: auto-hold if affected rows exceed this.
        #[arg(long, default_value_t = 1000)]
        row_cap: u64,
        /// Allow DDL statements (ALTER, DROP, TRUNCATE).
        #[arg(long)]
        allow_ddl: bool,
    },

    /// List pending HTTP mutations in the hold queue (Phase 3/4).
    List {
        /// Queue database path.
        #[arg(long, default_value = "shiv-queue.db")]
        db: PathBuf,
    },

    /// Approve a pending HTTP mutation and execute it (Phase 4).
    Approve {
        /// Request ID to approve.
        id: String,
        /// Queue database path.
        #[arg(long, default_value = "shiv-queue.db")]
        db: PathBuf,
        /// Non-interactive mode (for CI).
        #[arg(long)]
        yes: bool,
    },

    /// Drop a pending HTTP mutation (Phase 4).
    Drop {
        /// Request ID to drop.
        id: String,
        /// Queue database path.
        #[arg(long, default_value = "shiv-queue.db")]
        db: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
enum SnapshotAction {
    /// List recent tool-use turns recorded by the proxy (newest first).
    List {
        /// Maximum number of turns to display.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Only list turns from this session id (see `--list` output).
        #[arg(long, value_name = "ID")]
        session: Option<String>,
    },
    /// Show the file diff (pre -> post) for a recorded turn.
    Diff {
        /// Turn id (from `shiv snapshot list`).
        turn_id: u64,
        /// Only consider turns from this session id.
        #[arg(long, value_name = "ID")]
        session: Option<String>,
    },
    /// Restore files as they were before a recorded turn (and everything after it).
    Rollback {
        /// Turn id to roll back to (reverts this turn and all subsequent turns).
        turn_id: u64,
        /// Preview the blast radius without applying any changes.
        #[arg(long)]
        dry_run: bool,
        /// Only consider turns from this session id.
        #[arg(long, value_name = "ID")]
        session: Option<String>,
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
            snapshot,
            hold_queue,
            queue_db,
            queue_timeout,
        } => {
            let _ = no_compress; // deprecated no-op (compression was opt-in only from v1.1)
            let upstream_url = upstream.unwrap_or_else(|| target.upstream_url().to_string());
            let sid_full = uuid::Uuid::new_v4().to_string();
            let sid = &sid_full[..8];
            let log_path = log_file.unwrap_or_else(|| {
                log::default_sessions_dir().join(format!("session-{sid}.jsonl"))
            });
            let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let snap_cfg = snapshot::SnapshotConfig::load(&workspace);
            let pricing = match pricing_file {
                Some(p) => tokens::load_pricing_file(&p)?,
                None => tokens::PricingTable::builtin(),
            };
            let queue_db_path = queue_db.unwrap_or_else(|| PathBuf::from("shiv-queue.db"));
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
                workspace: workspace.clone(),
                session_id: sid.to_string(),
                snapshot,
                snapshot_max_bytes: snap_cfg.max_snapshot_bytes,
                hold_queue,
                queue_db_path,
                queue_timeout,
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
        Commands::Snapshot { action } => run_snapshot(action),
        Commands::Share {
            path,
            entry,
            format,
            output,
        } => run_share(path, entry, format, output),
        Commands::Verify { path } => run_verify(path),
        Commands::Pgproxy {
            port,
            upstream,
            sample_limit,
            statement_timeout,
            lock_timeout,
            row_cap,
            allow_ddl,
        } => {
            let config = postgres::PostgresProxyConfig {
                listen_port: port,
                upstream_url: upstream,
                sample_limit,
                statement_timeout,
                lock_timeout,
                row_cap,
                allow_ddl,
            };
            postgres::run_postgres_proxy(config).await
        }
        Commands::List { db } => run_list(db),
        Commands::Approve { id, db, yes } => run_approve(id, db, yes),
        Commands::Drop { id, db } => run_drop(id, db),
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
        Some(p) => {
            fs::read_to_string(&p).with_context(|| format!("failed to read {}", p.display()))?
        }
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
                    if e.usage_source.is_empty() {
                        "unknown"
                    } else {
                        &e.usage_source
                    },
                    &e.entry_hash[..10.min(e.entry_hash.len())]
                );
                println!(
                    "  endpoint:{}",
                    if e.endpoint.is_empty() {
                        "(unknown)"
                    } else {
                        &e.endpoint
                    }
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

// ---------------------------------------------------------------------------
// shiv snapshot — content-addressed file snapshots (opt-in via proxy --snapshot)
// ---------------------------------------------------------------------------

fn find_manifest(
    root: &Path,
    turn_id: u64,
    session: Option<&str>,
) -> Result<(String, snapshot::TurnManifest)> {
    if let Some(sid) = session {
        let records = snapshot::load_manifests(root, sid)
            .with_context(|| format!("failed to load snapshots for session {sid}"))?;
        if let Some(m) = records.iter().find(|m| m.turn_id == turn_id) {
            return Ok((sid.to_string(), m.clone()));
        }
        anyhow::bail!("turn #{turn_id} not found in session {sid}");
    }
    for sid in snapshot::list_session_ids(root)? {
        let records = match snapshot::load_manifests(root, &sid) {
            Ok(r) => r,
            Err(_) => continue,
        };
        if let Some(m) = records.iter().find(|m| m.turn_id == turn_id) {
            return Ok((sid, m.clone()));
        }
    }
    anyhow::bail!("turn #{turn_id} not found in any session (run `shiv snapshot list`)")
}

fn run_snapshot(action: SnapshotAction) -> Result<()> {
    match action {
        SnapshotAction::List { limit, session } => snapshot_list(limit, session),
        SnapshotAction::Diff { turn_id, session } => snapshot_diff(turn_id, session),
        SnapshotAction::Rollback {
            turn_id,
            dry_run,
            session,
        } => snapshot_rollback(turn_id, dry_run, session),
    }
}

fn snapshot_list(limit: usize, session: Option<String>) -> Result<()> {
    let root = snapshot::store_root();
    let mut entries: Vec<(String, snapshot::TurnManifest)> = Vec::new();
    for sid in snapshot::list_session_ids(&root)? {
        if let Some(filter) = session.as_deref() {
            if filter != sid {
                continue;
            }
        }
        let records = match snapshot::load_manifests(&root, &sid) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("  ⚠ session {sid}: {e}");
                continue;
            }
        };
        if let Err(e) = snapshot::verify_manifests(&records) {
            eprintln!("  ⚠ session {sid} failed verification ({e}) — skipped");
            continue;
        }
        for m in records {
            entries.push((sid.clone(), m));
        }
    }
    if entries.is_empty() {
        println!(
            "No recorded turns yet. Start the proxy with --snapshot (e.g. `shiv proxy --snapshot ...`)."
        );
        return Ok(());
    }
    entries.sort_by_key(|(_, a)| std::cmp::Reverse(a.timestamp_ms));
    println!(
        "{:>6}  {:<12}  {:>9}  {:<14}  {:>8}  {:>8}  {:<10}",
        "turn", "session", "when(ms)", "tool", "+ ~ -", "warnings", "hash"
    );
    for (sid, m) in entries.iter().take(limit) {
        let (added, modified, deleted) = m.change_counts();
        let short: String = m.manifest_hash.chars().take(8).collect();
        println!(
            "#{:<5}  {:<12}  {:>9}  {:<14}  +{:<2} ~{:<2} -{:<2}    {:>8}  {:<10}",
            m.turn_id,
            sid,
            m.timestamp_ms,
            m.tool_name,
            added,
            modified,
            deleted,
            m.warnings.len(),
            short
        );
    }
    Ok(())
}

fn snapshot_diff(turn_id: u64, session: Option<String>) -> Result<()> {
    let root = snapshot::store_root();
    let (sid, m) = find_manifest(&root, turn_id, session.as_deref())?;
    snapshot::verify_manifests(std::slice::from_ref(&m))?;

    println!("▎ turn #{} · session {}", m.turn_id, sid);
    println!("  tool: {} · args: {}", m.tool_name, m.tool_args_hash);
    if m.full_workspace_scan {
        println!(
            "  (heuristic full-workspace scan — touched files cannot be predicted from the tool input)"
        );
    }
    if !m.warnings.is_empty() {
        eprintln!("  warnings ({} skipped files):", m.warnings.len());
        for w in &m.warnings {
            eprintln!("    ! {w}");
        }
    }

    let mut rels: Vec<PathBuf> = m
        .pre_state
        .keys()
        .chain(m.post_state.keys())
        .cloned()
        .collect();
    rels.sort();
    rels.dedup();
    if rels.is_empty() {
        println!("  (no file changes recorded)");
    }
    for rel in &rels {
        let rel_disp = rel.display().to_string();
        let pre_e = m.pre_state.get(rel);
        let post_e = m.post_state.get(rel);
        let pre_bytes = pre_e
            .filter(|e| e.exists())
            .and_then(|e| snapshot::read_blob(&root, e.blob_sha256.as_deref().unwrap()).ok());
        let post_bytes = post_e
            .filter(|e| e.exists())
            .and_then(|e| snapshot::read_blob(&root, e.blob_sha256.as_deref().unwrap()).ok());

        let blob_broken = (pre_e.map(|e| e.exists()).unwrap_or(false) && pre_bytes.is_none())
            || (post_e.map(|e| e.exists()).unwrap_or(false) && post_bytes.is_none());
        if blob_broken {
            eprintln!("  ! blob missing/unreadable — cannot render the diff for this file");
            continue;
        }
        print!(
            "{}",
            snapshot::render_diff(&rel_disp, pre_bytes.as_deref(), post_bytes.as_deref())
        );
    }
    Ok(())
}

fn snapshot_rollback(turn_id: u64, dry_run: bool, session: Option<String>) -> Result<()> {
    let root = snapshot::store_root();
    let cwd = std::env::current_dir()?;
    let (sid, _m) = find_manifest(&root, turn_id, session.as_deref())?;
    let outcome = snapshot::rollback_session_turns(&root, &cwd, &sid, turn_id, dry_run)?;

    if dry_run {
        println!(
            "DRY-RUN — blast radius for turn #{} (session {}):",
            turn_id, sid
        );
        println!("  turns to revert : {}", outcome.turns_reverted);
        println!("  actions         : {}", outcome.actions.len());
        for a in &outcome.actions {
            println!("    · {a}");
        }
        if let Some(note) = &outcome.side_effect_note {
            eprintln!("!  {note}");
        }
        println!();
        println!("  (no changes applied — pass without --dry-run to apply)");
        return Ok(());
    }

    println!(
        "✓ Shiv restored {} file(s) across {} turn(s) (session {}).",
        outcome.files_restored, outcome.turns_reverted, sid
    );
    if outcome.files_deleted > 0 {
        println!(
            "  deleted {} file(s) created during the reverted turns.",
            outcome.files_deleted
        );
    }
    for w in &outcome.warnings {
        eprintln!("  ! {w}");
    }
    if let Some(note) = &outcome.side_effect_note {
        eprintln!("!  {note}");
    }
    println!(
        "  rollback event appended to {}",
        snapshot::audit_chain_path(&root, &sid).display()
    );
    Ok(())
}

fn run_share(
    path: PathBuf,
    entry_id: u64,
    format: String,
    output: Option<PathBuf>,
) -> Result<()> {
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read session log {}", path.display()))?;

    let mut target_entry: Option<log::SessionLogEntry> = None;
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let entry: log::SessionLogEntry = serde_json::from_str(line)
            .with_context(|| "failed to parse log entry")?;
        if entry.index == entry_id {
            target_entry = Some(entry);
            break;
        }
    }

    let entry = target_entry.with_context(|| format!("entry {entry_id} not found in log"))?;

    // Extract session id from the first entry or use the filename stem
    let session_id = raw
        .lines()
        .filter_map(|l| serde_json::from_str::<log::SessionLogEntry>(l).ok())
        .next()
        .map(|e| {
            // Try to extract from the path
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string()
        })
        .unwrap_or_else(|| "unknown".to_string());

    let receipt = share::NearMissReceipt::from_entry(&entry, &session_id);

    let content = match format.as_str() {
        "svg" => receipt.to_svg(),
        _ => receipt.to_html(),
    };

    match output {
        Some(out_path) => {
            fs::write(&out_path, &content)
                .with_context(|| format!("failed to write receipt to {}", out_path.display()))?;
            println!("✓ Receipt written to {}", out_path.display());
        }
        None => {
            println!("{content}");
        }
    }

    Ok(())
}

fn run_verify(path: PathBuf) -> Result<()> {
    let content = fs::read_to_string(&path)
        .with_context(|| format!("failed to read receipt {}", path.display()))?;

    // Try to parse as JSON receipt first
    let receipt: share::NearMissReceipt = match serde_json::from_str(&content) {
        Ok(r) => r,
        Err(_) => {
            // If it's HTML, we can't easily parse it back - just verify the format
            if content.contains("SHIV CLI") && content.contains("redacted") {
                println!("✓ HTML receipt appears valid (full verification requires JSON format)");
                return Ok(());
            }
            anyhow::bail!("receipt file is neither valid JSON nor recognizable HTML");
        }
    };

    if share::verify_receipt(&receipt)? {
        println!("✓ Receipt verification passed");
        println!("  Session: {}", receipt.session_id);
        println!("  Entry: {}", receipt.entry_id);
        println!("  Chain head: {}", receipt.chain_head);
        println!("  Redacted chain: {}", receipt.redacted_chain);
        println!();
        println!("Note: This chain is internally consistent over redacted events.");
        println!("It does NOT prove the original payloads match any external source.");
    } else {
        anyhow::bail!("receipt verification failed");
    }

    Ok(())
}

fn run_list(db_path: PathBuf) -> Result<()> {
    let queue = queue::HoldQueue::open(queue::QueueConfig {
        db_path,
        allowlist: vec![],
        timeout: 300,
    })?;

    let pending = queue.list_pending()?;

    if pending.is_empty() {
        println!("No pending requests.");
        return Ok(());
    }

    println!("{} pending request(s):", pending.len());
    println!();

    for req in &pending {
        println!("  ID: {}", req.id);
        println!("  {} {}{}", req.method, req.host, req.path);
        println!("  Body preview: {}", req.body_preview);
        if let Some(key) = &req.idempotency_key {
            println!("  Idempotency: {}", key);
        }
        println!("  Time: {}", req.timestamp);
        println!();
    }

    Ok(())
}

fn run_approve(id: String, db_path: PathBuf, yes: bool) -> Result<()> {
    let queue = queue::HoldQueue::open(queue::QueueConfig {
        db_path,
        allowlist: vec![],
        timeout: 300,
    })?;

    let req = queue
        .get_pending(&id)?
        .ok_or_else(|| anyhow::anyhow!("request {} not found or not pending", id))?;

    println!("Approve this request?");
    println!("  ID: {}", req.id);
    println!("  {} {}{}", req.method, req.host, req.path);
    println!("  Headers: {}", req.headers);
    println!("  Body hash: {}", req.body_hash);
    println!("  Body preview: {}", req.body_preview);
    println!();

    if !yes {
        println!("Type 'yes' to approve, or press Ctrl+C to cancel:");
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        let input = input.trim().to_lowercase();
        if input != "yes" {
            println!("Approval cancelled.");
            return Ok(());
        }
    }

    // Execute the request
    println!("Executing request...");

    // Build the actual HTTP request
    let client = reqwest::Client::new();
    let url = format!("https://{}{}", req.host, req.path);

    let response = match req.method.as_str() {
        "GET" => client.get(&url).send().await,
        "POST" => client.post(&url).send().await,
        "PUT" => client.put(&url).send().await,
        "PATCH" => client.patch(&url).send().await,
        "DELETE" => client.delete(&url).send().await,
        _ => anyhow::bail!("unsupported method: {}", req.method),
    };

    match response {
        Ok(resp) => {
            println!("✓ Request executed. Status: {}", resp.status());
            queue.update_status(&id, queue::RequestStatus::Approved)?;
            println!("✓ Request marked as approved.");
        }
        Err(e) => {
            println!("✗ Request failed: {}", e);
            // Don't update status - leave it pending for retry
            anyhow::bail!("request execution failed: {}", e);
        }
    }

    Ok(())
}

fn run_drop(id: String, db_path: PathBuf) -> Result<()> {
    let queue = queue::HoldQueue::open(queue::QueueConfig {
        db_path,
        allowlist: vec![],
        timeout: 300,
    })?;

    let req = queue
        .get_pending(&id)?
        .ok_or_else(|| anyhow::anyhow!("request {} not found or not pending", id))?;

    println!("Drop this request?");
    println!("  ID: {}", req.id);
    println!("  {} {}{}", req.method, req.host, req.path);
    println!();

    queue.update_status(&id, queue::RequestStatus::Dropped)?;
    println!("✓ Request dropped.");

    Ok(())
}
