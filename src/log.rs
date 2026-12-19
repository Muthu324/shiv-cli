use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

fn secret_patterns() -> &'static [Regex] {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            // Private keys (PEM blocks)
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            // Provider secret keys (Anthropic / OpenAI / OpenRouter style)
            r"\bsk-ant-[A-Za-z0-9_\-]{16,}\b",
            r"\bsk-(?:or-v1-|proj-|svcacct-)?[A-Za-z0-9_\-]{20,}\b",
            // AWS access key ids and secret access keys (context-anchored)
            r"\bAKIA[0-9A-Z]{16}\b",
            r#"(?i)(?:aws[_ ]?secret[_ ]?access[_ ]?key|secret[_ ]?access[_ ]?key|secret[_ ]?key|private[_ ]?key)[\"']?\s*[=:]\s*[\"']?[A-Za-z0-9/+=]{20,}"#,
            // GitHub tokens (classic and fine-grained)
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b",
            r"\bgithub_pat_[A-Za-z0-9_]{20,}\b",
            // Google API keys and OAuth access tokens
            r"\bAIza[0-9A-Za-z_\-]{30,}\b",
            r"\bya29\.[A-Za-z0-9_\-]{20,}\b",
            // Slack tokens
            r"\bxox[baprs]-[A-Za-z0-9_\-]{10,}\b",
            // JWTs (login tokens)
            r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\b",
            // Bearer tokens in authorization headers
            r"(?i)bearer\s+[A-Za-z0-9._~+/=-]{16,}",
            // npm tokens
            r"\bnpm_[A-Za-z0-9]{30,}\b",
            // Stripe keys
            r"\b[rs]k_(?:live|test)_[A-Za-z0-9]{16,}\b",
            // SendGrid keys
            r"\bSG\.[A-Za-z0-9_\-]{22}\.[A-Za-z0-9_\-]{43}\b",
            // Twilio API key SID
            r"\bSK[0-9a-fA-F]{32}\b",
            // .env-style sensitive assignments (key: value / key=value)
            r#"(?i)\b((?:password|passwd|secret|api[_-]?key|access[_-]?key|private[_-]?key|token|credential|authorization|auth)[A-Za-z0-9_]{0,30})\s*[=:]\s*[\"']?[^\"'\s]{8,}"#,
        ]
        .iter()
        .map(|p| Regex::new(p).expect("valid redaction regex"))
        .collect()
    })
}

/// Redacts known secret patterns from text before it is hashed or stored.
///
/// IMPORTANT LIMITATION: this is a best-effort blocklist — it catches
/// well-known provider token shapes. It is NOT a guarantee of complete secret
/// removal: custom formats, weak secrets, or unrecognised formats will pass
/// through. Do not treat redaction as a confidentiality boundary.
pub fn redact_secrets(input: &str) -> String {
    let mut out = input.to_string();
    for re in secret_patterns() {
        out = re.replace_all(&out, "[REDACTED_SECRET]").into_owned();
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

pub fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn default_hash_version() -> u8 {
    3
}

/// Status of a staged action (Phase 1 placeholder until Phases 2-4 exist).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    /// Action is held pending approval.
    Held,
    /// Action was approved and executed.
    Approved,
    /// Action was dropped/discarded.
    Dropped,
}

impl std::fmt::Display for ActionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Held => write!(f, "held"),
            Self::Approved => write!(f, "approved"),
            Self::Dropped => write!(f, "dropped"),
        }
    }
}

/// Kind of staged action.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ActionKind {
    /// SQL statement (INSERT, UPDATE, DELETE, etc.)
    Sql { statement: String },
    /// HTTP mutation (POST, PUT, PATCH, DELETE)
    Http {
        method: String,
        url: String,
    },
    /// Generic action (for future extension).
    Other { description: String },
}

impl std::fmt::Display for ActionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sql { statement } => write!(f, "SQL: {statement}"),
            Self::Http { method, url } => write!(f, "{method} {url}"),
            Self::Other { description } => write!(f, "{description}"),
        }
    }
}

/// A staged action event recorded in the log (v3+).
///
/// Phases 2-4 will populate this with real dry-run results. Phase 1 provides
/// a staged-event helper so scripts/demo_near_miss.sh can produce receipts
/// before the full pipeline exists.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionEvent {
    /// Unique action id (short uuid or sequential).
    pub id: String,
    /// What kind of action this is.
    pub kind: ActionKind,
    /// Redacted summary for display.
    pub summary: String,
    /// Number of rows that would be affected (0 if unknown).
    pub affected_count: u64,
    /// Current status.
    pub status: ActionStatus,
    /// SHA-256 of the original (unredacted) action payload for integrity.
    pub payload_hash: String,
    /// Timestamp epoch seconds.
    pub timestamp: u64,
}

/// One entry in a SHA-256 hash-chained session log.
///
/// Privacy model (v3): supports staged action events (Phase 1) alongside
/// regular LLM turns. v2 entries (metadata-first) and v1 entries (content
/// always stored) remain backward-compatible.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionLogEntry {
    pub index: u64,
    pub timestamp_epoch: u64,
    pub provider: String,
    #[serde(default)]
    pub endpoint: String,
    pub model: String,
    /// Raw (or, with redaction, redacted) prompt content — only when content logging was enabled.
    #[serde(default)]
    pub prompt: Option<String>,
    /// Raw (or, with redaction, redacted) response content — only when content logging was enabled.
    #[serde(default)]
    pub response: Option<String>,
    /// SHA-256 of the content that would have been stored (redacted content).
    pub prompt_sha256: String,
    pub response_sha256: String,
    #[serde(default)]
    pub prompt_chars: u64,
    #[serde(default)]
    pub response_chars: u64,
    #[serde(default)]
    pub content_saved: bool,
    /// Where the usage numbers came from: "provider", "estimated", or "partial".
    #[serde(default)]
    pub usage_source: String,
    pub input_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    pub output_tokens: u64,
    pub bloat_tokens: u64,
    pub saved_tokens: u64,
    pub estimated_usd: f64,
    pub prev_hash: String,
    pub entry_hash: String,
    /// Log-format version. 1 = original layout (content always stored),
    /// 2 = metadata-first layout (content optional), 3 = adds action_events.
    #[serde(default = "default_hash_version")]
    pub hash_version: u8,
    /// Staged action events (Phase 1+). Empty for v1/v2 entries.
    #[serde(default)]
    pub action_events: Vec<ActionEvent>,
}

impl SessionLogEntry {
    /// Format-versioned integrity hash. v1 preserves the original algorithm so
    /// existing valid logs still verify.
    pub fn compute_hash(&self) -> String {
        if self.hash_version >= 3 {
            self.compute_hash_v3()
        } else if self.hash_version >= 2 {
            self.compute_hash_v2()
        } else {
            self.compute_hash_v1()
        }
    }

    /// Original v1 integrity hash (kept for backward compatibility only).
    fn compute_hash_v1(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"shiv-cli-log-v1|");
        h.update(self.index.to_le_bytes());
        h.update(b"|");
        h.update(self.timestamp_epoch.to_le_bytes());
        h.update(b"|");
        h.update(self.provider.as_bytes());
        h.update(b"|");
        h.update(self.endpoint.as_bytes());
        h.update(b"|");
        h.update(self.model.as_bytes());
        h.update(b"|");
        h.update(self.prompt_sha256.as_bytes());
        h.update(b"|");
        h.update(self.response_sha256.as_bytes());
        h.update(b"|");
        h.update(self.input_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.output_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.bloat_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.saved_tokens.to_le_bytes());
        h.update(b"|");
        h.update(format!("{:.8}", self.estimated_usd).as_bytes());
        h.update(b"|");
        h.update(self.prev_hash.as_bytes());
        hex::encode(h.finalize())
    }

    /// v2 integrity hash: covers all fields that describe the turn, including
    /// cache usage and usage provenance.
    fn compute_hash_v2(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"shiv-cli-log-v2|");
        h.update([self.hash_version]);
        h.update(self.index.to_le_bytes());
        h.update(b"|");
        h.update(self.timestamp_epoch.to_le_bytes());
        h.update(b"|");
        h.update(self.provider.as_bytes());
        h.update(b"|");
        h.update(self.endpoint.as_bytes());
        h.update(b"|");
        h.update(self.model.as_bytes());
        h.update(b"|");
        h.update(self.prompt_sha256.as_bytes());
        h.update(b"|");
        h.update(self.prompt_chars.to_le_bytes());
        h.update(b"|");
        h.update(self.response_sha256.as_bytes());
        h.update(b"|");
        h.update(self.response_chars.to_le_bytes());
        h.update(b"|");
        h.update(self.input_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.cache_read_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.cache_creation_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.output_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.bloat_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.saved_tokens.to_le_bytes());
        h.update(b"|");
        h.update(format!("{:.8}", self.estimated_usd).as_bytes());
        h.update(b"|");
        h.update([self.content_saved as u8]);
        h.update(b"|");
        h.update(self.usage_source.as_bytes());
        h.update(b"|");
        h.update(self.prev_hash.as_bytes());
        hex::encode(h.finalize())
    }

    /// v3 integrity hash: covers all v2 fields plus action_events.
    fn compute_hash_v3(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"shiv-cli-log-v3|");
        h.update([self.hash_version]);
        h.update(self.index.to_le_bytes());
        h.update(b"|");
        h.update(self.timestamp_epoch.to_le_bytes());
        h.update(b"|");
        h.update(self.provider.as_bytes());
        h.update(b"|");
        h.update(self.endpoint.as_bytes());
        h.update(b"|");
        h.update(self.model.as_bytes());
        h.update(b"|");
        h.update(self.prompt_sha256.as_bytes());
        h.update(b"|");
        h.update(self.prompt_chars.to_le_bytes());
        h.update(b"|");
        h.update(self.response_sha256.as_bytes());
        h.update(b"|");
        h.update(self.response_chars.to_le_bytes());
        h.update(b"|");
        h.update(self.input_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.cache_read_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.cache_creation_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.output_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.bloat_tokens.to_le_bytes());
        h.update(b"|");
        h.update(self.saved_tokens.to_le_bytes());
        h.update(b"|");
        h.update(format!("{:.8}", self.estimated_usd).as_bytes());
        h.update(b"|");
        h.update([self.content_saved as u8]);
        h.update(b"|");
        h.update(self.usage_source.as_bytes());
        h.update(b"|");
        // Hash action_events as a JSON array
        let actions_json = serde_json::to_string(&self.action_events).unwrap_or_default();
        h.update(actions_json.as_bytes());
        h.update(b"|");
        h.update(self.prev_hash.as_bytes());
        hex::encode(h.finalize())
    }
}

/// Options controlling what is stored in a session log.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoggerOptions {
    /// Store prompt/response content. Off by default (metadata + hashes only).
    pub content: bool,
    /// Redact known secrets in content before hashing/storage and before storing.
    pub redact: bool,
}

impl LoggerOptions {
    pub fn new(content: bool, redact: bool) -> Self {
        Self { content, redact }
    }
}

pub struct LogRecordInput<'a> {
    pub provider: &'a str,
    /// Endpoint path with query parameter values already sanitized.
    pub endpoint: &'a str,
    pub model: &'a str,
    pub prompt: &'a str,
    pub response: &'a str,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub output_tokens: u64,
    pub bloat_tokens: u64,
    pub saved_tokens: u64,
    pub estimated_usd: f64,
    /// "provider" (reported), "estimated" (recomputed), or "partial" (only part reported).
    pub usage_source: &'a str,
    /// Optional staged action events (Phase 1+). Empty for regular LLM turns.
    pub action_events: Vec<ActionEvent>,
}

/// Append-only local JSONL logger with SHA-256 hash chaining per turn.
#[derive(Debug)]
pub struct SessionLogger {
    path: PathBuf,
    next_index: u64,
    last_hash: String,
    content: bool,
    redact: bool,
}

impl SessionLogger {
    /// Opens (or creates) a log file and resumes its hash chain.
    ///
    /// When the file already exists it is verified FIRST, and any damage
    /// (invalid JSON, wrong index, broken hash chain, tampered content)
    /// is reported — the logger never silently appends past corruption.
    pub fn open(path: impl Into<PathBuf>, opts: &LoggerOptions) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create log directory {}", parent.display()))?;
        }

        let mut next_index = 0u64;
        let mut last_hash = "GENESIS".to_string();

        if path.exists() {
            // Verify the chain before touching anything.
            if let Err(e) = verify_log_file(&path) {
                bail!(
                    "existing log file is not intact: {e}\n\
                     refusing to append. Start a fresh session instead (e.g. pass a new --log-file path), \
                     or investigate with `shiv log verify {path}`.",
                    path = path.display()
                );
            }

            let raw = fs::read_to_string(&path)?;
            let mut last_entry: Option<SessionLogEntry> = None;
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                let entry: SessionLogEntry = serde_json::from_str(line)
                    .with_context(|| "failed to parse existing log entry")?;
                last_entry = Some(entry);
            }
            if let Some(entry) = last_entry {
                next_index = entry.index + 1;
                last_hash = entry.entry_hash;
            }
        }

        Ok(Self {
            path,
            next_index,
            last_hash,
            content: opts.content,
            redact: opts.redact,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Hash of the most recent entry in the chain (or `GENESIS` when empty).
    /// Used by the snapshot engine to link each turn manifest to this ledger.
    pub fn head_hash(&self) -> String {
        self.last_hash.clone()
    }

    pub fn append(&mut self, input: LogRecordInput<'_>) -> Result<SessionLogEntry> {
        // Content is hashed in the exact form that would have been stored,
        // i.e., redacted when redaction is enabled. Content is stored ONLY when
        // the user explicitly opted in via --log-content.
        let stored_prompt = if self.redact {
            redact_secrets(input.prompt)
        } else {
            input.prompt.to_string()
        };
        let stored_response = if self.redact {
            redact_secrets(input.response)
        } else {
            input.response.to_string()
        };

        let prompt_sha256 = sha256_hex(stored_prompt.as_bytes());
        let response_sha256 = sha256_hex(stored_response.as_bytes());

        let mut entry = SessionLogEntry {
            index: self.next_index,
            timestamp_epoch: now_epoch(),
            provider: input.provider.to_string(),
            endpoint: input.endpoint.to_string(),
            model: input.model.to_string(),
            prompt: if self.content {
                Some(stored_prompt)
            } else {
                None
            },
            response: if self.content {
                Some(stored_response)
            } else {
                None
            },
            prompt_sha256,
            response_sha256,
            prompt_chars: input.prompt.chars().count() as u64,
            response_chars: input.response.chars().count() as u64,
            content_saved: self.content,
            usage_source: input.usage_source.to_string(),
            input_tokens: input.input_tokens,
            cache_read_tokens: input.cache_read_tokens,
            cache_creation_tokens: input.cache_creation_tokens,
            output_tokens: input.output_tokens,
            bloat_tokens: input.bloat_tokens,
            saved_tokens: input.saved_tokens,
            estimated_usd: input.estimated_usd,
            prev_hash: self.last_hash.clone(),
            entry_hash: String::new(),
            hash_version: 3,
            action_events: input.action_events.clone(),
        };
        entry.entry_hash = entry.compute_hash();

        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&self.path)
            .with_context(|| format!("failed to open log file {}", self.path.display()))?;
        let line = serde_json::to_string(&entry)?;
        writeln!(file, "{line}")?;

        self.next_index += 1;
        self.last_hash = entry.entry_hash.clone();
        Ok(entry)
    }
}

#[derive(Debug, Clone)]
pub struct VerifySummary {
    pub entries: usize,
    pub total_tokens: u64,
    pub total_usd: f64,
    pub head_hash: String,
}

pub fn verify_log_file(path: &Path) -> Result<VerifySummary> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read log file {}", path.display()))?;
    let mut expected_prev = "GENESIS".to_string();
    let mut count = 0usize;
    let mut total_tokens = 0u64;
    let mut total_usd = 0.0f64;

    for (line_idx, line) in raw.lines().filter(|l| !l.trim().is_empty()).enumerate() {
        let entry: SessionLogEntry = serde_json::from_str(line)
            .with_context(|| format!("invalid JSON on entry #{line_idx}"))?;

        if entry.index != line_idx as u64 {
            bail!(
                "TAMPER DETECTED at entry #{line_idx}: expected index {line_idx}, got {}",
                entry.index
            );
        }
        if entry.prev_hash != expected_prev {
            bail!("TAMPER DETECTED at entry #{line_idx}: broken prev_hash link");
        }
        if let Some(p) = &entry.prompt {
            if sha256_hex(p.as_bytes()) != entry.prompt_sha256 {
                bail!(
                    "TAMPER DETECTED at entry #{line_idx}: prompt text altered (prompt_sha256 mismatch)"
                );
            }
        }
        if let Some(r) = &entry.response {
            if sha256_hex(r.as_bytes()) != entry.response_sha256 {
                bail!(
                    "TAMPER DETECTED at entry #{line_idx}: response text altered (response_sha256 mismatch)"
                );
            }
        }
        let recomputed = entry.compute_hash();
        if entry.entry_hash != recomputed {
            bail!("TAMPER DETECTED at entry #{line_idx}: entry_hash mismatch");
        }

        total_tokens += entry.input_tokens
            + entry.cache_read_tokens
            + entry.cache_creation_tokens
            + entry.output_tokens;
        total_usd += entry.estimated_usd;
        expected_prev = entry.entry_hash;
        count += 1;
    }

    Ok(VerifySummary {
        entries: count,
        total_tokens,
        total_usd,
        head_hash: expected_prev,
    })
}

pub fn default_sessions_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("SHIV_CLI_HOME") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom).join("sessions");
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".shiv-cli").join("sessions")
}

/// Helper to create a staged action event for testing/demo purposes.
///
/// This allows scripts/demo_near_miss.sh to produce receipts before Phases 2-4
/// (Postgres dry-run, HTTP hold queue, approve/drop) exist.
pub fn staged_event(
    id: &str,
    kind: ActionKind,
    summary: &str,
    affected_count: u64,
    status: ActionStatus,
) -> ActionEvent {
    let payload = match &kind {
        ActionKind::Sql { statement } => statement.clone(),
        ActionKind::Http { method, url } => format!("{method} {url}"),
        ActionKind::Other { description } => description.clone(),
    };
    let payload_hash = sha256_hex(payload.as_bytes());
    ActionEvent {
        id: id.to_string(),
        kind,
        summary: redact_secrets(summary),
        affected_count,
        status,
        payload_hash,
        timestamp: now_epoch(),
    }
}

/// Compute a separate hash chain over redacted action events for receipt verification.
///
/// This produces an "internally consistent" chain that proves the redacted events
/// haven't been tampered with, without revealing the original payloads.
pub fn compute_redacted_action_chain(events: &[ActionEvent]) -> String {
    let mut h = Sha256::new();
    h.update(b"shiv-cli-redacted-chain|");
    let mut prev = "GENESIS".to_string();
    for event in events {
        h.update(prev.as_bytes());
        h.update(b"|");
        let event_json = serde_json::to_string(event).unwrap_or_default();
        h.update(event_json.as_bytes());
        h.update(b"|");
        prev = hex::encode(h.finalize_reset());
    }
    prev
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shiv_log_{tag}_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_input() -> LogRecordInput<'static> {
        LogRecordInput {
            provider: "anthropic",
            endpoint: "/v1/messages",
            model: "claude-sonnet-4-6",
            prompt: "My key is sk-ant-api03-1234567890abcdef1234",
            response: "Understood.",
            input_tokens: 120,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
            output_tokens: 10,
            bloat_tokens: 20,
            saved_tokens: 15,
            estimated_usd: 0.0005,
            usage_source: "provider",
        }
    }

    #[test]
    fn metadata_only_by_default_stores_no_content() {
        let dir = temp_dir("meta");
        let path = dir.join("session.jsonl");

        let mut logger = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap();
        let entry = logger.append(sample_input()).unwrap();

        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("1234567890abcdef1234"));
        assert!(!raw.contains("Understood."));
        // content hashes still recorded
        assert_eq!(entry.prompt_sha256.len(), 64);
        assert!(entry.prompt.is_none());
        assert!(entry.response.is_none());
        assert!(!entry.content_saved);

        let summary = verify_log_file(&path).unwrap();
        assert_eq!(summary.entries, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn content_opt_in_stores_redacted_content() {
        let dir = temp_dir("content");
        let path = dir.join("session.jsonl");

        let mut logger = SessionLogger::open(&path, &LoggerOptions::new(true, true)).unwrap();
        logger.append(sample_input()).unwrap();

        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("1234567890abcdef1234"));
        assert!(raw.contains("Understood."));
        assert!(raw.contains("[REDACTED_SECRET]"));

        verify_log_file(&path).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_valid_log_is_resumed_and_chained() {
        let dir = temp_dir("resume");
        let path = dir.join("session.jsonl");

        let mut logger = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap();
        logger.append(sample_input()).unwrap();
        let mut second = sample_input();
        second.prompt = "follow up";
        second.response = "Done.";
        let e2 = logger.append(second).unwrap();

        assert_eq!(e2.index, 1);

        // Re-open: must verify and continue the chain, not restart it.
        let mut logger = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap();
        let e3 = logger.append(sample_input()).unwrap();
        assert_eq!(e3.index, 2);

        let summary = verify_log_file(&path).unwrap();
        assert_eq!(summary.entries, 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_after_tampering_is_rejected_with_clear_error() {
        let dir = temp_dir("tamper");
        let path = dir.join("session.jsonl");

        let mut logger = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap();
        logger.append(sample_input()).unwrap();
        logger.append(sample_input()).unwrap();

        // Flip a token in the second line so the chain breaks, then try to re-open.
        let raw = fs::read_to_string(&path).unwrap();
        let mut lines: Vec<String> = raw.lines().map(|l| l.to_string()).collect();
        let mut obj: serde_json::Value = serde_json::from_str(&lines[1]).unwrap();
        obj["estimated_usd"] = serde_json::json!(0.9999);
        lines[1] = serde_json::to_string(&obj).unwrap();
        let tampered = lines.join("\n") + "\n";
        fs::write(&path, tampered).unwrap();

        let err = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("not intact"), "got: {msg}");
        assert!(
            msg.contains("fresh session") || msg.contains("--log-file"),
            "got: {msg}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleted_record_invalidates_chain_via_index_gap() {
        let dir = temp_dir("delete");
        let path = dir.join("session.jsonl");

        let mut logger = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap();
        logger.append(sample_input()).unwrap();
        logger.append(sample_input()).unwrap();
        logger.append(sample_input()).unwrap();

        // Remove the middle entry (keep line 0 and line 2)
        let raw = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        let kept = format!("{}\n{}\n", lines[0], lines[2]);
        fs::write(&path, kept).unwrap();

        let err = verify_log_file(&path).unwrap_err().to_string();
        assert!(err.contains("TAMPER DETECTED"), "got: {err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reordered_records_break_chain_via_prev_hash() {
        let dir = temp_dir("reorder");
        let path = dir.join("session.jsonl");

        let mut logger = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap();
        logger.append(sample_input()).unwrap();
        logger.append(sample_input()).unwrap();

        let raw = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        // swap line 0 and 1 (indexes stay 0 and 1 — actually invalidates index too,
        // so also check prev_hash mismatch clarity)
        let swapped = format!("{}\n{}\n", lines[1], lines[0]);
        fs::write(&path, swapped).unwrap();

        let err = verify_log_file(&path).unwrap_err().to_string();
        assert!(err.contains("TAMPER DETECTED"), "got: {err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncated_final_line_is_detected() {
        let dir = temp_dir("truncate");
        let path = dir.join("session.jsonl");

        let mut logger = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap();
        logger.append(sample_input()).unwrap();
        logger.append(sample_input()).unwrap();

        let raw = fs::read_to_string(&path).unwrap();
        let mut lines: Vec<&str> = raw.lines().collect();
        lines.push("{\"index\": 1, \"timestamp_epoch\": 12345, partial");
        fs::write(&path, lines.join("\n") + "\n").unwrap();

        let err = verify_log_file(&path).unwrap_err().to_string();
        assert!(
            err.contains("invalid JSON") || err.contains("entry"),
            "got: {err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_last_line_blocks_append() {
        let dir = temp_dir("malformed");
        let path = dir.join("session.jsonl");

        let mut logger = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap();
        logger.append(sample_input()).unwrap();

        let mut raw = fs::read_to_string(&path).unwrap();
        raw.push_str("{not valid json}\n");
        fs::write(&path, raw).unwrap();

        // appending must refuse, not silently skip the bad line
        let err = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("not intact") || msg.contains("invalid JSON"),
            "got: {msg}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn v1_logs_still_verify() {
        // Simulate a v1 log: entries store content and use the original hash.
        let dir = temp_dir("v1");
        let path = dir.join("session.jsonl");

        let mut lines = Vec::new();
        let mut prev = "GENESIS".to_string();
        for i in 0..3u64 {
            let prompt = format!("prompt {i}");
            let response = format!("response {i}");
            let mut entry = SessionLogEntry {
                index: i,
                timestamp_epoch: 1_700_000_000 + i,
                provider: "anthropic".to_string(),
                endpoint: "/v1/messages".to_string(),
                model: "claude-sonnet-4-6".to_string(),
                prompt: Some(prompt.clone()),
                response: Some(response.clone()),
                prompt_sha256: sha256_hex(prompt.as_bytes()),
                response_sha256: sha256_hex(response.as_bytes()),
                prompt_chars: prompt.chars().count() as u64,
                response_chars: response.chars().count() as u64,
                content_saved: true,
                usage_source: "provider".to_string(),
                input_tokens: 100 + i,
                cache_read_tokens: 0,
                cache_creation_tokens: 0,
                output_tokens: 10,
                bloat_tokens: 5,
                saved_tokens: 2,
                estimated_usd: 0.001,
                prev_hash: prev.clone(),
                entry_hash: String::new(),
                hash_version: 1,
            };
            entry.entry_hash = entry.compute_hash();
            prev = entry.entry_hash.clone();
            lines.push(serde_json::to_string(&entry).unwrap());
        }
        fs::write(&path, lines.join("\n") + "\n").unwrap();

        let summary = verify_log_file(&path).unwrap();
        assert_eq!(summary.entries, 3);
        assert!(summary.total_tokens >= 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_previous_hash_is_detected() {
        let dir = temp_dir("prevhash");
        let path = dir.join("session.jsonl");

        let mut logger = SessionLogger::open(&path, &LoggerOptions::new(false, true)).unwrap();
        logger.append(sample_input()).unwrap();
        logger.append(sample_input()).unwrap();

        let raw = fs::read_to_string(&path).unwrap();
        let mut lines: Vec<serde_json::Value> = raw
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        lines[1]["prev_hash"] = serde_json::json!("0000000000000000");
        let rewritten = lines
            .iter()
            .map(|l| serde_json::to_string(l).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, rewritten + "\n").unwrap();

        let err = verify_log_file(&path).unwrap_err().to_string();
        assert!(err.contains("prev_hash"), "got: {err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn redaction_catches_representative_secrets() {
        // Samples are built from concatenated parts so the raw source never contains a
        // contiguous string that looks like a real token (keeps the repo push-protection clean).
        let slack_sample = format!("{}{}", "xoxb-", "1234567890123-abcdefghijklmnop");
        let twilio_sample = format!("{}{}", "SK", "0123456789abcdef0123456789abcdef");
        let samples = vec![
            "aws key: AKIA1234567890ABCDEF".to_string(),
            "aws secret: wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
            format!("slack: {slack_sample}"),
            "bearer: eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signaturepart".to_string(),
            "gh: ghp_12345678901234567890123456789012345678".to_string(),
            "fine-grained: github_pat_1234567890abcdefghijklmnopqrstuvwxyzABCD".to_string(),
            "stripe: sk_live_EXAMPLE1234567890".to_string(),
            "npm: npm_1234567890123456789012345678901234567".to_string(),
            "password=supersecretvalue123".to_string(),
            "GOOGLE_API_KEY=AIzaSyabcdefghijklmnopqrstuvwxyz0123456789".to_string(),
            "Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789".to_string(),
            format!("twilio: {twilio_sample}"),
        ];
        for s in &samples {
            let redacted = redact_secrets(s);
            assert!(
                redacted.contains("[REDACTED_SECRET]"),
                "expected redaction for: {s}"
            );
        }
        // benign text must not be redacted
        assert_eq!(
            redact_secrets("normal code without secrets"),
            "normal code without secrets"
        );
    }
}
