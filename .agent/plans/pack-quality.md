# Plan: feature/pack-quality

## Goal

A pack a dev would actually keep: decisions that carry their reason, conventions and gotchas tied to code, no conversational fragments, no commands the repo already documents. Deterministic, no LLM, no network (default path). Branch from `dev`.

## Evidence (live `recalla pack` on this repo, 2026-12-03)

- Decisions are fragments: "switched to sonnet now continue", "Redaction needs `/model` switched to Opus first".
- Assistant narration stored as decisions: "I'm going with a separate branch...", "In that case I switch to the fallback...".
- Pasted/command-injected text became a Preference: "This is the one with existing momentum, so don't start from zero." (it came from `/resume` args).
- Procedures are bare commands (`make check (38×)`) already documented in AGENTS.md.
- Decisions have no rationale; the `because` half is dropped.

## Steps

- [x] 1 Eval first: add the noise lines above as synthetic negatives (and 6 good positives with rationale) to `tests/extract_eval.rs` fixtures; record the baseline precision. Must not lower 52/0/0 or imperative 7/0/0.
- [x] 2 Quality gate in `extract` (new `extract/quality.rs`): reject candidates with too few content words, a bare deictic subject ("this/that/it" with no noun), workflow chatter ("continue", "now", "switched to sonnet"), and slash-command / skill-argument text. ADR entries bypass the gate.
- [x] 3 Assistant decisions: keep only when they carry a reason (`because`/`since`/`so that`/`instead of`) or an anchor; otherwise drop. User-stated decisions keep the current bar.
- [x] 4 Rationale: attach the clause or next sentence in the same event that begins with because/since/so/otherwise to the decision text (deterministic, length-capped).
- [x] 5 Pack ranking: boost ADR-sourced and anchored memories, demote anchorless decisions under N words; cap procedures at 3 and require `seen_count >= 3`; `--explain` shows the new factors.
- [x] 6 Skip procedures already documented in the project's AGENTS.md/CLAUDE.md/Makefile at pack time (read in `anchor`/`paths`, not `pack`; failure means keep the procedure).
- [x] 7 `extract --rebuild` applies the gate to existing memories: failing ones are archived with a reason (never hard-deleted); `--dry-run` lists what would change. Run on this repo's own DB and compare the pack before and after.
- [x] 8 Docs: ARCHITECTURE (pack + extract sections), DESIGN_DECISIONS D-033 (quality gate), CHANGELOG, TODO.

## Files touched

`src/extract/quality.rs` (new), `src/extract/rules/decision.rs`, `src/extract/rules/preference.rs`, `src/extract/pipeline.rs`, `src/pack.rs`, `src/cli.rs` (rebuild dry-run flag if missing), `tests/extract_eval.rs`, `tests/fixtures/` (synthetic only), docs.

## Reused

`extract::text` (`sentences`, `is_question`, `strip_code`), `anchors_in`, existing `extract --rebuild`, `pack --explain`, supersede/archive in `ops`.

## Risks

- Over-filtering real decisions: guarded by the eval positives and a `--dry-run` review before any archive.
- Reading AGENTS.md at pack time must stay under the 50 ms pack budget and never fail the hook.
- Archiving existing memories is irreversible for the pack but not for data (archive, not delete); needs the dry-run default.
- No new dependencies.

## Test plan

Unit tests for each gate rule; eval table (precision up, recall unchanged); pack golden test built from a synthetic fixture mirroring the dogfood noise; property test on pack budget still green; `make check`; `make e2e`; manual before/after pack on this repo.

## Outcome (2026-12-03)
Step 5 reduced to the procedure cap (3): ADR/anchor boosts not needed once fragments are gated. Step 7 needed no new flag: bumping EXTRACTOR_VERSION to 4 re-runs history and archives backfill-only memories. Scratch copy of the real DB: pack 340 -> 202 tokens, 6 noise lines gone, 1 buried gotcha surfaced.
