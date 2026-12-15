//! Content-addressed file snapshots for coding-agent sessions (opt-in).
//!
//! Layout (under the shiv-cli home — `~/.shiv-cli/` or `SHIV_CLI_HOME`):
//!   objects/<2-hex>/<hash-rest>       content-addressed blobs (deduped by SHA-256)
//!   snapshots/<session_id>/manifests.jsonl   append-only turn manifests, hash-chained
//!   snapshots/<session_id>/audit.chain      append-only RollbackEvent records, hash-chained
//!
//! A manifest records the state of the files a tool call is about to change,
//! captured BEFORE the tool runs (pre-state), plus how they changed afterwards
//! (post-state). Large files (configurable, default 10 MiB) and secret-like
//! files are skipped rather than stored — the manifest records a warning for
//! each one instead of bloating the blob store or leaking secrets.
//!
//! Everything here is local: blobs live in the user's home directory and are
//! never transmitted. POSIX permissions are recorded and restored, not the
//! file modes of third-party dependencies.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default per-file size cap: bigger files are skipped (warning recorded).
pub const DEFAULT_MAX_SNAPSHOT_BYTES: u64 = 10 * 1024 * 1024;

// ---------------------------------------------------------------------------
// time / hashing
// ---------------------------------------------------------------------------

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

// ---------------------------------------------------------------------------
// paths & config
// ---------------------------------------------------------------------------

/// Root of the shiv-cli store: `SHIV_CLI_HOME` if set, else `~/.shiv-cli`.
pub fn store_root() -> PathBuf {
    if let Ok(custom) = std::env::var("SHIV_CLI_HOME") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".shiv-cli")
}

pub fn objects_dir(root: &Path) -> PathBuf {
    root.join("objects")
}

pub fn session_dir(root: &Path, session_id: &str) -> PathBuf {
    root.join("snapshots").join(session_id)
}

pub fn manifests_path(root: &Path, session_id: &str) -> PathBuf {
    session_dir(root, session_id).join("manifests.jsonl")
}

pub fn audit_chain_path(root: &Path, session_id: &str) -> PathBuf {
    session_dir(root, session_id).join("audit.chain")
}

/// Files whose names look like credentials never enter the store.
fn is_secret_like_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if n == ".env"
        || n.starts_with(".env.")
        || n == "id_rsa"
        || n == "id_dsa"
        || n == "id_ecdsa"
        || n == "id_ed25519"
        || n.starts_with("id_ed25519.")
    {
        return true;
    }
    matches!(
        n.rsplit_once('.').map(|(_, ext)| ext),
        Some("pem" | "key" | "p12" | "pfx" | "ppk" | "kdbx")
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotConfig {
    /// Files larger than this are skipped (never stored). Default: 10 MiB.
    #[serde(default = "default_max_bytes")]
    pub max_snapshot_bytes: u64,
}

fn default_max_bytes() -> u64 {
    DEFAULT_MAX_SNAPSHOT_BYTES
}

impl Default for SnapshotConfig {
    fn default() -> Self {
        Self {
            max_snapshot_bytes: DEFAULT_MAX_SNAPSHOT_BYTES,
        }
    }
}

impl SnapshotConfig {
    /// Reads `shiv.toml` from the workspace root (optional). Supported keys:
    /// `max_snapshot_bytes` (integer). Anything else is ignored and missing or
    /// invalid config falls back to the safe default — see the module docs.
    ///
    /// The parser is intentionally minimal: the config is one integer key, and
    /// pulling in a full TOML crate would require a lockfile refresh that the
    /// current toolchain cannot derive offline.
    pub fn load(workspace: &Path) -> Self {
        let path = workspace.join("shiv.toml");
        let raw = match fs::read_to_string(&path) {
            Ok(r) => r,
            Err(_) => return Self::default(),
        };
        let mut cfg = Self::default();
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if key.trim() != "max_snapshot_bytes" {
                continue;
            }
            let value = value.trim().trim_matches('"').trim_matches('\'');
            if let Ok(n) = value.parse::<u64>() {
                cfg.max_snapshot_bytes = n;
            }
        }
        cfg
    }
}

// ---------------------------------------------------------------------------
// types
// ---------------------------------------------------------------------------

/// State of one file before/after a tool turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    /// SHA-256 of the file contents, or None when the file did not exist.
    pub blob_sha256: Option<String>,
    /// Unix permission bits (0 on non-Unix).
    pub mode: u32,
    pub size: u64,
}

impl FileEntry {
    pub fn missing() -> Self {
        Self {
            blob_sha256: None,
            mode: 0,
            size: 0,
        }
    }

    /// True when this entry represents an existing file.
    pub fn exists(&self) -> bool {
        self.blob_sha256.is_some()
    }
}

/// Append-only record for one tool-use turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnManifest {
    pub turn_id: u64,
    pub session_id: String,
    pub timestamp_ms: u64,
    pub tool_name: String,
    /// SHA-256 over the canonical JSON of the tool's input arguments.
    pub tool_args_hash: String,
    /// True when the tool was opaque (Bash / MCP / unknown) and the whole
    /// workspace was scanned instead of a single explicit path.
    pub full_workspace_scan: bool,
    /// Relative workspace path -> state BEFORE the tool ran. Only changed
    /// paths are stored (unchanged files are omitted on purpose).
    pub pre_state: BTreeMap<PathBuf, FileEntry>,
    /// Same, AFTER the tool ran (the agent has executed by then).
    pub post_state: BTreeMap<PathBuf, FileEntry>,
    /// Head hash of the session audit log when this manifest was written
    /// (the log.rs ledger for the turn that produced this tool use).
    pub prev_ledger_hash: String,
    pub manifest_hash: String,
    /// Files skipped (too large, secret-like, unreadable) and why.
    pub warnings: Vec<String>,
}

impl TurnManifest {
    /// SHA-256(prev_ledger_hash || canonical_json(manifest, minus hash)).
    pub fn compute_hash(&self) -> String {
        let mut m = self.clone();
        m.manifest_hash = String::new();
        let canonical = serde_json::to_string(&m).unwrap_or_default();
        sha256_hex(format!("{}{}", self.prev_ledger_hash, canonical).as_bytes())
    }

    /// +/~/- file change counts for `shiv snapshot list`.
    pub fn change_counts(&self) -> (u32, u32, u32) {
        let mut added = 0u32;
        let mut modified = 0u32;
        let mut deleted = 0u32;
        for (rel, post) in &self.post_state {
            let pre = self.pre_state.get(rel);
            let pre_exists = pre.map(|p| p.exists()).unwrap_or(false);
            match (pre_exists, post.exists()) {
                (false, true) => added += 1,
                (true, false) => deleted += 1,
                (true, true) => {
                    let pre = pre.unwrap();
                    if pre.blob_sha256 != post.blob_sha256
                        || pre.size != post.size
                        || pre.mode != post.mode
                    {
                        modified += 1;
                    }
                }
                _ => {}
            }
        }
        (added, modified, deleted)
    }
}

/// Hash-chained record appended by `shiv snapshot rollback`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackEvent {
    pub event_type: String,
    pub session_id: String,
    pub target_turn_id: u64,
    pub turns_reverted: u32,
    pub files_restored: u32,
    pub files_deleted: u32,
    pub timestamp_ms: u64,
    pub prev_hash: String,
    pub event_hash: String,
    pub side_effect_note: Option<String>,
    pub warnings: Vec<String>,
}

impl RollbackEvent {
    pub fn compute_hash(&self) -> String {
        let mut e = self.clone();
        e.event_hash = String::new();
        let canonical = serde_json::to_string(&e).unwrap_or_default();
        sha256_hex(format!("{}{}", self.prev_hash, canonical).as_bytes())
    }
}

// ---------------------------------------------------------------------------
// plumbing helpers
// ---------------------------------------------------------------------------

fn normalize_path(p: PathBuf) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir => out.push(c.as_os_str()),
            Component::Prefix(_) => out.push(c.as_os_str()),
            Component::Normal(_) => out.push(c.as_os_str()),
        }
    }
    out
}

fn unix_mode(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode()
    }
    #[cfg(not(unix))]
    {
        0o644
    }
}

/// Resolve a manifest-relative or tool-supplied path against the workspace.
/// Returns `Some(absolute)` only when the result stays inside the workspace;
/// `None` means the path escaped (too dangerous to snapshot).
pub fn resolve_path(root_abs: &Path, raw: &Path) -> Option<PathBuf> {
    let abs = if raw.is_absolute() {
        normalize_path(raw.to_path_buf())
    } else {
        normalize_path(root_abs.join(raw))
    };
    let abs = if abs.exists() {
        fs::canonicalize(&abs).unwrap_or(abs)
    } else {
        abs
    };
    if !abs.starts_with(root_abs) {
        return None;
    }
    Some(abs)
}

const SKIP_DIRS: [&str; 9] = [
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".venv",
    "venv",
    ".cache",
];

/// Iterate files under `root` (absolute), skipping dependency/build dirs and
/// symlinked files. Returns absolute paths sorted for deterministic output.
pub fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = match fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let ft = match entry.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                let name = entry.file_name().to_string_lossy().to_string();
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                stack.push(path);
            } else if ft.is_file() {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

// ---------------------------------------------------------------------------
// blob store
// ---------------------------------------------------------------------------

/// Write `bytes` into the content-addressed blob store (create-if-absent).
pub fn store_blob(objects: &Path, hash: &str, bytes: &[u8]) -> io::Result<()> {
    if hash.len() < 2 {
        return Err(io::Error::other("blob hash too short"));
    }
    let shard = objects.join(&hash[..2]);
    let blob = shard.join(&hash[2..]);
    if blob.exists() {
        return Ok(());
    }
    fs::create_dir_all(&shard)?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    match opts.open(&blob) {
        Ok(mut f) => f.write_all(bytes)?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            // A concurrent writer won; content is identical (hash = content).
        }
        Err(e) => return Err(e),
    }
    Ok(())
}

/// Read a blob by its SHA-256. Errors with `missing blob` when absent.
pub fn read_blob(root: &Path, hash: &str) -> Result<Vec<u8>> {
    if hash.len() < 2 {
        bail!("blob hash too short");
    }
    let blob = objects_dir(root).join(&hash[..2]).join(&hash[2..]);
    fs::read(&blob).with_context(|| format!("missing blob {} (objects store is incomplete)", hash))
}

// ---------------------------------------------------------------------------
// capture
// ---------------------------------------------------------------------------

pub struct CapturedState {
    /// Relative workspace path -> file state (missing files recorded as
    /// `FileEntry::missing()`).
    pub state: BTreeMap<PathBuf, FileEntry>,
    /// Files skipped (too large, secret-like, unreadable, escaped) and why.
    pub warnings: Vec<String>,
}

/// Hash and store the current state of `paths` (relative or absolute) — or
/// of the whole workspace when `full_scan` is true. Only files inside the
/// workspace are recorded.
pub fn capture_paths(
    store_root: &Path,
    workspace: &Path,
    targets: &[PathBuf],
    full_scan: bool,
    max_bytes: u64,
) -> CapturedState {
    let root_abs = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());

    let mut files: Vec<(PathBuf, PathBuf)> = Vec::new(); // (relative, absolute)
    let mut warnings = Vec::new();

    if full_scan {
        for abs in walk_files(&root_abs) {
            if let Ok(rel) = abs.strip_prefix(&root_abs) {
                files.push((rel.to_path_buf(), abs));
            }
        }
    } else {
        for raw in targets {
            match resolve_path(&root_abs, raw) {
                Some(abs) => {
                    if let Ok(rel) = abs.strip_prefix(&root_abs) {
                        files.push((rel.to_path_buf(), abs));
                    }
                }
                None => warnings.push(format!("skipped (outside workspace): {}", raw.display())),
            }
        }
    }

    capture_files(
        store_root,
        files,
        max_bytes,
        CapturedState {
            state: BTreeMap::new(),
            warnings,
        },
    )
}

fn capture_files(
    store_root: &Path,
    files: Vec<(PathBuf, PathBuf)>,
    max_bytes: u64,
    mut state: CapturedState,
) -> CapturedState {
    let objects = objects_dir(store_root);
    let mut seen = HashSet::new();
    for (rel, abs) in files {
        if !seen.insert(abs.clone()) {
            continue;
        }
        let name = abs
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_secret_like_name(&name) {
            state
                .warnings
                .push(format!("skipped (secret-like name): {}", rel.display()));
            continue;
        }
        let symlink_meta = fs::symlink_metadata(&abs);
        if let Ok(meta) = symlink_meta {
            if meta.file_type().is_symlink() {
                state
                    .warnings
                    .push(format!("skipped (symlink): {}", rel.display()));
                continue;
            }
        }
        let meta = match fs::metadata(&abs) {
            Ok(m) => m,
            Err(_) => {
                // File does not exist: the tool may create it — record missing.
                state.state.entry(rel).or_insert_with(FileEntry::missing);
                continue;
            }
        };
        if meta.len() > max_bytes {
            state.warnings.push(format!(
                "skipped ({} bytes > {max_bytes} byte limit): {}",
                meta.len(),
                rel.display()
            ));
            continue;
        }
        let bytes = match fs::read(&abs) {
            Ok(b) => b,
            Err(e) => {
                state
                    .warnings
                    .push(format!("skipped (read error: {e}): {}", rel.display()));
                continue;
            }
        };
        let hash = sha256_hex(&bytes);
        if let Err(e) = store_blob(&objects, &hash, &bytes) {
            state
                .warnings
                .push(format!("skipped (blob error: {e}): {}", rel.display()));
            continue;
        }
        state.state.insert(
            rel,
            FileEntry {
                blob_sha256: Some(hash),
                mode: unix_mode(&meta),
                size: meta.len(),
            },
        );
    }
    state
}

// ---------------------------------------------------------------------------
// tool use extraction (Anthropic tool_use / OpenAI tool_calls)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ToolUseBlock {
    pub id: String,
    pub name: String,
    pub input: serde_json::Value,
}

/// Extract tool-use blocks from a (possibly streamed) raw response body.
/// Handles whole-body JSON, Anthropic SSE streams (including spread
/// `input_json_delta` fragments), and OpenAI JSON chat completions.
pub fn extract_tool_uses(raw: &[u8]) -> Vec<ToolUseBlock> {
    // Fast path: whole-body JSON.
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(raw) {
        let mut out = Vec::new();
        // Anthropic message shape: content[] -> {type: "tool_use", id, name, input}
        if let Some(arr) = v.get("content").and_then(|c| c.as_array()) {
            for b in arr {
                if b.get("type").and_then(|t| t.as_str()) == Some("tool_use") {
                    let id = b
                        .get("id")
                        .and_then(|i| i.as_str())
                        .unwrap_or("")
                        .to_string();
                    let name = b
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_string();
                    let input = b.get("input").cloned().unwrap_or(serde_json::json!({}));
                    out.push(ToolUseBlock { id, name, input });
                }
            }
        }
        // OpenAI chat completions (body): choices[].message.tool_calls[]
        if let Some(choices) = v.get("choices").and_then(|c| c.as_array()) {
            for ch in choices {
                let Some(msg) = ch.get("message") else {
                    continue;
                };
                if let Some(tc) = msg.get("tool_calls").and_then(|t| t.as_array()) {
                    for c in tc {
                        if let Some(fn_) = c.get("function") {
                            let id = c
                                .get("id")
                                .and_then(|i| i.as_str())
                                .unwrap_or("")
                                .to_string();
                            let name = fn_
                                .get("name")
                                .and_then(|n| n.as_str())
                                .unwrap_or("")
                                .to_string();
                            let args = fn_
                                .get("arguments")
                                .and_then(|a| a.as_str())
                                .unwrap_or("{}");
                            let input = serde_json::from_str(args).unwrap_or(serde_json::json!({}));
                            out.push(ToolUseBlock { id, name, input });
                        }
                    }
                }
                // Legacy OpenAI function_call.
                if let Some(fc) = msg.get("function_call") {
                    let name = fc
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_string();
                    let args = fc.get("arguments").and_then(|a| a.as_str()).unwrap_or("{}");
                    let input = serde_json::from_str(args).unwrap_or(serde_json::json!({}));
                    out.push(ToolUseBlock {
                        id: String::new(),
                        name,
                        input,
                    });
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    // SSE fallback: Anthropic streams.
    struct Pending {
        id: String,
        name: String,
        index: u64,
        input_json: String,
    }
    let mut pending: Option<Pending> = None;
    let mut out = Vec::new();
    let text = String::from_utf8_lossy(raw);
    for line in text.lines() {
        let line = line.trim_end();
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        match v.get("type").and_then(|t| t.as_str()) {
            Some("content_block_start") => {
                if let Some(cb) = v.get("content_block") {
                    let ty = cb.get("type").and_then(|t| t.as_str());
                    if ty == Some("tool_use") || ty == Some("function_call") {
                        pending = Some(Pending {
                            id: cb
                                .get("id")
                                .and_then(|i| i.as_str())
                                .unwrap_or("")
                                .to_string(),
                            name: cb
                                .get("name")
                                .and_then(|n| n.as_str())
                                .unwrap_or("")
                                .to_string(),
                            index: v.get("index").and_then(|i| i.as_u64()).unwrap_or(0),
                            input_json: String::new(),
                        });
                    }
                }
            }
            Some("content_block_delta") => {
                if let (Some(idx), Some(p)) =
                    (v.get("index").and_then(|i| i.as_u64()), pending.as_mut())
                {
                    if idx == p.index {
                        if let Some(partial) =
                            v.pointer("/delta/partial_json").and_then(|s| s.as_str())
                        {
                            p.input_json.push_str(partial);
                        }
                    }
                }
            }
            Some("content_block_stop") => {
                if let Some(p) = pending.take() {
                    let input =
                        serde_json::from_str(&p.input_json).unwrap_or(serde_json::json!({}));
                    out.push(ToolUseBlock {
                        id: p.id,
                        name: p.name,
                        input,
                    });
                }
            }
            _ => {}
        }
    }
    // Anthropic sends input_json_delta BEFORE content_block_stop; a trailing
    // tool_use without a stop (truncated response) is kept as-is.
    if let Some(p) = pending.take() {
        let input = serde_json::from_str(&p.input_json).unwrap_or(serde_json::json!({}));
        out.push(ToolUseBlock {
            id: p.id,
            name: p.name,
            input,
        });
    }
    out
}

/// Files a tool call is expected to touch. Returns (explicit paths,
/// full_scan). Bash / MCP / unknown tools fall back to a full workspace scan;
/// explicit-path tools get just the named file.
pub fn extract_targets(tool_name: &str, input: &serde_json::Value) -> (Vec<PathBuf>, bool) {
    let lower = tool_name.to_ascii_lowercase();
    let read_only = matches!(
        lower.as_str(),
        "read"
            | "grep"
            | "glob"
            | "list"
            | "ls"
            | "search"
            | "webfetch"
            | "websearch"
            | "agent"
            | "todoread"
            | "plan"
            | "web_fetch"
    );
    let is_bash = matches!(
        lower.as_str(),
        "bash" | "shell" | "zsh" | "sh" | "powershell" | "pwsh" | "cmd"
    ) || lower.starts_with("mcp__")
        || lower.starts_with("mcp_");
    if is_bash {
        return (vec![], true);
    }
    if read_only {
        return (vec![], false);
    }
    for key in [
        "file_path",
        "path",
        "filepath",
        "filename",
        "file",
        "target",
    ] {
        if let Some(s) = input.get(key).and_then(|v| v.as_str()) {
            return (vec![PathBuf::from(s)], false);
        }
    }
    for key in ["arguments", "input", "args"] {
        if let Some(obj) = input.get(key).and_then(|v| v.as_object()) {
            for k2 in [
                "file_path",
                "path",
                "filepath",
                "filename",
                "file",
                "target",
            ] {
                if let Some(s) = obj.get(k2).and_then(|v| v.as_str()) {
                    return (vec![PathBuf::from(s)], false);
                }
            }
        }
    }
    // Not predictable from the input — be conservative and scan the workspace.
    (vec![], true)
}

/// True for tools whose side effects cannot be rolled back locally.
pub fn is_side_effect_tool(tool_name: &str) -> bool {
    let lower = tool_name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "bash" | "shell" | "zsh" | "sh" | "powershell" | "pwsh" | "cmd"
    ) || lower.starts_with("mcp__")
        || lower.starts_with("mcp_")
}

// ---------------------------------------------------------------------------
// pending turns & diff computation
// ---------------------------------------------------------------------------

/// An in-flight tool use captured before forwarding the response. Kept in
/// memory until the tool result arrives (usually in the next request).
#[derive(Debug, Clone)]
pub struct PendingTurn {
    pub turn_id: u64,
    pub tool_use_id: String,
    pub tool_name: String,
    pub tool_args_hash: String,
    pub timestamp_ms: u64,
    /// Explicit file paths from the tool input (empty for Bash/MCP/unknown).
    pub paths: Vec<PathBuf>,
    /// True when no explicit paths could be extracted → whole-workspace scan.
    pub full_scan: bool,
    /// Pre-execution state (Only changed files appear in the manifest; pre_state
    /// still carries the full pre-state snapshot here).
    pub pre_state: BTreeMap<PathBuf, FileEntry>,
    pub warnings: Vec<String>,
}

/// Keep only entries whose state actually changed between pre and post,
/// storing pre-state and post-state per changed path. Paths may appear only
/// in one map (added/deleted files).
pub fn changed_entries(
    pre: &BTreeMap<PathBuf, FileEntry>,
    post: &BTreeMap<PathBuf, FileEntry>,
) -> (BTreeMap<PathBuf, FileEntry>, BTreeMap<PathBuf, FileEntry>) {
    let mut out_pre = BTreeMap::new();
    let mut out_post = BTreeMap::new();
    let mut keys: Vec<PathBuf> = pre.keys().chain(post.keys()).cloned().collect();
    keys.sort();
    keys.dedup();
    for rel in keys {
        let pre_e = pre.get(&rel);
        let post_e = post.get(&rel);
        let pre_exists = pre_e.map(|e| e.exists()).unwrap_or(false);
        let post_exists = post_e.map(|e| e.exists()).unwrap_or(false);
        let changed = pre_exists != post_exists
            || (pre_exists
                && post_exists
                && pre_e.unwrap().blob_sha256 != post_e.unwrap().blob_sha256)
            || (pre_exists && post_exists && pre_e.unwrap().size != post_e.unwrap().size)
            || (pre_exists && post_exists && pre_e.unwrap().mode != post_e.unwrap().mode);
        if changed {
            out_pre.insert(
                rel.clone(),
                pre_e.cloned().unwrap_or_else(FileEntry::missing),
            );
            out_post.insert(rel, post_e.cloned().unwrap_or_else(FileEntry::missing));
        }
    }
    (out_pre, out_post)
}

/// Convenience: finalize a manifest (link to the session log + hash).
pub fn finalize_manifest(mut manifest: TurnManifest, prev_ledger_hash: String) -> TurnManifest {
    manifest.prev_ledger_hash = prev_ledger_hash;
    manifest.manifest_hash = manifest.compute_hash();
    manifest
}

// ---------------------------------------------------------------------------
// manifests (append-only, JSONL)
// ---------------------------------------------------------------------------

pub fn append_manifest(root: &Path, session_id: &str, manifest: &TurnManifest) -> Result<()> {
    let dir = session_dir(root, session_id);
    fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create snapshot directory {}", dir.display()))?;
    let path = manifests_path(root, session_id);
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    let line = serde_json::to_string(manifest)?;
    writeln!(f, "{line}")?;
    Ok(())
}

pub fn load_manifests(root: &Path, session_id: &str) -> Result<Vec<TurnManifest>> {
    let path = manifests_path(root, session_id);
    let raw =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut out = Vec::new();
    for (i, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let m: TurnManifest = serde_json::from_str(trimmed)
            .with_context(|| format!("invalid manifest on line {i} of {}", path.display()))?;
        out.push(m);
    }
    out.sort_by_key(|m| m.turn_id);
    Ok(out)
}

pub fn list_session_ids(root: &Path) -> Result<Vec<String>> {
    let dir = root.join("snapshots");
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut ids = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            ids.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// Recompute every stored manifest hash. Fails closed (bail) on damage.
pub fn verify_manifests(records: &[TurnManifest]) -> Result<()> {
    let mut seen = HashSet::new();
    for m in records {
        if !seen.insert(m.turn_id) {
            bail!("duplicate turn_id {} in manifests", m.turn_id);
        }
        if m.manifest_hash != m.compute_hash() {
            bail!(
                "TAMPER DETECTED in manifest #{}: manifest_hash mismatch",
                m.turn_id
            );
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// rollback
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct RollbackOutcome {
    pub target_turn_id: u64,
    pub turns_reverted: u32,
    pub files_restored: u32,
    pub files_deleted: u32,
    pub warnings: Vec<String>,
    pub side_effect_note: Option<String>,
    /// Human-readable plan (dry-run) — one line per file operation.
    pub actions: Vec<String>,
}

impl RollbackOutcome {
    fn new(target_turn_id: u64) -> Self {
        Self {
            target_turn_id,
            turns_reverted: 0,
            files_restored: 0,
            files_deleted: 0,
            warnings: Vec::new(),
            side_effect_note: None,
            actions: Vec::new(),
        }
    }
}

/// Undo turns `target_turn_id..=latest` in `session_id` (newest first).
pub fn rollback_session_turns(
    root: &Path,
    workspace: &Path,
    session_id: &str,
    target_turn_id: u64,
    dry_run: bool,
) -> Result<RollbackOutcome> {
    let records = load_manifests(root, session_id)?;
    if records.is_empty() {
        bail!("no snapshots found for session {session_id}");
    }
    if !records.iter().any(|m| m.turn_id == target_turn_id) {
        let ids: Vec<u64> = records.iter().map(|m| m.turn_id).collect();
        bail!("turn #{target_turn_id} not found in session {session_id} (available: {ids:?})");
    }
    verify_manifests(&records)?;

    let mut targets: Vec<TurnManifest> = records
        .into_iter()
        .filter(|m| m.turn_id >= target_turn_id)
        .collect();
    targets.sort_by_key(|m| m.turn_id);
    targets.reverse(); // latest first

    let mut outcome = RollbackOutcome::new(target_turn_id);
    let mut side_effect_tools: Vec<String> = Vec::new();

    for m in &targets {
        outcome.turns_reverted += 1;
        if is_side_effect_tool(&m.tool_name) {
            side_effect_tools.push(format!("#{} {}", m.turn_id, m.tool_name));
        }
        for (rel, entry) in &m.pre_state {
            let abs = workspace.join(rel);
            if let Some(hash) = entry.blob_sha256.as_deref() {
                if dry_run {
                    outcome.actions.push(format!(
                        "turn #{}: restore {} ({} bytes)",
                        m.turn_id,
                        rel.display(),
                        entry.size
                    ));
                    continue;
                }
                match read_blob(root, hash) {
                    Ok(content) => match write_file_with_mode(&abs, &content, entry.mode) {
                        Ok(()) => outcome.files_restored += 1,
                        Err(e) => outcome
                            .warnings
                            .push(format!("could not restore {}: {e}", rel.display())),
                    },
                    Err(e) => outcome
                        .warnings
                        .push(format!("could not restore {}: {e}", rel.display())),
                }
            } else {
                if dry_run {
                    outcome.actions.push(format!(
                        "turn #{}: delete {} (created during the turn)",
                        m.turn_id,
                        rel.display()
                    ));
                    continue;
                }
                if abs.exists() {
                    match fs::remove_file(&abs) {
                        Ok(()) => outcome.files_deleted += 1,
                        Err(e) => outcome
                            .warnings
                            .push(format!("could not delete {}: {e}", rel.display())),
                    }
                }
            }
        }
    }

    if !side_effect_tools.is_empty() {
        outcome.side_effect_note = Some(format!(
            "turns ({}) executed external tool calls — network/DB/git side effects were not reverted",
            side_effect_tools.join(", ")
        ));
    }

    if !dry_run {
        append_rollback_event(root, session_id, &outcome)?;
    }
    Ok(outcome)
}

/// Append a RollbackEvent to the session's hash-chained audit.chain.
fn append_rollback_event(root: &Path, session_id: &str, outcome: &RollbackOutcome) -> Result<()> {
    let dir = session_dir(root, session_id);
    fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create audit chain directory {}", dir.display()))?;
    let path = audit_chain_path(root, session_id);
    let mut prev = "GENESIS".to_string();
    if path.exists() {
        let raw = fs::read_to_string(&path)?;
        let mut last_hash = String::new();
        for line in raw.lines() {
            let l = line.trim();
            if l.is_empty() {
                continue;
            }
            if let Ok(e) = serde_json::from_str::<RollbackEvent>(l) {
                last_hash = e.event_hash;
            }
        }
        if !last_hash.is_empty() {
            prev = last_hash;
        }
    }
    let mut event = RollbackEvent {
        event_type: "rollback".to_string(),
        session_id: session_id.to_string(),
        target_turn_id: outcome.target_turn_id,
        turns_reverted: outcome.turns_reverted,
        files_restored: outcome.files_restored,
        files_deleted: outcome.files_deleted,
        timestamp_ms: now_ms(),
        prev_hash: prev,
        event_hash: String::new(),
        side_effect_note: outcome.side_effect_note.clone(),
        warnings: outcome.warnings.clone(),
    };
    event.event_hash = event.compute_hash();

    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    let line = serde_json::to_string(&event)?;
    writeln!(f, "{line}")?;
    Ok(())
}

/// Write `content` to `abs` atomically (temp sibling + rename) with the
/// recorded permission bits.
fn write_file_with_mode(abs: &Path, content: &[u8], mode: u32) -> io::Result<()> {
    if let Some(parent) = abs.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = abs
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let tmp = abs
        .parent()
        .map(|p| p.join(format!(".{file_name}.shiv-tmp.{}", uuid::Uuid::new_v4())))
        .unwrap_or_else(|| {
            PathBuf::from(format!(".{file_name}.shiv-tmp.{}", uuid::Uuid::new_v4()))
        });
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(content)?;
    drop(f);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
    }
    fs::rename(&tmp, abs)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// diff rendering (used by `shiv snapshot diff`)
// ---------------------------------------------------------------------------

/// Render a colorized unified diff for two text blobs:
/// `-` deletions (red), `+` additions (green), context lines (gray),
/// hunk headers cyan, file name bolded.
pub fn render_diff(file_label: &str, old: Option<&[u8]>, new: Option<&[u8]>) -> String {
    let old_text = old
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let new_text = new
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let old_binary = old.map(|b| b.contains(&0)).unwrap_or(false);
    let new_binary = new.map(|b| b.contains(&0)).unwrap_or(false);
    if old_binary || new_binary {
        return "  (binary file — skipped text diff)\n".to_string();
    }
    let a: Vec<&str> = old_text.lines().collect();
    let b: Vec<&str> = new_text.lines().collect();
    if a == b {
        return "  (no content change)\n".to_string();
    }
    let mut prefix = 0usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut out = String::new();
    out.push_str(&format!("\x1b[1m\x1b[36m{file_label}\x1b[0m\n"));
    out.push_str(&format!(
        "\x1b[36m@@ -{},{} +{},{} @@\x1b[0m\n",
        prefix + 1,
        a.len() - prefix - suffix,
        prefix + 1,
        b.len() - prefix - suffix
    ));
    for line in &a[prefix..a.len() - suffix] {
        out.push_str(&format!("\x1b[31m- {line}\x1b[0m\n"));
    }
    for line in &b[prefix..b.len() - suffix] {
        out.push_str(&format!("\x1b[32m+ {line}\x1b[0m\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "shiv_snap_{tag}_{}_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn blob_store_dedups_and_roundtrips() {
        let tmp = temp_dir("blob");
        let objects = objects_dir(&tmp);
        let hash = sha256_hex(b"hello");
        store_blob(&objects, &hash, b"hello").unwrap();
        // Second write of the same content is a no-op.
        store_blob(&objects, &hash, b"hello").unwrap();
        let back = read_blob(&tmp, &hash).unwrap();
        assert_eq!(back, b"hello");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn capture_records_missing_files_and_skips_secrets() {
        let ws = temp_dir("ws");
        let store = temp_dir("store");
        fs::write(ws.join("keep.txt"), b"content").unwrap();
        fs::create_dir_all(ws.join(".env")).unwrap();
        fs::write(ws.join(".env.secret"), b"topsecret").unwrap();
        let captured = capture_paths(
            &store,
            &ws,
            &[
                PathBuf::from(".env.secret"),
                PathBuf::from("keep.txt"),
                PathBuf::from("new.txt"),
            ],
            false,
            1024 * 1024,
        );
        let keep = captured.state.get(PathBuf::from("keep.txt").as_path());
        assert!(keep.unwrap().exists());
        // Missing file is recorded as missing (file may be created by the tool).
        let new = captured.state.get(PathBuf::from("new.txt").as_path());
        assert!(new.unwrap().blob_sha256.is_none());
        // Secret-like name skipped, not stored.
        assert!(captured.warnings.iter().any(|w| w.contains("secret-like")));
        // No blob was written for the secret: objects dir is empty.
        let blobs_before = walk_files(&objects_dir(&store)).len();
        assert_eq!(blobs_before, 1); // keep.txt only
        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&store);
    }

    #[test]
    fn walk_skips_build_and_dependency_dirs() {
        let ws = temp_dir("walk_ws");
        fs::create_dir_all(ws.join(".git/objects")).unwrap();
        fs::create_dir_all(ws.join("node_modules/foo")).unwrap();
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join(".git/config"), b"git").unwrap();
        fs::write(ws.join("node_modules/foo/index.js"), b"x").unwrap();
        fs::write(ws.join("src/main.rs"), b"fn main() {}").unwrap();
        let files = walk_files(&ws);
        let names: Vec<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"main.rs".to_string()));
        assert!(!names.contains(&"config".to_string()));
        assert!(!names.contains(&"index.js".to_string()));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn manifest_hash_is_stable_and_verifiable() {
        let mut m = TurnManifest {
            turn_id: 7,
            session_id: "abc".to_string(),
            timestamp_ms: 1234,
            tool_name: "Write".to_string(),
            tool_args_hash: "deadbeef".to_string(),
            full_workspace_scan: false,
            pre_state: BTreeMap::new(),
            post_state: BTreeMap::new(),
            prev_ledger_hash: "genesis".to_string(),
            manifest_hash: String::new(),
            warnings: vec![],
        };
        m.manifest_hash = m.compute_hash();
        assert_eq!(m.manifest_hash, m.compute_hash());
        m.manifest_hash = "bogus".to_string();
        assert_ne!(m.manifest_hash, m.compute_hash());
    }

    #[test]
    fn rollback_restores_file_and_chains_audit_event() {
        let ws = temp_dir("rb_ws");
        let store = temp_dir("rb_store");
        let file = ws.join("a.txt");
        fs::write(&file, b"original").unwrap();
        // fake manifest state
        let mut pre = BTreeMap::new();
        let hash = sha256_hex(b"original");
        store_blob(&objects_dir(&store), &hash, b"original").unwrap();
        pre.insert(
            PathBuf::from("a.txt"),
            FileEntry {
                blob_sha256: Some(hash),
                mode: 0o644,
                size: 8,
            },
        );
        let m = TurnManifest {
            turn_id: 3,
            session_id: "s1".to_string(),
            timestamp_ms: 1,
            tool_name: "Write".to_string(),
            tool_args_hash: "x".to_string(),
            full_workspace_scan: false,
            pre_state: pre,
            post_state: BTreeMap::new(),
            prev_ledger_hash: "genesis".to_string(),
            manifest_hash: String::new(),
            warnings: vec![],
        };
        // write manifest + patch hash
        let mut m = m;
        m.manifest_hash = m.compute_hash();
        fs::create_dir_all(session_dir(&store, "s1")).unwrap();
        append_manifest(&store, "s1", &m).unwrap();
        // simulate tool having modified the file
        fs::write(&file, b"modified!").unwrap();
        let outcome = rollback_session_turns(&store, &ws, "s1", 3, false).unwrap();
        assert_eq!(outcome.files_restored, 1);
        assert_eq!(fs::read(&file).unwrap(), b"original");
        // audit.chain must contain the rollback event (hash-chained)
        let chain = fs::read_to_string(audit_chain_path(&store, "s1")).unwrap();
        assert!(chain.contains("\"event_type\":\"rollback\""));
        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&store);
    }

    #[test]
    fn extract_tool_use_blocks_from_streaming_sse() {
        let sse = b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"Write\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"file_path\\\":\\\"/a\\\"}\"}}\n\nevent: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n";
        let blocks = extract_tool_uses(sse);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].name, "Write");
        assert_eq!(blocks[0].id, "toolu_1");
        assert_eq!(
            blocks[0].input.get("file_path").and_then(|v| v.as_str()),
            Some("/a")
        );
    }
}
