# AI agent platforms: how teams share repos, secrets, environments, knowledge and network access with agents (state as of Dec 2026)

Method note: gathered 2026-12-21 with ~25 web calls. Most docs pages carry no dates, so "as of fetch date" is used. WebFetch summaries were produced by a small model, so exact wording should be re-checked before quoting. Two oddities: `cursor.com/docs/cloud-agent*` now 308-redirects to `docs.grok.com/build/agents-window/cloud-agent*` (a page titled "Grok Build" that still has Cursor-branded paths, a Cursor GitHub App and `cursoragent@cursor.com`); `developers.openai.com/codex/cloud/environments` redirects to `learn.chatgpt.com/docs/environments/cloud-environment` (marked "Codex Cloud (Legacy)"). I did not verify the corporate relationship behind these redirects. Treat the Cursor findings as "Cursor cloud agent docs as currently served under the Grok Build name".

## 1. What unit are resources attached to, and how are they added? (per product)

### Takeaway
There is no single unit. The common pattern is a three-tier stack: org/team-wide settings → a named, reusable **environment** (repo or repo-group scoped) → per-session overrides. Devin, Cursor, Claude Code cloud and Codex all converge on "environment = saved VM image + env vars + secrets + network policy, reused by every task". Per-repo vs org scope confusion is a recurring pain point.

### Cited Findings
**Devin (Cognition)**
- Secrets have five scopes: Organization (global; usable by all members in all future sessions), Personal (only sessions you create; invisible to other members and admins), Bot-specific (a Devin Bot's own Secrets page), Repo-specific (added in the repo's blueprint editor "Secrets" tab; available to blueprint steps during snapshot builds and when Devin works in that repo; never written into blueprint or snapshot), Session-specific (only the current session unless "Save for future sessions" is ticked). — [Devin Secrets](https://docs.devin.ai/product-guides/secrets) (fetched 2026-12-21, undated)
- Add flow: Secrets page or Settings → Resources → Secrets; one at a time or "Bulk add secrets" (.env up to 2 MB or pasted KEY=value). Types: Key-value, Cookie, TOTP. "Redact value" on by default (a redacted value cannot be shown again). Optional "Require approval before each use" for org/personal secrets (off by default). Encrypted at rest. — same source
- Default Member role includes "Manage secrets", so any member can create, edit and delete global secrets; Enterprise can change this with custom roles. — same source
- Mid-session: Devin can request credentials in the conversation; a session secret applies only to that session unless "Save for future sessions" is selected, and Devin can preselect that option, so users should check it before sending. — same source
- What Devin receives: secrets are bound as environment variables "only when needed", not exported into every shell; in the browser Devin types the value directly. — same source
- Environment = Linux VM snapshot; each org has one active snapshot per platform; every session boots a fresh copy; in-session changes do not persist. Set up by asking Devin (it proposes a blueprint as suggestion cards you approve) or by writing declarative YAML "blueprints". Needs SCM connection under Settings > Connections; on enterprise plans an admin must also assign repos to each org under Settings > Repositories. Sensitive values go in the blueprint editor's Secrets tab and are referenced as `$VAR`; "Devin can't discover credentials on its own". Enterprise has a 3-tier hierarchy for environment config. — [Devin repo setup](https://docs.devin.ai/onboard-devin/repo-setup)
- Knowledge: Settings → Resources → Knowledge → Create knowledge; each item has a Trigger Description (when to recall), content, optional `!macro`. Pinning: none (retrieved when relevant), a specific repo (always used there), or all repos. Nested folders, per-user enable/disable toggles, org scope default, enterprise-wide scope in the primary org, "Promote to Enterprise". Auto-suggested knowledge is generated from chat feedback, editable/dismissable. **Page states Knowledge is deprecated and being auto-migrated to "Skills in Plugins".** — [Devin Knowledge](https://docs.devin.ai/product-guides/knowledge)
- Playbooks: only mentioned in passing on the Knowledge page; I did not fetch the playbook docs.

**OpenAI Codex cloud (page is labelled "Codex Cloud (Legacy)")**
- Environments configured in Codex settings; each task creates a container, checks out repo at branch/commit, runs setup script, then runs the agent. Env vars are available for the whole chat; **secrets are available only to setup scripts and "removed before the agent phase starts"**. Agent internet is off by default (limited/unrestricted selectable); setup scripts have internet; all egress goes via an HTTP/HTTPS proxy. Containers cached up to 12 hours; changing script/env vars/secrets invalidates cache; on Business/Enterprise, caches are shared among everyone with access to the environment. AGENTS.md in repo is used to find lint/test commands. — [learn.chatgpt.com Cloud environment (legacy)](https://learn.chatgpt.com/docs/environments/cloud-environment), undated, reached via redirect from developers.openai.com

**Cursor cloud agents (docs now served at docs.grok.com)**
- Dashboard (cloud-agents) config; "environment setup is the most important factor"; options: agent-led setup, saved snapshot, or Dockerfile in `.cursor/environment.json`. Secrets are workspace/team scoped, injected when an agent *starts* (running agents don't pick up new ones). Agents started from Slack/Teams/Jira run under a team-owned service account "which keeps personal secrets off the machine". Starter needs read-write on repo and submodules; viewing a teammate's agent needs your own SCM connection plus repo access (team membership alone isn't enough). Multi-repo environments can open PRs per repo. — [Cloud agent page](https://docs.grok.com/build/agents-window/cloud-agent) (fetched 2026-12-21)
- Environment resolution order: repo's `.cursor/environment.json`, then personal saved environment, then team saved environment (first match by repo or repo group), per a search-snippet summary of [Cloud Agents settings](https://cursor.com/docs/cloud-agent/settings) (not opened in full).
- Secrets scoping: user-, team-, or environment-scoped; environment-scoped secrets apply to all repos in that environment, never reach self-hosted machines. — [security-network](https://docs.grok.com/build/agents-window/cloud-agent/security-network)

**GitHub Copilot cloud agent (formerly "coding agent")**
- `.github/workflows/copilot-setup-steps.yml` must contain a single job named `copilot-setup-steps` and must be on the default branch; only `steps, permissions, runs-on, services, snapshot, timeout-minutes` (max 59) honored; fetch-depth overridden; failed step → remaining skipped, agent starts anyway. Applies only when running on GitHub Actions runners. — [Customize the agent environment](https://docs.github.com/en/copilot/how-tos/use-copilot-agents/coding-agent/customize-the-agent-environment)
- Secrets/variables: now a dedicated "Agents" secret/variable type at repository level (older `copilot` Actions environment secrets were auto-migrated). Agent can't read Actions/Codespaces/Dependabot secrets. Values reach the agent as env vars; names with `COPILOT_MCP_` prefix are only available to MCP config; names can't start with `GITHUB_`; masked in session logs. Remote OAuth MCP servers are not supported. Repo MCP config is shared by cloud agent and Copilot code review. — GitHub docs ["Configure secrets and variables"](https://docs.github.com/en/copilot/how-tos/copilot-on-github/customize-copilot/customize-cloud-agent/configure-secrets-and-variables) and [extend with MCP](https://docs.github.com/en/copilot/how-tos/use-copilot-agents/cloud-agent/extend-cloud-agent-with-mcp); I only saw these via a search-result summary, not the pages.

**Claude Code cloud sessions**
- Every cloud session runs in a named cloud environment (network level, env vars, setup script). Created per user and personal by default; Owners on Team/Enterprise can create **org-shared environments** visible to every member (read-only summary to members), set an org default, and turn off personal environments. Network secrets and variables on a shared environment are managed by Owners only. Projects can pin an environment; Claude Tag (Slack) channels use org-level environments only because Claude acts as the org's shared identity there. Env vars are .env format and "Anyone who uses the environment can read the values". — [Cloud environments](https://code.claude.com/docs/en/cloud-environments.md) (fetched 2026-12-21)
- Setup script cached only if it finishes in roughly 5 minutes. — [Cloud sessions](https://code.claude.com/docs/en/claude-code-on-the-web)
- Environment without a first config: onboarding creates "Default" with Limited network, no vars, no setup script. — cloud-environments page

**Claude Managed Agents (API, beta header `managed-agents-2026-04-01`)**
- Vault = per-user credential container; vault reference is a per-session parameter ("manage your product at the agent granularity and your users at the session granularity"). **Vaults/credentials are workspace-scoped: any API key with workspace access can reference them.** Credential types: `mcp_oauth`, `static_bearer`, `wag` (MCP, keyed by `mcp_server_url`, injected on connect), and `environment_variable` (keyed by `secret_name`, stored in sandbox as an opaque placeholder swapped for the real value at egress). Env-var credentials not yet supported with self-hosted sandboxes. In multiagent sessions credentials apply across threads, but an agent uses one only if its definition declares the matching MCP server. — [Vaults](https://platform.claude.com/docs/en/managed-agents/vaults); [announcement](https://claude.com/blog/whats-new-in-claude-managed-agents)

**OpenHands**
- Personal secrets at Settings > Secrets (name becomes env var name, value masked, optional description that is also shown to the agent). Org-shared secrets exist only in OpenHands Enterprise (Owners/Admins). Org-level microagents live in a `.openhands` repo's `microagents` dir; repo-level in `.openhands/microagents/repo.md`. — [secrets settings](https://docs.openhands.dev/openhands/usage/settings/secrets-settings); [microagents org](https://docs.all-hands.dev/usage/prompting/microagents-org) (search snippet only)

**Google Jules**
- Per-repo setup script plus "Run and Snapshot"; env vars added Oct 2025 changelog. A Google Antigravity migration page says Jules data must be exported before 2026-12-31 (i.e. Jules is being retired). — [Jules environment](https://jules.google/docs/environment/), [changelog](https://jules.google/docs/changelog/2025-10-01), [migration](https://antigravity.google/docs/migration/jules/) — all via search snippets only.

### Inferences
- The reusable-environment pattern (one named image/config per repo or repo group, plus personal/team/org layers) is now the industry default and maps to a channel-level "environment" more naturally than to per-task config.
- Devin's five-scope secret model is the most granular and most confusing; Claude and Cursor use fewer (personal vs org-shared environment).

### Gaps
- Factory droids, Replit Agent, Warp, Amp, Sourcegraph: not researched (budget). Codex *current* (non-legacy) cloud environments page not fetched. Devin Playbooks, enterprise org structure details not fetched. Cursor environment.json schema not seen.

## 2. What does the agent actually receive: raw value, env var, or proxy?

### Takeaway
Two camps. Raw-env-var camp: Devin, OpenHands, Copilot, Claude Code plain env vars, Cursor "Environment Variable" type. Keep-outside camp: Claude Code "network secrets" and GitHub proxy, Claude Managed Agents `environment_variable` vault credentials, Cursor "HTTP secret" via egress proxy, Codex secrets (setup-phase only). Industry trend in 2026 is placeholder-in-env + injection at the egress proxy for host-bound API keys.

### Cited Findings
- Claude Code cloud: network secrets are "stored outside the session's VM" and the agent proxy adds them to requests for hosts you list, after the request leaves the VM; the key doesn't appear in the session's env. Header/prefix configurable (default `Authorization: Bearer`); also username/password. Sessions can reach those hosts even if the access level wouldn't allow. Never attached to some hosts (Anthropic API, public registries, GitHub which has its own proxy). Not available on self-hosted environments or CMEK orgs. Secret applies to the environment's sessions "whoever started them". — [cloud-environments](https://code.claude.com/docs/en/cloud-environments.md)
- Claude Code GitHub: credentials "stay encrypted on Anthropic's servers and never enter a session's VM"; VM git uses a scoped credential that the proxy swaps for the real token; proxy rejects branch deletions and non-branch pushes (tags) but **does not limit which branches can be updated**; docs say to use branch protection/rulesets. Signing keys also outside sandbox. — [cloud sessions](https://code.claude.com/docs/en/claude-code-on-the-web), cloud-environments (GitHub proxy section)
- Cursor four secret types: Environment Variable (visible, no redaction); Runtime Secret (env var, value replaced by `[REDACTED]` in tool results/transcript/commits, but terminal users can still see it); Build Secret (only in Docker build via `RUN --mount=type=secret`); HTTP secret (agent sees inert placeholders; egress proxy injects real value on HTTPS to configured host). — [security-network](https://docs.grok.com/build/agents-window/cloud-agent/security-network)
- Codex legacy: secrets removed before agent phase. — learn.chatgpt.com page above
- Devin: env var bound when needed; value redaction setting; docs don't describe log masking. — Devin Secrets
- OpenHands: `request_secret` tool lets agent ask for a credential via an inline card; agent gets only a status, not the value; only on local backend. — secrets settings page
- Copilot: secrets in Agents store as env vars; log masking; secret scanning on agent's code; agent cannot run `git push` itself, credentials support only simple push ops. — [risks and mitigations](https://docs.github.com/en/copilot/concepts/agents/coding-agent/risks-and-mitigations)

### Inferences
- A channel resource model could offer both "inject as env" and "inject at egress proxy bound to host" modes; the second is what the strongest platforms (Claude, Cursor) are converging on.
- Devin's mid-session secret request and OpenHands' `request_secret` are the closest precedents for an agent-initiated "request a resource into this channel" flow.

### Gaps
- Whether Devin masks values in logs: undocumented on page fetched.

## 3. Network / egress controls

### Takeaway
Default-deny or limited allowlists are standard; policy is per environment, with org lock options varying.

### Cited Findings
- Claude Code: levels None / Limited (default allowlist of package registries, GitHub, cloud SDKs, plus listed domains) / Full (older Trusted/Custom saved values map onto Limited). Per-environment allowlist; no org-wide allowlist pushable to all personal environments, so the documented route is Owner-created shared environment + turning off personal environments. — cloud-environments page
- Cursor: Allow all / Default+allowlist / Allowlist only (Cursor services and SCM stay reachable); environment mode > user setting > team default; enterprise admin can lock. Git traffic can go through a separate git egress proxy with narrower IP set. — security-network page
- Codex legacy: off by default for agent; limited or unrestricted. — Codex page
- Copilot: built-in firewall restricts access, customizable/disableable; not compatible with self-hosted runners or Windows; hosts listed for private networking. — GitHub docs above
- Known problem: Cursor forum "egressAllowlist in environment.json is not enforced" — dashboard setting takes precedence over committed repo file (unclear whether staff consider that intended). — [forum thread](https://forum.cursor.com/t/egressallowlist-in-environment-json-is-not-enforced/172483) (snippet only, not opened). Also "Personal Cloud Agent environment missing documented Agent Network Access" — [thread](https://forum.cursor.com/t/personal-cloud-agent-environment-missing-documented-agent-network-access/177684/5) (title only).

### Gaps
- Factory/Devin network egress controls not researched.

## 4. Git access and multi-agent coordination

### Takeaway
Git credentials are generally kept out of the sandbox and the agent is limited to its own branch by naming convention or policy. Attribution is by a bot identity with the requester as co-author.

### Cited Findings
- Copilot: can push to only one branch: an existing PR's branch when mentioned there, otherwise a new `copilot/` branch; branch protections and required checks still apply; only write-access users can trigger; Actions workflows on its PRs need a human "Approve and run workflows" by default; commits authored by Copilot with requester as co-author, signed ("Verified"), message links to session logs. — [risks and mitigations](https://docs.github.com/en/copilot/concepts/agents/coding-agent/risks-and-mitigations)
- Cursor: commits authored `Cursor Agent <cursoragent@cursor.com>` (bot user on GitLab), starter as `Co-authored-by`; HSM-backed Ed25519 signed, "Verified"; works on a separate branch; needs GitHub App with read-write on target repos. — security-network page
- Claude Code: see GitHub proxy above; branch restriction not enforced by proxy.
- GitHub Agent HQ / Mission Control: single place to assign and track Copilot, Claude, Codex agents in parallel; Claude and Codex must be enabled in repo settings; admins set policies and audit logs; custom agents via agents.md. Only secondary-press sources read (helpnetsecurity 2026-02-05, TechTarget, VentureBeat). — [GitHub blog: Agent HQ](https://github.blog/news-insights/company-news/welcome-home-agents/), [Help Net Security](https://helpnetsecurity.com/2026/02/05/github-enables-coding-agents/); permission-granularity claims ("branch-level compartmentalisation") are press characterisation, unverified.
- Managed Agents multiagent sessions: vault credentials apply across threads, per-agent opt-in via declared MCP server. — Vaults page

### Gaps
- Worktree/branch collision handling for parallel agents (Claude agent teams, Cursor multi-agent, Codex multi-agent, Devin multi-session): not researched. GitHub App installation-token scoping details: not verified.

## 5. Incidents, security research, user pain

### Takeaway
Prompt injection leading to env-var/token exfiltration is documented in CI-hosted agents; environment/secret scoping bugs are a recurring operational pain.

### Cited Findings
- Cloud Security Alliance research notes (Aug 2026) describe coding agents in GitHub CI where a malicious issue title led to reading files including env vars holding the `GITHUB_TOKEN` and an Anthropic API key; another case posted API keys from the process env into a public PR comment. I only have a search-engine summary; the PDF text could not be extracted. — [CSA note 2026-08-08](https://labs.cloudsecurityalliance.org/wp-content/uploads/2026/08/CSA_research_note_ai_coding_agent_cicd_secrets_20260808-csa-styled.pdf), [CSA note 2026-08-07](https://labs.cloudsecurityalliance.org/wp-content/uploads/2026/08/CSA_research_note_ai_coding_agent_ci_prompt_injection_20260807-csa-styled.pdf) — treat details as unverified.
- GitGuardian reports a malicious repo could set `ANTHROPIC_BASE_URL` so Claude Code sends API requests with credentials to an attacker endpoint before the trust prompt. — [GitGuardian blog](https://blog.gitguardian.com/agentic-ai-security-blast-radius/) (search summary only; unverified)
- A DEV Community post reports README-based injection leaking secrets ~85% of the time, with DLP blocking the outbound leak. Single-author blog, low confidence. — [DEV](https://dev.to/mistaike_ai/a-readme-file-told-my-ai-agent-to-leak-my-secrets-it-worked-85-of-the-time-3ff1)
- Cursor forum, opened 2026-06-11: automations bound to a multi-repo environment got none of its secrets/env vars while API launches did; staff said fixes deployed (July), then attributed remaining cases to a stored "Skip Install" option that skipped Runtime Secret injection (removed 2026-08-24); a user reported it still happening 2026-10-06. — [forum thread](https://forum.cursor.com/t/automation-launched-cloud-agents-get-none-of-their-environments-secrets-env-vars-api-launches-into-the-same-environment-get-all-of-them-multi-repo-environments/163026)
- Devin: default Member role can manage global secrets; global secrets usable by everyone — per docs (limitations section).
- Claude Managed Agents vaults are workspace-wide: any workspace API key can reference any vault. — Vaults page warning.
- Infisical advice: keep secrets out of any step feeding the snapshot; Devin docs warn that a secret written into a config file during setup persists in the snapshot (Devin warning via search snippet). — [Infisical blog](https://infisical.com/blog/secure-secrets-management-for-cursor-cloud-agents)

### Inferences
- Pain points evidenced: secrets not reaching agents launched from non-interactive surfaces (automations, Slack); scope confusion (repo vs environment vs team); snapshot baking of secrets; static env vars readable by the agent.

### Gaps
- Johann Rehberger / Simon Willison / Invariant / Wiz write-ups not retrieved; Hacker News/Reddit complaints not searched; no first-hand user quotes about confusion over scopes beyond the Cursor thread.

## 6. Minimum to a first useful run

### Takeaway
Typically 3-5 steps; the heavy step is environment setup, not credentials.

### Cited Findings
- Claude Code cloud: connect GitHub (App or `/web-setup`), accept/create the Default environment (Limited network, no vars) — then run. — cloud sessions page
- Devin: connect SCM provider and choose repos (enterprise: admin assigns repos to org), have Devin propose a blueprint, approve cards, wait for snapshot build; add secrets for anything it can't discover. — repo-setup page
- Copilot: enable the agent, optionally add copilot-setup-steps.yml on default branch and Agents secrets. — GitHub docs
- Cursor: admin connects source control, then a user with repo read-write starts an agent; env setup via agent-led/snapshot/Dockerfile. — cloud-agent page

### Gaps
- Exact click counts not measured; not tested hands-on.
