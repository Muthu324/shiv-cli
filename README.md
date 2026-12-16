<h1 align="center">SHIV CLI</h1>

<h3 align="center">
  <strong>AI Coding-Agent Visibility, Context Optimization & Audit Logs</strong>
</h3>

<p align="center">
  <a href="LICENSE.md">
    <img src="https://img.shields.io/github/license/Muthu324/shiv-cli?style=for-the-badge" alt="License">
  </a>
  <img src="https://img.shields.io/github/v/release/Muthu324/shiv-cli?style=for-the-badge&label=Version" alt="Latest Release">
  <img src="https://img.shields.io/badge/Built%20with-Rust-orange?style=for-the-badge&logo=rust&logoColor=white" alt="Built with Rust">
  <a href="https://github.com/Muthu324/shiv-cli/stargazers">
    <img src="https://img.shields.io/github/stars/Muthu324/shiv-cli?style=for-the-badge" alt="GitHub Stars">
  </a>
</p>

<p align="center">
  <img src="assets/shiv-cli-demo.gif" alt="Shiv CLI Demo" width="100%">
</p>

⭐ Help us reach more developers and grow the Shiv community. Star this repo!

**Shiv** is a local-first CLI for understanding and improving coding-agent sessions: what they cost, where context is wasted, and what was recorded.

It runs entirely on your machine, stores metadata in a local append-only log, and forwards requests to your configured upstream provider only through your own loopback proxy.

**Local terminal only.** Shiv CLI is a local-first command-line tool: no web host, no hosted service, no web app, no desktop app, no packaged installers (`.exe`/`.deb`/`.msi` installer builds) and no auto-updater. Prebuilt binaries are published as GitHub Releases assets — plain tarballs/zips with a one-line curl/PowerShell installer (Linux/macOS `curl | sh`, Windows `irm | iex`) — or you can install from source. Everything stays on your machine.

---

## Quick Start

### Requirements

- Linux, macOS or Windows (one-line installers support `linux-x86_64`, `macos-aarch64`, `macos-x86_64`, `windows-x86_64`; other platforms build from source)
- Rust 1.85 or later (for source installation only)

### Install

**Linux / macOS (one-line installer):**

```bash
curl -fsSL https://github.com/Muthu324/shiv-cli/releases/latest/download/install.sh | sh
```

**Windows (one-line installer, PowerShell):**

```powershell
irm https://github.com/Muthu324/shiv-cli/releases/latest/download/install.ps1 | iex
```

The installers download the prebuilt `shiv` binary from this project's own GitHub Releases, verify its SHA-256 checksum, and install it to `~/.local/bin` (Linux/macOS) or `%LOCALAPPDATA%\Programs\shiv-cli` (Windows). No external hosts, no updater, no desktop app.

**From source:**

```bash
git clone https://github.com/Muthu324/shiv-cli.git
cd shiv-cli
cargo install --path . --force
```

### 1. Scan existing sessions

```bash
shiv scan
```

Lists discovered Claude Code / Cursor-style session transcripts, their token counts and context inefficiencies.

### 2. Start the local proxy

```bash
shiv proxy --target anthropic --budget 0.50 --warn-at 0.80
```

### 3. Connect your coding agent

```bash
ANTHROPIC_BASE_URL=http://127.0.0.1:8788 claude
```

### 4. Verify your audit log

```bash
shiv log list
shiv log verify ~/.shiv-cli/sessions/session-<id>.jsonl
```

---

## Features

### 1. Token & context X-Ray

Scan local coding-agent transcripts (Claude Code, Cursor) and surface token consumption, repeated output and potential context waste.

```bash
shiv scan                 # all discovered sources
shiv scan --limit 10      # most recent 10
shiv scan --json          # CSV-ish machine-readable output
```

### 2. Session spending monitor

```bash
shiv proxy --target anthropic --budget 0.50 --warn-at 0.80
```

Token usage and estimated spend are printed per turn, with a warning when the session budget is approached.

- Provider-reported usage is preferred; locally recomputed usage is labeled `estimated`.
- Token counts are `cl100k_base` approximations, not provider-exact — see [SECURITY.md](SECURITY.md).
- Estimates use a versioned built-in pricing table; override it with `--pricing-file` (local JSON, see `src/tokens.rs`).

### 3. Compression (opt-in)

Reduce terminal-output noise **before** context reaches the model:

- ANSI escape sequences and carriage-return progress output
- Blank-line runs and trailing whitespace
- Earlier duplicate large tool outputs

```bash
shiv proxy --target anthropic --compress
```

Compression is **off by default** and changes the prompt the model sees. Estimate the impact first with `shiv bench` (below).

### 4. Offline benchmark

Estimate what compression would do to a session **without** sending anything anywhere:

```bash
shiv bench ~/.shiv-cli/sessions/session-<id>.jsonl
shiv bench <session-or-log> --model gpt-4o --pricing-file pricing.json
```

Reads a saved session (sanitized by design), runs the compression pipeline on a copy, shows before/after token estimates and estimated cost difference, and reports transformations and warnings (e.g. JSON structural verification, unverified large inputs). Results are deterministic estimates — never invented numbers. See the example output in the repository documentation.

### 5. Tamper-evident audit logs

Each proxied turn writes one JSONL entry with SHA-256 hash chaining.

```bash
shiv log list
shiv log verify ~/.shiv-cli/sessions/session-<id>.jsonl
shiv log show ~/.shiv-cli/sessions/session-<id>.jsonl --last
```

**Default mode stores metadata only** (timestamp, model, endpoint, usage, content hashes and lengths). Passing `--log-content` (proxy) additionally stores prompt/response content locally (redacted by default). `--no-redact` disables redaction — use only when you know what you're doing.

`shiv log show` prints metadata and hashes by default; use `--show-content` to view stored content (only visible when the log was saved with `--log-content`).

Hash-chain verification proves entries were not changed, reordered or truncated — it is not protection against an attacker with write access to the log files. See [SECURITY.md](SECURITY.md) for the full threat model.

### 6. Local-first architecture

Native Rust, loopback-only proxy, zero telemetry and no phone-home. Local transcript scanning works without starting the proxy.

```text
AI Coding Agent
      |
      v
Shiv Local Proxy (127.0.0.1)
      |
      +---- Token / Usage Inspection
      |
      +---- Output Compression (opt-in)
      |
      +---- Spend Monitoring
      |
      +---- Audit Logging (metadata-only by default)
      |
      v
AI Provider API (your upstream)
```

### 7. Time Machine: snapshot & rollback (opt-in)

Pass `--snapshot` to the proxy and it records content-addressed snapshots of the files a tool call is about to change: pre-state is captured **before** a tool-use-bearing response reaches the agent, post-state is recorded when the matching tool result arrives. Blobs are deduplicated in `~/.shiv-cli/objects/` (`0600`); turn manifests land in `~/.shiv-cli/snapshots/<session_id>/manifests.jsonl` (SHA-256 hash-chained). Large files (default > 10 MiB; configurable with `max_snapshot_bytes` in `shiv.toml`) and secret-like files never enter the store — a warning is recorded in the manifest instead.

```bash
shiv snapshot list                       # recent turns: tool, files +/~/-, short hash
shiv snapshot diff <turn_id>             # colorized diff of files before -> after
shiv snapshot rollback <turn_id>         # restore files (and everything after) to pre-turn state
shiv snapshot rollback <turn_id> --dry-run   # blast radius only, no changes
```

Honest limitations: Bash/MCP/unknown tools fall back to a whole-workspace scan; rollback restores local file contents only — network/DB/git side effects of reverted turns are **not** undone (a banner reminds you). The proxy streams normally when `--snapshot` is off (default).

---

## How the proxy works

1. The proxy receives a request from your coding agent (e.g. via `ANTHROPIC_BASE_URL`).
2. The body is parsed and optionally compacted (when `--compress` is passed).
3. The request is forwarded to your upstream provider (default: `https://api.anthropic.com`; also `https://api.openai.com` and `https://openrouter.ai/api` — or any local endpoint via `--upstream`).
4. Usage is extracted from the response (preferring provider-reported numbers), tokens/cost are estimated, and a local hash-chained metadata log is appended.
5. The response is forwarded back to your agent. The proxy never forwards requests on upstream-failure.

Upstream failures return `502`. Inspection/logging failures never turn into silent pass-through — they are reported and traffic continues.

---

## Supported platforms and integrations

| Component        | Supported                                | Notes                                        |
| ---------------- | ---------------------------------------- | -------------------------------------------- |
| Linux            | ✓ Proxy, scan, log, bench                | Tested on CI                                 |
| macOS            | ✓ Proxy, scan, log, bench                | Tested on CI                                 |
| Windows          | ✓ Proxy, scan, log, bench                | Proxy + log are cross-platform; Windows transcript discovery is implemented and tested for path resolution, but no Windows proxy end-to-end run is verified |
| Claude Code      | ✓ Proxy + transcripts                    | `%USERPROFILE%\.claude\projects\<project>\<session-id>.jsonl` |
| Cursor           | ✓ Proxy + transcripts                    | `~/.cursor/projects/<encoded>/...jsonl` (CLI) and app-data state (IDE) |

## Releases

Releases are cut from annotated tags (`v*`, e.g. `v0.2.0`). Pushing a tag triggers `.github/workflows/release.yml`, which:

1. runs the full test suite (`cargo test --all-targets --locked`) — release is blocked if it fails,
2. verifies the tag matches `Cargo.toml`,
3. builds prebuilt binaries (Linux `x86_64`, macOS `arm64` + `x86_64`, Windows `x86_64`) and packages them as plain `.tar.gz`/`.zip` assets (no desktop app, no `.exe`/`.deb`/`.msi` installer builds, no updater),
4. publishes them to the GitHub Release alongside `install.sh`/`install.ps1` and a SHA-256 checksums file.

Install with the one-line commands in Quick Start. Nothing is published to any external host — binaries ship from this repository's GitHub Releases only (no web host, no hosted service).

---

See [CONTRIBUTING.md](CONTRIBUTING.md) for the development setup and architecture documentation.

---

## Roadmap

Priorities are driven by real developer feedback. Shiv CLI stays a local, terminal-only tool — no hosted service, no web app, no desktop app, no packaged installers (`.exe`/`.deb`/`.msi` installer builds) and no auto-updater. Prebuilt binaries ship as GitHub Releases assets via a tag-triggered release workflow (`.github/workflows/release.yml`) with a one-line curl/PowerShell installer.

- [x] Native Rust CLI foundation
- [x] Local session scanning
- [x] Local proxy architecture
- [x] Context/output compression (opt-in)
- [x] Session spend monitoring
- [x] SHA-256 chained audit records
- [x] Offline `shiv bench` benchmark
- [x] Privacy-first default logging
- [ ] Expanded agent integrations
- [ ] More local benchmarks and fixtures

Check [GitHub Issues](https://github.com/Muthu324/shiv-cli/issues) for current development priorities.

## Open Source

Shiv CLI is licensed under the **Apache License 2.0**.

You can use it, inspect it, modify it and contribute to its development under the license terms.

### Contribute

We welcome:

- Bug reports.
- Performance improvements.
- Agent integrations.
- Security reviews.
- Documentation improvements.
- Feature proposals.

Start here:

- [Open an issue](https://github.com/Muthu324/shiv-cli/issues)
- [Explore the source](https://github.com/Muthu324/shiv-cli/tree/main/src)
- [CONTRIBUTING.md](CONTRIBUTING.md)

If you find Shiv useful, consider giving the project a star. It helps other developers discover the project.

## Security

Please report security vulnerabilities responsibly.

See [SECURITY.md](SECURITY.md).

## License

Apache License 2.0. See [LICENSE.md](LICENSE.md).

---

**SHIV**

Making AI coding-agent operations more visible, measurable and auditable.

Built with Rust. Open source. Developed for the future of AI-assisted engineering.
