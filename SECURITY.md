# Security Policy & Threat Model

`shiv-cli` is designed as a **zero-trust, local-first proxy** for coding agents. It requires zero cloud accounts, makes zero telemetry calls, and never transmits prompts, source code, or API keys to third-party servers.

## 1. Network Isolation & Data Residency
* **Strict Local Execution:** `shiv-cli` binds strictly to `127.0.0.1` (localhost) and intercepts traffic solely between your local coding agent (e.g., Claude Code) and your configured upstream LLM provider (e.g., `https://anthropic.com`).
* **Zero Telemetry / Zero Phone-Home:** `shiv-cli` contains no analytics, crash-reporting SDKs, or external update checks. You can verify all outbound connections using `lsof -i` or `tcpdump` while running the proxy.
* **Air-Gap Compatible:** Works out of the box with local inference endpoints (Ollama, vLLM, LM Studio) or private enterprise VPC gateways.

## 2. Credential & Memory Safety
* **Pass-Through Authentication:** API keys and OAuth tokens in HTTP headers (`x-api-key`, `Authorization`) are forwarded directly to the upstream provider in memory and are **never written to disk, SQLite, or audit logs**.
* **Secret Redaction:** Configurable regex rules redact sensitive patterns (`.env` tokens, AWS keys, private keys) before local audit payloads or hashes are persisted.
* **Memory-Safe Core:** Written in pure Rust (`#![forbid(unsafe_code)]` in proxy core) to eliminate buffer overflows, use-after-free bugs, and memory corruption vulnerabilities.

## 3. Cryptographic Audit Trail Integrity
* **Tamper-Evident Hashing:** Every proxied request/response cycle generates a deterministic **SHA-256** digest chained to the previous event (`prev_hash + timestamp + metadata + payload_hash`).
* **Local Verification:** Any manual modification, deletion, or reordering of local audit logs breaks the hash chain and is immediately flagged by `shiv verify`.
* **Privacy-Preserving Mode:** Supports metadata-only hashing so teams can prove *when* an agent ran, *how many tokens* it consumed, and *which files/tools* were invoked without storing raw proprietary source code on disk.

## 4. Operational Safety (Fail-Open Guarantee)
* **Non-Blocking Fallback:** Running with `--fail-open` ensures that if the inspection or logging pipeline encounters an error, traffic passes directly to the upstream LLM API without interrupting developer workflows.

## Reporting a Vulnerability
If you discover a security vulnerability in `shiv-cli`, please do **not** open a public GitHub issue. 
* Email **[your-email@domain.com]** with steps to reproduce.
* You will receive an acknowledgment within **24 hours** and a patched release within **72 hours**.
