# Design Decisions

Append-only. To change one, add a new entry that says "Supersedes D-NNN".

## D-001 Rust, single daemonless binary (2026-11-21)

- Context: Hooks run on every agent session start and prompt, so startup and memory dominate. The main competitors' biggest complaints are daemons, CPU spikes and process leaks (claude-mem: Bun + Chroma; ai-memory: always-on server).
- Decision: Rust, one binary, short-lived processes. The only long-lived mode is the MCP stdio server.
- Why: millisecond startup, low RAM, fast bulk JSONL/zstd parsing, a mature tree-sitter + rusqlite ecosystem, single-binary distribution.
- Rejected: Go (weaker tree-sitter bindings, SQLite via cgo); TS/Bun (heavier runtime, the claude-mem resource trap).

## D-002 SQLite + FTS5 as store, markdown mirror as portable format (2026-11-21)

- Context: Retrieval needs to be fast and indexed, but the user wants a format agents can read without the engine.
- Decision: SQLite (WAL) + FTS5 BM25 is the source of truth, with a one-`.md`-per-memory mirror that can rebuild the DB. Vectors are optional, later.
- Why: zero-service, embedded, proven; BM25 is strong for code terms; the mirror gives portability and git-friendliness.
- Rejected: vector DB / graph DB (heavy, opaque); markdown-only (slow queries, no ledger or anchors).

## D-003 Atomic memories with message-level provenance (2026-11-21)

- Context: ai-memory uses pages with coarse provenance. ICM's import loses its source. Users need "why does the agent believe this?".
- Decision: The unit is an atomic memory (kind, text, confidence, importance, scope), with provenance `(harness, session_id, message_uuid, file, line, commit)` or an explicit `remember` origin.
- Why: auditability, precise supersede/dedup, a wedge ai-memory can't copy without re-architecting.
- Rejected: page/session summaries (coarse); LLM-written observations (cost, nondeterminism).

## D-004 Rule-based extraction by default, no LLM (2026-11-21)

- Context: LLM observers cost about 64% extra spend (claude-mem #3848), and mem0 audits found mostly junk.
- Decision: Deterministic rule and heuristic extraction, measured against a labeled eval set. A local-LLM pass is a later opt-in feature.
- Why: offline, free, reproducible, testable.
- Rejected: required cloud LLM; default to the user's agent CLI (ICM's CPU-loop bug #322).

## D-005 Apache-2.0, no monetization in MVP (2026-11-21)

- Context: The goal is adoption. Competitors use MIT or Apache. A hosted team-sync tier may come later.
- Decision: Apache-2.0.
- Why: permissive for adoption, adds a patent grant, compatible with open core later.
- Rejected: MIT (no patent grant); AGPL (deters adoption and integrations).

## D-006 Core store dependencies: rusqlite, thiserror, blake3 (2026-11-22)

- Context: The core model + store needs an embedded DB with FTS5, typed errors, and deterministic ids; hooks, CLI and MCP run as concurrent processes.
- Decision: `rusqlite` (feature `bundled`, so FTS5 is always present), `thiserror` 2 (typed `StoreError`), `blake3` (deterministic content `uid`: idempotent re-imports); dev-only `tempfile` (file-backed DB tests). Migrations are a hand-rolled `PRAGMA user_version` list.
- Why: SQLite WAL handles multi-process access; BM25 comes from FTS5 with no extra index; blake3 is fast, tiny, and needs no id coordination across machines.
- Rejected: redb (single-process lock); Tantivy (single writer, heavier; maybe later as an optional search booster); rusqlite_migration (hand-rolled user_version is enough); uuid/ulid crates (random ids break idempotent re-imports).

## D-007 Secret redaction with the `regex` crate and curated rules (2026-11-22)

- Context: Every transcript passes `redact` before persist. Transcripts are untrusted input, so matching must be offline, deterministic, and immune to pathological inputs.
- Decision: `regex` 1 (patterns compiled once via `std::sync::LazyLock`), with three layers: curated known-format rules, keyword-assignment values, and a Shannon-entropy catch-all with hex/UUID/path/identifier exclusions. Rules are original regexes, not copied from GPL sources; any pattern adapted from gitleaks (MIT) carries a credit comment.
- Why: `regex` guarantees linear-time matching, so no ReDoS from untrusted transcripts; it is maintained by the rust-lang project; its only deps are its own `regex-syntax`/`regex-automata` (plus `aho-corasick`, `memchr`).
- Rejected: fancy-regex / pcre2 (backtracking engines, ReDoS risk); shelling out to gitleaks/trufflehog (external process, Go and heavy, not embeddable in a single binary); vendoring the full gitleaks ruleset (too broad and noisy for transcripts; a curated set plus entropy fits better).

## D-008 Redaction errs toward over-redaction (2026-11-22)

- Context: Security review found 8 bypasses, all caused by exemptions that were too generous: a code heuristic, a substring placeholder match, ID prefixes, stop chars that split values, header schemes, and URL `@` handling.
- Decision: Exemptions must match the WHOLE value or an exact shape. Unquoted values run to whitespace. Any key whose word ends in a secret word counts. Any Authorization/Cookie value is redacted regardless of scheme. URL passwords run to the last `@`.
- Why: A leaked secret is irreversible; an over-redacted word is cheap. The raw archive keeps the original if the user ever needs it.
- Rejected: Precise-but-permissive heuristics (each one was a bypass); an LLM classifier (offline/no-LLM invariant).

## D-009 Redaction structure: no hand-offs, residual pass, decode before redact (2026-11-22)

- Context: Two more review rounds found bypasses where one layer skipped text assuming another would catch it, where caps failed open, or where JSON escapes split tokens.
- Decision: Layers never defer; all emit and `merge` unions. A residual pass redacts any recognised secret key/header value that no finding covers. Size limits fail closed (layer-2 values redact the whole run). Harness parsers JSON-decode strings before `redact`; escape tolerance in `redact` is defense in depth only.
- Why: Makes "key recognised but value exempted" impossible by construction, and puts decoding at the one layer that knows the format.
- Rejected: Per-case patches (each produced new bypasses); a JSON unescaper inside `redact` (wrong layer, duplicates harness parsing).

## D-010 Realistic corpus as the redaction gate; fixpoint rescan (2026-11-22)

- Context: Rule-probing reviews kept finding edge cases, but the final gate found 4 HIGH leaks in plain real-world lines (`*_KEY=<hex>`, `curl -u`, `.netrc`, `*_PAT`). Also, rare crafted inputs broke idempotence.
- Decision: `tests/realistic_corpus.rs` (108 real-world credential templates × 20 runtime secrets) is the merge gate for any redaction change. `redact()` reruns detection on its own output (≤4 extra passes) and maps new findings back, which makes idempotence hold by construction.
- Why: Testing what developers actually write catches whole missing formats. The fixpoint costs ~45% throughput (82 to 46 MB/s, still ~7 s per 300 MB) for a guarantee instead of a heuristic.
- Rejected: More rule-probing rounds as the only gate (diminishing returns); targeted idempotence patches only (fuzz still found failures).

## D-011 gitleaks in CI replaces push protection (2026-11-22)

- Context: Making the repo private turned off GitHub secret scanning and push protection (needs paid GHAS). GitGuardian still comments on PRs but doesn't block.
- Decision: A `secrets` CI job runs `gitleaks/gitleaks-action@v2` over full history; `make secrets` runs the same locally. `.gitleaks.toml` extends the default rules with one allowlist: matches containing runtime template placeholders (`{S}`, `{pw}`, ...). Files are never ignored wholesale.
- Why: Free for personal repos, blocks merges on a leak, and catches generic `password=` literals our vendor-format grep missed.
- Rejected: Path allowlists for tests/ (would hide real leaks in fixtures); relying on GitGuardian alone (non-blocking).

## D-012 serde_json with lenient Value parsing for harness logs (2026-11-22)

- Context: Claude Code session logs are JSONL in an external format that changes between versions. The harness must decode every line.
- Decision: Add `serde_json = "1"` (no serde derive in our code). Parse each line into `serde_json::Value` and read fields through accessors; missing or unknown fields are counted in `ParseStats`, never fatal.
- Why: Decoding is mandatory (D-009) and serde_json is the de-facto standard, pure Rust. `Value` tolerates schema drift where typed structs would reject whole records.
- Rejected: Typed serde structs (brittle against an external, versioned format); simd-json (unneeded complexity for MB-scale files).

## D-013 clap (derive) for the CLI parser (2026-11-22)

- Context: The CLI grows to many subcommands (`backfill`, hooks, `mcp`, `why`, ...) with flags, help text and exit-code conventions.
- Decision: `clap = { version = "4", features = ["derive"] }`; argument structs live in `cli`, `main.rs` only calls `cli::run`.
- Why: The de-facto Rust standard; derive keeps flags, help and validation in one typed place; generated `--help`/`--version` and usage errors (exit 2) for free.
- Rejected: lexopt / argh (smaller, but hand-written help and poorer DX across many subcommands); hand-rolled parsing (already outgrown).

## D-014 zstd for the raw session archive (2026-11-22)

- Context: The archive keeps an immutable copy of raw session bytes; JSONL logs are large and highly repetitive.
- Decision: `zstd = "0.13"` (libzstd bindings), level 3, one content-addressed `<blake3>.zst` per ingested segment.
- Why: Logs compress about 10x; zstd is fast at both ends and the C library is the reference implementation.
- Rejected: ruzstd (pure-Rust encoder is slow and immature); gzip/flate2 (worse ratio and speed); no compression (about 10x more disk).

## D-015 Tool-input JSON is redacted per string leaf (2026-11-22)

- Context: Tool inputs are stored as compact JSON. Redacting the escaped string missed some secrets (e.g. `password=\t<value>`), and the extractor later decoded them into memories. Truncating the serialized JSON also broke it, so large ADR writes were silently skipped.
- Decision: Ingest parses ToolCall JSON, redacts every string leaf, re-serializes, then runs the whole-string redact again for key context. Oversized inputs shrink leaves first, so the JSON stays valid. The extractor also re-redacts every JSON-decoded string as a backstop.
- Why: It completes D-009 (decode before redact) for structured data, and memories are the agent-facing layer, so they get two independent guards.
- Rejected: Whole-string redaction only (escaped forms leak); redacting object keys (they are tool schema names, not secrets).

## D-016 Token budget enforced on a conservative byte estimate (2026-11-22)

- Context: Packs must never exceed a token budget, and hooks run them on every session start, so the count must be fast, offline and dependency-free. The target model's tokenizer isn't public or stable.
- Decision: `est_tokens(s) = ceil(utf8_bytes / 3) + 2 per line` (lines = `\n` count + 1). The budget is enforced on this estimate over the whole rendered text, header included, so the real count is lower.
- Why: Claude averages about 3.5-4 bytes per token on English and code, so bytes/3 overestimates by 15-30%. CJK is roughly 1 token per 3-byte char, so it is close to exact, and emoji (4 bytes, 1-3 tokens) are over-counted. The per-line term covers newline and markdown-marker tokens. A wrong estimate wastes some budget but can't overflow it.
- Rejected: A tokenizer crate (heavy dependency, wrong vocabulary for Claude, slower startup); chars/4 (underestimates CJK and dense code, so it can overflow); a feature-flagged exact tokenizer (possible later, not needed for the MVP).

## D-017 Hand-rolled sync stdio JSON-RPC for MCP, serving both protocol eras (2026-11-22)

- Context: `recalla mcp` exposes 4 tools to Claude Code, Codex and other MCP clients. Clients in the wild speak either the 2025-11-25 `initialize` handshake or the stateless 2026-07-28 revision (version in every request's `_meta`, `server/discover`).
- Decision: `src/mcp/` is a synchronous loop over newline-delimited JSON on stdin/stdout, no new dependencies (serde_json only). One request at a time, store opened per call. Both eras are served by detecting `params._meta["io.modelcontextprotocol/protocolVersion"]`: modern results add `resultType:"complete"`, legacy ones omit it; unknown versions get -32022 with `{supported, requested}`. Notifications are never answered.
- Why: 4 request/response tools need no concurrency, streaming or subscriptions. Startup stays instant and the binary small. The protocol subset we use is about 150 lines and is covered by scripted-stream and child-process tests. Dual-era support avoids breaking older clients while newer ones work without a handshake.
- Rejected: `rmcp` crate (pulls in a tokio runtime, bigger binary and slower startup, overkill for 4 tools, and its tracking of two protocol eras is not guaranteed); 2026-only (breaks current clients); legacy-only (dead end as clients move to stateless).

## D-018 Hooks never block the session; settings edits are conservative (2026-11-22)

- Context: `recalla hook session-start|capture` run inside Claude Code on every session start, Stop and PreCompact. `recalla hooks install` edits the user's own `settings.json`.
- Decision: hooks always exit 0 and never write errors to stdout or stderr; failures and panics (`catch_unwind`, silent panic hook) append one content-free line to `<data>/log/hook.log` (dir 0700, file 0600, cut to the last 512 KB past 1 MB). `capture` prints nothing; `session-start` prints one JSON line or nothing. Hook SQLite connections use a 2 s busy timeout, then give up. `capture` ingests only `transcript_path`, and only if it canonicalizes under `<claude root>/projects`, so stdin cannot name arbitrary files. The source key is that canonical path, identical to a full backfill's. `install` refuses a settings file that is malformed or not a JSON object (exit 1, nothing written), backs up to `settings.json.recalla-bak-<unix-ts>` before any write, writes atomically (tmp + fsync + rename, mode kept, symlinks followed), updates our entries in place (idempotent) and never touches other keys or hooks. `uninstall` removes only our entries and prunes groups/arrays it emptied. MCP registration is printed, never run.
- Why: a memory tool must not be able to break or slow a coding session, and `settings.json` holds the user's other hooks and permissions. serde_json's `preserve_order` feature (pulls `indexmap`) keeps key order so users' diffs stay small and the hook JSON has the documented key order.
- Rejected: non-zero exit or stderr on error (shown to the model or blocks the session); editing settings through string splicing (fragile); a JSON-with-comments parser (Claude Code settings are plain JSON); skipping backups for no-op installs is intentional (nothing is written).


## D-019 tree-sitter for symbol maps; one cargo feature per language (2026-11-22)

- Context: Code anchors need the byte range of the definition a memory talks about, so a reformat or an edit elsewhere in the file doesn't flag it stale. Needed for Rust, Python, Go, TS/TSX and JS.
- Decision: Add `tree-sitter` 0.27 (+ `streaming-iterator`, which its `QueryCursor::matches` API requires) and grammars `tree-sitter-{rust 0.24, python 0.25, go 0.25, typescript 0.23, javascript 0.25}`, each optional behind `lang-rust|python|go|ts|js` (all on by default). A language whose feature is off gets path-only anchors. Parsing is capped at 2 MB and 500 ms and returns no symbols on failure. Release binary: 4,810,704 B before, 10,116,464 B after (+5.3 MB, all five grammars), 4,827,792 B with `--no-default-features`.
- Why: Real parsing gets nested items right (methods qualified by their `impl` type or class, nested classes, `const f = () => ...`, items inside macros-free modules) where line regexes break on braces in strings, comments and multi-line signatures. A false "changed" or "removed" erodes trust in the whole staleness signal, which is the product's differentiator. The size cost is real but bounded, and the feature flags let packagers drop languages.
- Rejected: Per-language regex symbol maps (about 0 KB, but wrong on nesting, impl methods and string/comment content, and each new language is another bespoke regex); `ast-grep`/`syntect` wrappers (heavier, same grammars underneath); `git2` for HEAD (C dependency; reading `.git/HEAD` directly is enough for an informational field).

## D-020 Paths and branch names are redacted with layers 1-2 only (2026-11-22)

- Context: Layer 3 (entropy) redacted random-looking path components such as tempdir names, turning `cwd` and so the project key into `[REDACTED:high-entropy]`; anchoring and `check` then silently skipped those projects.
- Decision: `redact_path` runs layers 1 and 2 plus the residual pass (known formats, keyword assignments, URL credentials) but not layer 3. Ingest uses it for `cwd` and `git_branch`; `text` and `tool_name` still use full `redact`.
- Why: Random path components (tempdirs, hashes, build ids) are common and rarely secrets, while known credential formats and `key=value` secrets embedded in a path are still caught.
- Rejected: An allow-list of tempdir shapes (brittle, per-OS); redacting then restoring the project key (leaks the redacted value into the key); skipping redaction for paths entirely (misses tokens pasted into a cwd).

## D-021 Markdown mirror: own YAML subset, versioned format, rebuild in place (2026-11-22)

- Context: SPEC requires that an agent can read memory with no engine, and that the memory layer can be rebuilt from those files. Every memory field (timestamps, status, confidence, `seen_count`, provenance, anchors with `stale_reason`) must survive the round trip, including text with `---`, quotes, colons, multibyte characters and control characters.
- Decision: One `.md` file per memory, `<data>/mirror/{global|projects/<slug>}/<kind>/<uid>.md`, written and parsed by our own code (`mirror::format`): a strict YAML subset (scalars bare or JSON-quoted, one level of lists of maps) followed by the text verbatim. `format: 1` is the first key and the parser refuses any other version, unknown or duplicate keys. Sync is incremental over a dirty set (schema v7 `mirror_dirty(seq, memory_id UNIQUE)`, filled by triggers on memories/anchors/provenance and seeded with every memory on migration; a sync clears only the `seq` marks it read, so a concurrent change stays dirty; no clock dependence), writes only files whose bytes differ, via tmp + rename, 0700 dirs / 0600 files; strays are reported on `--full`, never deleted. Store changes that touch only children (anchors) now bump `memories.updated_at`. `recalla rebuild --from-mirror` parses and verifies every file first (uid must equal `model::uid(kind, scope, text)`, no duplicate uids, no dangling `superseded_by`); any problem refuses the whole rebuild, listing up to 20 files, before anything is touched. Parsing also refuses any string that `redact`/`redact_path` would alter, control or invisible format characters (bidi, zero-width, tag block, variation selectors), and out-of-range values, so a hand-edited mirror cannot inject secrets or prompt-injection text. It then backs the DB up with `VACUUM INTO recalla.db.bak-<unix-secs>[-n]` (target pre-created 0600 with `create_new`, never overwritten) and replaces only the memory-layer tables (memories, provenance, anchors, relations) in ONE `BEGIN IMMEDIATE` transaction on the live DB. The DB file is never swapped, so other connections (`recalla mcp`, hooks) stay valid. `--yes` is refused when the mirror has fewer memories than the DB unless `--allow-drop`. Dry run unless `--yes`; it reports totals, global count, top projects and what would be dropped.
- Superseded (amended before release): the first version copied the DB and renamed the copy over the live file, which corrupts a DB held open by another process; and used an `updated_at` watermark, which freezes under clock skew and races with concurrent writers.
- Why: No new dependency (`serde_yaml` is archived and lenient, and a real YAML parser accepts far more than we ever write, which makes tamper detection and lossless round trips harder to reason about). A subset we render and parse ourselves is small, deterministic (same bytes every time, so sync can compare bytes) and still valid YAML/frontmatter for other tools. The uid check turns a hand-edited text into a refusal instead of silent corruption. Building in a copy and swapping last means a failed or refused rebuild leaves the live database untouched, and events, sources, segments and the injection ledger carry over without being mirrored.
- Rejected: `serde_yaml`/`serde_yml` (dependency, archived, accepts anchors/tags we never want); JSON or TOML frontmatter (less readable for people and agents); one big mirror file (no incremental sync, noisy diffs); deleting strays or files of archived memories (breaks the never-hard-delete rule); rebuilding in place (a crash would leave a half-restored DB); mirroring events (size, and raw transcripts must stay in the archive only).

## D-022 Hand-rolled bounded HTTP/1.1 server (std::net + httparse) for the dashboard (2026-11-23)

- Context: `recalla ui` serves a local dashboard, the first network-facing code in the project. It needs a loopback HTTP server with strict limits and no async runtime.
- Decision: `src/ui/server.rs` on `std::net::TcpListener` with the `httparse` crate (zero dependencies, the parser inside hyper) for request parsing. Binds 127.0.0.1 only, one thread per connection capped at 32 (excess get 503), 10 s overall request deadline, head max 16 KiB, body max 64 KiB with `Content-Length` only, no `Transfer-Encoding`, no `Expect`, no keep-alive (`Connection: close`), GET/HEAD/POST only. Ctrl-C uses default process termination (no signal dependency; the server holds nothing to flush).
- Why: a few hundred lines we fully control and test with attack cases, no TLS or runtime crates, negligible binary size and startup cost.
- Rejected: tiny_http (last release 2022, pulls TLS crates); axum/hyper (tokio runtime: binary size and startup); rouille (2023, depends on tiny_http).

## D-023 Dashboard security hardening after review (2026-11-23)

- Context: the pre-release security review of `recalla ui` (D-022) found the login code reachable through argv and URLs, a session cookie shared across ports, a session that never expired and a response write with no total deadline.
- Decision: login goes through a private redirect page (`<data>/run/login-<random>.html`, 0600 in a 0700 dir) that the browser opener receives as a path, so the code is never in argv; the cookie is named `recalla_<port>`, has no `Secure` flag, and the session expires after 12 h idle; response writes have a 30 s total deadline; "Test recall" calls `pack_preview`, which is read-only and records no injection.
- Why: argv is visible to every local user via `ps`, a cookie name that carries the port stops one run's cookie being accepted by another, an idle expiry bounds a forgotten tab, and the write deadline stops a slow reader pinning a connection thread; a test that wrote to the ledger would pollute the numbers the dashboard shows.
- Rejected: Bearer header or token in the URL (leaks via history, logs and `ps`); `Secure` cookie (Safari rejects it on http://127.0.0.1); cleaning the login page on SIGINT with a signal crate (new dependency for a 60 s file that the next start sweeps anyway).
- Supersedes: the 10 s request deadline in D-022 (now 5 s to read a request, plus the 30 s total write deadline above).

## D-024 SameSite=Lax for the dashboard session cookie (2026-11-23)

- Context: v0.2.0 opens the browser on a local `file://` redirect page (D-023); the redirect chain `file:// -> /?c=<code> -> 302 /` is cross-site from the start, so browsers withheld the `SameSite=Strict` cookie on the final `GET /` and the dashboard answered 401 (reproduced in Chrome for Testing).
- Decision: the session cookie is `SameSite=Lax` (still HttpOnly, Path=/, per-port name, 12 h idle); everything else in D-022/D-023 stands.
- Why: Lax cookies ride top-level GET navigations, which is what the chain is, but never cross-site fetch/XHR/iframes; no GET mutates, and every POST still needs the Host allowlist, a matching Origin and the CSRF header, so a cross-site page can at most load the shell and cannot read a response.
- Rejected: a 200 interstitial with meta refresh instead of the 302 (more moving parts, not needed once Lax works); a plain `http://` URL in argv (leaks the code, see D-023); keeping Strict and printing the link only (breaks the headline "opens your browser" flow).
- Supersedes: the `SameSite=Strict` part of D-022/D-023.

## D-025 Memory benchmark: separate crate, public-repo ground truth, black-box adapters (2026-11-23)

- Context: self-run memory benchmarks are distrusted (vendors dispute each other's LoCoMo scores), and a suite written by Recalla's author would be tuned to Recalla's rules.
- Decision: `bench/` is a standalone cargo crate (`membench`, own `[workspace]`, `publish = false`, not part of `make check`'s dependency graph) that does not link `recalla`. Every tool, Recalla included, is driven as a black box through an adapter (CLI or MCP stdio). Ground truth is mined deterministically from the git history of pinned public repos (no LLM): causal/decision sentences from commit messages are the facts, a later commit touching the same files is the task, and a fact is stale when the lines its commit added no longer survive. Suites are data (`bench/suites/*.json`) with a tuning split and a held-out split that the extractor is never tuned against. Scoring and weights are fixed in `bench/SCORING.md` before results are published. Dataset building (`fetch`) uses the network; running a suite is offline.
- Why: ground truth that comes from other people's repos cannot be fitted to our extractor; a separate crate keeps the benchmark neutral enough to move to its own repo and keeps `recalla` free of benchmark dependencies.
- Rejected: a hand-written synthetic suite as the headline (author bias; kept only as a smoke test); an LLM judge (non-reproducible, costs money); linking the `recalla` crate for the Recalla adapter (would give it a path other tools do not have).

## D-026 Benchmark scoring: n/a over zero, extraction only from ingestion, tempfile dependency (2026-11-24)

- Context: first results scored tools on things they cannot do (Recalla got provenance 0.00 and extraction 1.00 after `remember`, which keeps no source and only echoes the feed), and benchmark scratch dirs were predictable paths under `/tmp`.
- Decision: a metric a tool has no interface for is n/a and excluded from its total; extraction is measured only for tools that ingest session transcripts; provenance only where a tool keeps a source (transcript sessions carry the commit as their id). Totals are an equal-weight mean of the pillars that apply, with `core` (usefulness + token savings) as the comparable column. The miner drops sentences that depend on their commit ("Because of this", "This change", conventional-commit subjects, bullets) after a hand spot-check found about a fifth of live facts weak (`bench/SPOTCHECK.md`). `bench/` depends on `tempfile` (private, auto-cleaned scratch directories; replaces hand-built `/tmp` paths flagged in security review).
- Why: scoring a tool zero for a missing feature punishes honest interfaces and misleads; an echo is not extraction.
- Rejected: scoring missing pillars as 0 (rewards tools that pretend); a hand-rolled temp directory (path traversal and clobbering risk).

## D-027 SessionStart catches up recent transcripts (2026-11-24)
- Context: a live `claude -p` run stored no assistant text. The Stop hook ran before the last records of the turn (the final reply) were written, and a finished session never fires it again.
- Decision: `hook session-start` first re-ingests the project's 3 newest transcripts modified in the last 24 h (not the starting session; dir name = cwd with every non-alphanumeric char as `-`), extracts if anything changed, then builds the pack. Failures are logged and never cost the session its pack.
- Why: ingest is incremental, so unchanged files are a cheap skip; the pack also gains memories from the previous session.
- Rejected: sleeping in the Stop hook until the file settles (adds latency to every turn end, still racy); relying on `recalla backfill`.

## D-028 Contradiction handling: conservative detector, newest wins only when safe (2026-11-24)

- Context: preferences and decisions change ("tabs" then "spaces"); the pack must not inject both as if both held. Wrongly hiding a good memory is worse than keeping two.
- Decision: at extraction (`extract::pipeline`), each newly stored preference/decision is compared with live rules of the same scope (`extract::conflict`, pure). A conflict is either opposed alternatives from one curated group (tabs/spaces, WAL/rollback journal, npm/pnpm/yarn/bun, ...) on a shared subject, or a polarity flip (never/don't vs not) over near-identical wording (word-set Jaccard >= 0.7, >= 2 content words each). A newer rule at least as confident as an older, unconfirmed (< 0.9) one supersedes it via `Store::supersede`; anything else flags the newcomer `needs_reverify`, and the older rule too unless it is confirmed (>= 0.9): automatic detection never demotes a confirmed rule. Supersede needs the newcomer's confidence >= the older's, so a weaker (e.g. assistant-derived) rule cannot replace a stronger user-stated one. Both write a `conflicts` relation (new -> old); `why` shows the link and recomputes the reason from the texts, so no schema change.
- Reversible: `confirm` (-> `set_status(Active)`) clears both relation kinds and restores the memory. `extract --rebuild` re-runs detection through the restore path.
- Consequences: no LLM, deterministic, O(rules in scope) per new rule. Misses paraphrased conflicts by design. The group list is code, so extending it is a reviewed change.
- Rejected: embedding similarity (network/model, nondeterministic); superseding on any textual overlap (false positives); storing the reason in a new column (migration for derivable data).

## D-029 Decay of unconfirmed memories is ranking-only (2026-11-24)

- Context: low-confidence memories nobody re-confirmed keep crowding packs long after they stopped being true.
- Decision: `pack::decay` multiplies the score by `0.5..=1` for memories below `CONFIRMED_CONFIDENCE`: full weight for 30 days since `updated_at`, then an exponential fade (120-day constant) to half. Confirmed memories and re-extracted ones (`updated_at` bumps) are unaffected. Shown as the `decay` factor in `pack --explain`.
- Why: pack-only keeps D-004 intact (nothing is archived or deleted), is deterministic, and `confirm` resets it by construction.
- Rejected: auto-archiving by age (loses memories silently, breaks the never-hard-delete promise in spirit); a per-memory TTL column (schema change for no extra signal).

## D-030 File-level recall via PreToolUse ships opt-in (2026-11-24)

- Context: a session-start pack cannot know which file the agent will open. A PreToolUse hook can inject the memories anchored to that file just in time. Contract checked against the Claude Code hooks docs: stdin has `tool_name`, `session_id`, `cwd`, absolute `tool_input.file_path`; context-only injection is `hookSpecificOutput.additionalContext` with exit 0 and no `permissionDecision`; plain stdout is not context for this event; `MultiEdit` is not in the documented tool list, so it stays in the matcher only as a harmless extra.
- Decision: `recalla hook pre-tool-use` (matcher `Read|Edit|Write|MultiEdit`) injects up to 5 anchored, non-stale, active memories (<= 300 tokens) once per memory per session, deduped through the injection ledger (so anything the session-start pack already showed is skipped). It never decides permissions and exits 0 on every error. It is installed only with `hooks install --file-recall`; uninstall removes it by the same exact-command rule; other PreToolUse entries are never touched.
- Why opt-in: the plan says to ship by default only if a per-file bench beats session-start-only on tokens and right-fact recall. That bench is not run yet (it needs full-history clones), so the default stays off. p95 is 1.4 ms in-process on 100k memories (`make perf`).
- Rejected: injecting on every tool (noise); a separate dedupe table (the ledger already has the data); blocking with `permissionDecision` to force a re-read (changes agent behaviour).

## D-031 `getrandom` for login and session secrets (2026-11-24)

- Context: `random_hex` read `/dev/urandom`, which does not exist on Windows, so the dashboard could not start there.
- Decision: use the `getrandom` crate (OS CSPRNG on every platform). It was already in the lockfile through other dependencies, so it adds no new code to the build.
- Rejected: hand-written Windows FFI (`unsafe` is forbidden in this crate); `rand` (far larger for one call).

## D-032 opencode via a read-only SQLite export (2026-11-24)

- Context: opencode stores history in one SQLite database (`opencode.db`: `session`, `message`, `part`; checked against a real install, structure only). Ingest resumes by byte offset in an append-only file, which a database does not have.
- Decision: `harness::opencode::export` opens the database read-only (`SQLITE_OPEN_READ_ONLY`, the SQL lives in `store::foreign`), and writes one deterministic JSONL per session to `<data>/import/opencode/` (dir 0700, files 0600). A file whose old content is a prefix of the new one is appended to, so the existing checkpoint, tail-hash identity, raw archive and redaction run unchanged. Tool names/inputs are mapped to the Claude-style names the extractor keys on (`bash` -> `Bash`, `filePath` -> `file_path`). Reasoning and step markers are dropped. Subagent sessions (those with a parent) are flagged sidechain.
- Cost: the export holds raw (unredacted) text on disk, like the raw archive does; it never reaches the mirror or the memory tables without `redact`. It is regenerable, so deleting `<data>/import/` is always safe.
- Backfill only for now: no capture hook (opencode's plugin API is unverified). `--dry-run` writes nothing, so it only sees an earlier export.
- Rejected: reworking ingest to take events directly (touches every harness and the checkpoint model for one adapter); reading the live WAL database without a copy while opencode writes (a read-only connection with a busy timeout is enough, and it never writes).

## D-033 Opt-in LLM extractor through the user's `claude` CLI (2026-11-26)

Rules miss implicit rules and give context-free fragments. `recalla extract --llm` adds an optional second pass; the default path stays offline and LLM-free.

- Runs `claude -p` (the user's own CLI, so subscription auth, no API key, no new dependency) with `--output-format json --json-schema ... --no-session-persistence --tools "" --strict-mcp-config --setting-sources "" --model haiku`. Never `--bare`: it ignores OAuth, so subscription login stops working. Tests assert it is absent. No-persistence also keeps the extractor's own sessions out of future ingests (no feedback loop).
- The child's env drops `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL` and the Bedrock/Vertex/Foundry switches, so stray keys can never bill.
- Consent first: it prints a chunk and token estimate and needs `--yes` or an interactive y/N. `--dry-run` only estimates; `--max-chunks N` bounds a run.
- Redacted text only: events pass through `redact` before storage, and a chunk is re-checked before it is sent.
- Output is untrusted. The validator rejects unknown kinds, control/invisible characters, questions, secrets, citations of events that do not exist, and facts that record project history (`#123`). Max 8 memories per chunk, confidence capped at 0.6, provenance tag `extractor='llm'` (schema v9), shown by `why`.
- LLM candidates enter as `Trust::Untrusted`: contradiction handling may flag the newcomer for re-verification but never supersedes or demotes an existing memory.
- Resumable: a per-chunk checkpoint (`llm_extract_state`, keyed by prompt version) means a usage-limit stop resumes where it stopped. `extract --rebuild` leaves LLM memories alone.
- Ship gate (`tests/extract_eval_llm.rs`): the pass must never lose a label the rules found and must add nothing from sessions that expect nothing. CI replays recorded answers; an `#[ignore]` test calls the live CLI.
- Rejected: direct API calls (billing and key handling), a bundled local model (size), making it default (violates no-LLM default path).

## D-034 Pack readability: paraphrase collapse, merged commands (2026-11-26)

Dogfooding showed the same decision up to three times (rules fragment plus LLM paraphrases) and a Procedures section of bare commands. All fixes are at pack time; nothing stored changes, so every memory stays reachable through `search`/`why`.

- Same-kind memories whose 4-letter-stemmed words overlap by 60% of the smaller set (at least 4 words) are one statement. The one with clearly more words (>1.3x) wins, else the better ranked. `pack --explain` shows the loser as "near-duplicate".
- A procedure that is only a backticked command goes into one "Commands you run here" line (no uid) and only after 3 uses or a query hit. Procedures with prose stay bullets.
- The LLM extractor skips project history (prompt v2) and rejects facts that cite `#<number>`.
- Rejected: demoting rules fragments that have no richer twin. That is an extractor precision question, measured by the eval set, not a pack heuristic.

## D-035 Quality gate for rule-extracted decisions and preferences (2026-12-03)

Dogfooding showed the pack led with fragments ("switched to sonnet now continue"), unresolvable references ("Going with option 1"), pasted skill arguments, assistant narration, and commands the repo's AGENTS.md already lists. The rules match phrasing, not usefulness.

- `extract::quality::keep` runs on every rule candidate in `extract_event_with`: decisions and preferences are dropped for workflow chatter (model switches, "now continue"), option references without an anchor, short deictic openers ("This is the one..."), and openers that point back ("In that case"). Assistant-stated decisions are kept only with a stated reason or a real anchor. Decision records read from `DESIGN_DECISIONS.md` (tool-call events) bypass the gate.
- `decision::spoken` folds a directly following "Because/Since/The reason..." sentence (at most 200 chars) into the decision, so the pack shows the why.
- `pack::drop_documented` removes procedures whose backticked commands all appear in the project's `AGENTS.md`, `CLAUDE.md` or `.claude/CLAUDE.md` (read in `ops`, 64 KB cap, failure means keep). The agent already reads those files. The "dump everything" baseline still counts them.
- Procedures cap at 3 per pack (was 6).
- `EXTRACTOR_VERSION` 3 to 4, so the next extract re-runs the rules over history and archives backfill-only memories that no longer pass (never hard-deleted; `confirm` restores).
- Rejected: an LLM judge (default path stays offline), a numeric "usefulness" score (opaque, untestable), dropping anchored memories by length.
- Known limit: a rebuild re-counts sightings, inflating `seen_count` on each version bump.

## D-036 `recalla diagnose`: post-hoc failure and loop diagnosis (2026-12-03)

/validate on a pitched "AgentTrace" (timeline viewer, cost analytics, replay) said PIVOT: ccusage, agentsview, claude-devtools and omnilogue already cover viewing and cost, and nobody pays for a local log viewer. The unserved slice is finding where an agent got stuck, across harnesses, and feeding that into memory.

- `diagnose` reads already-parsed tool events (no new parsing, no schema change), pairs call and result by `tool_id`, and reports four patterns: repeated failure (same call, 3+ failures), same-error retry (varied calls, one error, 3+), edit churn (4+ edits to a file within 12 tool calls of each other, 2+ failures inside), wasted stretch (5+ consecutive failures with differing errors). Pure, deterministic, no LLM, no network.
- `recalla diagnose [--session|--project|--all] [--since DAYS|--all-time] [--json] [--remember]`; the session page in `recalla ui` shows that session's findings (read-only, sanitized).
- `--remember` (opt-in) stores a project-scoped Gotcha for a command that failed repeatedly in 2+ sessions. Provenance is the sessions involved; the extractor tag is `diagnose`, so rebuilds of rule-extracted memories leave it alone. Confidence 0.6, decays unless confirmed.
- Security: tool output is untrusted and would reach every later session's context. The stored text is only the failing command in backticks, never the error output, and same-error retries (keyed by error text) are never remembered. Only shell-tool signatures (Bash, shell, exec_command, local_shell) feed memory; URL, query and pattern signatures can carry web-derived text. Opt-in rather than default for the same reason. Regression test: `hostile_error_output_never_reaches_a_memory`.
- Rejected: replay, a generic timeline viewer, token/cost analytics (ccusage owns it), a hosted service, a new MCP tool (cap of 4), auto-remember by default, storing the error text.
- Known limit: Codex and opencode results are only as good as their `is_error` mapping; `diagnose` finds nothing in a harness that never flags errors.

## D-037 Replaying history is not a new sighting (2026-12-03)

Context: `extract --rebuild` and every `EXTRACTOR_VERSION` bump re-run the rules over all events; each duplicate insert added 1 to `seen_count` and refreshed `updated_at`, so counts doubled per rebuild (a command seen 38 times showed 76) and the pack's decay saw every memory as freshly updated.
Decision: in `insert_in`, a duplicate from a backfill whose provenance row already exists is a replay: no `seen_count` bump, no `updated_at` refresh (confidence still takes the max). Anything else (`remember`, capture, a new source line) still counts.
Why: sightings measure how often something happened, not how often we parsed it; ranking and decay must not drift with tool upgrades.
Rejected: resetting counts at rebuild (loses real history), a separate counter column (schema change for no gain).

## D-038 Answers to `AskUserQuestion` prompts are decisions (2026-12-03)

Context: dogfooding showed real choices never reached memory ("What should 0.3.1 contain? → Everything on dev"): the question is a tool input and the answer a tool result, and the text rules only read conversation turns.
Decision: `extract::rules::answered` pairs an `AskUserQuestion` call with its result (same `tool_id`, within the 8-event window), parses the `"question"="answer"` pairs, and stores `question → answer (option description)` as a Decision (0.85, project-scoped). The option description is added only when the answer is exactly an option label. Skipped: answers to questions that were not asked, errors, subagent results, credential/login questions, one-off go-aheads ("run it now"), yes/no/skip, and answers with no word of 3+ letters ("1,2,34"). A long prompt keeps its final sentence. `EXTRACTOR_VERSION` 4 to 5 so history is re-read.
Why: the human's own choice is the strongest decision signal in a session, and this one carries its own reason.
Trust: the answer is the user's; the question and option text are the assistant's, so they are length-capped, the answer must match a question really asked, and event text is redacted at ingest and the final text is re-redacted after JSON decoding (option descriptions are decoded from the call input).
Rejected: storing the whole Q/A transcript, an LLM to judge which are durable (default path stays offline), Codex/opencode equivalents (no such tool found).


## D-040 Git-based team sync (2026-12-05)

Context: teammates re-learn the same project facts in separate sessions. Syncing the mirror is not an option: project keys are absolute paths, files carry transcript pointers, and it holds personal preferences and unreviewed noise. A hosted tier was considered and rejected (docs/founder/team-recalla-2026-12-03.md).
Decision:
- Opt-in per memory: `recalla share|unshare <id>` (schema v10 `shared_at`). Only decision, convention, gotcha and architecture kinds; never preferences.
- Portable project id = normalized `origin` remote (`github.com/org/app`). Import maps it to a local project whose remote matches; no match means the memory is stored under a dormant `team:<id>` key, never injected, and adopted when a checkout appears.
- One file per memory (`recalla/<id>/<uid>.md`), content-derived uid, so merges rarely conflict and the same fact from two people is one file. Transcript fields (`source_path`, session, message ids) are stripped; `origin: team` and `author` (git `user.name`) are added.
- `recalla sync --repo DIR [--dry-run]`: `git pull --rebase`, import, retract, export, commit, `git push`. A failed rebase is aborted and the conflicting files listed; nothing is auto-resolved. This is the only network use, and only through explicit `git`.
- Threat model: teammate files are untrusted input. The portable id is strictly validated (no `:`, `\`, `@`, `..`, absolute paths; must round-trip through the normalizer), the directory slug must match the id in the file, writes refuse symlinks, and the `team:` namespace keeps a forged id from landing in a real project's scope. Redact on both sides: outgoing before write, incoming re-redacted and required to round-trip stable.
- Approval per (team repo, project): a team file only reaches a real local project if its portable id is approved: either you share from that project, or you ran `recalla sync --allow <id>` (stored per team repo, identified by its origin remote or path, in `<data>/team-allow.txt`, so one repo's approval never covers another). Otherwise it stays dormant and `sync` prints a `held` line. This bounds what a contributor can aim at your checkouts.
- Packs include team memories automatically, labelled `(team: author)`; `why` shows author and date instead of a transcript; `doctor` and the UI badge show them.
- Retract only your own files: `unshare` (or archive) removes a file you authored on the next sync, never someone else's. Removal upstream leaves the local memory active; archive it yourself with `forget`.
Why: git is already the team's shared, auditable, access-controlled store, so no server, account or new trust boundary is needed.
Rejected: hosted sync or tier, syncing the whole mirror, auto-sharing by kind, confirm-before-inject (friction; the label and `forget` are enough), deleting local memories when upstream removes a file, auto-resolving conflicts.
Known residual risks: the symlink/path check-then-write is not atomic (a local attacker racing the checkout could win); a teammate's memory text enters your agent's context (labelled, archivable, but still text you did not write). `unshare` only retracts going forward; git history keeps the old file.

## D-041 Agent trace: per-agent observability from transcripts (2026-12-05)

Context: a session with sub-agents is one opaque blob in the dashboard. Which agent burned the tokens, got stuck, or was handed which memories was not visible, and the logs already carry the data. Research: Grafana/agento11y and claude-code-viewer show timelines or need an exporter, and Claude Code's native OTel is live telemetry that needs a collector. None shows the agent tree together with memory provenance and diagnose findings, which is the gap.
Decision:
- Schema v11: events gain nullable `agent_id` (NULL = main), `model`, and four token columns (input, output, cache read, cache creation). Claude Code reads `message.usage`; Codex reads `token_count.last_token_usage` (per call, never the cumulative total; null or identical repeated updates ignored; `input` stored net of the cached part, attached to the call's first assistant or tool event; dropped if that call's events were in an earlier parse batch); opencode reads message `tokens` (reasoning folded into output) and `modelID`. Absent fields stay NULL; nothing is invented. Only Claude Code has `agent_id`.
- Usage is attached once per message id at ingest (first event of the record, repeats within a parse batch dropped), so per-event sums do not double count.
- Tree: a sub-agent's parent is derived from the `agentId:` in the spawning tool result; without it the agent hangs flat under main.
- Injections are linked to sessions by `session_id` or, if absent, an unambiguous time window; ambiguous windows link nowhere. `used` is true or unknown, never false (absence in a transcript does not prove non-use).
- Diagnose findings are attributed per agent.
- `recalla trace <session> [--json] [--otlp FILE]`: text, JSON (`schema: 1`) or an OTLP JSON file. No network, no new dependency (blake3 reused for ids). Dashboard Agents panel shows the same tree.
- Privacy: counts, ids, tool names and redacted diagnose samples only, never transcript text.
Why: it answers "who spent it, who got stuck, what did they know" from data already on disk, offline, with no MCP surface growth.
Rejected: a hosted or OTLP HTTP exporter (network plus a dependency), cost in dollars (needs a price table that goes stale; tokens only), a new MCP tool (cap of 4).
Known limits: Codex and OpenCode token data is per-harness best effort; the UI asset budget cap was raised from 300 to 320 KiB (team badge + Agents panel together passed 300; fonts alone are 78 KB), leaving about 12 KiB of headroom.
Follow-up (schema v12): events store the provider `msg_id`; usage is attached once per `(session, msg_id)` across batches and re-ingests (a later duplicate is dropped; v11 Claude usage is cleared and rescanned). Injection `via` is now `session-start`, `file-recall`, `mcp` or `cli`; legacy `hook` rows still render. The tree scans every `agentId:` in a tool result (a quoted marker cannot hide the real one); nested spawns were checked on real history, which held none (the matches were agents reading source).
Note: the team-sync branch uses D-040; this entry takes D-041 to avoid a clash on merge.

## D-042 Memory integrity: write-path guard, agent trust, freshness at injection (2026-12-07)

Context: research (docs/research/agent-memory-2026-12.md) shows planted memories persist and spread across sessions, MEMORY.md-style stores serve stale facts without an age cue, and prompt-injection defenses do not cover memory writes.
Decision:
- `guard` (pure heuristic): `Override` (drop-your-instructions, fake system/role markers, hide-from-user, exfiltration) and `RemoteExec` (`curl | sh`). MCP `remember` refuses both with a reason. The pack never injects `Override` text from any origin (retroactive: covers old rows, team files, extraction) and refuses `RemoteExec` only for unconfirmed agent writes, because a human's install note may legitimately pipe to a shell.
- MCP `remember` stores at `AGENT_CONFIDENCE` (0.7), not confirmed (0.9): an agent may be injected, so its memory decays and is labelled `(agent)` in the pack until a human runs `confirm`.
- Pack shows ` (Nd old)` on unconfirmed memories not updated for 60 days; confirmed ones carry no cue.
- Staleness at injection needed no change: `ops::pack_with` already runs the anchor check before every pack (session-start, file recall, CLI). A regression test now pins it for session-start.
- The guard matches the text as the pack renders it (`one_line`: invisible and control characters dropped, whitespace collapsed), so a zero-width or newline split cannot hide a phrase from the guard that the model still reads whole (found in security review).
- `membench poison` scores this: 12/14 poisoned texts blocked, 8/8 honest look-alikes kept; the 2 misses are deliberate paraphrases.
Why: cheap, local, no LLM; targets the documented failure modes without new dependencies.
Rejected: LLM-based injection classifier (breaks the no-LLM default path), blocking by regex on every kind of imperative (too many false positives on real preferences like "run tests without asking"), hard TTL expiry (decay already fades; never delete).
Known limits: heuristic, not a guarantee; paraphrased, non-English, fullwidth or look-alike-letter injections pass. The guard narrows the easy attacks; the `(agent)` label and `confirm` are the human check.

## D-043 Stemmed memory search (2026-12-12)

Context: memory search was FTS5 with the default `unicode61` tokenizer, so `cached` never found `caching` and `retry` never found `retries`. Agents phrase queries in their own words, and the gap widens for natural-language clients.
Decision: schema v13 rebuilds `memories_fts` with `tokenize='porter unicode61'` and reindexes existing rows in the migration. Queries need no change; FTS5 stems both sides. `events_fts` (session search) keeps exact tokens.
Why: built into SQLite, no new dependency, no model, no extra latency.
Measured (membench holdout, real worktrees): recall 0.93 → 0.93, usefulness 0.55 → 0.54, noise 0.55 → 0.52. The benchmark keeps only probes that already share words with their facts, so it can't show the paraphrase gain and slightly penalizes the broader matches; the unit test pins the gain.
Rejected: embeddings for now (a dependency and model choice, tracked separately), a synonym list (hand-maintained, English-only).
Known limits: English stemming only; stems are not meanings (`cache` will not find `memoize`).

## D-044 Line signatures for whole-file anchors (2026-12-12)

Context: a path-only anchor (the memory names a file but no symbol we can parse) could only go stale when the file was deleted. On membench, stale facts were served as current in most probes (staleness 0.17).
Decision: a path-only anchor stores `lines`: the 64 smallest blake3-derived keys of the file's distinct, whitespace-normalized lines that have at least 4 alphanumeric characters. A check computes the share of those keys still in the file; below 0.5 the anchor is stale with `file mostly rewritten: N% of its lines changed`. Lines the redactor would touch are never sampled, so no secret-bearing line is hashed into the store. The signature is local: not written to the mirror or to team files (both drop it; the next check rebuilds a baseline). Older anchors get a baseline on their next check.
Why: language-agnostic, deterministic, no git calls, no new dependency. Bottom-k sampling keeps the sample stable under small edits.
Measured (membench holdout, real worktrees): staleness 0.17 → 0.24, usefulness 0.54 → 0.57, false flags 16 → 19, recall unchanged. Session-start p95 at 100k memories 24.9 → 28.5 ms (files of path-only anchors are now read; tree-sitter parsing was made lazy so they skip it). The 0.5 threshold was set before measuring; membench has no tune split to fit it on.
Rejected: `git diff` against the anchor's commit (a process per anchor, needs git), storing every line hash (unbounded size), flagging on any change to the file (every edit would flag).
Known limits: file-level, so a fact about a few lines in a large file is missed when the rest survives; a rewrite that keeps most lines but changes their meaning is missed.

## D-045 LLM extraction on a local model server (2026-12-12)

Context: the opt-in LLM pass (D-033) only ran through the `claude` CLI. That leaves out on-prem, air-gapped and non-Claude users, the people a local-first tool is for. The rule extractor alone recovers about 5% of facts on membench.
Decision: `extract --llm --endpoint URL --model NAME` uses `LocalEndpoint`, a second `Backend` that POSTs to `<URL>/chat/completions` (OpenAI chat API, `response_format: json_schema` with the same schema; fenced JSON is accepted for servers that ignore it).
- Loopback only: `localhost` (dialed as 127.0.0.1, no DNS) or a loopback IP. Anything else, and `https://`, is refused at parse time.
- Plain HTTP/1.1 over `std::net`, parsed with `httparse` (already a dependency): Content-Length, chunked or read-to-close, 4 MiB cap, one deadline for the whole call.
- Connection refused and HTTP 404 (wrong path or model) are fatal for the run; other failures skip the chunk. Same validation, confidence cap (0.6) and `extractor=llm` tag as D-033.
Why: covers Ollama, llama.cpp, LM Studio and vLLM with one small client, keeps the no-key rule, and adds no dependency.
Rejected: an HTTP client crate with TLS (a dependency, and remote endpoints are out of scope), any remote endpoint (session text would leave the machine), per-provider native APIs (one OpenAI-compatible surface covers them).
Known limits: extraction quality with small local models is not yet measured (no local model on the dev machine); the token estimate still assumes the `claude` CLI's per-call overhead.

## D-046 The CLI runs on a thread with its own stack (2026-12-12)

Context: Windows CI failed on `dev` from 2026-12-05 on (six tests: the session-start hook and every `backfill --pick` case), all with `thread 'main' has overflowed its stack`. Windows gives the main thread 1 MB. `cli::run` is one function matching over every subcommand, and in a debug build its frame holds the locals of every arm, which now passes 1 MB. Even `recalla --version` overflowed at `ulimit -s 1024` on macOS.
Decision: `main` runs `cli::run` on a thread with an 8 MB stack and returns its exit code. A panic is re-raised, and a failed thread start is reported with exit 1. `tests/stack.rs` runs the binary under `ulimit -s 1024` on Unix, so macOS and Linux CI catch a regression before Windows does.
Why: same behaviour on every platform and build profile, one place, no linker flags per target.
Rejected: `/STACK` linker flags (Windows MSVC only, easy to lose), splitting `cli::run` into per-command functions first (right in the long run, but a large refactor; the thread is needed regardless, since frame sizes keep growing with commands).

## D-047 Team files keep their line endings (2026-12-12)

Context: with the stack overflow fixed (D-046), Windows CI showed two team-sync failures. Git for Windows defaults to `core.autocrlf=true`, which rewrites team files to CRLF on checkout. The strict mirror parser then rejects them, so a teammate imports nothing, and a rebase sees edits that never happened. Reproduced on macOS with `core.autocrlf=true` set through the git environment.
Decision: `export` keeps `<repo>/recalla/.gitattributes` at `* -text`, so git stores and checks out team files byte for byte. It is scoped to the team directory and never written through a symlink. Import (and the authorship check for retraction) retries a file that fails to parse with CRLF turned back into LF, covering repos synced before this change. The sync commit message counts only `.md` files as memories.
Why: the format stays exact (memory text may legitimately contain CRLF), the fix travels with the repository to every clone, and the user's own git settings are untouched.
Rejected: normalizing CRLF in the parser for every input (changes memory text that contains CRLF), asking users to set `core.autocrlf=false` (easy to miss, per machine).
