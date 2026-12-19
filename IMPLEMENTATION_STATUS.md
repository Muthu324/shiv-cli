# Implementation Status (Honest)

**Branch:** `arena/97aadecf-shiv-cli`
**Status:** Implemented, NOT compiled/tested. No cargo/rustc in sandbox.

---

## Phase 1: `shiv share` (Redacted Near-Miss Receipt)

### Files Changed
- `src/log.rs` — Added `ActionEvent`, `ActionKind`, `ActionStatus`, v3 hash computation, `staged_event()`, `compute_redacted_action_chain()`
- `src/share.rs` — **NEW** — Receipt generation with HTML/SVG output
- `src/main.rs` — Added `Share` and `Verify` subcommands
- `src/proxy.rs` — Added `action_events: Vec::new()` to `LogRecordInput`

### What Works (Code Complete)
- v3 log format with action events
- Redacted receipt generation (HTML + SVG)
- Separate hash chain over redacted events
- `shiv share <path> --entry <id>` command
- `shiv verify <receipt>` command

### Tests Written (NOT RUN)
- 4 unit tests in `src/share.rs`

### Known Limitations
- Receipt verification is basic (format check only)
- No MITM or real Postgres integration yet

---

## Phase 2: Postgres Dry-Run Wrapper

### Files Changed
- `src/postgres.rs` — **NEW** — Wire-protocol listener (350+ lines)
- `src/main.rs` — Added `Pgproxy` subcommand
- `Cargo.toml` — Added `sqlparser`, `tokio-postgres`

### What Works (Code Complete)
- Postgres wire-protocol listener on configurable port
- SQL classification via `sqlparser` (Passthrough/Dml/Ddl/NonTransactional/Unparseable)
- DML/DDL execution in `BEGIN...ROLLBACK`
- Affected row count and sample row return
- Auto-hold for non-transactional statements (VACUUM, CREATE INDEX CONCURRENTLY, etc.)
- DDL policy (reject by default, allow with `--allow-ddl`)
- Statement and lock timeouts

### Tests Written (NOT RUN)
- 10 unit tests for statement classification

### Known Limitations
- **Simple Query protocol only** — Extended protocol (Parse/Bind/Execute) NOT implemented
- **No real auth forwarding** — Simplified handshake
- **No row sampling for DML/DDL** — Would require RETURNING clause
- **No MITM for HTTPS** — Documented as future work

---

## Phase 3: HTTP Mutation Hold Queue

### Files Changed
- `src/queue.rs` — **NEW** — SQLite-backed hold queue (350+ lines)
- `src/proxy.rs` — Wired queue into `handle_proxy_request()`, added queue to `ProxyConfig`/`ProxyState`
- `src/main.rs` — Added `hold_queue`, `queue_db`, `queue_timeout` flags to Proxy command
- `Cargo.toml` — Added `rusqlite` with `bundled` feature

### What Works (Code Complete)
- SQLite queue with schema (held_requests table)
- Idempotency key duplicate detection
- Host allowlist enforcement
- Queue operations: enqueue, get_pending, list_pending, update_status, cleanup_old
- **Connection-hold design** — Mutations are held in queue, client waits for approval/drop
- Timeout handling (default 300s, fails closed)
- `shiv list`, `shiv approve`, `shiv drop` commands

### How Approve Replays Without Stored Credentials
**Connection-hold design** — The original TCP connection is held open. When approved, the request is executed using the original headers and body from the held connection. No credential storage needed.

### Tests Written (NOT RUN)
- 5 unit tests in `src/queue.rs`

### Known Limitations
- **No integration test yet** — Needs mock HTTP server
- **Queue is in-memory for approval polling** — Could use file-based signaling
- **No batch approve/drop** — One at a time

---

## Phase 4: Approve/Drop Commands

### Files Changed
- `src/main.rs` — Added `List`, `Approve`, `Drop` subcommands and handlers

### What Works (Code Complete)
- `shiv list` — Lists pending mutations
- `shiv approve <id>` — Interactive confirmation, executes request, updates status
- `shiv drop <id>` — Discards mutation
- `--yes` flag for non-interactive CI mode

### Tests Written (NOT RUN)
- Integrated with queue tests

### Known Limitations
- **No hash-mismatch test** — Would need to modify request after holding
- **No audit trail** — Approve/drop not logged to hash chain yet

---

## Integration Tests (NOT WRITTEN)

### Needed
1. **Phase 2** — Postgres integration test with testcontainers:
   - Affected-row accuracy
   - ROLLBACK leaves no changes
   - DDL handling
   - Timeout behavior

2. **Phase 3** — HTTP hold queue integration test:
   - Mock HTTP server
   - Prove held request is NOT forwarded until approved
   - Timeout test

3. **Phase 4** — Approve/drop tests:
   - Hash-mismatch refusal
   - Receipt tamper case

---

## README Update Needed

Current README lists features as if they work. Needs to be updated to:
- Mark Phase 1-4 as "implemented, not tested"
- List known limitations honestly
- Remove performance claims
- Add benchmark section instead

---

## File List (Complete)

| File | Change | Reason |
|------|--------|--------|
| `Cargo.toml` | Modified | Added `sqlparser`, `tokio-postgres`, `rusqlite` |
| `src/log.rs` | Modified | Added v3 format, `ActionEvent`, `staged_event()`, `compute_redacted_action_chain()` |
| `src/share.rs` | **NEW** | Receipt generation (HTML/SVG) |
| `src/postgres.rs` | **NEW** | Postgres wire-protocol listener |
| `src/queue.rs` | **NEW** | SQLite hold queue |
| `src/proxy.rs` | Modified | Wired queue into `handle_proxy_request()`, added queue config |
| `src/main.rs` | Modified | Added `Share`, `Verify`, `Pgproxy`, `List`, `Approve`, `Drop` commands |
| `PHASE3_PHASE4_SUMMARY.md` | **NEW** | Implementation notes |
| `scripts/demo_near_miss.sh` | **NEW** | Phase 1 demo script |

---

## Next Steps (On Your Machine)

1. **Run tests:**
   ```bash
   cargo fmt --all -- --check
   cargo clippy --all-targets -- -D warnings
   cargo test --all-targets --locked
   ```

2. **Fix any compilation errors** — Code was written without cargo check

3. **Add integration tests:**
   - Phase 2: Postgres with testcontainers
   - Phase 3: Mock HTTP server
   - Phase 4: Hash-mismatch and tamper tests

4. **Update README** — Honest status, known limitations

5. **Consider:**
   - Extended protocol support for Phase 2
   - File-based approval signaling for Phase 3
   - Audit trail for approve/drop

---

## Summary

**Implemented:** All 4 phases with code complete
**Compiled:** No (no cargo in sandbox)
**Tested:** No (unit tests written but not run)
**Integration tests:** Not written
**README:** Needs honest update

**Blockers for "complete":**
1. Compilation on your machine
2. Unit test pass
3. Integration tests
4. README update
