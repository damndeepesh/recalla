# Plan: git-based team sync (serverless)

## Goal

Share chosen memories between teammates through a plain git repo they already have. No server, no hosted tier, no network in the default path (`sync` is an explicit command that shells out to `git`).

## Problems with just syncing the mirror

- Project keys are absolute paths (`/Users/me/work/app`), so they mean nothing on a teammate's machine.
- Mirror files carry `source_path`, session ids and message uuids from private transcripts.
- Mirror holds personal preferences and unreviewed extracted noise. Sharing all of it would leak and pollute.
- Teammates must not overwrite each other's `seen_count`/`updated_at`.

## Design

- Opt-in per memory: `recalla share <id>` / `recalla unshare <id>` (only decision, convention, gotcha, architecture kinds; never preferences). New column `shared_at` (schema v10).
- Portable project id: normalized git remote URL (`github.com/org/app`), resolved from the project dir. Import maps it to a local project dir whose remote matches (known projects in DB). No match: stored but dormant.
- Team file format: reuse mirror format, with `source_path`/`message_uuid`/`session_id` stripped, `origin: team`, project = portable id, plus `author` (git user.name) for audit. One file per memory (`<uid>.md`), so merges almost never conflict. uid is content-derived, so the same fact from two people is the same file.
- `recalla sync [--repo DIR] [--dry-run]`: `git pull --rebase`, import new/changed files (re-redact, validate like `rebuild`), export shared memories, commit, `git push`. Conflicts: refuse and print the files; never auto-resolve.
- Imported memories keep a `team` provenance entry, so `recalla why` shows author + date, not a transcript.
- Redaction gate: every outgoing and incoming file goes through `redact`; incoming files must round-trip stable (same check as `rebuild`).

## Steps

- [x] 1 Schema v10 `shared_at`, `Store::set_shared`, `share`/`unshare` commands + tests
- [x] 2 Portable project id (git remote) + import mapping + tests
- [ ] 3 Team file export (strip, author, `origin: team`) + validate/import (reuse `mirror::rebuild` parse)
- [ ] 4 `sync` via git (injected runner like `init_cmd`; tests with local bare repo)
- [ ] 5 `why` shows team provenance; doctor line; UI badge
- [ ] 6 Docs: D-040, ARCHITECTURE, README, CHANGELOG, AGENTS.md; `make check`, `make e2e`

## Risks

- Secrets: mitigated by opt-in + redact on both sides, but a human still shares a bad memory. `unshare` retracts in git history only going forward (history keeps it).
- Poisoning: a teammate's memory enters your agent's context. Imported memories are marked `team`, shown in packs with author, and `recalla review` can archive them.
- Schema change touches triggers for mirror_dirty.

## Open decision

Whether shared memories enter packs automatically or only after local `confirm`. Recommend: automatically, labelled, archivable.
