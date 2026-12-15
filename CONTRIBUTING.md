# Contributing to Shiv CLI

Thank you for your interest in Shiv CLI. This document describes how to set up the repository, run the checks, and make changes that fit the project's architecture and privacy model.

## Ground rules

- **Local-first, private by default.** Do not send data anywhere. Do not add telemetry, analytics, update checks, or external phone-home. Session logs, transcripts and content are never transmitted.
- **Terminal-only, local-only distribution.** Shiv CLI ships as a local CLI only. No web host, no hosted service, no web app, no desktop app, no binary updater, and no packaged installer builds (`.exe` installer, `.deb`, `.msi`, etc.). Prebuilt binaries are published as GitHub Releases assets (plain `.tar.gz`/`.zip`), installed via a one-line curl/PowerShell installer, and released through the tag-triggered `release.yml` workflow. Do not add auto-updaters, desktop installers, or hosted-service infrastructure.
- **No enterprise/cloud features in this repo.** Enterprise/cloud capabilities (organization-wide policies, centralized audit, SSO/RBAC, rollouts) belong to the future paid cloud plan, not the open-source source tree here. Do not implement or scaffold them in this repository.
- **Metadata-first logging.** Raw prompt/response content is never stored unless the user passes `--log-content` (proxy). Log content is hashed and redacted whenever redaction is enabled.
- **Estimates, not truth.** Token counts are `cl100k_base` approximations. Costs are estimates from a versioned pricing table. Never present recomputed values as provider-exact, invoice data, or audit results.
- **Compression is opt-in.** Do not enable compression by default. Preserve the original input for comparison.
- **No fake results.** Never hardcode benchmark numbers. If a feature is not implemented or verified, say so — never imply it works.
- **`#![forbid(unsafe_code)]`** is set at the crate root and must stay.
- **Snapshots stay opt-in.** The proxy holds tool-use responses for pre-capture only when `--snapshot` is passed; blobs never leave the machine and never include secret-like files or oversize files (see `src/snapshot.rs`).

## Development setup

- Rust 1.85+ (`rustup` toolchain recommended).
- Clone and build:

```bash
git clone https://github.com/Muthu324/shiv-cli.git
cd shiv-cli
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt
```

- Lint/format: `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`.
- Advisory check: `cargo audit` (run in CI from a prebuilt binary — no Rust toolchain required there).

## Layout

```
src/
  main.rs      # CLI entry, argument parsing, logging of render output
  proxy.rs     # axum loopback proxy, bounded streaming, usage extraction, sanitization
  bench.rs     # offline session benchmark (deterministic, no network)
  compress.rs  # context compression pipeline (ANSI/blank-lines/duplicates/JSON trimming)
  tokens.rs    # token estimation + built-in versioned pricing table
  budget.rs    # session spend tracker (soft alerts)
  log.rs       # append-only hash-chained JSONL logger (v1/v2 layouts)
  xray.rs      # transcript discovery + analysis
fixtures/bench/   # sanitized sample inputs for the bench feature
```

## Data flow (proxy)

1. Incoming JSON body → optional `compress_api_payload()` (only with `--compress`).
2. Body is forwarded to the configured upstream provider.
3. Response is parsed for usage (Anthropic/OpenAI shape); retained text is capped.
4. `SpendTracker::record_turn` updates session totals; `SessionLogger::append` writes a metadata-only (or content-enabled) hash-chained entry.
5. The response is forwarded to the coding agent. Inspection and logging failures are reported and never block traffic; upstream failures return `502`.

## Adding or changing behavior

1. Read the architecture and tests before changing semantics.
2. Keep changes small and reviewable; prefer existing crates/dependencies.
3. Add regression tests for every bug fix and for new behavior.
4. If you change the log format, preserve v1 verification (`compute_hash` already branches on `hash_version`).
5. Update the docs and help text in the same PR as a behavior change.
6. Run `cargo test` (plus `clippy`/`fmt`) before opening the PR. Note: the proxy live path requires a provider key and a running upstream — do not record fake end-to-end test results.

## Reporting bugs

- Please include: OS, Rust version, the exact command and flags, what was expected, what happened, and the log/error output (**sanitized** — no secrets or real transcripts).
- Never paste real prompts/responses or credentials in a bug report; use the sanitized fixtures in `fixtures/bench/` as a template.

## Security reporting

See [SECURITY.md](SECURITY.md). Vulnerabilities must be reported privately, not in public issues.
