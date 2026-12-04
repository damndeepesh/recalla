# Plan: agent trace observability

## Goal

Show what each agent in a session (main + sub-agents) did, what it cost in tokens, and which recalla memories it was given. Local-first, no network, no LLM. Builds on events already ingested; schema v11 adds the identity and usage the logs carry.

## Design

- Events gain nullable `agent_id` (NULL = main agent), `model`, `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_creation_tokens`. Never invent values: harnesses that do not record usage leave NULL.
- Usage lives on the FIRST event of a record, so summing events never double counts a multi-block message. Claude Code may repeat usage across records of one message id; aggregates are per-event sums, noted in the docs.
- Claude agent id: record `agentId`, else the `subagents/agent-<id>.jsonl` file name. Codex and OpenCode: no per-message usage in what recalla reads, so NULL.
- Existing data: the v11 migration resets Claude source identities, so the next ingest re-reads them and fills the new columns (replayed events are matched by source+line+seq, filled with COALESCE, never duplicated).
- All SQL in `store` (`Store::agent_traces`).

## Steps

1. [x] Ingest: schema v11, Claude agent id + usage/model capture, backfill on re-ingest, `Store::agent_traces` aggregates, tests.
2. [ ] Tree view API + UI: per-session agent tree (parent/child via the Task tool call that spawned each agent), tokens and errors per node.
3. [ ] Memory-injection link: which injected memories each agent saw (injection ledger by session + time window).
4. [ ] Diagnose overlay: failures, retry loops and churn from `recalla diagnose` attributed per agent in the tree.
5. [ ] `recalla trace --json` (stable schema) + optional OTLP export behind a cargo feature flag (default off, no network by default).
6. [ ] Docs + DESIGN_DECISIONS entry (schema v11, per-first-event usage, NULL policy, OTLP flag).
