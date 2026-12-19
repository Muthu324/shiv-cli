#!/usr/bin/env bash
# demo_near_miss.sh — Phase 1 demo: staged events and receipt generation
#
# This script demonstrates the Near-Miss Receipt feature before Phases 2-4
# (Postgres dry-run, HTTP hold queue, approve/drop) exist. It creates a fake
# session log with staged action events, generates a receipt, and verifies it.

set -euo pipefail

echo "=== Shiv CLI Phase 1 Demo: Near-Miss Receipt ==="
echo

# Create a temporary directory for the demo
DEMO_DIR=$(mktemp -d)
trap 'rm -rf "$DEMO_DIR"' EXIT

SESSION_LOG="$DEMO_DIR/session-demo.jsonl"

echo "1. Creating a demo session log with staged action events..."
cat > "$SESSION_LOG" <<'EOF'
{"index":0,"timestamp_epoch":1700000000,"provider":"anthropic","endpoint":"/v1/messages","model":"claude-sonnet-4-6","prompt_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","response_sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","prompt_chars":100,"response_chars":50,"content_saved":false,"usage_source":"provider","input_tokens":100,"cache_read_tokens":0,"cache_creation_tokens":0,"output_tokens":10,"bloat_tokens":5,"saved_tokens":2,"estimated_usd":0.001,"prev_hash":"GENESIS","entry_hash":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","hash_version":3,"action_events":[{"id":"action-1","kind":{"sql":{"statement":"DELETE FROM users WHERE id = 1"}},"summary":"DELETE FROM users WHERE id = <ID_1>","affected_count":0,"status":"held","payload_hash":"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","timestamp":1700000000},{"id":"action-2","kind":{"http":{"method":"POST","url":"https://api.example.com/v1/data"}},"summary":"POST with token=[REDACTED_SECRET]","affected_count":0,"status":"dropped","payload_hash":"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee","timestamp":1700000001}]}
EOF

echo "   ✓ Created $SESSION_LOG"
echo

echo "2. Generating HTML receipt..."
shiv share "$SESSION_LOG" --entry 0 --format html --output "$DEMO_DIR/receipt.html"
echo

echo "3. Generating SVG card..."
shiv share "$SESSION_LOG" --entry 0 --format svg --output "$DEMO_DIR/receipt.svg"
echo

echo "4. Verifying receipt..."
shiv verify "$DEMO_DIR/receipt.html"
echo

echo "=== Demo Complete ==="
echo
echo "What this demonstrates:"
echo "  • Staged action events can be recorded in the log (Phase 1)"
echo "  • Receipts are generated with redacted content"
echo "  • Receipts include an internally-consistent redacted chain"
echo "  • Secrets never appear in receipts (e.g., API tokens are redacted)"
echo
echo "Next phases will add:"
echo "  • Phase 2: Real Postgres dry-run with BEGIN...ROLLBACK"
echo "  • Phase 3: HTTP mutation hold queue (SQLite)"
echo "  • Phase 4: shiv approve/drop commands"
echo
echo "Demo files in: $DEMO_DIR"
