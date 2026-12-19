//! HTTP mutation hold queue (Phase 3).
//!
//! Stores pending HTTP mutations (POST/PUT/PATCH/DELETE) in a local SQLite
//! database until they are approved or dropped via `shiv approve` / `shiv drop`.

use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// A held HTTP request in the queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeldRequest {
    pub id: String,
    pub timestamp: u64,
    pub method: String,
    pub host: String,
    pub path: String,
    pub headers: String,
    pub body_hash: String,
    pub body_preview: String,
    pub idempotency_key: Option<String>,
    pub status: RequestStatus,
}

/// Status of a held request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum RequestStatus {
    /// Waiting for approval.
    Pending,
    /// Approved and executed.
    Approved,
    /// Dropped/discarded.
    Dropped,
}

impl std::fmt::Display for RequestStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pending => write!(f, "pending"),
            Self::Approved => write!(f, "approved"),
            Self::Dropped => write!(f, "dropped"),
        }
    }
}

/// Configuration for the HTTP hold queue.
#[derive(Debug, Clone)]
pub struct QueueConfig {
    /// Path to the SQLite database file.
    pub db_path: PathBuf,
    /// Allowed hosts (empty means all allowed).
    pub allowlist: Vec<String>,
    /// Timeout in seconds for held requests.
    pub timeout: u64,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            db_path: PathBuf::from("shiv-queue.db"),
            allowlist: vec![],
            timeout: 300,
        }
    }
}

/// HTTP hold queue backed by SQLite.
pub struct HoldQueue {
    conn: Connection,
    config: QueueConfig,
}

impl HoldQueue {
    /// Open or create the queue database.
    pub fn open(config: QueueConfig) -> Result<Self> {
        let conn = Connection::open(&config.db_path)
            .with_context(|| format!("failed to open queue database {}", config.db_path.display()))?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS held_requests (
                id TEXT PRIMARY KEY,
                timestamp INTEGER NOT NULL,
                method TEXT NOT NULL,
                host TEXT NOT NULL,
                path TEXT NOT NULL,
                headers TEXT NOT NULL,
                body_hash TEXT NOT NULL,
                body_preview TEXT NOT NULL,
                idempotency_key TEXT,
                status TEXT NOT NULL DEFAULT 'pending'
            );
            CREATE INDEX IF NOT EXISTS idx_status ON held_requests(status);
            CREATE INDEX IF NOT EXISTS idx_idempotency ON held_requests(idempotency_key);"
        )?;

        Ok(Self { conn, config })
    }

    /// Add a new request to the queue.
    pub fn enqueue(
        &self,
        method: &str,
        host: &str,
        path: &str,
        headers: &str,
        body_hash: &str,
        body_preview: &str,
        idempotency_key: Option<&str>,
    ) -> Result<String> {
        // Check if host is allowed
        if !self.config.allowlist.is_empty() {
            let allowed = self
                .config
                .allowlist
                .iter()
                .any(|h| host == h || h == "*");
            if !allowed {
                anyhow::bail!("host {} not in allowlist", host);
            }
        }

        // Check for duplicate idempotency key
        if let Some(key) = idempotency_key {
            let count: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM held_requests WHERE idempotency_key = ? AND status = 'pending'",
                params![key],
                |row| row.get(0),
            )?;
            if count > 0 {
                anyhow::bail!("duplicate idempotency key: {}", key);
            }
        }

        let id = uuid::Uuid::new_v4().to_string();
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        self.conn.execute(
            "INSERT INTO held_requests (id, timestamp, method, host, path, headers, body_hash, body_preview, idempotency_key, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending')",
            params![id, timestamp, method, host, path, headers, body_hash, body_preview, idempotency_key],
        )?;

        Ok(id)
    }

    /// Get a pending request by ID.
    pub fn get_pending(&self, id: &str) -> Result<Option<HeldRequest>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, timestamp, method, host, path, headers, body_hash, body_preview, idempotency_key, status
             FROM held_requests WHERE id = ? AND status = 'pending'"
        )?;

        let mut rows = stmt.query(params![id])?;

        if let Some(row) = rows.next()? {
            Ok(Some(HeldRequest {
                id: row.get(0)?,
                timestamp: row.get(1)?,
                method: row.get(2)?,
                host: row.get(3)?,
                path: row.get(4)?,
                headers: row.get(5)?,
                body_hash: row.get(6)?,
                body_preview: row.get(7)?,
                idempotency_key: row.get(8)?,
                status: RequestStatus::Pending,
            }))
        } else {
            Ok(None)
        }
    }

    /// List all pending requests.
    pub fn list_pending(&self) -> Result<Vec<HeldRequest>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, timestamp, method, host, path, headers, body_hash, body_preview, idempotency_key, status
             FROM held_requests WHERE status = 'pending' ORDER BY timestamp DESC"
        )?;

        let rows = stmt.query_map([], |row| {
            Ok(HeldRequest {
                id: row.get(0)?,
                timestamp: row.get(1)?,
                method: row.get(2)?,
                host: row.get(3)?,
                path: row.get(4)?,
                headers: row.get(5)?,
                body_hash: row.get(6)?,
                body_preview: row.get(7)?,
                idempotency_key: row.get(8)?,
                status: RequestStatus::Pending,
            })
        })?;

        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| anyhow::anyhow!(e))
    }

    /// Update request status.
    pub fn update_status(&self, id: &str, status: RequestStatus) -> Result<()> {
        self.conn.execute(
            "UPDATE held_requests SET status = ? WHERE id = ?",
            params![status.to_string(), id],
        )?;
        Ok(())
    }

    /// Clean up old completed requests (older than 24 hours).
    pub fn cleanup_old(&self) -> Result<usize> {
        let cutoff = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            - 86400;

        let count = self.conn.execute(
            "DELETE FROM held_requests WHERE status != 'pending' AND timestamp < ?",
            params![cutoff],
        )?;

        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env::temp_dir;

    fn test_queue() -> HoldQueue {
        let path = temp_dir().join(format!("test_queue_{}.db", uuid::Uuid::new_v4()));
        HoldQueue::open(QueueConfig {
            db_path: path,
            allowlist: vec![],
            timeout: 300,
        })
        .unwrap()
    }

    #[test]
    fn enqueue_and_get_pending() {
        let queue = test_queue();
        let id = queue
            .enqueue(
                "POST",
                "api.example.com",
                "/v1/users",
                "Content-Type: application/json",
                "abc123",
                "{\"name\": \"Alice\"}",
                None,
            )
            .unwrap();

        let req = queue.get_pending(&id).unwrap().unwrap();
        assert_eq!(req.method, "POST");
        assert_eq!(req.host, "api.example.com");
        assert_eq!(req.status, RequestStatus::Pending);
    }

    #[test]
    fn duplicate_idempotency_key_rejected() {
        let queue = test_queue();
        queue
            .enqueue(
                "POST",
                "api.example.com",
                "/v1/users",
                "",
                "hash1",
                "body1",
                Some("key-123"),
            )
            .unwrap();

        let result = queue.enqueue(
            "POST",
            "api.example.com",
            "/v1/users",
            "",
            "hash2",
            "body2",
            Some("key-123"),
        );

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("duplicate"));
    }

    #[test]
    fn host_not_in_allowlist_rejected() {
        let path = temp_dir().join(format!("test_queue_{}.db", uuid::Uuid::new_v4()));
        let queue = HoldQueue::open(QueueConfig {
            db_path: path,
            allowlist: vec!["allowed.com".to_string()],
            timeout: 300,
        })
        .unwrap();

        let result = queue.enqueue(
            "POST",
            "evil.com",
            "/v1/data",
            "",
            "hash",
            "body",
            None,
        );

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("allowlist"));
    }

    #[test]
    fn update_status() {
        let queue = test_queue();
        let id = queue
            .enqueue("POST", "api.example.com", "/v1/users", "", "hash", "body", None)
            .unwrap();

        queue.update_status(&id, RequestStatus::Approved).unwrap();

        let req = queue.get_pending(&id).unwrap();
        assert!(req.is_none());
    }

    #[test]
    fn list_pending() {
        let queue = test_queue();
        queue
            .enqueue("POST", "api.example.com", "/v1/users", "", "hash1", "body1", None)
            .unwrap();
        queue
            .enqueue("PUT", "api.example.com", "/v1/users/1", "", "hash2", "body2", None)
            .unwrap();

        let pending = queue.list_pending().unwrap();
        assert_eq!(pending.len(), 2);
    }
}
