//! Integration tests for HTTP mutation hold queue (Phase 3/4).
//!
//! Tests that mutations are actually held and NOT forwarded until approved.

#![cfg(feature = "integration-tests")]

use axum::{routing::post, Json, Router};
use serde_json::{Value, json};
use shiv_cli::proxy::{ProxyConfig, run_proxy};
use shiv_cli::queue::{HoldQueue, QueueConfig, RequestStatus};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::sleep;

/// Shared state for mock upstream server
#[derive(Default)]
struct MockUpstreamState {
    received_requests: Vec<(String, Value)>,
}

/// Start a mock upstream server that records all POST requests
async fn start_mock_upstream(port: u16) -> Arc<Mutex<MockUpstreamState>> {
    let state = Arc::new(Mutex::new(MockUpstreamState::default()));
    let state_clone = state.clone();

    let app = Router::new().route(
        "/api/test",
        post(move |Json(body): Json<Value>| {
            let state = state_clone.clone();
            async move {
                let mut s = state.lock().await;
                s.received_requests.push(("POST".to_string(), body.clone()));
                (axum::http::StatusCode::OK, Json(json!({"status": "ok"})))
            }
        }),
    );

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    state
}

#[tokio::test]
#[ignore] // Requires running proxy
async fn test_held_request_not_forwarded_until_approved() {
    let upstream_port = 18788u16;
    let proxy_port = 18789u16;

    // Start mock upstream
    let upstream_state = start_mock_upstream(upstream_port).await;

    // Create temporary queue database
    let queue_db = tempfile::NamedTempFile::new().unwrap();
    let queue_path = queue_db.path().to_path_buf();

    // Start proxy with hold queue enabled
    let config = ProxyConfig {
        port: proxy_port,
        provider_label: "test".to_string(),
        upstream: format!("http://127.0.0.1:{}", upstream_port),
        budget_usd: 10.0,
        warn_ratio: 0.8,
        compress: false,
        redact_logs: true,
        log_content: false,
        log_path: tempfile::NamedTempFile::new().unwrap().path().to_path_buf(),
        pricing: shiv_cli::tokens::PricingTable::builtin(),
        workspace: std::env::temp_dir(),
        session_id: "test-session".to_string(),
        snapshot: false,
        snapshot_max_bytes: 100_000,
        hold_queue: true,
        queue_db_path: queue_path.clone(),
        queue_timeout: 30,
    };

    tokio::spawn(async move {
        run_proxy(config).await.unwrap();
    });

    // Wait for proxy to start
    sleep(Duration::from_secs(1)).await;

    // Send a POST mutation through the proxy
    let client = reqwest::Client::new();
    let response = client
        .post(format!("http://127.0.0.1:{}/api/test", proxy_port))
        .header("Host", "127.0.0.1")
        .json(&json!({"mutation": "test", "data": "sensitive"}))
        .send()
        .await
        .unwrap();

    // Verify: Request should be held, not forwarded
    // Response should be 202 Accepted (held)
    assert_eq!(response.status(), 202, "Mutation should be held, not forwarded");

    // Verify: Upstream should NOT have received the request yet
    {
        let state = upstream_state.lock().await;
        assert_eq!(state.received_requests.len(), 0, "Upstream should not have received request yet");
    }

    // Verify: Request should be in the queue
    let queue = HoldQueue::open(QueueConfig {
        db_path: queue_path.clone(),
        allowlist: vec![],
        timeout: 30,
    })
    .unwrap();

    let pending = queue.list_pending().unwrap();
    assert_eq!(pending.len(), 1, "Queue should have 1 pending request");
    let request_id = pending[0].id.clone();

    // Approve the request
    queue.update_status(&request_id, RequestStatus::Approved).unwrap();

    // Wait for the proxy to execute the request
    sleep(Duration::from_secs(2)).await;

    // Verify: Upstream should now have received the request
    {
        let state = upstream_state.lock().await;
        assert_eq!(state.received_requests.len(), 1, "Upstream should have received 1 request after approval");
        assert_eq!(state.received_requests[0].0, "POST");
        assert_eq!(state.received_requests[0].1["mutation"], "test");
    }

    // Verify: Request should no longer be pending
    let pending = queue.list_pending().unwrap();
    assert_eq!(pending.len(), 0, "Queue should be empty after approval");
}

#[tokio::test]
#[ignore] // Requires running proxy
async fn test_dropped_request_not_forwarded() {
    let upstream_port = 18790u16;
    let proxy_port = 18791u16;

    // Start mock upstream
    let upstream_state = start_mock_upstream(upstream_port).await;

    // Create temporary queue database
    let queue_db = tempfile::NamedTempFile::new().unwrap();
    let queue_path = queue_db.path().to_path_buf();

    // Start proxy with hold queue enabled
    let config = ProxyConfig {
        port: proxy_port,
        provider_label: "test".to_string(),
        upstream: format!("http://127.0.0.1:{}", upstream_port),
        budget_usd: 10.0,
        warn_ratio: 0.8,
        compress: false,
        redact_logs: true,
        log_content: false,
        log_path: tempfile::NamedTempFile::new().unwrap().path().to_path_buf(),
        pricing: shiv_cli::tokens::PricingTable::builtin(),
        workspace: std::env::temp_dir(),
        session_id: "test-session".to_string(),
        snapshot: false,
        snapshot_max_bytes: 100_000,
        hold_queue: true,
        queue_db_path: queue_path.clone(),
        queue_timeout: 30,
    };

    tokio::spawn(async move {
        run_proxy(config).await.unwrap();
    });

    // Wait for proxy to start
    sleep(Duration::from_secs(1)).await;

    // Send a POST mutation through the proxy
    let client = reqwest::Client::new();
    let _response = client
        .post(format!("http://127.0.0.1:{}/api/test", proxy_port))
        .header("Host", "127.0.0.1")
        .json(&json!({"mutation": "drop-test"}))
        .send()
        .await
        .unwrap();

    // Get the pending request
    let queue = HoldQueue::open(QueueConfig {
        db_path: queue_path.clone(),
        allowlist: vec![],
        timeout: 30,
    })
    .unwrap();

    let pending = queue.list_pending().unwrap();
    assert_eq!(pending.len(), 1);
    let request_id = pending[0].id.clone();

    // Drop the request
    queue.update_status(&request_id, RequestStatus::Dropped).unwrap();

    // Wait for the proxy to process the drop
    sleep(Duration::from_secs(1)).await;

    // Verify: Upstream should NOT have received the request
    {
        let state = upstream_state.lock().await;
        assert_eq!(state.received_requests.len(), 0, "Dropped request should not be forwarded");
    }
}

#[tokio::test]
#[ignore] // Requires running proxy
async fn test_timeout_fails_closed() {
    let upstream_port = 18792u16;
    let proxy_port = 18793u16;

    // Start mock upstream
    let upstream_state = start_mock_upstream(upstream_port).await;

    // Create temporary queue database
    let queue_db = tempfile::NamedTempFile::new().unwrap();
    let queue_path = queue_db.path().to_path_buf();

    // Start proxy with very short timeout
    let config = ProxyConfig {
        port: proxy_port,
        provider_label: "test".to_string(),
        upstream: format!("http://127.0.0.1:{}", upstream_port),
        budget_usd: 10.0,
        warn_ratio: 0.8,
        compress: false,
        redact_logs: true,
        log_content: false,
        log_path: tempfile::NamedTempFile::new().unwrap().path().to_path_buf(),
        pricing: shiv_cli::tokens::PricingTable::builtin(),
        workspace: std::env::temp_dir(),
        session_id: "test-session".to_string(),
        snapshot: false,
        snapshot_max_bytes: 100_000,
        hold_queue: true,
        queue_db_path: queue_path.clone(),
        queue_timeout: 2, // Very short timeout
    };

    tokio::spawn(async move {
        run_proxy(config).await.unwrap();
    });

    // Wait for proxy to start
    sleep(Duration::from_secs(1)).await;

    // Send a POST mutation through the proxy (don't approve it)
    let client = reqwest::Client::new();
    let response = client
        .post(format!("http://127.0.0.1:{}/api/test", proxy_port))
        .header("Host", "127.0.0.1")
        .json(&json!({"mutation": "timeout-test"}))
        .send()
        .await
        .unwrap();

    // Should timeout and fail closed
    assert_eq!(response.status(), 408, "Request should timeout with 408");

    // Wait for timeout
    sleep(Duration::from_secs(3)).await;

    // Verify: Upstream should NOT have received the request (failed closed)
    {
        let state = upstream_state.lock().await;
        assert_eq!(state.received_requests.len(), 0, "Timeout should fail closed");
    }
}
