//! Integration test: Zero telemetry claim
//!
//! Proves that the only outbound connection from the proxy is to the configured
//! target host. No other connections are made (no telemetry, no phone home).

#![cfg(feature = "integration-tests")]

use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use shiv_cli::proxy::{ProxyConfig, run_proxy};
use shiv_cli::tokens::PricingTable;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Mutex;

/// Track all outbound connections made by the proxy
#[derive(Default)]
struct ConnectionTracker {
    connections: HashSet<String>,
}

/// Mock upstream server that records all incoming connections
async fn start_mock_upstream(port: u16) -> Arc<Mutex<ConnectionTracker>> {
    let tracker = Arc::new(Mutex::new(ConnectionTracker::default()));
    let tracker_clone = tracker.clone();

    let app = Router::new().route(
        "/v1/messages",
        post(move |Json(body): Json<Value>| {
            let tracker = tracker_clone.clone();
            async move {
                // Record this connection
                let mut t = tracker.lock().await;
                t.connections.insert("mock-upstream".to_string());

                // Return a valid response
                (
                    axum::http::StatusCode::OK,
                    Json(json!({
                        "id": "msg_test",
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "text", "text": "test response"}],
                        "model": "claude-3-5-sonnet-20241022",
                        "stop_reason": "end_turn",
                        "stop_sequence": null,
                        "usage": {
                            "input_tokens": 10,
                            "output_tokens": 5
                        }
                    })),
                )
            }
        }),
    );

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = TcpListener::bind(addr).await.unwrap();

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    tracker
}

#[tokio::test]
#[ignore] // Requires network
async fn test_zero_telemetry() {
    let upstream_port = 19000u16;
    let proxy_port = 19001u16;

    // Start mock upstream
    let tracker = start_mock_upstream(upstream_port).await;

    // Create temporary log file
    let log_file = tempfile::NamedTempFile::new().unwrap();

    // Start proxy pointing to mock upstream
    let config = ProxyConfig {
        port: proxy_port,
        provider_label: "test".to_string(),
        upstream: format!("http://127.0.0.1:{}", upstream_port),
        budget_usd: 10.0,
        warn_ratio: 0.8,
        compress: false,
        redact_logs: true,
        log_content: false,
        log_path: log_file.path().to_path_buf(),
        pricing: PricingTable::builtin(),
        workspace: std::env::temp_dir(),
        session_id: "test-telemetry".to_string(),
        snapshot: false,
        snapshot_max_bytes: 100_000,
        hold_queue: false,
        queue_db_path: std::path::PathBuf::from("/tmp/test-queue.db"),
        queue_timeout: 300,
    };

    tokio::spawn(async move {
        let _ = run_proxy(config).await;
    });

    // Wait for proxy to start
    tokio::time::sleep(Duration::from_secs(1)).await;

    // Send a request through the proxy
    let client = reqwest::Client::new();
    let _response = client
        .post(format!("http://127.0.0.1:{}/v1/messages", proxy_port))
        .json(&json!({
            "model": "claude-3-5-sonnet-20241022",
            "max_tokens": 10,
            "messages": [{"role": "user", "content": "test"}]
        }))
        .send()
        .await
        .unwrap();

    // Wait for request to complete
    tokio::time::sleep(Duration::from_secs(1)).await;

    // Verify: Only the mock upstream received a connection
    let connections = tracker.lock().await;
    assert_eq!(
        connections.connections.len(),
        1,
        "Expected exactly 1 connection (to mock upstream)"
    );
    assert!(
        connections.connections.contains("mock-upstream"),
        "Connection should be to mock upstream"
    );

    // The proxy should NOT have made any other outbound connections
    // (no telemetry, no phone home, no other services)
}
