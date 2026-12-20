# SHIV-CLI

**See every token. Cap every cost. Prove every action.**

Local proxy for AI coding agents. Token X-ray, budget guard, compression, SHA-256 audit logs.

<div align="center">
  <a href="LICENSE.md">
    <img src="https://img.shields.io/github/license/Muthu324/shiv-cli?style=flat-square" alt="License">
  </a>
  <img src="https://img.shields.io/github/v/release/Muthu324/shiv-cli?style=flat-square&label=Version" alt="Latest Release">
  <img src="https://img.shields.io/badge/Built%20with-Rust-orange?style=flat-square&logo=rust&logoColor=white" alt="Built with Rust">
</div>

---

## What It Does

Shiv gives you three things:

1. **Visibility** — See exactly what your agent is sending, token by token. Run `shiv scan` to analyze existing sessions.

2. **Cost control** — Set budgets, get alerts before you overspend, and optionally compress context to reduce token waste.

3. **Audit** — SHA-256 hash-chained logs prove nothing was modified. Every request is cryptographically sealed.

**100% local. Zero telemetry. Your data never leaves your machine.**

---

## Quick Start

### Install

**Linux / macOS:**
```bash
curl -fsSL https://github.com/Muthu324/shiv-cli/releases/latest/download/install.sh | sh
```

**Windows (PowerShell):**
```powershell
irm https://github.com/Muthu324/shiv-cli/releases/latest/download/install.ps1 | iex
```

**From source:**
```bash
cargo install shiv-cli
```

Or:
```bash
git clone https://github.com/Muthu324/shiv-cli.git
cd shiv-cli
cargo install --path .
```

### 1. Scan your existing sessions (read-only, no network)

```bash
shiv scan                 # Analyze all sessions
shiv scan --limit 10      # Top 10 most expensive
shiv scan --json          # Export for analysis
```

This never touches the network or live traffic. It reads your existing session logs.

### 2. Start the proxy with a budget

```bash
shiv proxy --target anthropic --budget 0.50
```

Get warned at 80% of your budget. Stop automatically at 100%.

### 3. Connect your AI agent

**Claude Code:**
```bash
ANTHROPIC_BASE_URL=http://127.0.0.1:8788 claude
```

**OpenAI / other agents:**
```bash
OPENAI_BASE_URL=http://127.0.0.1:8788/v1 <your-agent-command>
```

### 4. Verify your audit log

```bash
shiv log list                          # See all sessions
shiv log verify session-123.jsonl      # Verify integrity
shiv log show session-123.jsonl        # View details
```

---

## Features

### Visibility: Token X-Ray

See what your AI agent is really doing.

Shiv scans your coding sessions and reveals:
- Token consumption patterns
- Wasted context and repeated output
- Hidden inefficiencies costing you money

```bash
shiv scan                 # Scan all sessions
shiv scan --limit 10      # Top 10 most expensive
shiv scan --json          # Export for analysis
```

### Cost Control: Smart Budget Guard

Never get surprised by your AI bill again.

Set spending limits and get real-time alerts:
```bash
shiv proxy --budget 0.50 --warn-at 0.80
```

Get warned at 80% of your budget. Stop automatically at 100%.

### Cost Control: Smart Compression (Optional)

Reduce token waste by removing noise before it reaches the AI:
- Duplicate tool outputs
- ANSI codes and progress bars
- Empty lines and whitespace

```bash
shiv proxy --compress
```

**Note:** Compression changes what the model sees. Test the impact with offline benchmarking:
```bash
shiv bench fixtures/bench/sample-session.jsonl
```

See `docs/benchmark.md` for measured results with the included fixtures.

### Audit: Tamper-Proof Logs

Every action. Cryptographically sealed.

SHA-256 hash-chained logs prove nothing was modified:
```bash
shiv log list                          # See all sessions
shiv log verify session-123.jsonl      # Verify integrity
shiv log show session-123.jsonl        # View details
```

### Experimental: Time Machine (File Snapshots)

**Status: Experimental. Use with caution.**

Optional content-addressed file snapshots with rollback. Enable with `--snapshot`:

```bash
shiv proxy --snapshot
```

See what changed:
```bash
shiv snapshot list
shiv snapshot diff 42
```

Rollback (preview first):
```bash
shiv snapshot rollback 42 --dry-run
shiv snapshot rollback 42
```

**Warning:** This feature cannot undo Bash/MCP side effects. Only file changes are tracked.

---

## How It Works

```
┌─────────────────┐
│  Your AI Agent  │
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│   Shiv Proxy    │  ← Runs on 127.0.0.1 (localhost only)
│                 │
│ • Token X-Ray   │  ← See every token
│ • Budget Guard  │  ← Stop overspending
│ • Compression   │  ← Reduce waste (optional)
│ • Audit Log     │  ← Cryptographic records
│ • Snapshots     │  ← File rollback (experimental)
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│  AI Provider    │  ← Anthropic, OpenAI, OpenRouter, or custom
└─────────────────┘
```

---

## Security Claims and How They Are Tested

### Zero Telemetry

**Claim:** Shiv never sends data outside your machine except to the configured AI provider.

**Test:** Integration test `tests/zero_telemetry.rs` starts the proxy against a mock upstream and asserts that the only outbound connection is to the configured target host.

**Run it:**
```bash
cargo test --test zero_telemetry --features integration-tests -- --ignored
```

### No Credential Logging

**Claim:** `x-api-key` and `Authorization` headers are never written to the audit log or snapshot storage.

**Test:** Unit test `tests/no_credential_logging.rs` proves that sensitive headers are redacted before storage.

**Run it:**
```bash
cargo test --test no_credential_logging
```

### Cryptographic Integrity

**Claim:** SHA-256 hash chains prove logs were not modified.

**Test:** `shiv log verify <file>` recomputes the hash chain and compares it to the stored value. Tampered logs fail verification.

**Run it:**
```bash
shiv log verify session-123.jsonl
```

---

## Supported Agents

| Agent | Status | Notes |
|-------|--------|-------|
| Claude Code | ✅ Tested | Set `ANTHROPIC_BASE_URL` |
| OpenAI CLI | ✅ Tested | Set `OPENAI_BASE_URL` |
| Cursor | ✅ Tested | Configure custom endpoint |
| Other OpenAI-compatible agents | ⚠️ Untested | May work, but not verified |

**Note:** Agents must support custom base URLs. Agents that don't support `HTTP_PROXY`/`HTTPS_PROXY` cannot be proxied.

---

## Benchmark

Run the included benchmark:
```bash
shiv bench fixtures/bench/sample-session.jsonl
```

This prints input tokens before and after compression, the percentage saved, and the added proxy latency per request.

See `docs/benchmark.md` for measured results with the included fixtures.

---

## Contributing

Contributions welcome:
- Bug reports
- Feature ideas
- Security reviews
- Documentation improvements

Start here:
- [Open an issue](https://github.com/Muthu324/shiv-cli/issues)
- [Read contributing guide](CONTRIBUTING.md)

---

## License

Apache License 2.0 — use it, modify it, share it.

See [LICENSE.md](LICENSE.md) for details.

---

<p align="center">
  <a href="https://github.com/Muthu324/shiv-cli">GitHub</a> ·
  <a href="https://github.com/Muthu324/shiv-cli/issues">Issues</a> ·
  <a href="SECURITY.md">Security</a>
</p>
