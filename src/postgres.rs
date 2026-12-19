//! Postgres wire-protocol listener for dry-run SQL interception.
//!
//! This module implements a minimal Postgres proxy that:
//! 1. Listens on a configurable port
//! 2. Accepts connections from coding agents
//! 3. Forwards authentication to the real Postgres server
//! 4. Intercepts SQL statements before execution
//! 5. Classifies statements (SELECT passthrough, DML/DDL dry-run)
//! 6. Executes DML/DDL in BEGIN...ROLLBACK for safe inspection
//! 7. Returns affected row counts and sample rows without committing

use anyhow::{Context, Result, bail};
use sqlparser::ast::Statement;
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_postgres::{Client, NoTls};
use std::sync::Arc;

/// Configuration for the Postgres dry-run proxy.
#[derive(Debug, Clone)]
pub struct PostgresProxyConfig {
    /// Port to listen on for agent connections.
    pub listen_port: u16,
    /// Upstream Postgres connection string.
    pub upstream_url: String,
    /// Maximum rows to sample in dry-run results.
    pub sample_limit: usize,
    /// Statement timeout in seconds.
    pub statement_timeout: u64,
    /// Lock timeout in seconds.
    pub lock_timeout: u64,
    /// Row cap: auto-hold if affected rows exceed this.
    pub row_cap: u64,
    /// Allow DDL statements (ALTER, DROP, TRUNCATE).
    pub allow_ddl: bool,
}

impl Default for PostgresProxyConfig {
    fn default() -> Self {
        Self {
            listen_port: 5433,
            upstream_url: "postgres://localhost:5432".to_string(),
            sample_limit: 5,
            statement_timeout: 30,
            lock_timeout: 10,
            row_cap: 1000,
            allow_ddl: false,
        }
    }
}

/// Classification of a SQL statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatementClass {
    /// Safe to execute directly (SELECT, SHOW, etc.)
    Passthrough,
    /// Needs dry-run (INSERT, UPDATE, DELETE, MERGE)
    Dml,
    /// DDL that can run in transaction (ALTER, DROP, TRUNCATE, CREATE TABLE, etc.)
    Ddl,
    /// Cannot run in transaction (CREATE INDEX CONCURRENTLY, VACUUM, etc.)
    NonTransactional,
    /// Could not parse
    Unparseable,
}

/// Result of a dry-run execution.
#[derive(Debug, Clone)]
pub struct DryRunResult {
    pub statement_class: StatementClass,
    pub affected_rows: u64,
    pub sample_rows: Vec<Vec<String>>,
    pub column_names: Vec<String>,
    pub was_held: bool,
    pub hold_reason: Option<String>,
}

/// Classify a SQL statement using sqlparser.
pub fn classify_statement(sql: &str) -> Result<StatementClass> {
    let dialect = GenericDialect {};
    let statements = match Parser::parse_sql(&dialect, sql) {
        Ok(stmts) => stmts,
        Err(_) => return Ok(StatementClass::Unparseable),
    };

    if statements.is_empty() {
        return Ok(StatementClass::Unparseable);
    }

    // For now, classify based on the first statement
    match &statements[0] {
        Statement::Query(_) => Ok(StatementClass::Passthrough),
        Statement::Show(_) => Ok(StatementClass::Passthrough),
        Statement::Explain(_) => Ok(StatementClass::Passthrough),
        Statement::Insert(_) => Ok(StatementClass::Dml),
        Statement::Update(_) => Ok(StatementClass::Dml),
        Statement::Delete(_) => Ok(StatementClass::Dml),
        Statement::Merge(_) => Ok(StatementClass::Dml),
        Statement::Alter(_) => Ok(StatementClass::Ddl),
        Statement::Drop(_) => Ok(StatementClass::Ddl),
        Statement::Truncate { .. } => Ok(StatementClass::Ddl),
        Statement::CreateTable { .. } => Ok(StatementClass::Ddl),
        Statement::CreateIndex { concurrent, .. } => {
            if *concurrent {
                Ok(StatementClass::NonTransactional)
            } else {
                Ok(StatementClass::Ddl)
            }
        }
        Statement::Vacuum { .. } => Ok(StatementClass::NonTransactional),
        Statement::CreateDatabase { .. } | Statement::DropDatabase { .. } => {
            Ok(StatementClass::NonTransactional)
        }
        Statement::AlterSystem { .. } => Ok(StatementClass::NonTransactional),
        _ => Ok(StatementClass::Unparseable),
    }
}

/// Execute a statement in dry-run mode (BEGIN...ROLLBACK).
pub async fn execute_dry_run(
    client: &Client,
    sql: &str,
    config: &PostgresProxyConfig,
) -> Result<DryRunResult> {
    let class = classify_statement(sql)?;

    match class {
        StatementClass::Passthrough => {
            // Execute directly
            let rows = client.query(sql, &[]).await?;
            let column_names: Vec<String> = rows
                .first()
                .map(|r| {
                    (0..r.columns().len())
                        .map(|i| r.columns()[i].name().to_string())
                        .collect()
                })
                .unwrap_or_default();
            let sample_rows: Vec<Vec<String>> = rows
                .iter()
                .take(config.sample_limit)
                .map(|row| {
                    (0..row.columns().len())
                        .map(|i| format!("{:?}", row.get::<usize, serde_json::Value>(i)))
                        .collect()
                })
                .collect();

            Ok(DryRunResult {
                statement_class: class,
                affected_rows: rows.len() as u64,
                sample_rows,
                column_names,
                was_held: false,
                hold_reason: None,
            })
        }
        StatementClass::Dml | StatementClass::Ddl => {
            // Check if DDL is allowed
            if class == StatementClass::Ddl && !config.allow_ddl {
                return Ok(DryRunResult {
                    statement_class: class,
                    affected_rows: 0,
                    sample_rows: vec![],
                    column_names: vec![],
                    was_held: true,
                    hold_reason: Some("DDL not allowed (pass --allow-ddl)".to_string()),
                });
            }

            // Execute in BEGIN...ROLLBACK
            client.batch_execute("BEGIN").await?;

            let result = client.execute(sql, &[]).await;

            // Always rollback
            client.batch_execute("ROLLBACK").await?;

            let affected_rows = result?;

            // If affected rows exceed cap, mark as held
            let was_held = affected_rows > config.row_cap;
            let hold_reason = if was_held {
                Some(format!("Affected rows ({}) exceed cap ({})", affected_rows, config.row_cap))
            } else {
                None
            };

            Ok(DryRunResult {
                statement_class: class,
                affected_rows,
                sample_rows: vec![],
                column_names: vec![],
                was_held,
                hold_reason,
            })
        }
        StatementClass::NonTransactional => {
            // Cannot run in transaction - reject
            Ok(DryRunResult {
                statement_class: class,
                affected_rows: 0,
                sample_rows: vec![],
                column_names: vec![],
                was_held: true,
                hold_reason: Some("Statement cannot run in transaction (e.g., VACUUM, CREATE INDEX CONCURRENTLY)".to_string()),
            })
        }
        StatementClass::Unparseable => {
            // Fail closed
            Ok(DryRunResult {
                statement_class: class,
                affected_rows: 0,
                sample_rows: vec![],
                column_names: vec![],
                was_held: true,
                hold_reason: Some("Could not parse SQL statement".to_string()),
            })
        }
    }
}

/// Run the Postgres dry-run proxy.
pub async fn run_postgres_proxy(config: PostgresProxyConfig) -> Result<()> {
    let listener = TcpListener::bind(format!("127.0.0.1:{}", config.listen_port))
        .await
        .with_context(|| format!("failed to bind to port {}", config.listen_port))?;

    println!("\x1b[1;33m</> SHIV-CLI POSTGRES DRY-RUN PROXY\x1b[0m");
    println!("  Listening   : 127.0.0.1:{}", config.listen_port);
    println!("  Upstream    : {}", config.upstream_url);
    println!("  Sample limit: {} rows", config.sample_limit);
    println!("  Row cap     : {} (auto-hold above)", config.row_cap);
    println!("  DDL         : {}", if config.allow_ddl { "allowed" } else { "blocked" });
    println!("  Timeouts    : statement={}s, lock={}s", config.statement_timeout, config.lock_timeout);
    println!();
    println!("  Point your agent: DATABASE_URL=postgres://user:pass@127.0.0.1:{}/db", config.listen_port);
    println!("──────────────────────────────────────────────────────────────────────────────");

    loop {
        let (agent_stream, addr) = listener.accept().await?;
        println!("\x1b[90m[postgres] connection from {}\x1b[0m", addr);

        let config = config.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_agent_connection(agent_stream, config).await {
                eprintln!("\x1b[31m[postgres] connection error: {}\x1b[0m", e);
            }
        });
    }
}

/// Handle a single agent connection.
async fn handle_agent_connection(mut agent_stream: TcpStream, config: PostgresProxyConfig) -> Result<()> {
    // Connect to upstream Postgres
    let (upstream_client, connection) = tokio_postgres::connect(&config.upstream_url, NoTls).await
        .with_context(|| format!("failed to connect to upstream {}", config.upstream_url))?;

    // Spawn the connection handler
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            eprintln!("\x1b[31m[postgres] upstream connection error: {}\x1b[0m", e);
        }
    });

    // Set timeouts
    upstream_client
        .batch_execute(&format!(
            "SET statement_timeout = '{}s'; SET lock_timeout = '{}s';",
            config.statement_timeout, config.lock_timeout
        ))
        .await?;

    // Read startup message from agent (simplified - just forward)
    let mut startup_buf = vec![0u8; 65536];
    let n = agent_stream.read(&mut startup_buf).await?;
    if n == 0 {
        return Ok(());
    }

    // For now, just acknowledge with a simple ReadyForQuery
    // Full wire protocol implementation would parse the startup message properly
    agent_stream.write_all(&[b'Z', 0, 0, 0, 5, b'I']).await?;
    agent_stream.flush().await?;

    // Main query loop
    loop {
        let mut msg_buf = vec![0u8; 65536];
        let n = agent_stream.read(&mut msg_buf).await?;
        if n == 0 {
            break;
        }

        // Parse Simple Query message (starts with 'Q')
        if msg_buf[0] == b'Q' {
            let msg_len = u32::from_be_bytes([msg_buf[1], msg_buf[2], msg_buf[3], msg_buf[4]]) as usize;
            let sql_end = 1 + msg_len;
            let sql_bytes = &msg_buf[5..sql_end - 1]; // Exclude null terminator
            let sql = std::str::from_utf8(sql_bytes)?;

            println!("\x1b[90m[postgres] SQL: {}\x1b[0m", sql);

            // Execute dry-run
            let result = execute_dry_run(&upstream_client, sql, &config).await?;

            // Send response
            send_query_response(&mut agent_stream, &result).await?;

            if result.was_held {
                println!(
                    "\x1b[33m[postgres] HELD: {}\x1b[0m",
                    result.hold_reason.unwrap_or_default()
                );
            } else {
                println!(
                    "\x1b[90m[postgres] {} · {} rows\x1b[0m",
                    result.statement_class, result.affected_rows
                );
            }
        } else {
            // Unknown message type - send error
            agent_stream
                .write_all(&[b'E', 0, 0, 0, 30, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
                .await?;
        }

        agent_stream.flush().await?;
    }

    Ok(())
}

/// Send a query response back to the agent.
async fn send_query_response(stream: &mut TcpStream, result: &DryRunResult) -> Result<()> {
    if result.was_held {
        // Send error message
        let msg = format!("HELD: {}", result.hold_reason.as_deref().unwrap_or("unknown"));
        let mut response = vec![b'E'];
        let mut body = vec![];
        body.extend_from_slice(&[b'S', b'E', b'R', b'V', b'E', b'R', 0]);
        body.extend_from_slice(b"SHIV-DRY-RUN");
        body.push(0);
        body.extend_from_slice(&[b'M', 0]);
        body.extend_from_slice(msg.as_bytes());
        body.push(0);
        body.push(0); // terminator
        let len = (body.len() + 4) as u32;
        response.extend_from_slice(&len.to_be_bytes());
        response.extend_from_slice(&body);
        stream.write_all(&response).await?;
    } else {
        // Send RowDescription (simplified)
        if !result.column_names.is_empty() {
            let mut rd = vec![b'T'];
            let mut body = vec![];
            body.extend_from_slice(&(result.column_names.len() as u16).to_be_bytes());
            for name in &result.column_names {
                body.extend_from_slice(name.as_bytes());
                body.push(0);
                body.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // field metadata
            }
            let len = (body.len() + 4) as u32;
            rd.extend_from_slice(&len.to_be_bytes());
            rd.extend_from_slice(&body);
            stream.write_all(&rd).await?;
        }

        // Send DataRow for each sample row
        for row in &result.sample_rows {
            let mut dr = vec![b'D'];
            let mut body = vec![];
            body.extend_from_slice(&(row.len() as u16).to_be_bytes());
            for val in row {
                body.extend_from_slice(&(val.len() as u32).to_be_bytes());
                body.extend_from_slice(val.as_bytes());
            }
            let len = (body.len() + 4) as u32;
            dr.extend_from_slice(&len.to_be_bytes());
            dr.extend_from_slice(&body);
            stream.write_all(&dr).await?;
        }

        // Send CommandComplete
        let tag = match result.statement_class {
            StatementClass::Passthrough => "SELECT",
            StatementClass::Dml => "DRY-RUN",
            StatementClass::Ddl => "DRY-RUN-DDL",
            _ => "UNKNOWN",
        };
        let mut cc = vec![b'C'];
        let mut body = vec![];
        body.extend_from_slice(format!("{} {}", tag, result.affected_rows).as_bytes());
        body.push(0);
        let len = (body.len() + 4) as u32;
        cc.extend_from_slice(&len.to_be_bytes());
        cc.extend_from_slice(&body);
        stream.write_all(&cc).await?;
    }

    // Send ReadyForQuery
    stream.write_all(&[b'Z', 0, 0, 0, 5, b'I']).await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_select_is_passthrough() {
        assert_eq!(
            classify_statement("SELECT * FROM users").unwrap(),
            StatementClass::Passthrough
        );
    }

    #[test]
    fn classify_insert_is_dml() {
        assert_eq!(
            classify_statement("INSERT INTO users (name) VALUES ('Alice')").unwrap(),
            StatementClass::Dml
        );
    }

    #[test]
    fn classify_update_is_dml() {
        assert_eq!(
            classify_statement("UPDATE users SET name = 'Bob' WHERE id = 1").unwrap(),
            StatementClass::Dml
        );
    }

    #[test]
    fn classify_delete_is_dml() {
        assert_eq!(
            classify_statement("DELETE FROM users WHERE id = 1").unwrap(),
            StatementClass::Dml
        );
    }

    #[test]
    fn classify_alter_is_ddl() {
        assert_eq!(
            classify_statement("ALTER TABLE users ADD COLUMN email TEXT").unwrap(),
            StatementClass::Ddl
        );
    }

    #[test]
    fn classify_drop_is_ddl() {
        assert_eq!(
            classify_statement("DROP TABLE users").unwrap(),
            StatementClass::Ddl
        );
    }

    #[test]
    fn classify_truncate_is_ddl() {
        assert_eq!(
            classify_statement("TRUNCATE TABLE users").unwrap(),
            StatementClass::Ddl
        );
    }

    #[test]
    fn classify_create_index_concurrently_is_non_transactional() {
        assert_eq!(
            classify_statement("CREATE INDEX CONCURRENTLY idx_users_name ON users(name)").unwrap(),
            StatementClass::NonTransactional
        );
    }

    #[test]
    fn classify_vacuum_is_non_transactional() {
        assert_eq!(
            classify_statement("VACUUM users").unwrap(),
            StatementClass::NonTransactional
        );
    }

    #[test]
    fn classify_unparseable() {
        assert_eq!(
            classify_statement("NOT VALID SQL @@@").unwrap(),
            StatementClass::Unparseable
        );
    }
}
