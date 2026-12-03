# Plan: feature/diagnose (the AgentTrace pivot)

## Goal

`recalla diagnose`: find repeated failures, retry loops and edit churn in past agent sessions (Claude, Codex, opencode), report them, and feed recurring ones into memory as gotchas so `recall` warns the next session. Source: /validate verdict 2026-12-02 (PIVOT: no viewer, no cost dashboard, no replay, no hosted service, no new MCP tool).

## Detectors (deterministic, over already-parsed events; no LLM, no network)

1. Repeated failure: same tool + normalized command/arguments with an error result >= 3 times in a session.
2. Same-error retry: consecutive tool errors with the same normalized first error line.
3. Edit churn: the same file edited >= 4 times with interleaved failing commands (edit -> test fails -> edit ...).
4. Wasted stretch: >= 5 consecutive failed tool calls.
   Each finding: kind, session, count, first/last event line (provenance), a redacted sample, severity.

## Steps

- [x] 1 `src/diagnose/` pure detectors over `EventRow` slices (call/result pairing by tool_id), unit tests on synthetic events incl. negatives (a failing test fixed on retry 1 is not a loop).
- [x] 2 Store read: events for a session / project / since (SQL stays in `store`), no schema change.
- [x] 3 CLI `recalla diagnose [--session ID] [--project P] [--since D] [--json]`, MD report by default; tests/diagnose.rs on synthetic Claude + Codex fixtures.
- [x] 4 Memory feed: a pattern seen in >= 2 sessions becomes a low-confidence project-scoped Gotcha ("`cargo test x` failed 5 times, last error: ...") through the normal pipeline (redacted, provenance to the events, quality gate, dedupe). `diagnose --no-remember` to skip. Never auto-global.
- [x] 5 UI: findings panel + API route (read-only, sanitized like the rest); designer agent only if it grows beyond one list.
- [x] 6 Docs: ARCHITECTURE, DESIGN_DECISIONS D-036, CHANGELOG, README one-liner; `make check`, e2e.
- Later (not now): token/cost per session if parsers expose usage, report export. Never: replay, generic viewer.

## Files touched

`src/diagnose/{mod,detect}.rs` (new), `src/store/` (read query), `src/cli.rs`, `src/ops.rs`, `src/ui/` (step 5), `tests/diagnose.rs`, `tests/fixtures/diagnose/` (synthetic), docs.

## Reused

`harness` parsers and events table, `extract::pipeline::store_candidate`, `extract::quality`, `ui::security::sanitize`, `pack::one_line`.

## Risks

- Noisy loop heuristics: ship thresholds as constants with negative fixtures; the memory feed needs 2+ sessions; report shows evidence lines.
- Scope creep into a viewer: hard-stop list above.
- Gotcha spam in the pack: capped by the quality gate, section cap and low confidence (decays).
- Perf: single pass per session, indexed by session_id; no full-table scans.
- No new dependencies.

## Test plan

Unit per detector (positive, near-miss, boundary); integration on synthetic Claude/Codex sessions; memory-feed idempotence (second run adds nothing); `make check`; scratch copy of the real DB to see what it finds in real history.

## Outcome (2026-12-03)
Shipped. Deviations: `--remember` is opt-in (was default-on) and stores only the command (security review: tool output is untrusted); same-error retries never feed memory. Real-history run (scratch copy of the dev DB): 4 findings in 3 sessions, 0.6 s over 10k events, all genuine (5x `git push origin main`, retries of a missing path, a blocked-domain error, CLAUDE.md churn).
