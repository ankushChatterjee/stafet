# Worker ↔ work-source matching rules, and policy languages (notes for stafet autojoin)

Researched 2026-12-21. Legend: **[F]** fetched from the primary page this session (the fetch tool returns a model-made summary of the page, not raw text, so quotes are paraphrase-grade); **[S]** only a search-result snippet; **[K]** from my own background knowledge, not re-verified today (policy text in §C is [K] and was NOT run through any engine). Inference is marked **Inference**.
Not opened: johnstawinski.com / adnanthekhan.com PyTorch posts (only secondary coverage), Praetorian "backdoors" (403), Jenkins label docs (the page fetched had nothing on labels), Wiz/Unit42/Tinder write-ups (only seen as search hits), Buildkite `agents:` syntax page, GitHub OIDC `sub` customisation page, Consul intentions, Boundary, Celery, SPIRE selector docs beyond registration, Casbin/OpenFGA pattern behaviour beyond what is below.

## A. Worker ↔ work-source matching systems

| System | Rule syntax (real example) | Who declares / must both agree? | Matchable attributes | When evaluated / later change |
|---|---|---|---|---|
| **GitHub Actions runner groups** [F] | Runner registered into a group: `./config.sh --runnergroup rg-runnergroup`. Group has "Repository access" = all / selected repos; "allow public repositories" off by default ("By default, only private repositories can access runners in a runner group"). Workflow side: `runs-on: { group: rg-x, labels: [gpu] }` [K]. | Admin (org owner) declares which repos may use a group; worker side only chooses the group at registration; workflow side picks group/labels. A job runs only if the group allows the repo **and** the labels match → effectively both. Enterprise-shared group setting can't be overridden by org. | repo (list), repo visibility, labels, group; a "selected workflows" policy exists per docs but the page did not describe it (not verified). | At job dispatch; changing group access takes effect on the next job. A runner registered with no group lands in the **Default** group (historically open to all org repos). |
| **GitLab runners** [F] | Job: `tags: [docker, gpu]`. Runner must have **all** job tags; "Run untagged jobs" checkbox; "Protected" = only protected branches/tags. Scope: instance (admin), group (owner), project (owner); project runner can be shared to other projects by a Maintainer of both, unless "Lock to current projects". | Worker/runner side (token holder) declares tags and flags; scope is set by who registered it; project side picks tags in `.gitlab-ci.yml`. Both must agree on tags. Tags are self-asserted. | tags, protected ref, scope, locked. | Dispatch time. A GitLab issue (#329344) proposes *protected tags* because a rogue runner could register with a sensitive tag [S]. Leaked runner auth token lets an attacker clone a runner [F]. |
| **Buildkite** [F] | Pipelines **must** belong to a cluster; builds run only on agents connected to that cluster (agent token is per-cluster); queue chosen by tag `queue=<key>` (queue keys: letters/digits/hyphen/underscore, ≤100 chars). Cross-cluster trigger/artifact access needs an explicit JSON **rule**: `{"rule":"pipeline.trigger_build.pipeline","value":{"source_pipeline":"..","target_pipeline":"..","conditions":["source.build.branch == 'main'"]}}` (public preview). | Admin/cluster maintainer: pipeline→cluster assignment and token issuance (the structural boundary); pipeline declares queue. Agent identity = possession of cluster token; default-deny across clusters. | cluster, queue, pipeline, build branch/commit via rule conditions. | Dispatch; rules evaluated on the action. |
| **CircleCI, Jenkins** | Not opened. [K] CircleCI self-hosted runner: `resource_class: namespace/name`; resource class is created under an org's namespace and tokens are per resource class. Jenkins: node labels + "only build jobs with label expressions matching this node"; folder-scoped agents need a plugin. Unverified. | | | |
| **Kubernetes** [F taints; K rest] | Node taint `kubectl taint nodes node1 key1=value1:NoSchedule`; pod toleration `{key: key1, operator: Equal, value: value1, effect: NoSchedule}` (match: same key, same effect, Exists or equal value). Node-side repel + pod-side tolerate = **two-sided**; plus pod-side attract (nodeSelector/affinity on node labels). Namespace selectors in NetworkPolicy `namespaceSelector: {matchLabels: {team: a}}` [K]. | Node (admin) declares taint; pod author declares toleration and selector. Toleration allows but does not guarantee. Who may set tolerations per namespace is controlled by admission (PodTolerationRestriction) [K, page section not read]. | labels, taints, namespaces labels. | Scheduling time; `NoExecute` taint added later evicts running pods [F]. Label-based namespace selectors depend on who can set namespace labels (**Inference**: label-write is then the privilege). |
| **Nomad** [F] | `constraint { attribute = "${meta.rack}" operator = "=" value = "rack-12-1" }`; operators `= != regexp set_contains set_contains_any version is_set`; job/group/task level. | Job side declares constraints against client-declared attributes/meta (node config). Node pools not covered by the page. | node attrs, `meta.*`. | Placement time. |
| **Temporal** [F] | Worker reports Deployment Version (deployment name + Build ID) when polling; server routes by Current/Ramping version set by operator (CLI/API); workflows pinned or auto-upgrade. Task queue name is the match key. | Worker declares its build; operator declares routing; workers pull. | task queue, build id. | Server routes at dispatch; pinned workflows stay on version. Celery queues/routing keys: not opened [K: worker `-Q queue`, producer `task_routes`; no authz]. |

Observation (**Inference**): every CI system above matches on **self-asserted worker labels** (tags/labels/meta) plus an admin-set boundary (group, cluster, scope). The ones that resisted abuse best (Buildkite cluster, GitHub group w/ repo list) put the boundary in a structure the admin controls, and treat labels as mere routing within it.

## B. Policy/identity systems that auto-approve

**Tailscale policy file** [F, tailscale.com/kb/1337/policy-syntax]
- `tagOwners`: `"tag:webserver": ["group:engineering"]` — who may assign a tag; owner can be user, group, autogroup, or another tag; empty list = admins only; tag names `tag:` + letter + letters/digits/dashes (no `.`/`_`/`/`).
- `autoApprovers`: `"routes": {"192.0.2.0/24": ["group:engineering","tag:foo"]}, "exitNode": ["tag:bar"]` — approvers may advertise that subnet **or a subnet within it**. Both an admin-set device flag and approval = "double opt-in".
- ACL/grants: `{"src":["group:security-team@example.com"],"dst":["tag:logging"],"ip":["*"]}`; default deny; groups are flat (no nesting), users listed by email.
- Pitfalls documented: auto-approval is evaluated **only when the advertisement is first received**; editing the file does not retro-approve; an advertised route stops if a different non-approver user re-authenticates or the advertiser is suspended — so use a **tag** as approver. Membership edits propagate to all rules referencing the group.
- Relevance (**Inference**): closest analogue to the owner's idea: one central file; the *owner of a name* (`tagOwners`) is separate from the *approver*; and approval is a one-time event with an explicit "what happens on change" answer.

**SPIFFE/SPIRE** [F] registration entry = `{parentID, spiffeID, selectors}`; e.g. `spire-server entry create -parentID spiffe://acme.com/web-cluster -spiffeID spiffe://acme.com/webapp -selector unix:gid:1000`. Admin declares; the node agent (attested first, so parent ID is verified) discovers workload selectors and matches them against cached entries whose parent is itself. Entry holds node selectors *or* workload selectors, not both. Two-stage chain: attest node, then workload under that node. Good pattern: the match key is *provable attributes*, not claimed names.

**GitHub OIDC → cloud trust** [F]: AWS role trust `"Condition":{"StringLike":{"token.actions.githubusercontent.com:sub":"repo:octo-org/octo-repo:*"},"StringEquals":{"token.actions.githubusercontent.com:aud":"sts.amazonaws.com"}}`. The wildcard lets any branch, PR merge ref or environment of that repo assume the role. GitHub: "must define at least one condition" so untrusted repos can't get tokens. Declared by the **resource side** (trust policy); the token issuer is a third party; rule evaluated at each token exchange (so a change applies immediately; already-issued sessions live out their duration).

**HashiCorp Boundary / Consul intentions**: not researched.

## C. Policy languages — the example
Example: *"An agent run by account in group `acme-runners` may auto-join a channel whose path matches `swarms/acme-*` and whose opener is in group `acme-orchestrators`."* All text **[K]/unverified by execution**.

**Cedar** (docs.cedarpolicy.com [F for `like`, `in`, `when`]; Rust crate `cedar-policy`, also used by AWS Verified Permissions) — simplest of the set:
```
permit (
  principal in Group::"acme-runners",
  action == Action::"autojoin",
  resource
)
when {
  resource.path like "swarms/acme-*" &&
  resource.opener in Group::"acme-orchestrators"
};
```
`like`: `*` "match 0 or more of any character", `\*` for a literal [F]; the docs example `"s3:*"` matching `s3://bucketA/...` implies `*` **crosses `/`** (inference by the fetch; case sensitivity not stated, presumably sensitive). Hierarchy `in` is reflexive-transitive over entity parents. Default deny, `forbid` overrides `permit`, analyzable (policy validation against a schema, formal analysis). Pure function of (principal, action, resource, context) → fits a pure `stafet-core` rule.

**OPA/Rego** (openpolicyagent.org): `glob.match(pattern, delimiters, match)`; `glob.match("*.github.com", [], "api.cdn.github.com")` false because `*` doesn't cross the delimiter (default `.`), `**` does, `null` = no delimiters [F].
```rego
allow if {
  "acme-runners" in input.principal.groups
  glob.match("swarms/acme-*", ["/"], input.resource.path)
  "acme-orchestrators" in data.groups[input.resource.opener]
}
```
Most flexible; segment-aware globs built in; but a general-purpose engine (Rust embedding via `regorus`, [K]), heavier to make "easy".

**Casbin** [F partly]: `keyMatch` (`*` suffix), `keyMatch2` (`:x`), `keyMatch3` (`{x}`), `globMatch`, `regexMatch`; page does not state whether `*` crosses `/` (see its test file). Model: `m = g(r.sub, p.sub) && keyMatch(r.obj, p.obj) && g2(r.opener, p.opener) && r.act == p.act`; policy line `p, acme-runners, swarms/acme-*, acme-orchestrators, autojoin`. RBAC-with-patterns is its native shape; the creator-group condition needs a second role manager or ABAC `r.obj.opener`.

**OpenFGA / Zanzibar** [F conditions]: relation tuples, with CEL conditions (`current_time < grant_time + grant_duration`); conditions documented over typed params (string, ipaddress, timestamp…); the page does **not** document string-pattern matching. **Inference**: it is relation-graph based, so "path matches pattern" has no natural form; you would materialise tuples when a channel is created (a matcher outside the model), which loses the declarative rule. Weakest fit.

**AWS IAM** [F cross-account; rest K]: wildcards `arn:aws:...:swarms/acme-*` in `Resource`, `StringLike` on tags: principal-tag/resource-tag conditions: `"Condition":{"StringLike":{"aws:ResourceTag/path":"swarms/acme-*"},"StringEquals":{"aws:PrincipalTag/group":"acme-runners"}}`. Cross-account semantics [F]: "The request is allowed only if both account policy evaluations allow the request" — identity policy in the principal's account **and** resource policy in the resource's account; explicit deny in either wins. That is the "both sides must agree" model; IAM `*` matches any characters including `/` [K].

Ranking for the example (**Inference**): Cedar ≈ Rego > Casbin > IAM > OpenFGA. Cedar is the only one that is embeddable as a small Rust crate, has `principal in group` and a `like` pattern in the same policy, and is deny-by-default with analysis. Its gap: `like` isn't path-segment aware, so segment safety must be done by the host (normalise names, match whole segments, or compute `resource.path_prefix` attributes and use `==`/`in` on a hierarchy of channel entities instead of string patterns: `resource in Channel::"swarms/acme"`).

## D. Pattern pitfalls for hierarchical names
- **Prefix confusion**: `web*` matches `web-evil`; `repo:org/repo*` matches `repo:org/repo-evil`. Rule: end patterns at a separator (`swarms/acme/*`), or match whole segments.
- **`*` crossing separators**: Cedar `like`, AWS IAM, Casbin keyMatch (likely) cross `/`; OPA `glob.match` with delimiters and shell globs do not. GitHub `sub` `repo:o/r:*` deliberately spans refs/PRs/environments [F].
- **Case**: GitHub org/repo names are case-insensitive but IAM `StringLike` is case-sensitive [K]; decide a canonical lowercase form and enforce it at creation.
- **Anchoring**: regex without `^$` (Casbin `regexMatch`, Nomad `regexp` RE2 unanchored) matches substrings [K for Casbin; Nomad doc example `[a-z0-9]` shown unanchored, [F]].
- **Reserved names / squatting**: GitHub OIDC `sub` embeds mutable org/repo names; AWS Builder Center write-up warns an org that is renamed/deleted can be re-claimed and mint matching tokens, motivating immutable-ID subject claims [S]. Tailscale restricts tag charset and gives each tag an owner [F]. **Inference for stafet**: a pattern in a rule is only as safe as the set of accounts allowed to create names that match it — either bind patterns to a namespace the rule's author owns (a rule in `swarms/acme/**` can only be written by the owner of `swarms/acme`) or key on an immutable id rather than the name.
- **Duplicate-key/HCL-style silent overwrite**: Datadog found a Terraform trust policy where a duplicated `StringEquals` key silently dropped the `sub` check [F].

## E. Documented incidents
- **PyTorch / GitHub self-hosted runners** (Adnan Khan & John Stawinski, disclosed Jan 2024 [S: SecurityWeek, devclass, LWN, StepSecurity; primary posts not opened]): default behaviour — a self-hosted runner attached to a repo can run any of that repo's workflows; a contributor (one merged typo-style PR) could then run code via PR on persistent runners, install an extra runner for persistence, and reach secrets/release credentials. Khan earlier got a $20k bounty for GitHub's own `actions/runner-images` repo. Praetorian also published a TensorFlow case [S]. Mitigations: ephemeral runners, approval for outside contributors, private repos only [F GitHub docs: "almost never" on public repos; fork PR authors can compromise a runner, environment secrets/reviews don't isolate self-hosted runners].
- 2025–2026 self-hosted-runner specifics: search hits mention a "Gheist" campaign (turning Actions into a secret-extraction service, later targeting self-hosted runners), the Trivy compromise, and bex-co [S]; I could not confirm dates or whether self-hosted runners were involved. **Treat as unverified.** GitHub has a docs page "compromised runners" [S, not opened].
- **GitHub OIDC → AWS** (Datadog Security Labs, disclosed 2023-07-27 [F]): roles with no `sub` condition were assumable by any GitHub repo; >500 role ARNs across >275 accounts found by searching public workflows; a UK Cabinet Office case fixed in <26 h. AWS guardrail blocking *new* such roles reported June 2025 (existing roles unchanged) [F; one other source says Sept 2023 [S]]. Wiz write-up on the same class [S, not opened]. CSA note (Mar 2026, labelled "unofficial AI-assisted research") on UNC6426 chaining an npm/nx compromise to an over-permissive OIDC trust to AWS admin [S, low confidence]. Unit 42 and Tinder write-ups: not found/opened.
- GitLab: token-clone risk and tag-squatting proposal (above) [F/S].

## F. Takeaways for stafet autojoin (**Inference**, not documented fact)
1. The consistent safe shape is **two-sided**: the work-source side/admin declares *who may be auto-joined*, and the worker side *opts in* (k8s taint+toleration, Tailscale double opt-in, cloud cross-account). Worker-only (tags) or source-only (default runner group) shapes are where incidents cluster.
2. Auto-approve is a point-in-time event in Tailscale; define explicitly whether a rule edit/revocation removes existing joins.
3. Match on attributes the server knows and the account cannot forge (opener account id, its groups, the channel path as stored), never on worker-asserted labels alone.
4. Default deny; public/untrusted openers excluded by default (the "allow public repositories" off-by-default pattern).
5. Cedar is the best embeddable fit; do segment-aware path handling in the host.
