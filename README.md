<h1 align="center">SHIV CLI</h1>

<p align="center">
  <strong>AI Coding Agent Visibility, FinOps & Audit Infrastructure</strong>
</p>

### See what your AI coding agents consume. Control unnecessary overhead. Verify what happened.

**Shiv** is an open-source Rust tool for AI coding-agent visibility, context optimization, spend monitoring and tamper-evident audit logging.

Built for developers and engineering teams working with Claude Code, Cursor and OpenAI-compatible coding-agent workflows.

\<p align="center">   \<img src="assets/Demo.jpg" alt="Shiv CLI live demo" width="95%"> \</p>

\<p align="center">   \<a href="[https://github.com/Muthu324/shiv-cli/releases](https://github.com/Muthu324/shiv-cli/releases)">     \<img src="[https://img.shields.io/github/v/release/Muthu324/shiv-cli?style=for-the-badge&color=blue](https://img.shields.io/github/v/release/Muthu324/shiv-cli?style=for-the-badge\&color=blue)" alt="Latest Release">   \</a>   \<a href="LICENSE.md">     \<img src="[https://img.shields.io/github/license/Muthu324/shiv-cli?style=for-the-badge](https://img.shields.io/github/license/Muthu324/shiv-cli?style=for-the-badge)" alt="Apache 2.0 License">   \</a>   \<img src="[https://img.shields.io/badge/Built%20with-Rust-orange?style=for-the-badge&logo=rust&logoColor=white](https://img.shields.io/badge/Built%20with-Rust-orange?style=for-the-badge\&logo=rust\&logoColor=white)" alt="Built with Rust">   \<a href="[https://github.com/Muthu324/shiv-cli/stargazers](https://github.com/Muthu324/shiv-cli/stargazers)">     \<img src="[https://img.shields.io/github/stars/Muthu324/shiv-cli?style=for-the-badge](https://img.shields.io/github/stars/Muthu324/shiv-cli?style=for-the-badge)" alt="GitHub Stars">   \</a> \</p>

\<p align="center">   \<a href="#quick-start">Get Started\</a> ·   \<a href="#features">Features\</a> ·   \<a href="#how-it-works">How It Works\</a> ·   \<a href="#design-partner-program">Become a Design Partner\</a> \</p>

---

## The problem

AI coding agents are becoming part of everyday software engineering.

But as teams adopt them, important operational questions emerge:

- How much token consumption is happening behind the scenes?
- Which sessions generate unnecessary terminal output?
- How much context is repeated across tool interactions?
- Can developers see session-level spending?
- Can engineering teams inspect what happened during an AI-assisted coding session?
- Can audit records be independently verified?

Most developers experience these workflows through their terminal or IDE, without a unified view of their underlying activity.

**Shiv aims to make that activity more visible, measurable and auditable.**

## Features

### 1. Token & Context X-Ray

Inspect existing supported local coding-agent session transcripts and identify token consumption, repeated output and potential context inefficiencies.

```bash
shiv scan
```

### 2. Context compression

Reduce unnecessary terminal-output noise before it reaches downstream AI workflows.

Shiv targets:

- ANSI escape sequences.
- Carriage-return progress output.
- Excessive blank lines.
- Trailing whitespace.
- Duplicate earlier tool outputs.

The compression logic is designed to preserve code indentation and structured JSON tool-call content.

```bash
cargo test --color=always 2>&1 | shiv compress --stats
```

### 3. Session spend monitoring

Run the local proxy with a session budget and warning threshold.

```bash
shiv proxy --target anthropic --budget 0.50 --warn-at 0.80
```

Monitor the session's reported token usage and estimated spend.

### 4. Tamper-evident audit logging

Shiv maintains local JSONL session records with SHA-256 hash chaining and secret-redaction mechanisms.

Inspect logs:

```bash
shiv log list
```

Verify a session:

```bash
shiv log verify ~/.shiv-cli/sessions/session-<id>.jsonl
```

Hash-chain verification provides evidence of changes to recorded entries. It should not be interpreted as protection against every local attacker or guarantee of immutable storage.

### 5. Local-first architecture

Shiv runs as a native Rust application and uses a localhost proxy architecture.

Its design prioritizes local execution and developer control.

Review the source code to understand exactly what data is processed and stored.

---

## How it works

```text
AI Coding Agent
      |
      v
Shiv Local Proxy
127.0.0.1:8788
      |
      +---- Token / Usage Inspection
      |
      +---- Output Compression
      |
      +---- Spend Monitoring
      |
      +---- Audit Logging
      |
      v
AI Provider API
```

The proxy acts as an intermediary for supported API workflows.

Local transcript scanning is also available without starting the proxy.

## Quick Start

### Requirements

- Linux or macOS
- Rust 1.85 or later for source installation
- A supported AI coding-agent workflow

### 1. Clone the repository

```bash
git clone https://github.com/Muthu324/shiv-cli.git

cd shiv-cli
```

### 2. Install Shiv

```bash
cargo install --path . --force
```

### 3. Scan existing sessions

```bash
shiv scan
```

### 4. Start the local proxy

```bash
shiv proxy --target anthropic --budget 0.50 --warn-at 0.80
```

### 5. Connect Claude Code

In another terminal:

```bash
ANTHROPIC_BASE_URL=http://127.0.0.1:8788 claude
```

### 6. Verify your audit logs

```bash
shiv log list

shiv log verify ~/.shiv-cli/sessions/session-<id>.jsonl
```

See the repository documentation and command help for supported options and configuration.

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

[Book a 15-minute architecture walkthrough](https://calendly.com/)

Or open a discussion through [GitHub Issues](https://github.com/Muthu324/shiv-cli/issues).

---

## Roadmap

Our priorities are driven by real developer feedback.

- [x] Native Rust CLI foundation
- [x] Local session scanning
- [x] Local proxy architecture
- [x] Context/output compression
- [x] Session spend monitoring
- [x] SHA-256 chained audit records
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

If you find Shiv useful, consider giving the project a star. It helps other developers discover the project.

## Security

Please report security vulnerabilities responsibly.

See [SECURITY.md](SECURITY.md).

## License

Apache License 2.0. See [LICENSE.md](LICENSE.md).

---

\<p align="center">

**SHIV**

Making AI coding-agent operations more visible, measurable and auditable.

Built with Rust. Open source. Developed for the future of AI-assisted engineering.

\</p>
