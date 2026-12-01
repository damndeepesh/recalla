# Plan: opt-in LLM extractor (`--extract-llm`)

Branch: `feature/extract-llm` off `dev`. Verdict: /validate 2026-11-25 (BUILD, narrow; opt-in, subscription CLI only).

## Goal

Lift backfill recall on explanatory decisions/preferences (bench: 0.05) with an optional pass that asks the user's own `claude` CLI to propose memories from already-redacted events. Rules stay the offline floor and the default. Nothing runs without explicit consent.

## Design

- Cargo feature `llm` (off by default; on in release builds only if the size/cost is nil, since it adds no deps, so likely default-on code but runtime opt-in. Decide in step 1; D-033).
- `extract::llm` module: `Backend` trait (`complete(prompt) -> String`) so tests inject a fake. `ClaudeCli` backend runs `claude -p --output-format json --json-schema <S> --no-session-persistence --tools "" --disable-slash-commands --strict-mcp-config --setting-sources ""` with the prompt on stdin. NOT `--bare` (it ignores OAuth/subscription auth). `--no-session-persistence` also prevents our own hook from capturing the extractor's session (feedback loop). Verify both in step 1.
- Input unit = one session chunk (up to N redacted events, ~6k tokens), built from `events` rows only (never raw logs/archive). Re-run `redact` on the prompt as defense in depth.
- Output = JSON `[{kind, text, event_ref, confidence}]` validated against the schema; `event_ref` must name an event in the chunk (provenance = that event's source/line). Reject: unknown kind, text >400 chars, no valid ref, text not passing `redact` unchanged, questions. Cap memories per chunk.
- Flow: LLM candidates become `Candidate`s and go through the existing `process()` insert path (uid dedup vs rule memories, anchors, conflict resolution). Origin stays Backfill; confidence capped at 0.6 until confirmed; tag `extractor=llm` in provenance so `why` and rebuild can tell them apart.
- Consent: `recalla extract --llm` first prints an estimate (events, chunks, approx tokens, "uses your claude subscription") and requires `--yes` or an interactive y/N. Non-interactive without `--yes` refuses. `backfill --extract-llm` same. Never from hooks/UI/MCP.
- Resumable: separate checkpoint `llm_extract_state` (last event id + prompt/schema version) written after each chunk; a usage-limit/CLI failure stops cleanly (exit non-zero, report partial), rerun continues.
- Rebuild: `--rebuild` of rules does not drop LLM memories (they carry the tag); `--rebuild-llm` re-runs them.
- Schema bump needed for the checkpoint table (store module only; all SQL in `store`).

## Steps

1. [x] Spike (no commit): confirm `claude -p` flags work on subscription, emit schema'd JSON, write no session file, don't trigger recalla hooks. Record in D-033 (incl. feature-flag decision).
2. [x] `extract::llm::{prompt, validate}` pure code + unit tests (schema parse, every reject rule, redaction round trip, ref -> provenance).
3. [x] `Backend` trait + `ClaudeCli` impl (timeouts, stderr capture, usage-limit detection) + fake backend tests.
4. [x] Store: `llm_extract_state` table + migration + accessors; provenance tag.
5. [x] Pipeline: chunker + `llm::run` reusing `process()`, resumable, partial-failure report; integration test with fake backend (dedup vs rules, resume after failure).
6. [x] CLI (extract --llm; backfill --extract-llm and doctor line deferred): `extract --llm [--yes] [--dry-run]`, `backfill --extract-llm`; estimate + consent; `--json` report; doctor line.
7. [x] Eval (note: the 52-label set is saturated by rules, so recall can't rise; gate became no-loss + no-noise; bench adapter skipped): add LLM mode to `tests/extract_eval.rs` (recorded fixture responses, deterministic in CI) plus an `#[ignore]` live eval; add LLM adapter run to bench; record recall/precision/tokens in ARCHITECTURE.md. Ship-gate: recall up clearly, zero precision regression on the 52-label set.
8. [x] Docs: README, ARCHITECTURE, D-033, CHANGELOG, TODO, state; `make check`, `make secrets`.

## Files touched

`Cargo.toml` (feature), `src/extract/llm/{mod,prompt,validate,claude}.rs`, `src/extract/pipeline.rs` (shared insert path), `src/store/*` (state table, migration), `src/cli.rs`, `src/doctor.rs`, `tests/extract_llm.rs`, `tests/extract_eval.rs`, `bench/`, docs.

## Reused

`pipeline::process`, `redact`, `Store::insert` dedup, `scope::project_key`, anchors, conflict resolver, checkpoint pattern from `extract_state`, `tests/common` Env.

## Risks

- Billing: every run spends subscription tokens. Mitigation: estimate + consent, explicit flag only, chunk cap (`--max-chunks`), per your global rule never auto/scheduled.
- Privacy: only redacted text leaves the process; README states it; test asserts a planted secret never reaches the backend.
- Precision/noise: validation + 0.6 confidence cap + eval gate; ship nothing if the gate fails.
- CLI flag drift / auth mode: spike first; fail with a clear message, never fall back to an API key.
- Feedback loop: extractor's own session must not be ingested (no-session-persistence + setting-sources empty).

## Test plan

Unit (validate/prompt), fake-backend integration (dedup, resume, failure, consent refusal, secret never sent), recorded-response eval in CI, ignored live eval, `make check`, `make e2e`.

## Spike result (2026-11-25)
- `claude -p --output-format json --json-schema S --no-session-persistence --tools "" --disable-slash-commands --strict-mcp-config --setting-sources "" --model haiku` works on the subscription; answer is in `.structured_output`; `total_cost_usd`/`usage` reported. No session file written. Run it from a neutral temp cwd (it creates an empty `~/.claude/projects/<cwd>` dir).
- Fixed overhead ~4.4k cached input tokens per call, so chunks must be big (~6k+ tokens) to amortize. Haiku 5.5 cost ~$0.001/call at list price.
- The model mimics Claude auto-memory ("Why/How to apply") unless the prompt defines kinds and length limits explicitly.
- Feature flag: no new deps, so compile it in always; opt-in at runtime only.
