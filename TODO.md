# TODO

## MVP

- [x] Core model + store: `Memory`/`Provenance`/`Anchor` types, SQLite schema + migrations, FTS5, dedup, supersede/archive
- [x] Redaction: rules + entropy, secret fixture corpus
- [x] Claude Code harness: locate + parse JSONL into `Event`s (incl. tool calls)
- [x] Ingest pipeline: resumable checkpoints, zstd archive, `recalla backfill` + report
- [x] Rule-based extractor: typed memories with confidence + provenance, labeled eval set
- [x] Pack + ledger: project detection, ranking, token budget, `recalla pack`, `recalla stats`
- [x] MCP server: `recall`, `remember`, `review`, `why` (≤1k tokens)
- [x] Hooks: idempotent install/uninstall for Claude Code (Codex via MCP registration; native Codex capture lands with the Codex harness)
- [x] Anchors: tree-sitter symbols (Rust, TS/JS, Python, Go) + `needs_reverify` + `confirm`
- [x] Markdown mirror + `recalla rebuild`
- [x] Codex harness
- [x] Perf pass: 300 MB backfill <5 min, hook p95 <100 ms

## v0.2.0

- [x] `recalla ui`: local dashboard with connector status (branch feature/ui)
- [x] PR for feature/ui, then release v0.2.0

## v0.4.0 (plan: .agent/plans/v0.4.0.md)

- [x] 1 fix/capture-and-e2e: tail catch-up at SessionStart, e2e template fix, `make live`
- [x] 2 feature/doctor
- [x] 3 feature/extract-imperative
- [x] 4 feature/pack-explain
- [x] 5 feature/supersede-contradiction
- [x] 6 feature/promote-global
- [x] extract-llm (plan .agent/plans/extract-llm.md): steps 1-8; merged into dev (local). Deferred: `backfill --extract-llm`, doctor line for claude CLI, `--rebuild-llm`, LLM chunker groups by event-id order (interleaved live sessions make tiny skipped chunks), timeout leaves reader threads if claude has grandchildren
- [x] 7 feature/triage-ui
- [x] 8 feature/pretooluse-recall (opt-in; per-file bench pending)
- [x] 9 feature/ttl-decay
- [x] fix/windows-full: USERPROFILE, `cmd /C start`, `.exe` hook matching, `cargo test` on Windows CI; grouped `backfill --pick`/`--list`
- [x] fix/windows-anchors: anchors integration tests run on Windows (test helper joined an absolute cwd onto the Claude root)
- [x] chore/release-0.3.1: version, changelog; dev -> main, tag v0.3.1, cargo publish
- [x] feature/windows-release: Windows zip in the release workflow (next release)
- [x] fix/windows-exe-path: hook/MCP exe path without the verbatim prefix (reported by a Windows user on 0.3.1)
- [x] feature/harness-opencode: opencode backfill via read-only SQLite export (D-032); verified on a real database
- [x] feature/pack-gate: quality gate, rationale join, documented-command filter, extractor v4 (D-035)
- [x] feature/diagnose: detectors, CLI, opt-in memory feed, session-page panel (D-036; plan .agent/plans/diagnose.md)
- [x] feature/question-decisions: AskUserQuestion answers as decisions (D-038)
- [ ] harnesses next: Copilot CLI, Gemini CLI / agy, Cursor transcripts (plan: .agent/plans/harnesses.md)
- [x] chore/release-0.3.2: version, changelog, web version (not published; owner go needed)

## Quality (2026-12)

- [x] fix/fts-stemming: porter stemming for memory search (D-043)
- [x] feature/anchor-churn: line signatures flag rewritten files (D-044)
- [x] session-start latency regression: 24.9 ms to 17.4 ms p95 (bisected; guard, one_line, path memo)
- [ ] hybrid retrieval with optional local embeddings
- [x] provider-agnostic LLM extractor (OpenAI-compatible local endpoint, D-045)
- [x] Windows CI: main-thread stack overflow (D-046)
- [ ] v0.4.0 release (owner go)
