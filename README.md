<div align="center">

# Recalla

**Memory your coding agents can trust.**

A local-first memory engine for Claude Code, Codex and opencode.
It turns the session history you already have into compact, source-linked memories, flags a memory when the code it describes changes, and gives agents only what fits a token budget you set.

[![CI](https://github.com/damndeepesh/recalla/actions/workflows/ci.yml/badge.svg)](https://github.com/damndeepesh/recalla/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
![Rust](https://img.shields.io/badge/rust-stable-orange.svg)
![Status](https://img.shields.io/badge/status-alpha-yellow.svg)

[Quick start](#quick-start) · [How it works](#how-it-works) · [Commands](#command-reference) · [Dashboard](#dashboard) · [Privacy](#privacy-and-security) · [Contributing](#contributing)

</div>

> [!WARNING]
> **Alpha (v0.3.2).** Works end to end with Claude Code: import your history, install the hooks, and every new session starts with relevant memory. Codex and opencode history are imported and served over MCP. Extraction is rule-based: precise, not exhaustive, and still being tuned on real histories. If it misses or invents something on your logs, please [open an issue](https://github.com/damndeepesh/recalla/issues).

## Why Recalla

Coding agents forget everything between sessions. You re-explain decisions, and the agent repeats debugging it has already done. Existing memory tools share four problems:

| Problem                                                                            | How Recalla addresses it                                                                                                                                         |
| ---------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Your existing history is ignored.** Most tools capture only from install onward. | **Backfill.** Imports past Claude Code, Codex and opencode sessions into atomic memories. Each one links to the exact message it came from (`recalla why <id>`). |
| **Stale memories look as true as fresh ones.**                                     | **Code anchors.** Memories are tied to code symbols. When the symbol changes, the memory is marked `needs_reverify` instead of being trusted blindly.            |
| **Memory eats the context window.**                                                | **Token budgets.** A 4-tool MCP surface (under 1k tokens), packs capped at the budget you set, and a ledger of exactly what was injected.                        |
| **Heavy runtimes and privacy risk.** Daemons, vector databases, cloud extraction.  | **One binary.** No daemon, no LLM and no network by default. Secrets are redacted before anything is written to disk.                                            |

## Quick start

Install (stable Rust toolchain required):

```bash
cargo install recalla
# or from source
cargo install --git https://github.com/damndeepesh/recalla
```

Then set everything up in one step:

```bash
recalla init
```

`init` installs the Claude Code hooks (backing up `settings.json` first), imports your session history, registers the MCP server and runs a health check. It asks before changing anything. Use `--dry-run` to preview, or `--no-hooks`, `--no-backfill` and `--no-mcp` to skip a step.

Restart Claude Code and open a project you have history for. `recalla pack` shows what would be injected; `recalla doctor` confirms the wiring.

Prefer to do it by hand?

```bash
recalla backfill        # import history and extract memories
recalla hooks install   # inject memory at session start, capture new turns
```

macOS, Linux and Windows run the test suite in CI.

## How it works

```mermaid
flowchart LR
  S[Agent session logs] --> P[Parse + normalize]
  P --> R[Redact secrets]
  R --> X[Extract atomic memories]
  X --> DB[(SQLite + FTS5)]
  P --> A[Compressed raw archive]
  C[Your code] --> AN[Symbol anchors] --> DB
  DB --> K[Token-budgeted context pack] --> G[Agent: hooks / CLI / MCP]
```

- **Atomic memories.** Decisions, facts, procedures, gotchas, preferences and tasks, each with provenance, confidence, scope (global, project or module) and a reversible lifecycle. Nothing is hard-deleted.
- **Deterministic identity.** A memory's ID is a hash of its content, so re-importing never creates duplicates and two machines agree on IDs without syncing.
- **Readable without the engine.** A [markdown mirror](#the-markdown-mirror) holds one file per memory, so any person or agent can read memory with `cat` and `grep`.
- **Inspectable.** [`recalla ui`](#dashboard) shows every session and memory, plus the exact pack each agent received and its token cost.

Components and data flow: [ARCHITECTURE.md](ARCHITECTURE.md).

## Status

| Component                                                                         | State                                 |
| --------------------------------------------------------------------------------- | ------------------------------------- |
| Memory model and SQLite store (dedup, supersede/restore, BM25 search)             | Stable                                |
| Layered secret redaction (known formats, keyword values, entropy)                 | Stable                                |
| Claude Code, Codex and opencode parsers, resumable backfill, raw archive          | Stable                                |
| Rule-based extraction (preferences, decisions, gotchas, procedures, facts, tasks) | Stable, being tuned                   |
| Code anchors and staleness (Rust, Python, Go, TypeScript, JavaScript)             | Stable                                |
| Token-budgeted context packs and injection ledger                                 | Stable                                |
| MCP server (4 tools) and Claude Code hooks                                        | Stable                                |
| Markdown mirror and `rebuild`                                                     | Stable                                |
| Local dashboard (`recalla ui`)                                                    | Stable                                |
| Gemini CLI and Cursor sessions, contradiction resolution, embeddings              | Planned, see [ROADMAP.md](ROADMAP.md) |

## Measured results

Apple M2, reproducible from a checkout.

| What                                                  | Result                                                                                                                                | Reproduce with                   |
| ----------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------- |
| Backfill of a 320 MB synthetic Claude + Codex history | 21.6 s (re-run: 0.03 s)                                                                                                               | `make perf`                      |
| Session-start hook with 100k memories                 | p95 13 ms                                                                                                                             | `make perf`                      |
| MCP tool descriptions                                 | about 430 tokens for all 4 tools                                                                                                      | `make e2e`                       |
| Binary size                                           | 10 MB (each language grammar is a cargo feature)                                                                                      | `cargo build --release`          |
| Extraction quality                                    | precision 1.00, recall 1.00 on a hand-labeled **synthetic** set of 52 labels. This is a regression gate, not a claim about your logs. | `cargo test --test extract_eval` |

`make e2e` runs 113 end-to-end checks on the release binary: planted secrets never reach the database, hooks never touch your other settings, MCP works in both protocol versions, anchors flag the right function, and the mirror rebuilds identically.

## Known limits

- **Extraction is rule-based by default.** It misses implicit rules and can occasionally pick up a stray sentence. `recalla extract --llm` adds an opt-in model pass that writes fuller, self-contained memories. Review results with `recalla search`, and drop a wrong memory with `recalla forget <id>` (reversible with `recalla confirm <id>`).
- **Anchors need code to anchor to.** A memory is anchored when it names a symbol that exists in a file from the same session, or a file path in its text. Prose-only histories produce few anchors.
- **Hooks are Claude Code only.** Codex and opencode are covered by `backfill` and MCP; native hooks for them are on the roadmap. For opencode, add `"mcp": {"recalla": {"type": "local", "command": ["recalla", "mcp"], "enabled": true}}` to `opencode.json`.
- **English only** for extraction phrases.

## Command reference

### Import and extract

```bash
recalla backfill                      # import Claude Code, Codex and opencode history, then extract
recalla backfill --pick               # choose an agent, then which sessions
recalla backfill --harness opencode   # one agent only (claude | codex | opencode | all)
recalla backfill --dir ~/code/app     # one project (and sub-directories)
recalla backfill --session 0a1b2c3d   # one session (8+ characters of its id, or a .jsonl path)
recalla extract [--rebuild]           # re-run extraction over imported history
recalla extract --llm                 # opt-in model pass through your own claude CLI
recalla extract --llm --endpoint http://localhost:11434/v1 --model qwen2.5:7b   # or a local model server
```

### Use memory

```bash
recalla pack --budget 1500    # the context pack for the current project
recalla search "rate limit"   # find memories
recalla why <id>              # where a memory came from
recalla stats                 # what was injected, and its token cost
```

### Keep memory accurate

```bash
recalla check                 # flag memories whose anchored code changed
recalla confirm <id>          # re-verify a flagged memory (also undoes forget)
recalla forget <id>           # drop a wrong memory (archived, never deleted)
recalla promote <id> --global # move a memory to global scope (or --project KEY)
recalla diagnose              # repeated failures, retry loops and edit churn in past sessions
```

### Wire up and operate

```bash
recalla init                  # hooks + backfill + MCP + health check in one step
recalla hooks install         # inject memory at session start, capture new turns
recalla hooks uninstall       # remove only Recalla's hook entries
recalla doctor                # is it wired up, and did it fire?
recalla ui                    # local dashboard (--port, --no-open)
recalla mirror [--full]       # sync the markdown mirror now
recalla rebuild --from-mirror # restore memories from the mirror (dry run; --yes to apply)

# expose recall / remember / review / why as MCP tools
claude mcp add --scope user recalla -- "$(command -v recalla)" mcp
```

Run any command with `--help` for all options.

### The markdown mirror

Every memory is also written as a plain markdown file under `<data dir>/mirror/` (default `~/.local/share/recalla/mirror/`), in `global/` and `projects/<project>/<kind>/<id>.md`. Each file has a small frontmatter (kind, scope, status, confidence, provenance, anchors) and the memory text. Files are private (0600) and never deleted: archived and superseded memories keep theirs.

If the database is lost or damaged, `recalla rebuild --from-mirror` restores the memory layer from these files. It is safe to run while Claude Code or `recalla mcp` are running: it takes a `VACUUM INTO` backup (`recalla.db.bak-<time>`) and replaces the memory layer in one transaction. Events and sources are kept.

Before touching anything it refuses the whole rebuild if any file is malformed, was edited (its id no longer matches its text), contains unredacted secrets or control characters, or has out-of-range values. The dry run reports how many memories are global, how many belong to each project, and which database memories are missing from the mirror; removing those needs `--yes --allow-drop`. Format: [ARCHITECTURE.md](ARCHITECTURE.md#mirror-mirror-recalla-mirrorrebuild).

## Team sync

Share chosen memories through a git repo your team already has. No server; `sync` is the only command that touches the network, and only through `git`.

```bash
recalla share <id>                # opt in one decision/convention/gotcha/architecture memory
recalla sync --repo ~/code/app    # (first time for a project you only receive: add --allow github.com/org/app) pull, import teammates' memories, export yours, push (--dry-run first)
recalla search "" --project app   # teammates' memories show as (team: author)
recalla forget <id>               # archive a teammate memory you disagree with
recalla unshare <id>              # stop sharing; the file is removed on the next sync
```

Projects match by git remote, so memories for a repo you have not cloned stay dormant. Files are redacted on both sides and never carry transcript paths. A teammate's memory text does enter your agent's context (labelled, archivable), and history keeps anything you later unshare. Details: [DESIGN_DECISIONS.md](DESIGN_DECISIONS.md) D-040.

## Agent trace

`recalla trace <session> [--json] [--otlp FILE]` shows what each agent in a Claude Code session (main plus sub-agents) did: tool calls, errors, tokens, the memories it was injected with, and diagnose findings. `--json` is a stable schema (`schema: 1`); `--otlp FILE` writes OTLP JSON traces to a file for your own tooling. Nothing is sent anywhere. The dashboard session page has the same tree in an Agents panel.

Limits: token data exists for Claude Code only (Codex and opencode show none); tokens, not dollars; the first backfill after upgrading re-reads Claude transcripts to fill the new fields.

## Dashboard

`recalla ui` opens a local dashboard served by the same binary. Nothing to install, no build step. Stop it with Ctrl-C.

```bash
recalla ui                  # random free port, opens your browser
recalla ui --port 7777      # fixed port
recalla ui --no-open        # just print the login link
recalla ui --data-dir DIR   # use another data directory
```

- **Sessions and memories.** Browse and search everything imported, and see where each memory came from and whether its anchored code changed.
- **What your agent got.** The exact pack each session received, its token cost, and (with enough data) the saving versus dumping every memory.
- **Act on memories.** Confirm, forget or restore.
- **Connect.** Install or remove the hooks, check MCP setup, test recall for a project and import history.

**Security model**

- Binds `127.0.0.1` only; serves no third-party content and sends nothing out.
- One-time login link, valid for 60 seconds, delivered to your browser through a private (0600) page rather than a command-line argument. Session cookies are per port and expire after 12 hours idle.
- `Host`, `Origin` and a CSRF header are verified, a strict CSP is set on every response, and reads use a read-only database connection.
- Shows only what is already redacted in the database; the raw archive is never served.

It runs only while the command is running and has no remote or team access. Details: [ARCHITECTURE.md](ARCHITECTURE.md#dashboard-server-ui).

## Privacy and security

- **Local only.** No network or LLM calls in the default build; your history never leaves your machine. The one exception is the optional `extract --llm` pass, which sends redacted history to your own `claude` CLI, or with `--endpoint` to an OpenAI-compatible model server on this machine (loopback only), only after showing an estimate and getting your confirmation (D-033, D-045).
- **Redact before persist.** Secrets are scrubbed in three layers before any text is stored: known credential formats, values of secret-bearing keys, headers and CLI flags, and an entropy catch-all for unknown formats. The redactor is tested against real-world credential shapes and fuzzed for crashes and idempotence.
- **Source logs are never modified.**

To report a vulnerability, see [SECURITY.md](SECURITY.md). Please don't open a public issue.

## Design principles

- **Trust over recall.** A stale or unverifiable memory is worse than none.
- **Measured, not claimed.** Every number here comes from a command you can run (`make perf`, `make e2e`, the eval). Known weak spots are listed, not hidden.
- **Small surface.** Few dependencies and few MCP tools. Every dependency is justified in [DESIGN_DECISIONS.md](DESIGN_DECISIONS.md).

## Contributing

Contributions are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md); issues labelled [`redaction`](https://github.com/damndeepesh/recalla/labels/redaction) are a good first place. To work from a checkout:

```bash
git clone https://github.com/damndeepesh/recalla && cd recalla && make check
```

All contributors are expected to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

[Apache License 2.0](LICENSE).
