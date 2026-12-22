# Instruction authority at scale: how big orgs declare who/what may trigger or instruct a worker

Researched 2026-12-21. Evidence tags: **[OPENED]** = primary page fetched this session and read (via a summarising fetch tool, so wording is paraphrase); **[SNIPPET]** = from search-result snippets only; **[MEMORY]** = my prior knowledge, not re-verified now. Inference is marked **INFER**.
Not opened at all: GCP IAM conditions/org policy, Azure mgmt groups, Linkerd/Consul, GitLab, Slack, Zapier/n8n, Backstage, HNC, Sentinel/OPA, Entra Agent ID, AgentCore, Okta XAA, Agentforce/ServiceNow, OWASP agentic top 10, NIST, CSA, OpenFGA, SPIFFE, UCAN, OIDC-A, AAuth. Anything about them below is [MEMORY].

## 1. Layered service/resource authorization

### Istio AuthorizationPolicy [OPENED, istio.io reference]
- Syntax: `rules[].from[].source.{principals, requestPrincipals, namespaces, ipBlocks, notX...}`, `to[].operation.{methods, paths, hosts, ports}`, `when[].{key, values, notValues}`. Fields in one source are ANDed; list entries ORed; strings support exact/prefix/suffix/presence. `principals` = mTLS identity (SPIFFE-like `cluster.local/ns/default/sa/sleep`); `requestPrincipals` = JWT `iss/sub`.
- Example: `action: ALLOW`, `from: [{source: {principals: ["cluster.local/ns/default/sa/sleep"]}}, {source:{namespaces:["test"]}}]`, `to: [{operation:{methods:["GET"],paths:["/info*"]}}]`, `when: [{key: request.auth.claims[iss], values:[https://accounts.google.com]}]`.
- Who writes: workload owner in their namespace; a policy in the **root namespace** applies mesh-wide (platform team). Scope = mesh (root ns) / namespace / workload `selector` (or `targetRefs`).
- Precedence: CUSTOM (external authz) first, then DENY (any match rejects), then if no ALLOW policy exists for the workload -> allow; if ALLOW matches -> allow; else deny. So: deny-overrides, plus "default-deny once any ALLOW exists". AUDIT does not change outcome.
- Delegation: none native; identity is the caller's workload identity or an end-user JWT; chain is the app's problem.
- Failure modes [MEMORY]: adding the first ALLOW policy silently flips a workload to default-deny; DENY policies in root ns cannot be overridden by teams (feature, but surprising).

### Kubernetes RBAC + ValidatingAdmissionPolicy [OPENED VAP page; RBAC MEMORY]
- RBAC is additive allow-only (Role/ClusterRole + RoleBinding by namespace). Namespace is the team boundary. No deny.
- VAP: `ValidatingAdmissionPolicy` (CEL `validations[].expression`, `matchConstraints`, `paramKind`) + `ValidatingAdmissionPolicyBinding` (`validationActions: [Deny|Warn|Audit]`, `matchResources.namespaceSelector`, `paramRef`). Example in docs: one generic policy, per-team limits in a ConfigMap, binding selects namespaces labelled `team: payments`.
- Pattern useful for us: **one org-written generic rule + per-team parameters, bound by label selector**. Platform writes the policy; teams write only params. Admission can DENY on top of RBAC allow = a ceiling.
- `kubectl auth can-i --as=...` / `auth can-i --list` is the "explain" tool [MEMORY].

### AWS IAM [OPENED evaluation-logic page]
- Same account: identity policy UNION resource policy; explicit deny anywhere wins. Permission boundary: effective = INTERSECTION(identity policy, boundary). Org SCP/RCP: intersection too (must be allowed by all). SCPs never grant, only set the ceiling. Explicit deny in any layer overrides.
- Who writes: org admin (SCP/RCP at OU level, inherited down the OU tree), team admin (identity policies *within boundary*), resource owner (resource policy, e.g. event bus / S3 / SQS policy).
- Condition keys [MEMORY, not re-opened]: `aws:PrincipalOrgID` (any principal in my org: the "whole company may call me" one-liner), `aws:PrincipalOrgPaths` (OU-path wildcard match), `aws:PrincipalTag/team`, `aws:SourceArn` / `aws:SourceAccount` (confused-deputy guards: a service acting for you must prove which resource/account the request originates from), `aws:ResourceTag` with `aws:PrincipalTag` equality = ABAC ("principal.team == resource.team") with zero per-resource edits.
- Explain tools [MEMORY]: IAM Policy Simulator, Access Analyzer (external-access findings, policy validation, unused access), CloudTrail denied-reason messages that name the policy type that denied.

### GCP/Azure/Linkerd/Consul — not opened. [MEMORY] GCP: IAM allow + deny policies, CEL conditions (`resource.name.startsWith(...)`, `request.time`), org policy constraints inherited org->folder->project (ceiling). Azure: RBAC + management-group hierarchy + Azure Policy deny effects. Linkerd: `Server` + `AuthorizationPolicy` + `MeshTLSAuthentication`. Consul: intentions = source->destination allow/deny, most-specific-match wins.

## 2. Event / trigger routing

### EventBridge [OPENED event-patterns page; resource-policy part MEMORY]
- Rule = JSON pattern mirroring event shape: `{"source":["aws.ec2"],"detail-type":[...],"detail":{"state":["terminated"]}}`; also prefix, anything-but, numeric, exists, `$or` [MEMORY]. Rule owner = consumer. Who may PUT events onto a bus is a separate **bus resource policy** (e.g. `aws:PrincipalOrgID`), written by bus owner. So: producer-side authority (resource policy) and routing (rules) are two layers. Docs warn about rule loops (event causes action that re-emits).
- Test tool: EventBridge Sandbox.

### Alertmanager routing tree [OPENED]
- `route.routes[]` with `matchers: [team="frontend", severity=~"warning|critical"]` (=, !=, =~, !~; regex anchored). First match wins among siblings unless `continue: true`. Children inherit receiver/group_by/timers; `labels` merged; mute intervals NOT inherited. Top route has no matchers (catch-all default).
- Lesson: tree + first-match + catch-all; teams own subtrees by convention (`team` label). `amtool config routes test` explains routing [MEMORY].

### PagerDuty Event Orchestration [MEMORY] Global orchestration -> service orchestration; rules with conditions on event payload fields, ordered, first-match per set; routing key (integration key) identifies the source = authenticity is possession of the key.

### GitHub Actions [OPENED secure-use page; rest MEMORY]
- Trigger: `on: pull_request: branches/paths`, `if: github.actor == 'x'`; environments with required reviewers gate secrets; fork PRs: org/repo setting "require approval for outside collaborators/first-time contributors"; org policy restricting allowed actions/workflows; rulesets with bypass lists; CODEOWNERS path patterns -> required reviewers.
- Documented danger [OPENED]: `pull_request_target`/`workflow_run` run with write token and secrets; checking out untrusted PR code there can take over the repo; untrusted context values (PR title) cause script injection; use an intermediate env var, not inline `${{ }}`.
- Lesson: the **event type decides privilege level**: unprivileged for untrusted sources, privileged only with a human gate or no untrusted input.

### GitLab protected branches/environments, pipeline trigger tokens; Slack workflow triggers; Zapier/n8n — not opened. [MEMORY] Trigger tokens are bearer secrets tied to a project and a user's permissions; protected environments list who may deploy; Slack Workflow Builder triggers are scoped by "who can run" = everyone in workspace / specific people / channel members.

### Webhook authenticity [Standard Webhooks via SNIPPET only; GitHub/Stripe MEMORY]
- Standard Webhooks: headers `webhook-id`, `webhook-timestamp`, `webhook-signature: v1,<base64 HMAC-SHA256>` over `id.timestamp.body`; secret `whsec_<base64>`; multiple signatures for rotation; check timestamp freshness, constant-time compare, dedupe on id (OWASP Webhook Security Cheat Sheet, SNIPPET).
- GitHub: `X-Hub-Signature-256: sha256=<hex HMAC of raw body>` [MEMORY]. Stripe: `Stripe-Signature: t=...,v1=...` with timestamp tolerance [MEMORY].
- **Key point (INFER, consistent with all of the above):** signature proves *who delivered the bytes* (holder of the secret), never that the *content* is trustworthy. Mapping must be: secret/endpoint -> a registered *source principal* (e.g. `webhook:github/payments-org`) owned by a team; the payload is data inside a task from that principal. Payload fields (`sender.login`, `repo`) are claims, usable in rules only if the source principal is trusted to assert them.

## 3. Delegation chains / on-behalf-of

- **RFC 8693 [OPENED]:** `act` claim = current actor (identity claims only); nested `act` = prior actors but "informational only", access decisions use only the top-level subject + current actor. `may_act` = subject token states who may act for it. Delegation (actor keeps own identity, `actor_token` required) vs impersonation (indistinguishable). No chain-depth limit in spec; limits come from AS policy, scope, lifetime, client auth.
- **IETF drafts [SNIPPET only, statuses unverified]:** draft-araut-oauth-transaction-tokens-for-agents (Jan 2026 rev used separate `actor`/`principal`; Apr 2026 rev uses `act` for agent, `sub` for principal; builds on OAuth Transaction Tokens `txn`, request context `rctx`); draft-liu-ai-agent-authorization-integration-00 (Jul 2026); draft-klrc-aiagent-auth-03 (Jul 2026); draft-chen-oauth-agent-authz-use-cases-05 (Oct 2026) names the gap: no standard way for a resource server to verify a multi-hop chain back to the original user. All individual drafts as far as I could tell; none confirmed adopted. OIDC-A, AAuth not looked up.
- **Biscuit [OPENED]:** authority block by issuer + appended blocks with `check if ...` (Datalog); holders can only narrow ("will never gain more rights"); offline attenuation. Macaroons same idea with caveats [MEMORY]. This is the cleanest model of "a delegate can only narrow".
- **Zanzibar/OpenFGA [MEMORY]:** tuples + userset rewrites, e.g. `viewer: [user] or editor or viewer from parent`, `member from owner` gives "team member of owner of parent". `Check`, `Expand`, `ListObjects` give explainability.
- **SPIFFE [MEMORY]:** workload identity `spiffe://trust-domain/ns/x/sa/y` in X.509/JWT SVIDs; identity only, no delegation.
- **"A may instruct B only for work that originated from C" simply:** none of the standards express it as one primitive. Closest: (a) transaction token carrying `sub`=originating principal + `act`=current actor, with the receiver's rule matching `origin == C` (INFER); (b) Biscuit/macaroon attenuated at each hop with `check if origin("C")`; (c) Zanzibar relation on the task object (`task#origin@C`, `agent B#instructor from task#origin`). In a closed system that stamps an unforgeable `origin` on each task at creation (INFER), a plain rule on `origin` is simplest and needs no tokens.

## 4. Agent-specific

- **A2A [OPENED spec, partial: 100k of 258k chars]:** Agent Card declares `securitySchemes` + `security`; client MUST authenticate with a declared scheme; server MUST reject bad/missing creds, MUST return authorization error if client lacks permission, MUST NOT reveal existence of resources the client can't access; lists only return tasks visible to the client; extended agent card may vary by auth level. No per-sender allowlist rules model: authN is specified, "who may send tasks" is left to the implementer.
- **MCP authorization, Entra Agent ID, AgentCore (Cedar), Okta XAA, Agentforce/ServiceNow/Slack, OWASP Agentic Top 10, NIST, CSA:** not opened. [MEMORY, low confidence for 2026 state] MCP auth = OAuth 2.1 with resource indicators (RFC 8707), token audience binding, forbids token passthrough; Okta Cross App Access = ID-JAG assertion so IdP admin policy governs app->app agent access; AgentCore Policy uses Cedar (permit/forbid, forbid overrides) for tool calls; Entra Agent ID gives agents directory identities with Conditional Access/blueprints.
- **Meta Agents Rule of Two [OPENED]:** in one session an agent should have at most two of: [A] untrusted inputs, [B] sensitive access, [C] external action/state change; all three needs human approval or split sessions/fresh context. Directly relevant: `takes_from` partitions inputs into instruction vs data = removes [A] for the instruction channel only if data cannot steer.
- **Incidents:** May 2025 GitHub MCP: a malicious issue in a public repo made an agent using a broad PAT leak private-repo data (Invariant Labs; here only via secondary write-ups, SNIPPET: Docker, UpGuard, heise). Root cause stated: agent cannot distinguish attacker text from instruction + over-broad token. Amazon Q VS Code extension destructive-prompt PR (2025) [SNIPPET via UpGuard, unverified]. A Jan 2026 claim of RCE chain in Anthropic's Git MCP server came from one DEV Community post with no primary source: **treat as unverified**. GitHub Actions script injection / pull_request_target takeovers are documented by GitHub itself [OPENED]; they are the non-LLM analogue (untrusted text reaching a privileged executor).

## 5. Org-scale ownership and defaults [mostly MEMORY; not opened]
- Backstage: `spec.owner: group:default/payments`, groups in a hierarchy; ownership is data in a catalog, policies reference it. CODEOWNERS: path-pattern -> owners, last match wins. HNC: namespaces in a tree; RBAC/NetworkPolicy objects *propagate* to children. GitLab: group permissions inherited by subgroups/projects, a subgroup cannot exceed the parent's visibility/role ceiling; protected branches. GitHub org rulesets: target repos by name/property pattern, enforcement active/evaluate, bypass lists. Terraform Sentinel / OPA-Rego: org policy as code, advisory/soft/hard mandatory levels.
- Common recipe for autonomy with zero tickets (INFER from the above): (1) org writes ceiling + defaults once; (2) names/paths/labels map to owner automatically (namespace = team, OU path, `team` label, catalog owner); (3) teams write rules that apply only to things they own and can only narrow/grant within the ceiling; (4) a rule *references* a relation (same team, same org, child of my path), not a list of names.

## 6. Precedence models
| Model | Where | Reasoning cost |
|---|---|---|
| Deny-overrides + default-deny | AWS, Istio (DENY first), Cedar (forbid wins), GCP deny policies | Easiest to state and audit: "any deny wins"; reported pitfalls: invisible deny from another layer |
| Ceiling / intersection | AWS SCP, permission boundary, org policy, GitLab inherited ceilings | Easy for org-vs-team split: teams cannot exceed; confusing only when debugging which layer cut access |
| First-match | Alertmanager, firewalls, CODEOWNERS (last-match) | Simple locally, error-prone as lists grow (order dependence) |
| Most-specific-wins | Consul intentions, CSS-like | Hard to predict across layers |
| Additive allow only | K8s RBAC | Simple but no way to forbid; needs admission layer |
Stated preference in AWS/Cedar docs and common guidance [MEMORY]: deny-overrides plus intersection with ceiling. Treat "easiest to reason about" as INFER; I did not find a user study.

Explain tools: AWS Policy Simulator / Access Analyzer / CloudTrail deny reason; `kubectl auth can-i`; EventBridge Sandbox [OPENED mention]; `amtool config routes test`; OpenFGA `Expand`/`Check`; Istio `istioctl x authz check` [MEMORY]; Cedar analysis [MEMORY]. Common property: take a concrete (who, what, where) request and return the decision plus the matching rule.

## 7. Implications for `takes_from` (INFER; design input, not a finding)
1. Match on **relations over attributes stamped by the system**, not names: principal kind, owning team, team subtree (path prefix), channel path prefix, task origin, source principal type (user/agent/webhook), event type/labels.
2. Three layers: org policy (deny + ceiling, e.g. "no webhook-origin text may instruct any agent holding credential X"), team policy (applies to team subtree), per-agent `takes_from`. Effective = org-allowed ∩ (team default ∪ agent rule), with deny-overrides.
3. Delegation: stamp immutable `origin` (first principal) and `via` chain on every task at creation; rules may match `origin`; a hop can only narrow (Biscuit-like). Use RFC 8693 vocabulary (`sub`, `act`) so it maps to transaction tokens later.
4. Webhooks: verified secret -> source principal owned by a team; payload = data. Default: a webhook source instructs only agents of the owning team unless a rule says otherwise.
5. Confused-deputy guard analogue of `aws:SourceArn`: an agent acting for X cannot use credentials of Y; credentials released only if `origin` satisfies the credential's own rule.
6. Provide an `explain(task, agent)` that returns the deciding rule per layer.
