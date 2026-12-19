//! Integration tests for Postgres dry-run proxy (Phase 2).
//! 
//! These tests require a real Postgres database. Set `SHIV_TEST_PG_URL` env var:
//! ```bash
//! export SHIV_TEST_PG_URL="postgres://user:pass@localhost:5432/testdb"
//! cargo test --test postgres_integration -- --ignored
//! ```
//! 
//! Or use docker-compose:
//! ```bash
//! docker-compose up -d postgres-test
//! export SHIV_TEST_PG_URL="postgres://postgres:postgres@localhost:5433/postgres"
//! cargo test --test postgres_integration -- --ignored
//! ```

#![cfg(feature = "integration-tests")]

use shiv_cli::postgres::{classify_statement, execute_dry_run, PostgresProxyConfig};
use std::env;

fn get_test_pg_url() -> Option<String> {
    env::var("SHIV_TEST_PG_URL").ok()
}

#[tokio::test]
#[ignore] // Requires real Postgres
async fn test_affected_row_accuracy() {
    let pg_url = get_test_pg_url().expect("SHIV_TEST_PG_URL not set");
    
    // Setup: Create test table
    let client = tokio_postgres::connect(&pg_url, tokio_postgres::NoTls)
        .await
        .expect("Failed to connect to Postgres");
    
    client
        .batch_execute(
            "DROP TABLE IF EXISTS test_users;
             CREATE TABLE test_users (id SERIAL PRIMARY KEY, name TEXT, age INT);
             INSERT INTO test_users (name, age) VALUES 
                 ('Alice', 30), ('Bob', 25), ('Charlie', 35),
                 ('Diana', 28), ('Eve', 32), ('Frank', 40);"
        )
        .await
        .expect("Failed to setup test table");
    
    // Test: Execute SELECT with WHERE clause
    let sql = "SELECT * FROM test_users WHERE age > 30";
    let config = PostgresProxyConfig {
        listen_port: 5433,
        upstream_url: pg_url.clone(),
        sample_limit: 5,
        statement_timeout: 30,
        lock_timeout: 10,
        row_cap: 1000,
        allow_ddl: false,
    };
    
    let result = execute_dry_run(&client, sql, &config)
        .await
        .expect("Failed to execute dry run");
    
    // Verify: Should return 2 rows (Charlie=35, Eve=32, Frank=40)
    assert_eq!(result.affected_rows, Some(3), "Expected 3 rows, got {:?}", result.affected_rows);
    assert!(result.was_held, "SELECT should be held for review");
    
    // Cleanup
    client
        .batch_execute("DROP TABLE test_users")
        .await
        .expect("Failed to cleanup");
}

#[tokio::test]
#[ignore] // Requires real Postgres
async fn test_rollback_leaves_no_changes() {
    let pg_url = get_test_pg_url().expect("SHIV_TEST_PG_URL not set");
    
    // Setup
    let client = tokio_postgres::connect(&pg_url, tokio_postgres::NoTls)
        .await
        .expect("Failed to connect to Postgres");
    
    client
        .batch_execute(
            "DROP TABLE IF EXISTS test_transactions;
             CREATE TABLE test_transactions (id SERIAL PRIMARY KEY, amount INT);"
        )
        .await
        .expect("Failed to setup test table");
    
    // Get initial count
    let initial_count: i64 = client
        .query_one("SELECT COUNT(*) FROM test_transactions", &[])
        .await
        .expect("Failed to get initial count")
        .get(0);
    
    // Execute INSERT in dry run
    let sql = "INSERT INTO test_transactions (amount) VALUES (100), (200), (300)";
    let config = PostgresProxyConfig {
        listen_port: 5433,
        upstream_url: pg_url.clone(),
        sample_limit: 5,
        statement_timeout: 30,
        lock_timeout: 10,
        row_cap: 1000,
        allow_ddl: false,
    };
    
    let _result = execute_dry_run(&client, sql, &config)
        .await
        .expect("Failed to execute dry run");
    
    // Verify: No changes should persist
    let final_count: i64 = client
        .query_one("SELECT COUNT(*) FROM test_transactions", &[])
        .await
        .expect("Failed to get final count")
        .get(0);
    
    assert_eq!(initial_count, final_count, "ROLLBACK failed: rows were inserted");
    assert_eq!(final_count, 0, "Table should be empty after ROLLBACK");
    
    // Cleanup
    client
        .batch_execute("DROP TABLE test_transactions")
        .await
        .expect("Failed to cleanup");
}

#[tokio::test]
#[ignore] // Requires real Postgres
async fn test_ddl_rejected_by_default() {
    let pg_url = get_test_pg_url().expect("SHIV_TEST_PG_URL not set");
    
    let client = tokio_postgres::connect(&pg_url, tokio_postgres::NoTls)
        .await
        .expect("Failed to connect to Postgres");
    
    let sql = "ALTER TABLE test_users ADD COLUMN email TEXT";
    let config = PostgresProxyConfig {
        listen_port: 5433,
        upstream_url: pg_url.clone(),
        sample_limit: 5,
        statement_timeout: 30,
        lock_timeout: 10,
        row_cap: 1000,
        allow_ddl: false, // DDL not allowed
    };
    
    let result = execute_dry_run(&client, sql, &config).await;
    
    // Should fail or return error
    assert!(result.is_err() || result.unwrap().was_held, "DDL should be rejected when allow_ddl=false");
}

#[tokio::test]
#[ignore] // Requires real Postgres
async fn test_non_transactional_statement_held() {
    let pg_url = get_test_pg_url().expect("SHIV_TEST_PG_URL not set");
    
    let client = tokio_postgres::connect(&pg_url, tokio_postgres::NoTls)
        .await
        .expect("Failed to connect to Postgres");
    
    // CREATE INDEX CONCURRENTLY is non-transactional
    let sql = "CREATE INDEX CONCURRENTLY idx_test ON test_users(name)";
    let config = PostgresProxyConfig {
        listen_port: 5433,
        upstream_url: pg_url.clone(),
        sample_limit: 5,
        statement_timeout: 30,
        lock_timeout: 10,
        row_cap: 1000,
        allow_ddl: true,
    };
    
    let result = execute_dry_run(&client, sql, &config)
        .await
        .expect("Failed to execute dry run");
    
    // Non-transactional statements should be auto-held
    assert!(result.was_held, "Non-transactional statement should be auto-held");
    assert!(result.hold_reason.contains("non-transactional"), "Hold reason should mention non-transactional");
}
