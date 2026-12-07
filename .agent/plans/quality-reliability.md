# Plan: quality + reliability cycle (after 0.4.0)

## Goal

Make the pack worth keeping and the tool trustworthy to upgrade. Deterministic, no network or LLM in the default path. Branches off `dev`, one per group, in the order below.

## Already shipped (don't redo)

- "because" join (`decision::spoken`), assistant-decision gate, documented-command filter: D-035.
- seen_count replay fix: D-037.
- msg_id usage dedupe within a session: schema v12 (`store/ingest.rs`).
- Migration tests exist in `store/schema.rs` (generic); doctor already fails on a newer or older schema.

## Group A: `fix/e2e-hermetic` (small, first)

- [x] A1 (e2e was already 113/113; the 8 failures were stale. HOME/XDG now isolated) Find the e2e calls that omit `--opencode-root`/`--codex-root`, or that read `$HOME`, and so hit the real OpenCode DB (`scripts/e2e.sh`). Add an e2e-wide isolated `HOME` + `XDG_*` and explicit roots. Acceptance: `make e2e` is 113/113 with a real OpenCode DB present.
- [ ] A2 Add a guard at the top of e2e that fails if any path outside `$W` is opened (a read of the real DB shows up as a failure, not a silent pass).

## Group B: `feature/doctor-trust`

- [x] B1 (already covered: a newer DB fails `database`; replaced by the hook-binary check below) `doctor` binary check: compare the running binary's schema version with the data DB's `user_version`, and warn when the DB is newer than the binary. Today it only fails on a mismatch at DB open. Hint: `cargo install --path .`.
- [x] B2 (new `hook binary` check: runs each hook exe `--version`, warns when stale or missing) Also warn when the binary on PATH differs in version from the one hooks call (hooks_cfg stores an absolute path). The case to catch is the stale 0.3.0 install.
- [x] B3 (no schema bump: `team-sync.txt` in the data dir, written by `sync`, shown by `doctor`) Team last-sync: store `last_sync_at` + repo path in a small `meta` row at `sync` time (`team.rs`, `store`), show it in `check_team`. Never a failure, a warn at most when stale.
- [x] B4 Tests in `tests/doctor.rs`: stale-binary, newer-schema, team with and without a sync row.

## Group C: `fix/usage-dedupe-cross-batch`

- [ ] C1 Failing test first: the same `(session, msg_id)` arriving in two separate ingests must not double-count tokens. See `store/ingest.rs:304-333`, which currently dedupes within a batch.
- [ ] C2 Fix at the store layer (SQL stays in `store`): the upsert already keys on `msg_id`; verify the cross-batch path and fix it if the check is by-batch. Codex/OpenCode have no `msg_id` (None), so decide whether to derive a stable one (hash of session + seq) or document the limit. Record it in D-042 if it changes behavior.
- [ ] C3 Migration test per schema bump: golden DBs at v10, v11, v12, built from the schema scripts plus a few rows. Assert the upgrade preserves memories and provenance, and that the forced re-read doesn't duplicate events. File: `tests/migrate.rs`.

## Group D: `feature/pack-quality-2` (the biggest lever, Opus for design)

Evidence first. Run `recalla pack` on this repo's real DB and the realistic_corpus. Record the current pack and tokens as the baseline.

- [ ] D1 Spike-verdict capture: today the verdict lives in docs or a tool-call `Write` (e.g. extract-llm verdict), not in a user or assistant sentence. Extend extraction to read verdict-shaped lines ("Verdict:", "Decision:", "Rejected:") from `DESIGN_DECISIONS.md` and `.agent/plans/*.md` writes into `architecture`/`decision` memories with an anchor to the file. ADR records already bypass the gate, so extend that path and don't invent a new one.
- [ ] D2 Rationale for user decisions where the reason sits in the previous or next turn (not just the next sentence of the same event). Cap at 200 chars. Eval-gated: must not lower the existing precision.
- [ ] D3 Procedures: show a procedure only if it is not in AGENTS.md or the Makefile AND it has `seen_count >= 3` AND it was last run successfully. This needs the success signal from the tool result. Check what `diagnose` already computes before adding anything.
- [ ] D4 Regression eval for pack relevance: extend `tests/extract_eval.rs` with pack-level cases (query to expected memory ids in the top N), and bench per-file probes (`bench/`, needs REPOS) so `--file-recall` default-on can be decided with numbers. Fixtures synthetic only.
- [ ] D5 `extract --rebuild --dry-run` against the real DB: show the before/after pack. Needs the owner's eyes before any default change.

## Files touched

`scripts/e2e.sh`, `src/doctor.rs`, `src/team.rs`, `src/sync_cmd.rs`, `src/store/{ingest,schema,mod}.rs`, `src/extract/{pipeline,quality}.rs`, `src/extract/rules/decision.rs`, `src/pack.rs`, `tests/{doctor,migrate,extract_eval,pack}.rs`, `bench/`, docs (D-042+, CHANGELOG, ARCHITECTURE).

## Risks

- Schema change for `meta`/last-sync means a v13 bump and forces a re-read. Prefer reusing an existing meta table if there is one.
- Reading plan and ADR files for verdicts can pull in noise. The eval must have negatives (plan checkboxes, TODO lines).
- Codex/OpenCode have no stable message id, so exact dedupe may be impossible. Decide and document.
- Bench numbers are lexical-probe numbers. Don't oversell them.

## Test plan

Each group: failing test first, targeted tests while iterating, `make check` once per step, `make e2e` at the end of A, B, C. D adds the extract_eval table (no regression in precision/recall) and a before/after pack on the real DB. One review pass per branch, with Opus for D.

## Order and models

A, then B, then C (Sonnet, small and mechanical). D is Opus for design and Sonnet for the build. No push to main and no release without the owner's go.
