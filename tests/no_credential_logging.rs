//! Unit test: No credential logging
//!
//! Proves that x-api-key and Authorization headers are never written to the
//! audit log or snapshot storage.

use axum::http::HeaderMap;
use shiv_cli::proxy::headers_to_json;

#[test]
fn test_authorization_header_redacted() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        "***".parse().unwrap(),
    );
    headers.insert("content-type", "application/json".parse().unwrap());

    let json = headers_to_json(&headers);

    // Verify authorization is redacted
    assert!(
        json.contains("authorization"),
        "Should contain authorization key"
    );
    assert!(
        json.contains("[REDACTED]"),
        "Should contain [REDACTED] placeholder"
    );
    assert!(
        !json.contains("secret-token-12345"),
        "Should NOT contain actual token"
    );
    assert!(!json.contains("Bearer"), "Should NOT contain ***");
}

#[test]
fn test_x_api_key_header_redacted() {
    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", "sk-ant-api03-secret-key".parse().unwrap());
    headers.insert("content-type", "application/json".parse().unwrap());

    let json = headers_to_json(&headers);

    // Verify x-api-key is redacted
    assert!(json.contains("x-api-key"), "Should contain x-api-key");
    assert!(
        json.contains("[REDACTED]"),
        "Should contain [REDACTED] placeholder"
    );
    assert!(
        !json.contains("sk-ant-api03-secret-key"),
        "Should NOT contain actual key"
    );
}

#[test]
fn test_cookie_header_redacted() {
    let mut headers = HeaderMap::new();
    headers.insert("cookie", "session=abc123; token=xyz789".parse().unwrap());
    headers.insert("user-agent", "test-agent".parse().unwrap());

    let json = headers_to_json(&headers);

    // Verify cookie is redacted
    assert!(json.contains("cookie"), "Should contain cookie key");
    assert!(
        json.contains("[REDACTED]"),
        "Should contain [REDACTED] placeholder"
    );
    assert!(
        !json.contains("session=abc123"),
        "Should NOT contain session cookie"
    );
    assert!(
        !json.contains("token=xyz789"),
        "Should NOT contain token cookie"
    );
}

#[test]
fn test_non_sensitive_headers_preserved() {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", "application/json".parse().unwrap());
    headers.insert("user-agent", "test-agent/1.0".parse().unwrap());
    headers.insert("accept", "*/*".parse().unwrap());

    let json = headers_to_json(&headers);

    // Verify non-sensitive headers are preserved
    assert!(
        json.contains("application/json"),
        "Should preserve content-type"
    );
    assert!(
        json.contains("test-agent/1.0"),
        "Should preserve user-agent"
    );
    assert!(json.contains("*/*"), "Should preserve accept");
    assert!(
        !json.contains("[REDACTED]"),
        "Should NOT redact non-sensitive headers"
    );
}

#[test]
fn test_multiple_sensitive_headers_all_redacted() {
    let mut headers = HeaderMap::new();
    headers.insert("authorization", "Bearer token1".parse().unwrap());
    headers.insert("x-api-key", "key2".parse().unwrap());
    headers.insert("cookie", "cookie3".parse().unwrap());
    headers.insert("content-type", "application/json".parse().unwrap());

    let json = headers_to_json(&headers);

    // Count redactions
    let redaction_count = json.matches("[REDACTED]").count();
    assert_eq!(
        redaction_count, 3,
        "Should have 3 redactions (authorization, x-api-key, cookie)"
    );

    // Verify none of the actual values are present
    assert!(!json.contains("token1"));
    assert!(!json.contains("key2"));
    assert!(!json.contains("cookie3"));
}
