<h1 align="center"> SHIV-CLI</h1>

<p align="center">
  <strong>Your AI Coding Agent's Time Machine</strong>
</p>

<p align="center">
  <em>See every token. Control every cost. Undo any mistake.</em>
</p>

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

 <div align="center">
  <video src="https://github.com/user-attachments/assets/89573177-42e9-4726-aaf7-2912d359d109" controls width="300"></video>
</div>

<p align="center">
  <strong>⭐ Star this repo to support the project!</strong>
</p>

---

## 🎯 Why Shiv?

**AI coding agents are powerful. But they're also expensive and unpredictable.**

Shiv gives you three superpowers:

1. **👁️ Full Visibility** — See exactly what your agent is doing, token by token
2. **💰 Cost Control** — Set budgets, get alerts, never overspend again
3. **⏰ Time Travel** — Undo any AI mistake with one command

**100% local. Zero telemetry. Your data never leaves your machine.**

---

## ⚡ Quick Start

### One-Line Install

**Linux / macOS:**
```bash
curl -fsSL https://github.com/Muthu324/shiv-cli/releases/latest/download/install.sh | sh
```

**Windows (PowerShell):**
```powershell
irm https://github.com/Muthu324/shiv-cli/releases/latest/download/install.ps1 | iex
```

### Start Using in 60 Seconds

```bash
# 1. Scan your existing sessions
shiv scan

# 2. Start the proxy with a $0.50 budget
shiv proxy --target anthropic --budget 0.50

# 3. Connect your AI agent
ANTHROPIC_BASE_URL=http://127.0.0.1:8788 claude

# 4. Enable Time Machine (optional but recommended!)
shiv proxy --target anthropic --snapshot
```

---

## 🚀 Features

### 🔍 Token X-Ray
**See what your AI agent is really doing.**

Shiv scans your coding sessions and reveals:
- Token consumption patterns
- Wasted context and repeated output
- Hidden inefficiencies costing you money

```bash
shiv scan                 # Scan all sessions
shiv scan --limit 10      # Top 10 most expensive
shiv scan --json          # Export for analysis
```

### 💸 Smart Budget Control
**Never get surprised by your AI bill again.**

Set spending limits and get real-time alerts:
```bash
shiv proxy --budget 0.50 --warn-at 0.80
```

Get warned at 80% of your budget. Stop automatically at 100%.

### 🗜️ Smart Compression
**Cut token costs by up to 30%.**

Automatically remove noise before it reaches the AI:
- Duplicate tool outputs
- ANSI codes and progress bars
- Empty lines and whitespace

```bash
shiv proxy --compress
```

Test the impact first with offline benchmarking:
```bash
shiv bench ~/.shiv-cli/sessions/session-123.jsonl
```

### 🔒 Tamper-Proof Audit Logs
**Every action. Cryptographically sealed.**

SHA-256 hash-chained logs prove nothing was modified:
```bash
shiv log list                          # See all sessions
shiv log verify session-123.jsonl      # Verify integrity
shiv log show session-123.jsonl        # View details
```

### ⭐ Time Machine (New in v0.2.0!)
**Undo AI mistakes in one command.**

The killer feature: automatic file snapshots with instant rollback.

```bash
# Enable Time Machine
shiv proxy --snapshot

# See what changed
shiv snapshot list

# View exact changes
shiv snapshot diff 42

# Undo everything from turn 42 onward
shiv snapshot rollback 42

# Preview before committing
shiv snapshot rollback 42 --dry-run
```

**Real scenario:**
> Your AI agent edits 50 files and breaks your build. Instead of manual undo:
> ```bash
> shiv snapshot rollback 42  # Done. Everything restored.
> ```

---

## 🎨 How It Works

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
│ • Compression   │  ← Cut waste (optional)
│ • Budget Guard  │  ← Stop overspending
│ • Time Machine  │  ← Snapshot files (optional)
│ • Audit Log     │  ← Cryptographic records
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│  AI Provider    │  ← Anthropic, OpenAI, OpenRouter, or custom
└─────────────────┘
```

**Zero telemetry. No phone home. Your data stays yours.**

---

## 🌍 Works Everywhere

| Platform | Status | AI Agents |
|----------|--------|-----------|
| **Linux** | ✅ Full support | Claude Code, Cursor, any agent |
| **macOS** | ✅ Full support | Claude Code, Cursor, any agent |
| **Windows** | ✅ Full support | Claude Code, Cursor, any agent |

---

## 📦 Installation Options

### Pre-built Binaries (Recommended)
One-line installers download verified binaries from GitHub Releases:
- **Linux/macOS:** `~/.local/bin/shiv`
- **Windows:** `%LOCALAPPDATA%\Programs\shiv-cli\shiv.exe`

### Build from Source
```bash
git clone https://github.com/Muthu324/shiv-cli.git
cd shiv-cli
cargo install --path . --force
```

Requires Rust 1.85+.

---

## 🗺️ Roadmap

What's coming next:

- [x] Token X-Ray & cost analysis
- [x] Smart compression
- [x] Budget alerts
- [x] Tamper-proof audit logs
- [x] **Time Machine (v0.2.0)** ← You are here!
- [ ] More AI agent integrations
- [ ] Advanced cost forecasting
- [ ] Team dashboards (local-only)

**Have an idea?** [Open an issue](https://github.com/Muthu324/shiv-cli/issues) — we read every one.

---

## 🔐 Security First

- **Local-only:** Everything runs on your machine
- **No telemetry:** Zero data collection, ever
- **Cryptographic integrity:** SHA-256 hash chains on all logs
- **Privacy by default:** Secret files (`.env`, `*.pem`) never stored

Read our full [Security Policy](SECURITY.md).

---

## 🤝 Contributing

We love contributions! Whether it's:

- 🐛 Bug reports
- 💡 Feature ideas
- 🔒 Security reviews
- 📚 Documentation improvements
- 🧪 Performance optimizations

Start here:
- [Open an issue](https://github.com/Muthu324/shiv-cli/issues)
- [Read contributing guide](CONTRIBUTING.md)
- [Explore the code](https://github.com/Muthu324/shiv-cli/tree/main/src)

**Found Shiv useful? Give us a star! ⭐**

---

## 📄 License

Apache License 2.0 — use it, modify it, share it.

See [LICENSE.md](LICENSE.md) for details.

---

<p align="center">
  <strong>Built with 🦀 Rust for the future of AI-assisted engineering.</strong>
</p>

<p align="center">
  <a href="https://github.com/Muthu324/shiv-cli">GitHub</a> •
  <a href="https://github.com/Muthu324/shiv-cli/issues">Issues</a> •
  <a href="SECURITY.md">Security</a>
</p>
