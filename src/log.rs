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
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            r"\bsk-ant-[A-Za-z0-9_\-]{16,}\b",
            r"\bsk-(?:or-v1-|proj-|svcacct-)?[A-Za-z0-9_\-]{20,}\b",
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b",
            r"\bAIza[0-9A-Za-z_\-]{30,}\b",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("valid redaction regex"))
        .collect()
    })
}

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

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionLogEntry {
    pub index: u64,
    pub timestamp_epoch: u64,
    pub provider: String,
    pub endpoint: String,
    pub model: String,
    pub prompt: String,
    pub response: String,
    pub prompt_sha256: String,
    pub response_sha256: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub bloat_tokens: u64,
    pub saved_tokens: u64,
    pub estimated_usd: f64,
    pub prev_hash: String,
    pub entry_hash: String,
}

impl SessionLogEntry {
    pub fn compute_hash(&self) -> String {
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
}

pub struct LogRecordInput<'a> {
    pub provider: &'a str,
    pub endpoint: &'a str,
    pub model: &'a str,
    pub prompt: &'a str,
    pub response: &'a str,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub bloat_tokens: u64,
    pub saved_tokens: u64,
    pub estimated_usd: f64,
}

/// Append-only local JSONL logger with SHA-256 hash chaining per turn.
pub struct SessionLogger {
    path: PathBuf,
    next_index: u64,
    last_hash: String,
    redact: bool,
}

impl SessionLogger {
    pub fn open(path: impl Into<PathBuf>, redact: bool) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create log directory {}", parent.display()))?;
        }

        let mut next_index = 0u64;
        let mut last_hash = "GENESIS".to_string();

        if path.exists() {
            let raw = fs::read_to_string(&path)?;
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                if let Ok(entry) = serde_json::from_str::<SessionLogEntry>(line) {
                    next_index = entry.index + 1;
                    last_hash = entry.entry_hash;
                }
            }
        }

        Ok(Self {
            path,
            next_index,
            last_hash,
            redact,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&mut self, input: LogRecordInput<'_>) -> Result<SessionLogEntry> {
        let prompt = if self.redact {
            redact_secrets(input.prompt)
        } else {
            input.prompt.to_string()
        };
        let response = if self.redact {
            redact_secrets(input.response)
        } else {
            input.response.to_string()
        };

        let prompt_sha256 = sha256_hex(prompt.as_bytes());
        let response_sha256 = sha256_hex(response.as_bytes());

        let mut entry = SessionLogEntry {
            index: self.next_index,
            timestamp_epoch: now_epoch(),
            provider: input.provider.to_string(),
            endpoint: input.endpoint.to_string(),
            model: input.model.to_string(),
            prompt,
            response,
            prompt_sha256,
            response_sha256,
            input_tokens: input.input_tokens,
            output_tokens: input.output_tokens,
            bloat_tokens: input.bloat_tokens,
            saved_tokens: input.saved_tokens,
            estimated_usd: input.estimated_usd,
            prev_hash: self.last_hash.clone(),
            entry_hash: String::new(),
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
        if sha256_hex(entry.prompt.as_bytes()) != entry.prompt_sha256 {
            bail!("TAMPER DETECTED at entry #{line_idx}: prompt text altered (prompt_sha256 mismatch)");
        }
        if sha256_hex(entry.response.as_bytes()) != entry.response_sha256 {
            bail!("TAMPER DETECTED at entry #{line_idx}: response text altered (response_sha256 mismatch)");
        }
        let recomputed = entry.compute_hash();
        if entry.entry_hash != recomputed {
            bail!("TAMPER DETECTED at entry #{line_idx}: entry_hash mismatch");
        }

        expected_prev = entry.entry_hash;
        total_tokens += entry.input_tokens + entry.output_tokens;
        total_usd += entry.estimated_usd;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_sha256_chain_and_catches_single_char_tampering() {
        let dir = std::env::temp_dir().join(format!("shiv_cli_log_{}", uuid::Uuid::new_v4()));
        let path = dir.join("session.jsonl");

        let mut logger = SessionLogger::open(&path, true).unwrap();
        logger
            .append(LogRecordInput {
                provider: "anthropic",
                endpoint: "/v1/messages",
                model: "claude-sonnet-4-6",
                prompt: "My key is sk-ant-api03-1234567890abcdef1234",
                response: "Understood.",
                input_tokens: 120,
                output_tokens: 10,
                bloat_tokens: 20,
                saved_tokens: 15,
                estimated_usd: 0.0005,
            })
            .unwrap();
        logger
            .append(LogRecordInput {
                provider: "anthropic",
                endpoint: "/v1/messages",
                model: "claude-sonnet-4-6",
                prompt: "Follow up question",
                response: "Done.",
                input_tokens: 200,
                output_tokens: 12,
                bloat_tokens: 30,
                saved_tokens: 25,
                estimated_usd: 0.0008,
            })
            .unwrap();

        let summary = verify_log_file(&path).unwrap();
        assert_eq!(summary.entries, 2);
        assert_eq!(summary.total_tokens, 342);

        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("1234567890abcdef1234"));
        assert!(raw.contains("[REDACTED_SECRET]"));

        // Tamper with a single word in response and ensure verification catches it.
        let tampered = raw.replacen("Understood.", "Modified.", 1);
        fs::write(&path, tampered).unwrap();
        let err = verify_log_file(&path).unwrap_err().to_string();
        assert!(err.contains("TAMPER DETECTED"));

        let _ = fs::remove_dir_all(&dir);
    }
}
