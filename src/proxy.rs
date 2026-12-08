use crate::budget::SpendTracker;
use crate::compress::compress_api_payload;
use crate::log::{LogRecordInput, SessionLogger};
use crate::tokens::count_tokens;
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
use tokio::sync::mpsc;

const MAX_BODY_BYTES: usize = 32 * 1024 * 1024; // 32 MiB for large Claude Code / Cursor contexts
const MAX_TAPPED_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub port: u16,
    pub provider_label: String,
    pub upstream: String,
    pub budget_usd: f64,
    pub warn_ratio: f64,
    pub compress: bool,
    pub redact_logs: bool,
    pub log_path: PathBuf,
}

struct ProxyState {
    config: ProxyConfig,
    client: reqwest::Client,
    tracker: Mutex<SpendTracker>,
    logger: Mutex<SessionLogger>,
}

pub async fn run_proxy(config: ProxyConfig) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()?;
    let logger = SessionLogger::open(&config.log_path, config.redact_logs)?;
    let active_log_path = logger.path().to_path_buf();
    let tracker = SpendTracker::new(config.budget_usd, config.warn_ratio);

    let state = Arc::new(ProxyState {
        config: config.clone(),
        client,
        tracker: Mutex::new(tracker),
        logger: Mutex::new(logger),
    });

    let app = Router::new()
        .fallback(handle_proxy_request)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], config.port));
    let listener = tokio::net::TcpListener::bind(addr).await?;

    println!("\x1b[1;33m</> SHIV-CLI v1.0 · LOCAL X-RAY & COMPRESSION PROXY\x1b[0m");
    println!("  Listening   : http://{addr}  (loopback-only)");
    println!("  Upstream    : {}", config.upstream);
    println!(
        "  Compression : {}",
        if config.compress { "ON (whitespace + tool noise + duplicate dedup)" } else { "OFF (pass-through X-Ray only)" }
    );
    println!(
        "  Soft Budget : ${:.2} (warning at {:.0}%)",
        config.budget_usd,
        config.warn_ratio * 100.0
    );
    println!("  SHA-256 Log : {}", active_log_path.display());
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

#[derive(Debug, Default)]
pub struct ParsedUpstreamResponse {
    text: String,
    input_tokens: u64,
    output_tokens: u64,
}

/// Parses token usage and assistant text from either SSE streams (Anthropic / OpenAI)
/// or standard non-streaming JSON responses.
pub fn parse_upstream_response(raw: &[u8]) -> ParsedUpstreamResponse {
    let body = String::from_utf8_lossy(raw);
    let mut parsed = ParsedUpstreamResponse::default();

    // Non-streaming JSON response
    let trimmed = body.trim();
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            if let Some(u) = v.get("usage") {
                parsed.input_tokens = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0)
                    + u.get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                    + u.get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                    + u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
                parsed.output_tokens = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0)
                    + u.get("completion_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
            }
            // Anthropic content blocks
            if let Some(arr) = v.get("content").and_then(Value::as_array) {
                let texts: Vec<&str> = arr
                    .iter()
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .collect();
                parsed.text = texts.join("\n");
            }
            // OpenAI choices
            if parsed.text.is_empty() {
                if let Some(t) = v
                    .pointer("/choices/0/message/content")
                    .and_then(Value::as_str)
                {
                    parsed.text = t.to_string();
                }
            }
            return parsed;
        }
    }

    // SSE stream (`data: {...}`)
    let mut text_buf = String::new();
    for line in body.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            continue;
        };

        // Anthropic `message_start` usage
        if let Some(u) = v.pointer("/message/usage") {
            let in_t = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0)
                + u.get("cache_read_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                + u.get("cache_creation_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
            if in_t > 0 {
                parsed.input_tokens = in_t;
            }
        }
        // Anthropic `message_delta` or OpenAI final `usage`
        if let Some(u) = v.get("usage") {
            let in_t = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0)
                + u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
            let out_t = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0)
                + u.get("completion_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
            if in_t > 0 {
                parsed.input_tokens = in_t;
            }
            if out_t > 0 {
                parsed.output_tokens = out_t;
            }
        }

        // Anthropic text delta
        if let Some(delta) = v.pointer("/delta/text").and_then(Value::as_str) {
            text_buf.push_str(delta);
        }
        // OpenAI text delta
        if let Some(delta) = v
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
        {
            text_buf.push_str(delta);
        }
    }

    parsed.text = text_buf;
    parsed
}

async fn handle_proxy_request(
    State(state): State<Arc<ProxyState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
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
                model = json_val
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("claude-sonnet-4-6")
                    .to_string();
                prompt_text = extract_latest_prompt(&json_val);

                let (est_in, bloat) = analyze_request_bloat(&json_val);
                est_input_tokens = est_in;
                bloat_tokens = bloat.total_bloat_tokens();

                if state.config.compress {
                    let comp_stats = compress_api_payload(&mut json_val);
                    saved_tokens = comp_stats.tokens_saved();
                    if let Ok(serialized) = serde_json::to_vec(&json_val) {
                        forward_body = serialized;
                    }
                }
            }
        }
    }

    let req_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(e) => return (StatusCode::BAD_REQUEST, format!("Invalid HTTP method: {e}")).into_response(),
    };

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

    let status = StatusCode::from_u16(upstream_resp.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);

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
    let endpoint_owned = path_and_query.to_string();

    tokio::spawn(async move {
        let mut stream = upstream_resp.bytes_stream();
        let mut tapped: Vec<u8> = Vec::new();

        while let Some(item) = stream.next().await {
            match item {
                Ok(chunk) => {
                    if tapped.len() < MAX_TAPPED_RESPONSE_BYTES {
                        let remaining = MAX_TAPPED_RESPONSE_BYTES - tapped.len();
                        tapped.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                    }
                    if tx.send(Ok(chunk)).await.is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                    break;
                }
            }
        }

        if is_llm_turn {
            let parsed = parse_upstream_response(&tapped);
            let final_in = if parsed.input_tokens > 0 {
                parsed.input_tokens
            } else {
                est_input_tokens.saturating_sub(saved_tokens)
            };
            let final_out = if parsed.output_tokens > 0 {
                parsed.output_tokens
            } else {
                count_tokens(&parsed.text)
            };

            let (turn_usd, bar_output) = {
                let mut tracker = state_clone.tracker.lock().expect("tracker mutex");
                let (usd, alert) = tracker.record_turn(
                    &model,
                    final_in,
                    final_out,
                    bloat_tokens,
                    saved_tokens,
                );
                (usd, tracker.format_terminal_update(&alert))
            };

            let log_entry_res = {
                let mut logger = state_clone.logger.lock().expect("logger mutex");
                logger.append(LogRecordInput {
                    provider: &state_clone.config.provider_label,
                    endpoint: &endpoint_owned,
                    model: &model,
                    prompt: &prompt_text,
                    response: &parsed.text,
                    input_tokens: final_in,
                    output_tokens: final_out,
                    bloat_tokens,
                    saved_tokens,
                    estimated_usd: turn_usd,
                })
            };

            let hash_tag = match log_entry_res {
                Ok(entry) => format!("sha256:{}", &entry.entry_hash[..8]),
                Err(e) => format!("log_err:{e}"),
            };

            println!(
                "\x1b[90m[{} · {} · in:{} out:{} · bloat:{} · saved:{} · {}]\x1b[0m\n{bar_output}",
                model,
                endpoint_owned,
                final_in,
                final_out,
                bloat_tokens,
                saved_tokens,
                hash_tag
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
    }

    #[test]
    fn parses_openai_non_streaming_json_usage() {
        let raw = br#"{"choices":[{"message":{"content":"Done"}}],"usage":{"prompt_tokens":410,"completion_tokens":28}}"#;
        let parsed = parse_upstream_response(raw);
        assert_eq!(parsed.input_tokens, 410);
        assert_eq!(parsed.output_tokens, 28);
        assert_eq!(parsed.text, "Done");
    }
}
