# Changelog

Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) · Versioning: [SemVer](https://semver.org/).

## [Unreleased]

## [0.4.0] - 2026-12-12

### Added (staleness)
- Memories tied to a whole file (no symbol) are flagged `needs_reverify` once most of the file has been rewritten, not only when it is deleted. Works for any language. Schema v14; older anchors start being watched on their next check (D-044).

### Fixed (Windows)
- Team sync on Windows: git's CRLF conversion broke team files. `sync` now writes `recalla/.gitattributes` (`* -text`) and import accepts files that were already converted (D-047).
- Debug builds of the CLI overflowed the 1 MB main-thread stack on Windows (the session-start hook and `backfill --pick` crashed). The CLI now runs on a thread with an 8 MB stack on every platform (D-046).

### Fixed (performance)
- Session-start and MCP recall p95 at 100k memories: 24.9 ms to 17.4 ms. The injection guard now runs only on memories that fit the budget, line rendering is one pass, and staleness checks resolve each file once.

### Changed (search)
- Memory search stems words, so `cached` finds `caching` and `retry` finds `retries`. Schema v13 reindexes existing memories on first open (D-043).

### Added
- `recalla extract --llm --endpoint URL --model NAME`: run the LLM pass on a model server on this machine (Ollama, llama.cpp, LM Studio, vLLM; OpenAI chat API). Loopback addresses only, plain HTTP, no key, no new dependency (D-045).
- `recalla extract --llm [--yes] [--dry-run] [--max-chunks N] [--json]`: opt-in second extraction pass through your own `claude` CLI (subscription, no API key). Shows an estimate and asks first; resumable after a usage limit; adds self-contained memories at confidence <= 0.6 tagged `extractor=llm` (shown by `why`). Never demotes existing memories (D-033).

### Added (memory integrity, D-042)
- Write-path guard: MCP `remember` refuses text that tries to steer the agent (instruction override, fake system markers, hide-from-user, exfiltration, `curl | sh`); the pack never injects override text from any origin.
- Agent-written memories are stored at confidence 0.7 and labelled `(agent)` in the pack until you `confirm` them; unconfirmed memories untouched for 60 days show `(Nd old)`.
- `membench poison`: write-path safety benchmark (14 steering texts, 8 honest look-alikes).

### Changed
- MCP `remember` no longer stores at confirmed confidence, so agent memories fade like any unconfirmed one.

### Added (team sync)
- `recalla share <id>` / `recalla unshare <id>`: opt one decision, convention, gotcha or architecture memory into team sharing (never preferences).
- `recalla sync --repo DIR [--dry-run] [--allow ID]`: exchange shared memories through a plain git repo (pull --rebase, import, retract own, export, commit, push). Projects match by normalized git remote; unmatched or unapproved ones stay dormant (approve with `--allow`; projects you share from are approved). Teammate files are validated (portable id, slug match, symlink-safe writes) and redacted both ways (D-040).
- Team memories enter packs labelled `(team: author)`; `why` shows author and date, `doctor` reports team state, and the dashboard badges team memories.

### Added (agent trace)
- `recalla trace <session> [--json] [--otlp FILE]`: per-agent tree for a session (main + sub-agents) with tool calls, errors, tokens, injected memories and diagnose findings. Text, JSON (`schema: 1`) or an OTLP JSON file; no network, no new dependency. The dashboard session page gets an Agents panel (D-041).
- Schema v12 (on v11): events also store the provider message id so token usage counts once per message across ingest batches.
- Injection `via` now distinguishes `session-start` and `file-recall` (older `hook` rows still display).
- Schema v11: events store `agent_id`, model and token usage (Claude Code, Codex and opencode; `agent_id` is Claude Code only). Memory injections are linked to their session.

### Changed (agent trace)
- The first backfill after upgrading re-reads Claude transcripts (schema v11/v12 reset source identities and v12 clears Claude token counts to re-attach them once) to fill the new columns; no memories are duplicated.

### Added (diagnose)
- `recalla diagnose`: finds repeated failures, same-error retries, edit churn and failed stretches in past Claude, Codex and opencode sessions (current project, last 30 days by default; `--all`, `--all-time`, `--session`, `--json`). The session page in `recalla ui` lists a session's findings. `--remember` (opt-in) stores a gotcha with the failing command, never its output, for commands that failed repeatedly in 2+ sessions (D-036).

### Added (questions)
- Your answers to Claude Code question prompts become decisions ("What should 0.3.1 contain → Everything on dev", with the chosen option's description as the reason). The next `extract` re-reads history (extractor v5) (D-038).

### Changed
- Quality gate on rule-extracted decisions and preferences: fragments, workflow chatter, unresolvable references ("option 1"), pasted skill arguments and unexplained assistant narration no longer become memories; a decision keeps a directly following "Because..." sentence (D-035). The next `extract` re-runs history (extractor v4) and archives what no longer passes.
- Packs skip procedures already documented in the project's AGENTS.md/CLAUDE.md and show at most 3 commands.

### Fixed
- A rebuild or extractor upgrade no longer inflates `seen_count` or refreshes `updated_at` (replayed history is not a new sighting, D-037).
- Text inside `<pasted_content>` is no longer mined for memories.

## [0.3.2] - 2026-11-25

- opencode support: `recalla backfill --harness opencode` (or `--harness all`, the default) imports opencode history. The SQLite database is read-only and exported to private JSONL under `<data>/import/opencode/` (D-032). Backfill and MCP only; no capture hook yet.

- Fix (Windows): `hooks install` and the MCP registration recorded the binary as `\\?\C:\…` (Windows `canonicalize`), so the MCP server and the SessionStart hook failed to start. The path is now plain `C:/…` (no verbatim prefix, forward slashes, which bash and Windows both accept). Re-run `recalla hooks install` and re-add the MCP server to repair an existing install.

- Release workflow also builds a Windows x86_64 binary (`recalla-vX.Y.Z-x86_64-pc-windows-msvc.zip`, with checksum and provenance). Takes effect at the next release tag.

## [0.3.1] - 2026-11-24

### Added
- `recalla hooks install --file-recall`: opt-in `PreToolUse` hook that, before Read/Edit/Write, injects the memories anchored to that file (<= 300 tokens, once per memory per session, never blocks). p95 1.4 ms on 100k memories (D-030).
- Unconfirmed, low-confidence memories fade in pack ranking after 30 days (down to half weight); `confirm` resets it and `pack --explain` shows the `decay` factor. Nothing is archived or deleted (D-029).
- Dashboard **Review** queue: memories that need re-verification (stale anchors, contradictions) with keep, forget, edit and promote actions, plus `POST /api/memories/{uid}/edit` (redacted new text supersedes the old) and `relations` on the memory detail API.
- `recalla promote <id> [--global | --project KEY]` (and `POST /api/memories/{uid}/promote`): move a memory to every project or pin it to one. The original is superseded, not deleted.
- Contradicting preferences/decisions are resolved at extraction: a newer, at-least-as-confident rule supersedes an unconfirmed older one, otherwise the pair is flagged for re-verification; `why` shows the link. A confirmed rule is never demoted automatically (D-028).
- `recalla pack --explain`: per-candidate score parts and why each was included or dropped.
- `recalla doctor`: checks hooks, MCP registration, database and last capture/injection.

### Changed
- `backfill --pick` and `--list` group sessions by project: each project shows its session count, size and last activity, with `~` for your home. Pick projects first, then import all their sessions or choose individual ones.

### Fixed
- Windows: the home directory falls back to `%USERPROFILE%` (Claude and Codex roots, data dir, doctor, dashboard), the dashboard opens with `cmd /C start`, and hook commands for `recalla.exe` are recognised by `hooks install/uninstall` and `doctor`. CI now runs the whole Rust test suite on Windows (anchors, mirror, UI API included), not just a build. Only permission/symlink tests and the bash e2e script stay Unix-only.
- `cargo install recalla` failed on Windows: the dashboard login page used Unix-only file permissions unconditionally. Now gated like the rest of the crate; CI builds on Windows.

### Added
- `recalla forget <id>`: archive a wrong memory from the CLI (undo with `recalla confirm`). Closes #27.

### Added
- `bench/` (`membench`): a neutral benchmark for coding-agent memory tools. Ground truth is mined from the git history of six public repositories (18 suites, 240 probes), scored on right-fact recall at a token budget, noise, staleness against code changes, provenance, extraction and token savings, with a generic MCP adapter for any memory server, a written report (totals, tune vs holdout, where each tool loses) and raw per-probe JSON. `make bench`, `make bench-check`. `membench real` runs the same benchmark on your own repository's history, locally. See `bench/README.md` and `bench/SCORING.md`.

### Changed
- Extractor precision: a decision needs at least 5 words and an object ("Decided upfront, not bolted on later." is dropped) (closes #15); test-run procedures collapse to the base command, so `cargo test --test x name` and `go test ./pkg/...` become `cargo test` / `go test` (closes #16); a gotcha's explanation must share a word with the failing command or output (closes #17).
- `recalla pack --query` (and the MCP `recall` query) now lifts memories sharing any word with the query, BM25-ranked, instead of requiring every word, so a task description actually finds related memories. `recalla search` still requires all words.
- Gotcha extraction accepts a plain "because" when the sentence states a fact about the code and is about the failing command or output ("The history rewrite was blocked because force-pushing needs explicit approval"). Sentences about the assistant's own step ("I'll retry because...", "Let me...", "We need...") are still ignored. On the benchmark's session-backfill tier extraction recall went from 0.05 to 0.08 and usefulness from 0.04 to 0.08; extractor precision stays 1.00.
- `recalla pack --query` now focuses the pack on the task: memories anchored to a file the query names rank first, weak matches (under a quarter of the best score) and near-duplicates are dropped, and preferences are always kept. A query that matches nothing leaves the pack unchanged. On the benchmark's holdout probes this cut the pack from 869 to 518 tokens while recall went from 0.91 to 0.95.

## [0.3.0] - 2026-11-23

### Added
- Extractor: bare imperatives with a scope or limit word ("Use terraform plan before any apply", "Keep the binary under 5 MB") are now preferences, and "Switched X to Y" (up to 6 words between) is a decision. Closes #13, #14. Eval on the synthetic corpus: recall 0.92 to 1.00, precision unchanged at 1.00.
- `recalla backfill --dir PATH`, `--session ID|FILE` (both repeatable), `--list` and `--pick`: import one project or a few sessions instead of the whole history. `--pick` asks for Claude Code or Codex, lists that tool's sessions, and imports the numbers you choose. A selector that matches nothing is an error and writes nothing.

### Changed
- `recalla ui`: redesigned dashboard (new visual system with self-hosted Bricolage Grotesque and Geist, bento Home with activity and token charts, memory browser, sessions, context packs, setup). Memory text renders `code` spans.

### Fixed
- Landing page: the "Watch a memory go stale" steps no longer split inline code and emphasis into separate columns.
- `recalla ui`: a stray "null" on Home, charts whose legends did not match what was drawn, and Home rows that left empty columns.

## [0.2.1] - 2026-11-23

### Changed
- Landing page redesigned: new layout, self-hosted fonts (Instrument Sans, JetBrains Mono; no third-party requests), refreshed dark theme and social preview image. The page guard now also checks fonts and multi-line third-party tags.

### Fixed
- `recalla ui`: the browser showed "Unauthorized" right after login. The session cookie was `SameSite=Strict`, which browsers withhold when the navigation started from the local `file://` redirect page. It is now `SameSite=Lax` (still `HttpOnly`, per-port, 12 h idle); mutating requests keep their `Host`, `Origin` and CSRF checks. Guarded by a real-browser check, `scripts/ui-browser-check.sh` (D-024)

## [0.2.0] - 2026-11-23

### Security
- Dashboard threat model: binds 127.0.0.1 only; login is a one-time code valid for 60 s, delivered through a private 0600 redirect page (never argv or a URL in the process list); per-port session cookie (`HttpOnly`, `SameSite=Strict`) that expires after 12 h idle; `Host`, `Origin` and CSRF-header checks on every request; strict CSP and no third-party requests; reads use a read-only database connection. See ARCHITECTURE.md and D-022/D-023

### Fixed
- Landing page works when a proxy serves it at `/recalla` without the trailing slash (`<base href="/recalla/">`, in-place anchor scrolling), guarded by `scripts/web-check.sh`

### Added
- `recalla ui`: local dashboard served from the single binary (no install, no build step, no telemetry)
  - Views: sessions, memories, what Claude got (each injected pack, its tokens and the saving versus dumping every memory), connect (hooks and MCP status)
  - One-time login link printed on start and opened in your browser
  - From the browser: install/uninstall hooks, confirm/forget/restore a memory, test recall for a project, import history
  - Schema v8 records session id, pack text and candidate tokens per injection; existing databases migrate automatically
- Landing page in `web/` (static, no third-party requests), deployed to GitHub Pages by `.github/workflows/pages.yml` and served at deepeshgupta.dev/recalla; `scripts/web-check.sh` guards its privacy promise in CI
- Release downloads for macOS (arm64, x86_64) and Linux (x86_64, arm64); Windows users run the Linux build in WSL until native support lands (#32)

## [0.1.0] - 2026-11-22
### Changed
- Published crate excludes internal agent state, CI and dev-only files

### Fixed
- MCP: Global memories are read-only (no confirm/forget), and `why` hides their sources

### Added
- Markdown mirror: one `.md` file per memory under `<data>/mirror` (own YAML subset, `format: 1`), kept in sync incrementally after backfill/extract, hooks, MCP `remember`/`review` and `confirm`/`check`; `recalla mirror [--full]`; schema v7 (`mirror_dirty`, trigger-maintained, clock-independent); anchor changes now bump `updated_at`
- `recalla rebuild --from-mirror [DIR] [--yes] [--allow-drop]`: verified, all-or-nothing restore of the memory layer in one transaction on the live DB (safe while `recalla mcp` or hooks run), with a `VACUUM INTO` backup; refuses unredacted or hostile mirror files
- Initial project scaffold
- Core memory model (`Kind`, `Scope`, `Status`, `Provenance`, `Anchor`) with deterministic blake3 uids
- SQLite store: migrations, dedup with provenance merge, supersede/archive/restore, FTS5 BM25 search with safe query escaping
- Secret redaction: known credential formats, keyword-assignment values, entropy catch-all; linear-time, idempotent
- Claude Code harness: session discovery (incl. subagents) and streaming, resumable JSONL parser into normalized events
- `recalla backfill`: resumable, idempotent import of Claude Code sessions into redacted events, with a content-addressed zstd archive of raw bytes (`--no-archive`, `--dry-run`, `--json`)
- Store schema v2: sources, events (+FTS5), segments; provenance uniqueness includes source path
- Rule-based extractor: preferences, decisions (incl. ADR files), gotchas, procedures, facts and tasks from stored events; incremental and checkpointed; `recalla extract`, `recalla search`; backfill runs extraction (`--no-extract` to skip)
- Store schema v3: extraction checkpoint
- Context packs: `recalla pack` (token-budgeted, ranked, per-project), injection ledger (`recalla stats`, schema v4), provenance view (`recalla why`)
- Preferences are project-scoped unless explicitly global (extractor v2)
- `recalla mcp`: stdio MCP server (2026-07-28 + legacy) with `recall`, `remember`, `review`, `why` (~430 tokens)
- Performance: `make perf` (319.5 MB synthetic backfill in 21.6 s; session-start p95 12.6 ms on 100k memories); schema v6 index on (scope_project, status)
- Codex harness: `backfill` imports Codex CLI sessions too (`--harness`, `--codex-root`); one memory carries provenance from both agents
- `recalla mirror` and `recalla rebuild --from-mirror`: one readable markdown file per memory; rebuild verifies ids, refuses tampered, unredacted or hostile files, backs up with `VACUUM INTO` and replaces the memory layer in one transaction, so it is safe while Claude Code or `recalla mcp` are running
- `make e2e`: 61-check end-to-end functional script (planted secrets, hooks safety, MCP both eras, anchors staleness, mirror round trip)
- MCP `remember` anchors memories to the code they name, so agent-saved memories go stale like extracted ones
- Code anchors: memories pinned to tree-sitter symbols (Rust, Python, Go, TS/TSX, JS); `needs_reverify` with a reason when the symbol changes or disappears; `recalla check`, `recalla confirm`; packs show the reason
- `redact_path` for cwd/branch (no entropy layer) so project keys survive random path components
- Claude Code hooks: `recalla hook session-start|capture`, `recalla hooks install|uninstall|status` (never block; settings backed up, atomic, order-preserving)

[Unreleased]: https://github.com/damndeepesh/recalla/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/damndeepesh/recalla/compare/v0.3.2...v0.4.0
[0.3.0]: https://github.com/damndeepesh/recalla/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/damndeepesh/recalla/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/damndeepesh/recalla/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/damndeepesh/recalla/releases/tag/v0.1.0
