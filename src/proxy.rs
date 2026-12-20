use crate::budget::{SpendTracker, TurnUsage};
use crate::compress::compress_api_payload;
use crate::log::{LogRecordInput, LoggerOptions, SessionLogger};
use crate::queue::{HoldQueue, QueueConfig, RequestStatus};
use crate::snapshot::{self, PendingTurn};
use crate::tokens::{PricingTable, TOKEN_ESTIMATOR_LABEL, count_tokens};
use crate::xray::analyze_request_bloat;
use anyhow::Result;
use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use serde_json::Value;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

const MAX_BODY_BYTES: usize = 32 * 1024 * 1024; // 32 MiB for large Claude Code / Cursor contexts
const MAX_TAPPED_RESPONSE_BYTES: usize = 2 * 1024 * 1024; // fallback JSON parse only; bounded
const MAX_RETAINED_TEXT_BYTES: usize = 256 * 1024; // retained text cap per turn
const MAX_LINE_BUFFER_BYTES: usize = 4 * 1024 * 1024; // bounded line buffer (partial lines)
// Cap on the response body held back for pre-capture.
const MAX_SNAPSHOT_HELD_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub port: u16,
    pub provider_label: String,
    pub upstream: String,
    pub budget_usd: f64,
    pub warn_ratio: f64,
    /// Context compression (opt-in; off by default — see `--compress`).
    pub compress: bool,
    /// Redact known secrets in stored log content (default on).
    pub redact_logs: bool,
    /// Store raw prompt/response content in session logs (opt-in; off by default).
    pub log_content: bool,
    pub log_path: PathBuf,
    /// Resolved pricing table used for spend estimates.
    pub pricing: PricingTable,
    /// Workspace snapshotted by `--snapshot` (absolute).
    pub workspace: PathBuf,
    /// Short session id for snapshot storage (matches the session log id).
    pub session_id: String,
    /// Enable content-addressed file snapshots (opt-in via `--snapshot`).
    pub snapshot: bool,
    /// Per-file size cap for snapshotting (from shiv.toml).
    pub snapshot_max_bytes: u64,
    /// Enable HTTP mutation hold queue (Phase 3).
    pub hold_queue: bool,
    /// Path to the hold queue SQLite database.
    pub queue_db_path: PathBuf,
    /// Timeout in seconds for held mutations.
    pub queue_timeout: u64,
}
    pub snapshot: bool,
    /// Per-file size cap for snapshotting (from shiv.toml).
    pub snapshot_max_bytes: u64,
    /// Enable HTTP mutation hold queue (Phase 3).
    pub hold_queue: bool,
    /// Path to the SQLite queue database.
    pub queue_db_path: PathBuf,
    /// Allowed hosts for the hold queue (empty means all allowed).
    pub queue_allowlist: Vec<String>,
    /// Timeout in seconds for held requests.
    pub queue_timeout: u64,
}

struct ProxyState {
    config: ProxyConfig,
    client: reqwest::Client,
    tracker: Mutex<SpendTracker>,
    logger: Mutex<SessionLogger>,
    /// Tool uses captured for the current/previous response, awaiting their tool_result.
    pending_turns: Mutex<Vec<PendingTurn>>,
    /// Monotonic turn counter for the current session (starts at 0).
    next_turn_id: Mutex<u64>,
    /// HTTP mutation hold queue (Phase 3).
    queue: Arc<Mutex<Option<HoldQueue>>>,
}

/// A single response parser shared by the streaming path and the non-streaming fallback.
/// Text is retained up to `MAX_RETAINED_TEXT_BYTES`; usage is tracked separately from
/// retained text so no unbounded content is ever kept in memory.
#[derive(Debug, Default)]
pub struct ParsedUpstreamResponse {
    pub text: String,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub output_tokens: u64,
    /// True when the provider sent input usage (Anthropic/OpenAI shape).
    pub input_seen: bool,
    /// True when the provider sent output usage.
    pub output_seen: bool,
    /// False when the stream errored or the client disconnected mid-stream.
    pub stream_complete: bool,
    /// True when retained text was capped at the retention limit.
    pub retained_truncated: bool,
}

impl ParsedUpstreamResponse {
    fn new() -> Self {
        Self {
            stream_complete: true,
            retained_truncated: false,
            ..Self::default()
        }
    }

    fn push_text(&mut self, s: &str) {
        let remaining = MAX_RETAINED_TEXT_BYTES.saturating_sub(self.text.len());
        if remaining == 0 {
            self.retained_truncated = true;
            return;
        }
        if remaining < s.len() {
            let mut cut = remaining;
            while cut > 0 && !s.is_char_boundary(cut) {
                cut -= 1;
            }
            self.text.push_str(&s[..cut]);
            self.retained_truncated = true;
        } else {
            self.text.push_str(s);
        }
    }

    /// Process a single SSE line (`data: {...}`) or any other line; non-matching
    /// lines are ignored.
    fn process_sse_line(&mut self, line: &str) {
        let line = line.trim_end();
        let Some(data) = line.strip_prefix("data:") else {
            return;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return;
        };
        self.process_event_value(&v);
    }

    fn process_event_value(&mut self, v: &Value) {
        // Anthropic message_start: usage on the message object.
        if let Some(u) = v.pointer("/message/usage") {
            let in_t = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
            let cr = u
                .get("cache_read_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let cc = u
                .get("cache_creation_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if in_t + cr + cc > 0 {
                self.input_tokens = in_t;
                self.cache_read_tokens = cr;
                self.cache_creation_tokens = cc;
                self.input_seen = true;
            }
        }
        // Final usage chunk (Anthropic message_delta / OpenAI / OpenRouter).
        if let Some(u) = v.get("usage") {
            let out_t = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
            let prompt_t = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
            let completion_t = u
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let in_t = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
            if in_t > 0 {
                self.input_tokens = in_t;
                self.input_seen = true;
            }
            if out_t > 0 {
                self.output_tokens = out_t;
                self.output_seen = true;
            }
            if prompt_t > 0 || completion_t > 0 {
                let (i, cr, cc, o) = parse_openai_usage(u);
                if i + cr + cc > 0 {
                    self.input_tokens = i;
                    self.cache_read_tokens = cr;
                    self.cache_creation_tokens = cc;
                    self.input_seen = true;
                }
                if o > 0 {
                    self.output_tokens = o;
                    self.output_seen = true;
                }
            }
        }
        // Text deltas (Anthropic content_block_delta and OpenAI choices delta).
        if let Some(d) = v.pointer("/delta/text").and_then(Value::as_str) {
            self.push_text(d);
        }
        if let Some(d) = v
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
        {
            self.push_text(d);
        }
    }

    /// Parse a whole non-streaming JSON body. Used as a fallback when no SSE
    /// data was seen — the body must therefore match the Anthropic or OpenAI
    /// JSON response shape. The body is already size-capped by the caller.
    fn parse_json_body(&mut self, body: &[u8]) {
        let Ok(v) = serde_json::from_slice::<Value>(body) else {
            return;
        };
        if let Some(u) = v.get("usage") {
            let in_t = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
            let cr = u
                .get("cache_read_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let cc = u
                .get("cache_creation_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let out_t = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
            let prompt_t = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
            let completion_t = u
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if in_t + cr + cc > 0 {
                self.input_tokens = in_t;
                self.cache_read_tokens = cr;
                self.cache_creation_tokens = cc;
                self.input_seen = true;
                if out_t > 0 {
                    self.output_tokens = out_t;
                    self.output_seen = true;
                }
            } else if prompt_t > 0 || completion_t > 0 {
                let (i, cr, _cc, o) = parse_openai_usage(u);
                if i + cr > 0 {
                    self.input_tokens = i;
                    self.cache_read_tokens = cr;
                    self.input_seen = true;
                }
                if o > 0 {
                    self.output_tokens = o;
                    self.output_seen = true;
                }
            }
        }
        // Anthropic content blocks
        if let Some(arr) = v.get("content").and_then(Value::as_array) {
            let texts: Vec<&str> = arr
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect();
            if !texts.is_empty() {
                let joined = texts.join("\n");
                self.push_text(&joined);
            }
        }
        // OpenAI choices
        if self.text.is_empty() {
            if let Some(t) = v
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
            {
                self.push_text(t);
            }
        }
    }
}

/// Parses OpenAI-style usage fields, subtracts cached tokens from the
/// non-cached input count so they are never double-counted, and returns
/// (non-cached input, cache read, cache creation, output).
fn parse_openai_usage(u: &Value) -> (u64, u64, u64, u64) {
    let prompt_t = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
    let completion_t = u
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached = u
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let input = prompt_t.saturating_sub(cached);
    (input, cached, 0, completion_t)
}

/// Parses token usage and assistant text from either SSE streams (Anthropic / OpenAI)
/// or standard non-streaming JSON responses.
#[cfg(test)]
pub fn parse_upstream_response(raw: &[u8]) -> ParsedUpstreamResponse {
    let mut p = ParsedUpstreamResponse::new();
    let text = String::from_utf8_lossy(raw).into_owned();
    for line in text.lines() {
        p.process_sse_line(line);
    }
    if p.text.is_empty() && !p.input_seen && !p.output_seen {
        p.parse_json_body(raw);
    }
    p
}

/// Redacts query parameter values whose names look like credentials.
/// Used before storing the endpoint or printing it — never trust a raw query string.
fn is_sensitive_param(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    // Explicit exclusion for common non-sensitive params that contain sensitive substrings
    if n == "max_tokens" {
        return false;
    }
    [
        "key",
        "token",
        "secret",
        "password",
        "passwd",
        "pwd",
        "auth",
        "credential",
        "signature",
        "sig",
        "session",
        "cookie",
        "private",
        "bearer",
        "access",
    ]
    .iter()
    .any(|k| n.contains(k))
}

/// Sanitize an HTTP request target for local logging/printing: strips URL
/// userinfo, keeps the path, and redacts query parameter values whose names
/// look like credentials. Non-sensitive parameters are kept (capped in count
/// and length) so the endpoint remains useful for debugging.
fn sanitize_endpoint(path_and_query: &str) -> String {
    let (raw_path, query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_and_query, None),
    };
    // Strip URL userinfo (user:password@host) — keep the path portion.
    let path = match raw_path.rfind('@') {
        Some(at) => &raw_path[at + 1..],
        None => raw_path,
    };
    let path = if path.is_empty() { "/" } else { path };

    let mut out = path.to_string();
    if let Some(q) = query {
        let mut kept: Vec<String> = Vec::new();
        for pair in q.split('&').take(20) {
            if kept.len() >= 10 {
                break;
            }
            let (name, value) = match pair.split_once('=') {
                Some((n, v)) => (n, v),
                None => (pair, ""),
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            if is_sensitive_param(name) {
                kept.push(format!("{}=[REDACTED]", name));
            } else {
                let value_head: String = value.chars().take(64).collect();
                kept.push(format!("{}={}", name, value_head));
            }
        }
        if !kept.is_empty() {
            out.push('?');
            out.push_str(&kept.join("&"));
            // Bound total length
            if out.chars().count() > 200 {
                out = out.chars().take(200).collect();
            }
        }
    }
    out
}

pub async fn run_proxy(config: ProxyConfig) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()?;
    let logger = SessionLogger::open(
        config.log_path.clone(),
        &LoggerOptions::new(config.log_content, config.redact_logs),
    )?;
    let active_log_path = logger.path().to_path_buf();
    let tracker = SpendTracker::new(config.budget_usd, config.warn_ratio, config.pricing.clone());

    // Initialize hold queue if enabled
    let queue = if config.hold_queue {
        let q = HoldQueue::open(QueueConfig {
            db_path: config.queue_db_path.clone(),
            allowlist: config.queue_allowlist.clone(),
            timeout: config.queue_timeout,
        })?;
        Some(q)
    } else {
        None
    };

    let state = Arc::new(ProxyState {
        config: config.clone(),
        client,
        tracker: Mutex::new(tracker),
        logger: Mutex::new(logger),
        pending_turns: Mutex::new(Vec::new()),
        next_turn_id: Mutex::new(0),
        queue: Arc::new(Mutex::new(queue)),
    });

    let app = Router::new()
        .fallback(handle_proxy_request)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], config.port));
    let listener = tokio::net::TcpListener::bind(addr).await?;

    println!("\x1b[1;33m</> SHIV-CLI v0.2.1 · LOCAL X-RAY & OPTIONAL COMPRESSION PROXY\x1b[0m");
    println!("  Listening   : http://{addr}  (loopback-only)");
    println!("  Upstream    : {}", config.upstream);
    println!(
        "  Compression : {}",
        if config.compress {
            "ON (--compress: whitespace + tool noise + duplicate dedup)"
        } else {
            "OFF (pass-through X-Ray + logging)"
        }
    );
    println!(
        "  Log content : {}",
        if config.log_content {
            "ON (--log-content; stored locally, redacted when enabled)"
        } else {
            "OFF (metadata + content hashes only)"
        }
    );
    println!(
        "  Redaction   : {}",
        if config.redact_logs {
            "ON"
        } else {
            "OFF (known secrets may be stored)"
        }
    );
    println!("  Pricing     : {}", config.pricing.label());
    println!("  Token est   : {TOKEN_ESTIMATOR_LABEL}");
    println!(
        "  Soft Budget : ${:.2} (warning at {:.0}%)",
        config.budget_usd,
        config.warn_ratio * 100.0
    );
    println!("  SHA-256 Log : {}", active_log_path.display());
    if config.snapshot {
        println!(
            "  Snapshot   : ON (--snapshot; store in {}; session snapshots/{}/)",
            snapshot::store_root().join("objects").display(),
            config.session_id
        );
        println!("               ⚠️  EXPERIMENTAL: This feature is under active development.");
        println!("               Side effects from Bash/MCP cannot be fully rolled back.");
    }
    println!();
    println!("  Point Claude Code : ANTHROPIC_BASE_URL=http://{addr} claude");
    println!("  Point OpenAI/CLI  : OPENAI_BASE_URL=http://{addr}/v1");
    println!("──────────────────────────────────────────────────────────────────────────────");

    axum::serve(listener, app).await?;
    Ok(())
}

fn is_hop_by_hop_or_encoding(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "host"
            | "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
            | "content-length"
            | "accept-encoding"
    )
}

fn extract_latest_prompt(payload: &Value) -> String {
    let Some(msgs) = payload.get("messages").and_then(Value::as_array) else {
        return String::new();
    };
    for msg in msgs.iter().rev() {
        if msg.get("role").and_then(Value::as_str) == Some("user") {
            if let Some(s) = msg.get("content").and_then(Value::as_str) {
                return s.chars().take(4000).collect();
            }
            if let Some(arr) = msg.get("content").and_then(Value::as_array) {
                let joined: Vec<&str> = arr
                    .iter()
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .collect();
                if !joined.is_empty() {
                    return joined.join("\n").chars().take(4000).collect();
                }
            }
        }
    }
    String::new()
}

/// Tool result ids referenced by the request: handles both Anthropic
/// (content blocks of type `tool_result` with `tool_use_id`) and OpenAI
/// (`role: "tool"` messages with `tool_call_id`) shapes.
fn collect_tool_result_ids(json: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    let Some(msgs) = json.get("messages").and_then(|m| m.as_array()) else {
        return ids;
    };
    for msg in msgs {
        if msg.get("role").and_then(|r| r.as_str()) == Some("tool") {
            if let Some(id) = msg.get("tool_call_id").and_then(|i| i.as_str()) {
                ids.push(id.to_string());
            }
        }
        if let Some(arr) = msg.get("content").and_then(|c| c.as_array()) {
            for b in arr {
                if b.get("type").and_then(|t| t.as_str()) == Some("tool_result") {
                    if let Some(id) = b.get("tool_use_id").and_then(|i| i.as_str()) {
                        ids.push(id.to_string());
                    }
                }
            }
        }
    }
    ids
}

/// Re-hash the files touched by pending tool calls and append a hash-chained
/// manifest to the session's manifests.jsonl. Best-effort: errors are reported
/// and never block forwarding.
fn capture_post_state(state: &Arc<ProxyState>, ids: &[String]) {
    let store_root = snapshot::store_root();
    let workspace = state.config.workspace.clone();
    let max = state.config.snapshot_max_bytes;

    let matched: Vec<PendingTurn> = {
        let mut pending = state.pending_turns.lock().expect("pending turns mutex");
        let mut keep = Vec::new();
        let mut matched = Vec::new();
        for p in pending.drain(..) {
            if ids.iter().any(|id| id == &p.tool_use_id) {
                matched.push(p);
            } else {
                keep.push(p);
            }
        }
        *pending = keep;
        matched
    };

    for pending in matched {
        let captured = snapshot::capture_paths(
            &store_root,
            &workspace,
            &pending.paths,
            pending.full_scan,
            max,
        );
        let (pre_changed, post_changed) =
            snapshot::changed_entries(&pending.pre_state, &captured.state);
        let prev_ledger_hash = {
            let logger = state.logger.lock().expect("logger mutex");
            logger.head_hash()
        };
        let manifest = snapshot::finalize_manifest(
            snapshot::TurnManifest {
                turn_id: pending.turn_id,
                session_id: state.config.session_id.clone(),
                timestamp_ms: pending.timestamp_ms,
                tool_name: pending.tool_name.clone(),
                tool_args_hash: pending.tool_args_hash.clone(),
                full_workspace_scan: pending.full_scan,
                pre_state: pre_changed,
                post_state: post_changed,
                prev_ledger_hash: String::new(), // set by finalize_manifest
                manifest_hash: String::new(),
                warnings: pending
                    .warnings
                    .iter()
                    .cloned()
                    .chain(captured.warnings.iter().cloned())
                    .collect(),
            },
            prev_ledger_hash,
        );
        if let Err(e) = snapshot::append_manifest(&store_root, &state.config.session_id, &manifest)
        {
            eprintln!("\x1b[31m[snapshot] failed to append manifest: {e}\x1b[0m");
            continue;
        }
        let (added, modified, deleted) = manifest.change_counts();
        println!(
            "\x1b[90m[snapshot] turn #{} executed: +{} ~{} -{}\x1b[0m",
            pending.turn_id, added, modified, deleted
        );
    }
}

/// Check if an HTTP method is a mutation that should be held in the queue.
fn is_mutation_method(method: &Method) -> bool {
    matches!(method, Method::POST | Method::PUT | Method::PATCH | Method::DELETE)
}

/// Convert headers to JSON string for storage.
/// Sensitive headers (authorization, x-api-key, cookie) are redacted.
pub fn headers_to_json(headers: &HeaderMap) -> String {
    let mut map = serde_json::Map::new();
    for (name, value) in headers {
        if let Ok(v) = value.to_str() {
            // Redact sensitive headers
            let lower = name.as_str().to_lowercase();
            if lower.contains("authorization") || lower.contains("cookie") || lower.contains("token") {
                map.insert(name.to_string(), serde_json::Value::String("[REDACTED]".to_string()));
            } else {
                map.insert(name.to_string(), serde_json::Value::String(v.to_string()));
            }
        }
    }
    serde_json::to_string(&map).unwrap_or_else(|_| "{}".to_string())
}

async fn handle_proxy_request(
    State(state): State<Arc<ProxyState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path_and_query = uri.path_and_query().map(|pq| pq.as_str()).unwrap_or("/");
    // Endpoint for logging/printing: sanitized so credentials never land in logs.
    let sanitized_endpoint = sanitize_endpoint(path_and_query);
    let target_url = format!(
        "{}{}",
        state.config.upstream.trim_end_matches('/'),
        path_and_query
    );

    let mut forward_body = body.to_vec();
    let mut model = "unknown".to_string();
    let mut prompt_text = String::new();
    let mut est_input_tokens = 0u64;
    let mut bloat_tokens = 0u64;
    let mut saved_tokens = 0u64;
    let mut is_llm_turn = false;

    if method == Method::POST && !body.is_empty() {
        if let Ok(mut json_val) = serde_json::from_slice::<Value>(&body) {
            if json_val.get("messages").is_some() {
                is_llm_turn = true;
                // Honest default: do not claim a model we don't know.
                model = json_val
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                let (est_in, bloat) = analyze_request_bloat(&json_val);
                est_input_tokens = est_in;
                bloat_tokens = bloat.total_bloat_tokens();

                if state.config.compress {
                    let comp_stats = compress_api_payload(&mut json_val);
                    saved_tokens = comp_stats.tokens_saved();
                    // Log the prompt as actually sent (post-compression), never the pre-compression text.
                    prompt_text = extract_latest_prompt(&json_val);
                    if let Ok(serialized) = serde_json::to_vec(&json_val) {
                        forward_body = serialized;
                    }
                } else {
                    prompt_text = extract_latest_prompt(&json_val);
                }
            }
        }
    }

    // Post-state capture: tool results in this request mean the tool calls
    // from the previous response have executed. Record how files changed.
    if state.config.snapshot && is_llm_turn {
        if let Ok(json) = serde_json::from_slice::<Value>(&forward_body) {
            let mut ids = collect_tool_result_ids(&json);
            ids.sort_unstable();
            ids.dedup();
            if !ids.is_empty() {
                capture_post_state(&state, &ids);
            }
        }
    }

    let req_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, format!("Invalid HTTP method: {e}")).into_response();
        }
    };

    // Phase 3: Hold mutations in queue until approved/dropped
    let queue = state.queue.lock().expect("queue mutex");
    if let Some(ref q) = *queue {
        if is_mutation_method(&req_method) {
            // Extract host from headers or URI
            let host = headers
                .get("host")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("unknown")
                .to_string();

            // Hash the body
            let body_hash = crate::log::sha256_hex(&body);

            // Preview (first 256 chars, redacted)
            let body_preview = String::from_utf8_lossy(&body)
                .chars()
                .take(256)
                .collect::<String>();
            let body_preview_redacted = crate::log::redact_secrets(&body_preview);

            // Check for idempotency key
            let idempotency_key = headers
                .get("idempotency-key")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());

            // Enqueue the request
            let headers_json = headers_to_json(&headers);
            match q.enqueue(
                req_method.as_str(),
                &host,
                path_and_query,
                &headers_json,
                &body_hash,
                &body_preview_redacted,
                idempotency_key.as_deref(),
            ) {
                Ok(request_id) => {
                    drop(queue); // Release mutex before waiting

                    println!(
                        "\x1b[33m[shiv queue] mutation held: {} {}{} (id: {})\x1b[0m",
                        req_method, host, path_and_query, request_id
                    );

                    // Wait for approval/drop with timeout
                    let (tx, rx) = oneshot::channel::<Result<(StatusCode, Vec<u8>, HeaderMap)>>();

                    // Spawn a task to poll the queue for approval
                    let queue_clone = state.queue.clone();
                    let request_id_clone = request_id.clone();
                    let timeout_secs = state.config.queue_timeout;

                    tokio::spawn(async move {
                        let start = std::time::Instant::now();
                        loop {
                            if start.elapsed() > Duration::from_secs(timeout_secs) {
                                let _ = tx.send(Err(anyhow::anyhow!("timeout waiting for approval")));
                                return;
                            }

                            // Check if request was approved/dropped
                            let q = queue_clone.lock().expect("queue mutex");
                            if let Some(ref queue) = *q {
                                if let Ok(Some(req)) = queue.get_pending(&request_id_clone) {
                                    if req.status == RequestStatus::Approved {
                                        // Execute the request
                                        let client = reqwest::Client::new();
                                        let url = format!("https://{}{}", req.host, req.path);

                                        let resp = match req.method.as_str() {
                                            "GET" => client.get(&url).send().await,
                                            "POST" => client.post(&url).send().await,
                                            "PUT" => client.put(&url).send().await,
                                            "PATCH" => client.patch(&url).send().await,
                                            "DELETE" => client.delete(&url).send().await,
                                            _ => {
                                                let _ = tx.send(Err(anyhow::anyhow!("unsupported method")));
                                                return;
                                            }
                                        };

                                        match resp {
                                            Ok(r) => {
                                                let status = r.status();
                                                let resp_headers = r.headers().clone();
                                                let resp_bytes = r.bytes().await.unwrap_or_default();
                                                let _ = tx.send(Ok((status, resp_bytes.to_vec(), resp_headers)));
                                            }
                                            Err(e) => {
                                                let _ = tx.send(Err(anyhow::anyhow!("execution failed: {}", e)));
                                            }
                                        }
                                        return;
                                    } else if req.status == RequestStatus::Dropped {
                                        let _ = tx.send(Err(anyhow::anyhow!("request dropped")));
                                        return;
                                    }
                                }
                            }
                            drop(q);

                            tokio::time::sleep(Duration::from_millis(500)).await;
                        }
                    });

                    // Wait for the result
                    match tokio::time::timeout(Duration::from_secs(state.config.queue_timeout), rx).await {
                        Ok(Ok(Ok((status, resp_bytes, resp_headers)))) => {
                            println!(
                                "\x1b[90m[shiv queue] mutation approved and executed: {}\x1b[0m",
                                request_id
                            );
                            let mut response = Response::new(Body::from(resp_bytes));
                            *response.status_mut() = status;
                            *response.headers_mut() = resp_headers;
                            return response;
                        }
                        Ok(Ok(Err(e))) => {
                            println!(
                                "\x1b[31m[shiv queue] mutation execution failed: {}\x1b[0m",
                                e
                            );
                            return (StatusCode::BAD_GATEWAY, format!("Execution failed: {e}")).into_response();
                        }
                        Ok(Err(_)) | Err(_) => {
                            println!(
                                "\x1b[31m[shiv queue] mutation timeout or dropped: {}\x1b[0m",
                                request_id
                            );
                            return (
                                StatusCode::REQUEST_TIMEOUT,
                                format!("Request held for {}s without approval", state.config.queue_timeout),
                            )
                                .into_response();
                        }
                    }
                }
                Err(e) => {
                    drop(queue);
                    println!("\x1b[31m[shiv queue] failed to enqueue: {}\x1b[0m", e);
                    return (StatusCode::BAD_REQUEST, format!("Queue error: {e}")).into_response();
                }
            }
        }
    }
    drop(queue);

    let mut req_builder = state.client.request(req_method, &target_url);
    for (name, val) in &headers {
        let lower = name.as_str().to_ascii_lowercase();
        if is_hop_by_hop_or_encoding(&lower) {
            continue;
        }
        if let (Ok(rn), Ok(rv)) = (
            reqwest::header::HeaderName::from_bytes(name.as_str().as_bytes()),
            reqwest::header::HeaderValue::from_bytes(val.as_bytes()),
        ) {
            req_builder = req_builder.header(rn, rv);
        }
    }
    if !forward_body.is_empty() {
        req_builder = req_builder.body(forward_body);
    }

    let upstream_resp = match req_builder.send().await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("\x1b[31m[shiv proxy error] upstream {target_url} failed: {e}\x1b[0m");
            return (StatusCode::BAD_GATEWAY, format!("Upstream error: {e}")).into_response();
        }
    };

    let status =
        StatusCode::from_u16(upstream_resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);

    let mut resp_headers = HeaderMap::new();
    for (name, val) in upstream_resp.headers() {
        let lower = name.as_str().to_ascii_lowercase();
        if is_hop_by_hop_or_encoding(&lower) {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_bytes(val.as_bytes()),
        ) {
            resp_headers.insert(hn, hv);
        }
    }

    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(64);
    let state_clone = state.clone();
    let sanitized_owned = sanitized_endpoint.clone();

    tokio::spawn(async move {
        let mut stream = upstream_resp.bytes_stream();
        let mut parser = ParsedUpstreamResponse::new();
        let mut line_buf = String::new();
        let mut tapped: Vec<u8> = Vec::new();
        // Snapshot gating: hold the whole response while it is parsed so the
        // pre-capture happens BEFORE any tool-use-bearing response reaches the
        // agent (and the tool can only execute after that). Only enabled for
        // LLM turns; everything else streams normally.
        let mut held: Vec<u8> = Vec::new();
        let mut held_bail = false; // response exceeded the capture cap — cannot snapshot

        while let Some(item) = stream.next().await {
            match item {
                Ok(chunk) => {
                    if tapped.len() < MAX_TAPPED_RESPONSE_BYTES {
                        let remaining = MAX_TAPPED_RESPONSE_BYTES - tapped.len();
                        tapped.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                    }
                    // Incremental bounded SSE parse (never holds more than one chunk + one partial line).
                    let text = String::from_utf8_lossy(&chunk).into_owned();
                    line_buf.push_str(&text);
                    while let Some(pos) = line_buf.find('\n') {
                        let line = line_buf[..pos].to_string();
                        line_buf.drain(..pos + 1);
                        parser.process_sse_line(&line);
                    }
                    if line_buf.len() > MAX_LINE_BUFFER_BYTES {
                        // Bound the line buffer; the partial line is processed, the next chunk starts fresh.
                        let line = line_buf.trim_end().to_string();
                        line_buf.clear();
                        parser.process_sse_line(&line);
                    }

                    if state_clone.config.snapshot && is_llm_turn && !held_bail {
                        if held.len() < MAX_SNAPSHOT_HELD_BYTES {
                            held.extend_from_slice(&chunk);
                            continue;
                        }
                        // Over the cap — flush what we have and stream the rest.
                        held_bail = true;
                        if !held.is_empty() {
                            let _ = tx.send(Ok(Bytes::from(std::mem::take(&mut held)))).await;
                        }
                        eprintln!(
                            "\x1b[33m[shiv snapshot] response exceeds the {MAX_SNAPSHOT_HELD_BYTES} byte capture cap — snapshot capture skipped for this turn\x1b[0m"
                        );
                        if tx.send(Ok(chunk)).await.is_err() {
                            parser.stream_complete = false; // client disconnected
                            break;
                        }
                        continue;
                    }

                    if tx.send(Ok(chunk)).await.is_err() {
                        parser.stream_complete = false; // client disconnected
                        break;
                    }
                }
                Err(err) => {
                    parser.stream_complete = false;
                    if !held.is_empty() && !held_bail {
                        // Nothing left to capture — forward partial body as-is.
                        let _ = tx.send(Ok(Bytes::from(std::mem::take(&mut held)))).await;
                    }
                    let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                    break;
                }
            }
        }

        // End of the upstream stream: if we were holding the response for
        // capture, do the pre-capture NOW, then deliver the held body. The
        // agent can only start the tool call once the full tool-use block
        // arrives — which happens after this point — so pre-capture races
        // ahead of the tool.
        if state_clone.config.snapshot && is_llm_turn && !held_bail && !held.is_empty() {
            let tool_uses = snapshot::extract_tool_uses(&held);
            if !tool_uses.is_empty() {
                // Replace any stale pending turns from earlier generations —
                // only the newest tool uses are relevant to the next request.
                state_clone
                    .pending_turns
                    .lock()
                    .expect("pending turns mutex")
                    .clear();
                let workspace = state_clone.config.workspace.clone();
                let store_root = snapshot::store_root();
                for tu in &tool_uses {
                    let (paths, full_scan) = snapshot::extract_targets(&tu.name, &tu.input);
                    let captured = snapshot::capture_paths(
                        &store_root,
                        &workspace,
                        &paths,
                        full_scan,
                        state_clone.config.snapshot_max_bytes,
                    );
                    let turn_id = {
                        let mut n = state_clone.next_turn_id.lock().expect("turn counter mutex");
                        *n += 1;
                        *n
                    };
                    let tool_args_hash = snapshot::sha256_hex(
                        serde_json::to_string(&tu.input)
                            .unwrap_or_else(|_| "{}".to_string())
                            .as_bytes(),
                    );
                    let warnings_count = captured.warnings.len();
                    state_clone
                        .pending_turns
                        .lock()
                        .expect("pending turns mutex")
                        .push(PendingTurn {
                            turn_id,
                            tool_use_id: tu.id.clone(),
                            tool_name: tu.name.clone(),
                            tool_args_hash,
                            timestamp_ms: snapshot::now_ms(),
                            paths,
                            full_scan,
                            pre_state: captured.state,
                            warnings: captured.warnings,
                        });
                    println!(
                        "\x1b[90m[snapshot] turn #{turn_id} pre-captured ({} {}, {} warnings)\x1b[0m",
                        tu.name,
                        if full_scan {
                            "workspace scan"
                        } else {
                            "explicit paths"
                        },
                        warnings_count
                    );
                }
            }
            let _ = tx.send(Ok(Bytes::from(held))).await;
        }

        if !line_buf.trim().is_empty() {
            parser.process_sse_line(line_buf.trim_end());
        }

        // Non-streaming JSON fallback: no SSE parsed and the buffer parses as JSON.
        let looks_like_json = tapped
            .iter()
            .find(|&&b| !(b == b' ' || b == b'\t' || b == b'\n'))
            == Some(&b'{');
        if looks_like_json && parser.text.is_empty() && !parser.input_seen && !parser.output_seen {
            parser.parse_json_body(&tapped);
        }

        if is_llm_turn {
            let parsed = parser;
            let total_input =
                parsed.input_tokens + parsed.cache_read_tokens + parsed.cache_creation_tokens;
            let usage_source = if !parsed.stream_complete || parsed.retained_truncated {
                "partial"
            } else if parsed.input_seen && parsed.output_seen {
                "provider"
            } else if parsed.input_seen || parsed.output_seen {
                "partial"
            } else {
                "estimated"
            };

            let final_input = if parsed.input_seen {
                parsed.input_tokens
            } else {
                est_input_tokens.saturating_sub(saved_tokens)
            };
            let final_output = if parsed.output_seen {
                parsed.output_tokens
            } else {
                count_tokens(&parsed.text)
            };
            let final_cache_read = if parsed.input_seen {
                parsed.cache_read_tokens
            } else {
                0
            };
            let final_cache_creation = if parsed.input_seen {
                parsed.cache_creation_tokens
            } else {
                0
            };

            let (turn_usd, bar_output) = {
                let mut tracker = state_clone.tracker.lock().expect("tracker mutex");
                let (usd, alert) = tracker.record_turn(
                    &model,
                    TurnUsage {
                        input_tokens: final_input,
                        cache_read_tokens: final_cache_read,
                        cache_creation_tokens: final_cache_creation,
                        output_tokens: final_output,
                    },
                    bloat_tokens,
                    saved_tokens,
                );
                (usd, tracker.format_terminal_update(&alert))
            };

            let log_entry_res = {
                let mut logger = state_clone.logger.lock().expect("logger mutex");
                logger.append(LogRecordInput {
                    provider: &state_clone.config.provider_label,
                    endpoint: &sanitized_owned,
                    model: &model,
                    prompt: &prompt_text,
                    response: &parsed.text,
                    input_tokens: final_input,
                    cache_read_tokens: final_cache_read,
                    cache_creation_tokens: final_cache_creation,
                    output_tokens: final_output,
                    bloat_tokens,
                    saved_tokens,
                    estimated_usd: turn_usd,
                    usage_source,
                    action_events: Vec::new(),
                })
            };

            let hash_tag = match log_entry_res {
                Ok(entry) => format!("sha256:{}", &entry.entry_hash[..8]),
                Err(e) => format!("log_err:{e}"),
            };

            println!(
                "\x1b[90m[{model} · {sanitized_owned} · in:{total_input} out:{final_output} · usage:{usage_source} · bloat:{bloat_tokens} · saved:{saved_tokens} · ~${turn_usd:.4}est] {hash_tag}\x1b[0m\n{bar_output}"
            );
        }
    });

    let body_stream = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });

    let mut response = Response::new(Body::from_stream(body_stream));
    *response.status_mut() = status;
    *response.headers_mut() = resp_headers;
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_anthropic_sse_usage_and_text_deltas() {
        let sse = b"event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":525}}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello \"}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Rust\"}}\n\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":272}}\n\n";

        let parsed = parse_upstream_response(sse);
        assert_eq!(parsed.input_tokens, 525);
        assert_eq!(parsed.output_tokens, 272);
        assert_eq!(parsed.text, "Hello Rust");
        assert!(parsed.input_seen && parsed.output_seen);
        assert!(parsed.stream_complete);
    }

    #[test]
    fn parses_openai_non_streaming_json_usage() {
        let raw = br#"{"choices":[{"message":{"content":"Done"}}],"usage":{"prompt_tokens":410,"completion_tokens":28}}"#;
        let parsed = parse_upstream_response(raw);
        assert_eq!(parsed.input_tokens, 410);
        assert_eq!(parsed.output_tokens, 28);
        assert_eq!(parsed.text, "Done");
        assert!(parsed.input_seen && parsed.output_seen);
    }

    #[test]
    fn subtracts_cached_tokens_from_non_cached_input() {
        let raw = br#"{"choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":100,"completion_tokens":30,"prompt_tokens_details":{"cached_tokens":60}}}"#;
        let parsed = parse_upstream_response(raw);
        assert_eq!(parsed.input_tokens, 40);
        assert_eq!(parsed.cache_read_tokens, 60);
        assert_eq!(parsed.output_tokens, 30);
    }

    #[test]
    fn truncates_retained_text_but_keeps_usage() {
        // Very large stream: retained text must be capped, usage still parsed.
        let mut sse = String::new();
        for i in 0..2000 {
            sse.push_str(&format!(
                "data: {{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":\"chunk-{:04}-{}\"}}}}\n\n",
                i, "x".repeat(200)
            ));
        }
        sse.push_str("data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":999}}\n\n");
        let parsed = parse_upstream_response(sse.as_bytes());
        assert!(parsed.retained_truncated);
        assert!(parsed.text.len() <= MAX_RETAINED_TEXT_BYTES);
        assert_eq!(parsed.output_tokens, 999);
    }

    #[test]
    fn sanitize_endpoint_redacts_credentials_and_userinfo() {
        let out =
            sanitize_endpoint("/v1/messages?api_key=sk-secret123&token=bearertok&max_tokens=1000");
        assert!(!out.contains("sk-secret123"));
        assert!(!out.contains("bearertok"));
        assert!(out.contains("max_tokens=1000"));
        assert!(out.contains("api_key=[REDACTED]"));

        let out = sanitize_endpoint("http://user:password@example.com/path?token=abc");
        assert!(!out.contains("password"));
        assert!(!out.contains("abc"));

        let out = sanitize_endpoint("/v1/messages?page=2&limit=10");
        assert_eq!(out, "/v1/messages?page=2&limit=10");

        let empty_path = sanitize_endpoint("?token=abc");
        assert!(!empty_path.contains("abc"));
    }

    #[test]
    fn sensitive_param_detection_is_case_insensitive() {
        assert!(is_sensitive_param("API_KEY"));
        assert!(is_sensitive_param("authorization"));
        assert!(is_sensitive_param("password"));
        assert!(is_sensitive_param("session_token"));
        assert!(!is_sensitive_param("page"));
        assert!(!is_sensitive_param("limit"));
    }

    #[test]
    fn extract_latest_prompt_finds_last_user_text() {
        let payload = serde_json::json!({
            "model": "claude-sonnet-4-6",
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "first"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "middle"}]},
                {"role": "user", "content": [{"type": "text", "text": "last"}]}
            ]
        });
        assert_eq!(extract_latest_prompt(&payload), "last");
    }

    #[test]
    fn parses_openai_streaming_text_deltas_and_final_usage() {
        let sse = b"data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\n\
data: {\"choices\":[],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":12}}\n\n\
";
        let parsed = parse_upstream_response(sse);
        assert_eq!(parsed.text, "Hello world");
        assert_eq!(parsed.input_tokens, 120);
        assert_eq!(parsed.output_tokens, 12);
        assert!(parsed.input_seen && parsed.output_seen);
    }

    #[test]
    fn missing_usage_marks_not_seen() {
        let sse = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
        let parsed = parse_upstream_response(sse);
        assert!(!parsed.input_seen);
        assert!(!parsed.output_seen);
        assert_eq!(parsed.text, "hi");
    }
}
