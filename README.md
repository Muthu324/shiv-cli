<h1 align="center">SHIV CLI</h1>

<p align="center">
  <strong>AI Coding-Agent Visibility, Context Optimization & Audit Logs</strong>
</p>

<p align="center">
  <a href="https://github.com/Muthu324/shiv-cli/releases">
    <img src="https://img.shields.io/github/v/release/Muthu324/shiv-cli?style=for-the-badge&color=blue" alt="Latest Release">
  </a>
  <a href="LICENSE.md">
    <img src="https://img.shields.io/github/license/Muthu324/shiv-cli?style=for-the-badge" alt="License">
  </a>
  <img src="https://img.shields.io/badge/Built%20with-Rust-orange?style=for-the-badge&logo=rust&logoColor=white" alt="Built with Rust">
  <a href="https://github.com/Muthu324/shiv-cli/stargazers">
    <img src="https://img.shields.io/github/stars/Muthu324/shiv-cli?style=for-the-badge" alt="GitHub Stars">
  </a>
</p>

**Shiv** is a local-first CLI for understanding and improving coding-agent sessions: what they cost, where context is wasted, and what was recorded.

It runs entirely on your machine, stores metadata in a local append-only log, and forwards requests to your configured upstream provider only through your own loopback proxy.

---

## Quick Start

### Requirements

- Linux, macOS or Windows
- Rust 1.85 or later (for source installation)

### Install

From source:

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

See [CONTRIBUTING.md](CONTRIBUTING.md) for the development setup and architecture documentation.

---

## Open Source vs. Enterprise

Shiv CLI is the open-source foundation.

The enterprise control plane is a product direction being explored with engineering design partners. It is not a claim that all centralized capabilities are already available.

| Capability                | Shiv CLI          | Enterprise direction         |
| ------------------------- | ----------------- | ---------------------------- |
| Local session scanning    | Available         | Included                     |
| Context compression       | Available         | Extended capabilities        |
| Session spend alerts      | Available         | Organization-wide budgets    |
| Local audit records       | Available         | Centralized audit management |
| Developer-level analytics | Local inspection  | Centralized team reporting   |
| Organization policies     | Not available yet | Planned                      |
| SSO and RBAC              | Not available yet | Planned                      |
| Centralized governance    | Not available yet | Planned                      |

## Building the next generation of AI coding-agent infrastructure

We are exploring a centralized control plane for engineering organizations adopting AI coding agents.

The longer-term direction includes:

- Organization-wide AI coding-agent usage visibility.
- Developer and project-level cost analytics.
- Centralized budget and policy management.
- Verifiable audit infrastructure.
- Enterprise identity and access management.
- Private deployment options.

Our goal is to understand what engineering teams actually need before building these capabilities.

---

## Design Partner Program

### Help shape Shiv Enterprise.

We are looking for a small number of engineering teams actively using AI coding agents.

**Ideal design partners:**

- Software engineering companies.
- AI-native startups.
- Engineering organizations using Claude Code, Cursor or compatible agents.
- Teams interested in cost visibility, runtime monitoring and auditability.

### Founding Design Partner Pilot

**$1,000 USD · 14-day engagement**

The proposed pilot includes:

1. Engineering workflow assessment.
2. Shiv CLI deployment in an agreed test environment.
3. Evaluation of available usage and cost visibility.
4. Audit-log integrity demonstration.
5. Enterprise governance gap analysis.
6. Final technical findings and prioritized roadmap.
7. Direct founder engineering collaboration.

**What we want from partners:**

- A technical point of contact.
- An agreed test environment.
- Feedback from participating developers.
- Two product review sessions.
- Honest feedback about the product's usefulness and limitations.

The pilot scope will be agreed before payment. Enterprise capabilities not yet implemented will be evaluated as requirements, not represented as existing functionality.

**Interested in becoming a founding design partner?**

[Book a 15-minute architecture walkthrough](https://calendly.com/muthurajp00)

Or open a discussion through [GitHub Issues](https://github.com/Muthu324/shiv-cli/issues).

---

## Roadmap

Our priorities are driven by real developer feedback.

- [x] Native Rust CLI foundation
- [x] Local session scanning
- [x] Local proxy architecture
- [x] Context/output compression (opt-in)
- [x] Session spend monitoring
- [x] SHA-256 chained audit records
- [x] Offline `shiv bench` benchmark
- [x] Privacy-first default logging
- [ ] Expanded agent integrations
- [ ] Improved installation and cross-platform releases
- [ ] Organization-level usage reporting
- [ ] Centralized policy management
- [ ] Enterprise identity and access management
- [ ] Private enterprise deployment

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
- [View releases](https://github.com/Muthu324/shiv-cli/releases)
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
