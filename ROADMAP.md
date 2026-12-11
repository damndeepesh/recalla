# Roadmap

## Done

- **v0.1 MVP:** backfill with message-level provenance, symbol anchors and soft staleness, `pack --budget` and the ledger, a 4-tool MCP server and hooks, secret redaction, a markdown mirror and a raw archive.
- **v0.2–v0.3:** `recalla ui` dashboard, contradiction handling (supersede or review), `promote`, decay, `forget`, OpenCode harness, Windows builds, opt-in `extract --llm`, membench.
- **Unreleased (v0.4):** team sync over git, agent trace, `diagnose`, memory integrity guard, the pack quality gate, stemmed search, and staleness for whole-file anchors.

## Next: memory quality

- Hybrid retrieval: optional local embeddings fused with FTS5 (RRF), behind a cargo feature.
- Extraction that works without the agent: a provider-agnostic LLM extractor (the `claude` CLI or any OpenAI-compatible local endpoint) and session-end consolidation.
- Fact lifecycle: valid-from/valid-to, `as-of` recall, and more relation kinds than `supersedes`.
- Ranking weights fitted on a tune split of membench (it has no tune probes today).

## Then: reach and trust

- Live capture for Codex and OpenCode; Cursor, Gemini CLI and Copilot CLI harnesses; `export --agents-md` for agents without hooks.
- Fuzzing for the HTTP and JSON-RPC parsers, an opt-in or encrypted raw archive, and closing redaction issues #4–#8.
- Publish membench as a standalone harness, plus latency numbers.

## Exploring (gated on demand)

- A general agent memory API (`recalla serve`, per-subject memory) and voice-agent adapters (Pipecat, LiveKit). It runs only after hybrid retrieval ships, and only if interviews show demand.
- Desktop app (Tauri). Hosted team tier: parked (see `docs/founder/team-recalla-2026-12-03.md`).
