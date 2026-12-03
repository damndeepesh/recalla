# Recalla for Teams: Founder Analysis (2026-12-03)

Idea: paid shared team memory for AI coding agents, auditable and traceable to source, on top of the Apache-2.0 local-first Recalla CLI.
Fact check on "momentum": repo has 0 stars, 0 forks, v0.3.3 (gh, 2026-12-03). The product is solid; there is no market traction yet.

## Verdict: RESEARCH-MORE (confidence 7/10). Do not build the hosted paid tier now.
Score 43/100 for the paid tier (below the 45 SKIP band; WTP and distribution are red flags). The OSS single-developer wedge scores about 5/10. Pain is real among power users, but there is no evidence a team pays, the space is crowded and funded, platforms are moving in, and Recalla has no distribution.

## Scorecard
| Dimension | Wt | Score | Evidence |
|---|---|---|---|
| Pain intensity & frequency | 15 | 6 | Real for power users (GH #109092, #85617, HN); team-level pain unverified |
| Market size, bottom-up | 10 | 5 | 36.5M pro devs (SlashData 2025, verified); team-seat TAM unknown; $8.3B derived ceiling is not a forecast |
| Willingness to pay | 10 | 2 | None verified; competitors gate audit/SSO to custom tiers |
| Competition gap | 10 | 4 | No neutral cross-agent layer found (absence of evidence); Copilot, Graphify Labs, 20+ OSS entrants |
| Timing | 10 | 6 | 68% daily agent use (JetBrains, unverified), AAIF/MCP/AGENTS.md standards, poisoning research |
| Distribution | 10 | 2 | 0 stars vs claude-mem 121K, mem0 70K; solo founder |
| Business model | 10 | 4 | Hypothesis $2-5/seat add-on (unsourced); seat ceilings $19-25 |
| Defensibility | 10 | 3 | Platform absorption risk; git + markdown substitute |
| Founder fit | 5 | 6 | Working Rust product, 88 e2e checks, provenance/anchoring design |
| Speed to MVP/revenue | 5 | 5 | Sync, redaction merge, auth, billing all unbuilt |
| YC/investor signal | 5 | 4 | Hot but crowded: YC S26 Graphify Labs, Glen, Almanac; Mem0 S24 |
Weighted: 425/1000 = 43/100.

## YC stress test
- What: shared, source-traceable memory for coding agents. Clear.
- Who needs it: eng leads on multi-agent teams. Unproven; evidence is individual power users.
- Why now: agents widely used, standards converging, memory-poisoning research. Reasonable.
- Competitors / what we understand: provenance + code anchors + local-first + neutral across harnesses. Real but unproven to matter to buyers.
- Money: weak. Users: weak (0 today).

## Kill questions
1. Do teams (not individuals) feel this pain? Unknown. Interview.
2. Does anyone pay for audit/provenance of agent memory? No evidence.
3. Can platforms ship it as a checkbox? Partly already (Copilot Memory, repo-scoped, shared, 28-day expiry; GitHub changelog 2026-01-15, verified).
4. Is git-committed markdown enough? For many, yes (HN 2025-12-30, Substack 2026-05-15).
5. Can a solo founder reach 100 team users? Not today.

## Market size
Bottom-up inputs: 36.5M pro developers (SlashData 2025-05-02, reported, verified); W. Europe 9.5M, N. America 9.5M, South Asia 7.5M (same). Seat benchmarks: Claude Team $20 annual / $25 monthly (verified), Copilot Business $19, Enterprise $39 (GitHub docs, undated).
Derived ceiling: 36.5M x $19 x 12 = $8.3B/yr if every pro dev paid one seat. Not a forecast; the true team-memory SAM is unknown (no sourced count of companies with 10-500 engineers).
Top-down (estimated, snippet only, low trust): AI code assistants $4.2B-$8.1B 2025; agent memory about $1.2B 2025 (Intel, MarketIntelo).
Regions: US/EU/UK likely first for pricing and compliance; EU AI Act high-risk logging duties slipped to 2027-12-02 (Regulation 2026/1744) and mostly do not apply to coding assistants; India DPDP main duties 2027-05-13. Regional pricing power: unknown.
Confidence: Low.

## Competitors (matrix, top 5 + others)
| Product | Stars | Funding | Team memory | Audit/SSO |
|---|---|---|---|---|
| claude-mem | 121,456 | unknown | TeamBrain (unverified) | unknown |
| Mem0 | 69,980 | $24M (verified) | not listed | Custom tier |
| Supermemory | 32,028 | $2.6-3M seed | 1-3 seats low tiers | audit not listed |
| Cognee / Graphiti(Zep) | 33.8K / 33.3K | $7.5M seed (verified) / unclear | n/a | Enterprise |
| Letta | 25,633 | $10M seed 2024 | Teams Pro $20/seat | SSO Enterprise |
| Copilot Memory | n/a | GitHub | repo-shared, 28-day expiry | plan-based |
| Graphify Labs (YC S26) | unknown | YC | "shared context of codebase" | unknown |
Others, unverified: ByteRover, Basic Memory, CodeRabbit learnings, Cline memory bank, Cursor Team Rules, Augment, Greptile ($25M A), Qodo ($70M B, verified), Memmo, Kage.
Weak spots across the field: audit/SSO gated to enterprise; native memory per-user or per-repo, not cross-agent; memory has no review/refresh control (openai/codex #27121).

## Customer evidence
Pain: "I keep re-explaining the same project details" (anthropics/claude-code#109092, 2026-11-11); "a single bad inference became a durable 'fact'" (#85617, 2026-08-10, verified); "I add to my team's CLAUDE.md multiple times a week" (HN 46256684, 2025-12-13).
Counter: "AGENTS.md, CLAUDE.md, ADRs usually enough" (Substack 2026-05-15); committed agent files "personal" (HN 46429111).
WTP: none verified. No Reddit access, no buyer interviews.

## Money & YC signal
Mem0 $24M (2025-10-28), Cognee $7.5M seed (2026-02), Supermemory ~$3M seed, Greptile $25M A, Qodo $70M B (2026-03-30). YC: Mem0 (S24), Graphify Labs, Glen, Almanac (S26), Sona8 (F26). No memory/company-brain item in the YC Winter 2027 RFS. Investor theses: not found. Conclusion: validated and heating up, not empty.

## Business model hypothesis
Open core: local CLI stays Apache-2.0; paid = hosted team sync, review workflow, audit export, SSO. Price anchor $15-30/seat is capped by bundled seats; a memory add-on may realize far less ($2-5/seat is a red-team guess, unsourced). Unit economics: unknown; no CAC data. Conversion for dev tools: no disclosed rate (1-3% is a low-trust blog).

## Moat
Honest: speed, focus, and the provenance/anchor design. No structural moat. Platform absorption is the main threat.

## Risks
Platform absorption (high), no distribution (high), git+markdown substitute (high), shared-memory attack surface incl. poisoning and secret leakage via teammate sessions (medium-high, needs a threat model), sync complexity (SQLite/mirror merge conflicts, per-person redaction) (medium).

## The wedge
Do not start with teams. Start with memory you can trust: provenance, `check` (flag memories whose anchored code changed), `confirm`, `forget`. That targets the bad-inference/stale-memory pain, which is visible in public issues. Team sync comes second, as a serverless git-based mirror (already on the roadmap), free, used to measure whether teams want sharing at all.

## 90-day validation plan (kill date 2027-03-03)
1. Weeks 1-4: ship the free git-based team sync experiment; publish via a self-hosted Claude Code plugin marketplace; Show HN / Claude Code community launch (HN lift is modest: mean +289 stars/week, arXiv 2511.04453).
2. Weeks 1-6: 12-15 interviews with eng leads on multi-agent teams. Ask: how do you share agent context today, what went wrong, what would you pay to fix it.
3. Pass: 3 teams use sync unprompted for 4 weeks AND 1 team pays or signs an LOI. Also: 300+ stars and 25+ weekly active installs by day 60.
4. Fail: any threshold missed at day 90 means stay free OSS single-dev tool; no hosted tier.

## Red team & pre-mortem (answers)
- Feature not company: accepted as risk.
- Git blame is the audit trail: partially rebutted (blame shows who edited a file, not which agent inferred a fact); still unproven for buyers.
- Stars are not WTP; market figures top-down: accepted, labelled low confidence.
- $2-5/seat add-on: accepted as hypothesis.
- Missed competitors (CodeRabbit learnings, Cline, Cursor rules, Tabnine, etc.): listed as unverified.
- Gate tightened per red team: usage plus a token payment, not interviews alone.
Pre-mortem: platform ships shared memory in base seat; no distribution; git markdown was enough; a poisoned or leaked shared memory kills trust; bigger context windows reduce need.

## Unknowns
Team-level WTP; count of companies with 10-500 engineers; regional pricing power; SOC2/ISO 42001/NIST audit-trail expectations for coding agents (scout hit quota, not researched); JetBrains 2026 primary figures (403); Cursor, Letta (partial), Augment pricing; claude-mem TeamBrain details; Reddit voice.

## Sources (type: R reported, E estimated, D derived)
SlashData 2025-05-02 R https://slashdata.co/post/global-developer-population-trends-2025-how-many-developers-are-there | Mem0 TechCrunch 2025-10-28 R https://techcrunch.com/2025/10/28/mem0-raises-24m-from-yc-peak-xv-and-basis-set-to-build-the-memory-layer-for-ai-apps | Cognee 2026-02-19 R https://www.cognee.ai/cognee-raises-seven-million-five-hundred-thousand-dollars-seed | Qodo TechCrunch 2026-03-30 R https://techcrunch.com/2026/03/30/qodo-bets-on-code-verification-as-ai-coding-scales-raises-70m/ | Copilot Memory 2026-01-15 R https://blog.github.com/changelog/2026-01-15-agentic-memory-for-github-copilot-is-in-public-preview/ | Claude pricing R https://claude.com/pricing | Graphify Labs R https://www.ycombinator.com/companies/graphify-labs | #85617 R https://github.com/anthropics/claude-code/issues/85617 | #109092 R https://github.com/anthropics/claude-code/issues/109092 | Digital Omnibus 2026-07-27 R https://www.lewissilkin.com/insights/2026/07/27/the-digital-omnibus-on-ai-enters-into-force-today | AAIF 2025-12-09 R https://www.linuxfoundation.org/press/linux-foundation-announces-the-formation-of-the-agentic-ai-foundation | Memory poisoning preprint 2026-06 R https://arxiv.org/abs/2606.04329 | HN effect 2025-11 R https://arxiv.org/abs/2511.04453 | GitHub stars via gh 2026-12-03 R (claude-mem, mem0, supermemory, recalla) | Market reports E: https://www.marketsandmarkets.com/PressReleases/ai-code-assistants.asp, https://www.intelmarketresearch.com/ai-agent-memory-platform-market-46977 | Pricing pages fetched 2026-12-03: mem0.ai/pricing, getzep.com/pricing, supermemory.ai/pricing, github.com/features/copilot/plans, langfuse.com/pricing. D: $8.3B ceiling = 36.5M x $19 x 12.
Unverified (not used as headline): JetBrains 68% daily (403), Augment 2026 valuation, OpenAI-Instant acqui-hire, Zep funding total.
