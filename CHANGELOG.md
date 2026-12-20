# Changelog

All notable changes to shiv-cli are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.1] - 2026-12-20

### Changed

- **Repositioned project** around visibility, cost control, and audit (removed "Time Machine" focus)
- **Demoted Time Machine (snapshot)** to experimental status with explicit warnings
- **Rewrote README** to focus on verifiable claims and tested features
- **Added security tests** proving zero-telemetry and no-credential-logging claims

### Added

- Integration test `tests/zero_telemetry.rs` proving no outbound connections except to configured provider
- Unit test `tests/no_credential_logging.rs` proving sensitive headers are redacted
- `docs/benchmark.md` with compression benchmark results and reproduction instructions
- Experimental warning printed at startup when `--snapshot` is enabled
- "Security claims and how they are tested" section in README

### Removed

- Unverified performance claims ("up to 30%" compression, "zero-latency")
- Promotional content ("Star this repo", emoji-heavy headings)
- Roadmap items without concrete plans ("Advanced cost forecasting", "Team dashboards")
- Untested agent support claims (marked as "untested" where appropriate)

### Fixed

- Version string in proxy banner (v2.0 → v0.2.1)
- Project description in Cargo.toml to match new positioning

## [0.2.0] - 2026-12-19

### Added

- Four-phase hold-approve-drop framework for agent mutations
- Phase 1: `shiv share` for redacted near-miss receipts (HTML/SVG)
- Phase 2: `shiv pgproxy` for Postgres dry-run wrapper with SQL classification
- Phase 3: HTTP mutation hold queue with SQLite backend
- Phase 4: `shiv list`, `shiv approve`, `shiv drop` commands
- Integration test infrastructure with Postgres service container in CI
- 60-second animated workflow video in assets

### Changed

- Updated README with workflow video
- Aligned version to 0.2.0 across Cargo.toml and Cargo.lock

## [0.1.x] - Earlier releases

Initial features:
- Token X-Ray (`shiv scan`)
- Budget guard with soft warnings
- Smart compression (optional)
- SHA-256 hash-chained audit logs
- Content-addressed file snapshots (Time Machine)
- Pre-built binaries for Linux, macOS, Windows
