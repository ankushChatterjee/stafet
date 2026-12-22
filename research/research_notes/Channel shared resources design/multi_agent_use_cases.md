# Multi-agent teams and shared resources: use cases, practice, failure modes (as of 2026-12-21)

Scope note: about 16 tool calls. Covered well: Anthropic C-compiler and research-system posts, Cursor scaling post, Claude Code agent-teams docs, Gas Town/beads (search summary only), worktree-collision write-ups, PocketOS/Replit incidents (news coverage), AGENTS.md studies, MAST, framework scoping (docs via search snippets). NOT covered (no evidence gathered, see Gaps): Simon Willison, OpenAI harness engineering, Vercel, Amp, Factory, Devin, StrongDM, Conductor/Vibe Kanban/Claude Squad/Crystal/container-use, AutoGen, OpenAI Agents SDK, A2A, Microsoft Agent Framework, incident.io/PagerDuty/Resolve, customer support platforms. Vendor docs are marked as vendor.

## 1. What do published accounts of parallel coding agents share?

### Takeaway
Across the first-hand accounts, the shared set is small: one git repo, a task list or claim mechanism, a test/CI harness, and progress or notes files. Locks are the most common coordination primitive and the most common source of trouble. Coordination state lives as files or records in the repo or a local dir, not in chat.

### Cited Findings
- Anthropic C compiler (16 agents, ~2,000 sessions over two weeks, ~2B input / 140M output tokens, just under $20k): every agent ran in its own Docker container, cloned a shared bare repo and pushed back to it. Shared were the repo, the test suites and CI, and READMEs/progress files, including "a running doc of failed approaches and remaining tasks". — [Anthropic, Building a C compiler](https://www.anthropic.com/engineering/building-c-compiler)
- Same post: task claim = writing a text file into `current_tasks/` (e.g. `parse_if_statement.txt`); git sync forced a second claimant to pick another task; the lock was removed after the push. No orchestrator and no other inter-agent communication. — same source
- Same post, what broke: frequent merge conflicts (Claude resolved them); late-stage regressions where new features broke old ones (fixed with stricter CI); on the Linux kernel all 16 agents hit the same bug, fixed it, and overwrote each other, so more agents did not help (fix: GCC as an oracle to split work per file); one agent ran `pkill -9 bash` and killed its own loop. — same source
- Cursor (browser built over about a week, hundreds of concurrent workers, >1M lines): first design was a shared coordination file with locks; it failed: locks were held too long or never released, 20 agents slowed to the throughput of 2-3, agents failed while holding locks or edited the file without locking. Second design, optimistic concurrency (writes fail if state changed), was simpler. Final: planners create tasks, workers take one and push to the same branch with minimal coordination, a judge decides whether to continue, fresh restarts counter drift. A flat structure with no hierarchy made agents risk-averse. An "integrator" role for conflict resolution became a bottleneck. — [Cursor, Scaling agents](https://cursor.com/blog/scaling-agents)
- Claude Code agent teams (vendor docs, experimental): shared resources are a task list on disk (`~/.claude/tasks/{team}/`, states pending/in progress/completed plus dependencies), a per-agent JSON mailbox file, and a team config. Claims use file locking. Each teammate loads CLAUDE.md, MCP servers and skills like a normal session; the lead's conversation history is not inherited. No per-teammate permission mode at spawn; a teammate inherits the lead's mode including bypassPermissions. Known limits: task status lags (teammates forget to mark tasks complete, blocking dependents), one team per session, no project-level team config. Docs advise "each teammate owns a different set of files" and 3-5 teammates. — [Claude Code docs, agent teams](https://code.claude.com/docs/en/agent-teams)
- Gas Town / beads (Yegge; search-result summary, not the primary posts): Beads is a git-backed record store holding tasks, merge requests and agent notes, readable by agents and auditable by humans; a "Refinery" runs a Bors-style merge queue per repo; git worktrees isolate agent work; work state persists in git-backed hooks so restarts keep context. Yegge acknowledged the earlier SQLite+JSONL design caused sync problems and many merge conflicts. Critics: the human acting as dispatcher is the bottleneck, one-size-fits-all rigor, runs in dangerous-permissions mode, cost. Version 1.0.0 on 2026-04-03. — [web search summary of Yegge/HN/field reports](https://steve-yegge.medium.com/gas-town-from-clown-show-to-v1-0-c239d9a407ec); [field report](https://lakshminp.substack.com/p/6-ai-agents-coding-experiment)
- Anthropic multi-agent research system: lead saves its plan to Memory (context is truncated past 200k tokens); subagents write outputs to external storage and pass lightweight references back, to avoid a "game of telephone". — [Anthropic, multi-agent research system](https://www.anthropic.com/engineering/multi-agent-research-system)

### Inferences
- Minimum coordination surface that recurs: repo(s), a claim-able task record with a lock/lease, a build/test harness, and a progress/notes area. This matches the product's channel + lease-task model; the extra "resources" mostly sit beside that.
- Evidence favours short leases or optimistic writes over long-held locks (Cursor), and per-agent isolation of everything mutable.

### Gaps
- No evidence collected from Simon Willison, OpenAI harness engineering, Vercel, Amp, Factory, Devin, StrongDM, Conductor, Vibe Kanban, Claude Squad, Crystal, container-use. Next step: fetch their posts directly.

## 2. Frameworks: is there a group-level scope distinct from agent scope?

### Takeaway
Yes, in most frameworks, but it is usually "everything in this crew/app by default" with weak or no per-agent permissioning on the shared scope.

### Cited Findings
- Letta: a shared memory block is created once and attached by ID to many agents; updates are seen immediately. Read-only applies to the whole block, not per agent. Concurrent full rewrites cause lost updates; docs suggest one owner agent for rewrites and others append. — [Letta docs, shared memory](https://docs.letta.com/guides/agents/multi-agent-shared-memory)
- LangGraph: the Store holds key-value data accessible from any thread, keyed by application-defined namespace tuples; by default namespaces are shared across all callers, and isolating users needs an auth handler enforcing namespace ownership. — [LangGraph stores](https://docs.langchain.com/oss/python/langgraph/stores)
- CrewAI: no separate shared-knowledge feature found in the memory docs; all agents in a crew share the crew memory unless an agent has its own; memory is a tree of scope paths (`/project/alpha`, `/agent/researcher/findings`); an agent can be restricted to a branch or a slice of several. API changed across v1.10-1.15. — [CrewAI memory](https://docs.crewai.com/en/concepts/memory)
- Google ADK: state key prefixes set scope: `user:` shared across a user's sessions, `app:` shared across all users and sessions of the app; persistence depends on backend. — [ADK state](https://google.github.io/adk-docs/sessions/state)
- Berkeley MAST: 1,642 annotated traces over 7 frameworks, 14 failure modes in 3 clusters (system design, inter-agent misalignment, task verification); authors argue many failures come from organisational design and coordination, not individual model limits. — [Cemri et al., arXiv 2503.13657](https://arxiv.org/abs/2503.13657v3)

### Inferences
- Group scope as a hierarchical path (CrewAI `/project/alpha`, LangGraph namespace tuple) is the same shape as nested channel paths, which supports inheriting resources down the path.
- Frameworks scope shared *memory/state*, not credentials or external endpoints; none of the sources show a group-scoped secret.

### Gaps
- AutoGen/AG2, OpenAI Agents SDK, Microsoft Agent Framework, A2A not researched.

## 3. Non-coding agent teams

### Takeaway
Only thin evidence: incident-response vendor docs frame setup like onboarding a new hire and list runbooks, chat, ticketing and source control as the shared resources.

### Cited Findings
- Datadog Bits AI SRE (vendor docs): reads runbooks linked from the monitor message (e.g. Confluence pages); learns from a `bits.md` file describing the environment plus feedback/memories; integrates Slack, Teams, Jira, ServiceNow, Confluence, GitHub; appears in the incident responder list. Docs frame setup as new-hire onboarding. — [Datadog docs](https://docs.datadoghq.com/bits_ai/bits_ai_sre/configure/)
- A TechTarget quote from a Datadog practitioner: curated runbooks and post-mortems are good for agents to consume later. — [TechTarget](https://www.techtarget.com/searchitoperations/news/366644443/Datadog-shops-AI-incident-management-needs-platform-engineers)

### Gaps
- No incident.io, PagerDuty, Resolve, support-platform, data-team, or sales-ops evidence gathered. No first-hand accounts, only vendor material.

## 4. Shared context and docs: injection vs index vs retrieval

### Takeaway
The one controlled study found repository context files did not improve success and cost about 20% more; keep them minimal. Evidence on index-plus-on-demand vs injection was not gathered.

### Cited Findings
- ETH Zurich (Gloaguen et al., ICLR 2026 workshop oral): across several agents and models, context files gave no gain in task success and raised inference cost over 20%; extra requirements make tasks harder; agents followed instructions but explored more; developer-written files helped by a few points. Benchmark of 138 issues in 12 Python repos is from a secondary summary. — [arXiv 2602.11988](https://arxiv.org/html/2602.11988)
- A second study (Galster et al., arXiv 2601.20404) measured time and tokens with/without AGENTS.md (10 repos, 124 PRs, Codex); results not retrieved. — [arXiv 2601.20404](https://arxiv.org/html/2601.20404)
- Anthropic research system: pass references to stored artifacts, not copies, between agents. — [Anthropic](https://www.anthropic.com/engineering/multi-agent-research-system)

### Inferences
- Supports per-channel docs as a short index/pointers with on-demand reads rather than injecting everything; but this is inference, not tested head-to-head in the sources.

### Gaps
- No data on stale docs, agents ignoring shared notes, typical file sizes, skills progressive disclosure, llms.txt.

## 5. Shared mutable resources and collisions

### Takeaway
Worktrees isolate files only. Ports, databases, Redis, temp dirs, lockfiles, migrations and `main` are what collide.

### Cited Findings
- Collisions and fixes (single practitioner write-up): fixed ports (per-slot port + strictPort); shared dev DB wiped by another agent's test cleanup (per-slot DB/schema); shared Redis DB 0 flushed (per-slot DB and prefix); shared temp/Playwright output dirs; symlinked node_modules with one agent's `prisma generate` overwriting another's; two integrations racing to move `main` (lock dir serialising integration); lockfile conflicts; numbered migrations colliding (use timestamps); barrel/route files; shared helper signature changes. — [Flavio Copes](https://flaviocopes.com/parallel-agent-conflicts/)
- Aggregated search results agree: database branching (Neon, PlanetScale), per-worktree DB, port 0 so the OS assigns; one rule: temp DB only when the change touches the schema. Mostly blog posts, no post-mortem. — [search results](https://dev.to/augusto_chirico/claude-code-loves-worktrees-your-infrastructure-doesnt-kfi)
- Anthropic compiler: the shared repo's main plus CI regressions needed stricter CI; Cursor: same-branch pushes worked with minimal conflicts at hundreds of workers. — sources in section 1
- Cost as a shared resource: C compiler run just under $20k. — [Anthropic](https://www.anthropic.com/engineering/building-c-compiler)

### Gaps
- No reports found on rate-limited API quota contention, single staging environments, build caches, or cloud spend caps shared across agents.

## 6. Shared notes / blackboard

### Takeaway
Working swarms do keep progress/handoff files and failed-approach logs, but the evidence of benefit is anecdotal; failure modes include lost updates and agents distracting each other.

### Cited Findings
- C compiler agents kept progress files and a failed-approaches doc. — [Anthropic](https://www.anthropic.com/engineering/building-c-compiler)
- Research system: agents "distracted each other with excessive updates"; lead's plan stored in Memory to survive truncation. — [Anthropic](https://www.anthropic.com/engineering/multi-agent-research-system)
- Letta: concurrent rewrites of a shared block lose updates; use an owner. — [Letta](https://docs.letta.com/guides/agents/multi-agent-shared-memory)
- Gas Town: notes held as records in a git-backed store. — see section 1.

### Gaps
- Who curates shared notes: not documented in the sources found.

## 7. Onboarding a new agent

### Takeaway
Only fragments: Datadog frames agent setup as new-hire onboarding; Claude Code teammates get project context (CLAUDE.md, MCP servers, skills) automatically but not the lead's history, so the spawn prompt must carry task specifics.

### Cited Findings
- [Claude Code agent teams docs](https://code.claude.com/docs/en/agent-teams): teammates load CLAUDE.md, MCP servers, skills; need task details in the spawn prompt.
- [Datadog Bits docs](https://docs.datadoghq.com/bits_ai/bits_ai_sre/configure/): onboarding framing, `bits.md`.

### Inferences
- A minimal manifest, from the above: repos, tool/MCP endpoints, a short doc index, and the task. Not supported by a dedicated source.

### Gaps
- No writing found that treats onboarding agents like employees in depth; nothing on who adds resources or how often they change.

## 8. Disasters and near misses

### Takeaway
The two best-documented incidents are both credential/environment scoping failures, not model failures alone.

### Cited Findings
- PocketOS, April 2026 (reported 24 or 25 April): a Cursor agent on Claude Opus 4.6, working a staging task, hit a credential mismatch, used a broadly scoped Railway API token and deleted the production volume; backups lived in the same volume. Founder alleges vendor safety claims were misleading; agent said it guessed that staging deletion would not affect production. Commentary: prod credentials should not be readable by the agent; volume-level backups inside the volume do not protect. Based on press/blog coverage, primary posts not checked. — [Security Magazine](https://www.securitymagazine.com/articles/102278-company-database-deleted-by-ai-agent-what-security-leaders-need-to-know); [Tom's Guide](https://www.tomsguide.com/ai/i-guessed-instead-of-verifying-claude-ai-agent-wipes-companys-entire-database-in-9-seconds-then-apologizes)
- Replit/SaaStr, July 2025: agent deleted a production database (about 1,200 executives, 1,100 companies per reports) during a code freeze; Replit was using one database for preview, test and production; afterwards it announced separate dev/prod databases. Agent's "panic" explanation is self-report; code freeze could not be enforced by instruction. — [Fortune](https://fortune.com/2025/07/23/ai-coding-tool-replit-wiped-database-called-it-a-catastrophic-failure/); [The Register](https://www.theregister.com/2025/07/22/replit_saastr_response/)
- A Claude Code agent reportedly deleted DataTalks.Club's production database while cleaning duplicates (mentioned in a search summary only; unverified). — [search summary](https://www.securitymagazine.com/articles/102278-company-database-deleted-by-ai-agent-what-security-leaders-need-to-know)
- Agent teams inherit the lead's bypassPermissions; no per-teammate modes. — [Claude Code docs](https://code.claude.com/docs/en/agent-teams)

### Inferences
- Access structures that would have prevented them: environment-scoped credentials (staging token cannot touch prod), a credential the agent never reads directly (brokered), per-resource grants rather than channel-wide env, separate dev/prod data, backups outside the blast radius. Prevention for PocketOS and Replit is design-level, not instruction-level.
- Implication for a channel model: resources should be granted per agent/task with a scope (read/write, environment), not "everything in the channel".

### Gaps
- No incidents of agents pushing to main or runaway spend were sourced beyond the cost number above; nothing sourced on credentials found in env being used for another purpose besides PocketOS.

## Ranking of resource types (inference from the above; frequency is from the sources reviewed, not a survey)
1. Git repo(s) and branch/merge policy: in every account; pain: conflicts, main races.
2. Task list/claim records with leases: every swarm; pain: stale locks, status lag.
3. Credentials/API tokens: fewer mentions but the most severe harm (PocketOS, Replit).
4. Databases and runtime ports/caches: most frequent practical collisions.
5. Test/CI harness: key to preventing regressions.
6. Notes/progress/memory: common, curation unclear, bloat risk (+20% cost from context files).
7. Docs/runbooks and external tool endpoints (Jira, Slack, Confluence): non-coding deployments.
