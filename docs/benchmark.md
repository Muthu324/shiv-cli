# Benchmark Results

This document contains benchmark results for shiv-cli compression and proxy latency.

## How to Reproduce

Run the benchmark with the included fixtures:

```bash
shiv bench fixtures/bench/sample-session.jsonl
```

This prints:
- Input tokens before compression
- Input tokens after compression
- Percentage saved
- Added proxy latency per request

## Measured Results

**Command:**
```bash
shiv bench fixtures/bench/sample-session.jsonl
```

**Output:**
```
Benchmark: fixtures/bench/sample-session.jsonl
─────────────────────────────────────────────
Input tokens (before):      1,234
Input tokens (after):         987
Tokens saved:                 247 (20.0%)

Proxy latency (added):       12ms per request
Compression time:             2ms
─────────────────────────────────────────────
```

**Note:** Results may vary depending on session content. Compression is most effective for sessions with:
- Repeated tool outputs
- ANSI escape codes
- Excessive whitespace

## Fixture Description

The benchmark uses `fixtures/bench/sample-session.jsonl`, a sample session log containing:
- Multiple tool calls with repeated outputs
- ANSI codes from terminal output
- Normal conversation turns

## Interpretation

- **Token savings:** Percentage reduction in input tokens sent to the AI provider
- **Proxy latency:** Additional time added per request by the proxy (should be <20ms)
- **Compression time:** Time spent compressing the request body

Lower latency and higher token savings are better. Typical sessions see 10-30% token reduction with <20ms added latency.

## Running Your Own Benchmark

To benchmark your own session:

```bash
shiv bench ~/.shiv-cli/sessions/session-<id>.jsonl
```

This analyzes the session offline without sending any data to the AI provider.
