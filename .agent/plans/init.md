# Plan: feature/init (one-command setup)

## Goal
`recalla init`: a new user goes from `cargo install` to a working, verified setup in one command. Local only, idempotent, consent before touching any config.

## Steps
- [ ] 1 `src/init_cmd.rs`: plan text, consent (`--yes` or tty prompt; refuse non-tty without `--yes`; `--dry-run` prints the plan), then runs the existing commands in order: hooks install, backfill (all harnesses), MCP registration, doctor. Failures are reported per step; later steps still run; exit 1 if any failed.
- [ ] 2 MCP registration: `claude mcp add --scope user recalla -- <exe> mcp` when `claude` is on PATH (20 s limit, stdin closed, "already exists" counts as done); else print the command. Codex: print the TOML snippet only (never edit its config).
- [ ] 3 Flags: `--yes --dry-run --no-hooks --no-backfill --no-mcp --file-recall --settings --root --codex-root --opencode-root --data-dir`.
- [ ] 4 Tests: refuses without consent, dry-run writes nothing, full run on synthetic Claude+Codex data (hooks present, memories exist, doctor ok), idempotent second run, fake `claude` records the mcp command, missing `claude` prints it.
- [ ] 5 Claude Code plugin marketplace repo files (`.claude-plugin/marketplace.json` + plugin manifest wrapping hooks + MCP) so `/plugin marketplace add <owner>/recalla` works; README quick start rewritten around `recalla init`.
- [ ] 6 Docs: ARCHITECTURE, DESIGN_DECISIONS D-039, CHANGELOG, AGENTS commands; `make check`, e2e.

## Risks
- Writes the user's Claude settings and registers MCP: consent first, backup (hooks_cfg already keeps one), dry-run, idempotent.
- Backfill can be slow on big histories: print counts as it runs (existing backfill output).
- Plugin manifest format must be verified against current docs before writing (step 5).
- No new dependencies.
