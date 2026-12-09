### Shiv-Cli ###

**Zero-latency Rust FinOps sidecar, Token & Bloat X-Ray, and tamper-proof SHA-256 audit logger for Claude Code, Cursor, and OpenAI-compatible coding agents.**

[![License](https://img.shields.io/github/license/Muthu324/shiv-cli?style=for-the-badge&color=blue)](LICENSE.md)
[![Built with Rust](https://shields.io)](https://rust-lang.org)
[![GitHub Release](https://shields.io)](https://github.com)
[![GitHub Stars](https://shields.io)](https://github.com)


<p align="center">
  <img src="assests/Demo.jpg"
       alt="Shiv CLI Demo"
       width="90%">
</p>



AI coding agents burn thousands of tokens behind the scenes while giving developers zero real-time spend guardrails, noisy terminal bloat, and no verifiable audit trail of what prompts or secrets left the machine.

**shiv** compiles to a **single ~8 MB native Rust binary** that sits on `localhost` (`127.0.0.1:8788`), inspects and compresses noisy tool outputs, tracks live session spend against hard warning thresholds, and locks every turn into a secret-redacted, SHA-256 hash-chained local audit log.

---

## Key Features

1. **Local Token & Bloat X-Ray (`shiv scan` & `shiv proxy`):** Audits existing local Claude Code & Cursor session transcripts and live localhost API traffic to expose token burn, latency, and redundant terminal/whitespace bloat.
2. **Safe "Do-No-Harm" Context Compression (`shiv proxy` & `shiv compress`):** Strips ANSI escape sequences, carriage-return progress overwrites, trailing whitespace, blank-line floods, and duplicate earlier tool outputs while preserving 100% of code indentation (Python/YAML/Makefiles) and JSON tool-call schemas.
3. **Live Session Spend Alerts (`--budget` & `--warn-at`):** Displays a real-time terminal telemetry bar (`Tokens: 797 (in 525 / out 272) · Bloat: 184 · Saved: 142 · Budget: $0.0024/$0.50`) with amber and crimson alerts before runaway loops drain your API balance.
4. **Tamper-Proof SHA-256 Audit Chain (`shiv log`):** Appends every turn to a local `0o600` JSONL ledger (`~/.shiv-cli/sessions/session-<id>.jsonl`) with automatic API-key/secret redaction (`sk-ant-*`, `ghp_*`, Bearer tokens) and cryptographic chain verification (`shiv log verify`).
5. **Zero URL-Path Headaches:** Automatically normalizes `/v1/messages` and `/v1/chat/completions` routing across Anthropic, OpenRouter, and OpenAI-compatible IDEs.

---

## Verified Benchmarks & Performance

* **Sub-20ms Cold Start & Persistent Pooling:** Written in async Rust (`tokio` + `axum` + `reqwest`/`rustls`). Persistent HTTP connection pooling eliminates repeated TLS handshake overhead, delivering **faster wall-clock completion** than unpooled CLI routing in multi-turn sessions.
* **Zero Code Corruption:** Verified against nested Python indentation, YAML manifests, JSON tool-call payloads, and streaming SSE responses (`Esc`/`Ctrl+C` safe).
* **Context Architecture Insight (`shiv-cli` vs. Native `SHIV` Runtime):**
  * When wrapping **Claude Code**, ~85% of input tokens come from Claude Code's built-in system instructions and JSON tool schemas (`3,727` input tokens on a cold prompt). `shiv proxy` preserves those schemas intact so tool calls never break, focusing on noisy build logs, duplicate reads, spend caps, and SHA-256 audit provenance.
  * When paired with our lightweight native Rust agent runtime (**SHIV**), eliminating static system/schema bloat cuts cold-prompt input overhead from **3,727 tokens down to 525 tokens (-85.9%)** at **47.8 tok/s**.

---

## Quick Start (30 Seconds)

### 1. Quick Install (macOS & Linux)

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/Muthu324/shiv-cli/releases/download/releases/v1.0.0/shiv-cli-installer.sh | sh
```
*(Or install from source via `cargo install --git https://github.com/Muthu324/shiv-cli`)*


### 1. Install from Source (Requires Rust 1.85+)

```bash
git clone https://github.com/Muthu324/shiv-cli.git
cd shiv-cli
cargo install --path . --force
```

### 2. X-Ray Your Existing Local Sessions

Scan your existing Claude Code and Cursor history immediately—no proxy setup required:

```bash
shiv scan
```

### 3. Route Claude Code Through `shiv proxy`

**Terminal 1 — Start the local proxy with a $0.50 session budget:**
```bash
shiv proxy --target anthropic --budget 0.50 --warn-at 0.80
```
*(Use `--target openrouter` if routing via OpenRouter).*

**Terminal 2 — Launch Claude Code pointed at localhost:**
```bash
ANTHROPIC_BASE_URL=http://127.0.0.1:8788 claude
```

### 4. Compress Noisy Build/Test Logs via Stdin

```bash
cargo test --color=always 2>&1 | shiv compress --stats
```

### 5. Inspect & Cryptographically Verify Audit Logs

```bash
shiv log list
shiv log verify ~/.shiv-cli/sessions/session-<id>.jsonl
```

---

## Open-Source (`shiv-cli`) vs. SHIV Enterprise

| Capability | `shiv-cli` (Apache-2.0 Open Source) | SHIV Enterprise Control Plane |
| :--- | :---: | :---: |
| Local Token & Bloat X-Ray (`shiv scan`) | Yes | Yes |
| Safe ANSI / Whitespace / Duplicate Output Compression | Yes | Yes + AST & Tool-Schema Pruning |
| Single-Session Soft Spend Alerts | Yes | **Hard Org-Wide Dollar Kill-Switches** |
| Local `0o600` SHA-256 Redacted Session Logs | Yes | **Centralized Ed25519 Audit Ledger (SOC2/ISO)** |
| Multi-Developer Dashboard, SSO/RBAC & Repo Attribution | — | Yes |

> **Building with a team of 15+ engineers?**  
> We are onboarding **5 Engineering Teams as Design Partners** for **SHIV Enterprise** (centralized FinOps caps, multi-user spend analytics, and tamper-proof AI code provenance logs)—free for 30 days with direct founder engineering support.  
> **[Book a 15-min Architecture Walkthrough](https://calendly.com/muthurajp00)** or open an issue to connect.

---

## Roadmap (`v1.1`)

* `--minify-tools` flag to safely compact verbose JSON tool descriptions on multi-turn sessions
* Stale tool-output elision for long-running refactoring threads
* `shiv connect` auto-configuration helper for VS Code and JetBrains IDEs
* Prebuilt cross-platform release binaries (`macOS`, `Linux`, `Windows`)

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
