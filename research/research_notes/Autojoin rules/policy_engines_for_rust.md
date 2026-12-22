# Policy engines for a single-binary Rust server (research, 2026-12-21)

Labels: **[V]** verified from a primary page fetched today; **[M]** measured by me today;
**[S]** search snippet only; **[R]** from memory, unverified. Dates are the source's, where shown.

## 0. Measurements I ran (Apple M2, rustc 1.100.1, release builds, scratch crates outside the repo)

The example rule from the brief, with the team-membership facts supplied by the caller.

| Engine (crate) | Cold release build incl. deps | Binary (unstripped, test program) | Unique crates in `cargo tree` | Eval of the example rule |
|---|---|---|---|---|
| cedar-policy 4.16.0 | 85 s | 5.8 MB | 84 | 3.8 µs with 2 policies; 61 µs with 101; 6.18 ms with 10,001 (entities prebuilt). 28 µs to build ~9 entities + authorize (2 policies) |
| regorus 0.15.0 (interpreter, default features) | 90 s | 9.8 MB | 162 | 14.7 µs per eval including parsing the JSON input |
| cel 0.16.1 | 29 s | 6.1 MB | 51 | 1.1 µs with variables bound; 39 µs when the context is rebuilt from JSON each call |

Consequences **[M]**:
- Cedar's open-source `Authorizer` scales **linearly** in policy count (about 0.6 µs per policy whose scope does not match). 10k policies is 6 ms per decision, not microseconds. The policy-index "slicing" in the Cedar paper (section 3.3) is not what the crate does in `is_authorized` as far as this measurement shows. If we hold thousands of policies we must shard them ourselves (one `PolicySet` per team or channel root; the n=2 row is what a request pays after sharding).
- `PolicySet::from_str` ignored my `@id("take-payments")` annotation: the reported determining policy was `policy10000`. The docs say the same: `@id` is a CLI convention only **[V]**. Set ids with `Policy::new_id`/`from_json` when loading from Postgres, and the id can be the row key.
- The Cedar decision for the example returned `Allow` with the one determining policy id, which is the "which rule allowed it" answer.
- Entity construction is a real cost: building a handful of entities per request cost about 25 µs, more than the evaluation. Whoever calls Cedar must supply the entities.
- Caveat: one machine, one rule, micro-benchmarks, no schema validation, no concurrency. Not a load test.

## 1. Cedar

- **Version/cadence [V]** crates.io: cedar-policy 4.16.0, 2026-12-16; 4.15.0 11-16; 4.14.1 11-02; 4.14.0 10-17; 4.13.0 09-15; 4.12.0 07-28. Roughly monthly, semver-minor breaking changes only in experimental features. Licence Apache-2.0, `rust_version` 1.89.
- **Governance [S]** CNCF Sandbox, accepted 2025-10-08 (CNCF project page and AWS Open Source blog via search). GitHub README shows 2.0k stars, 211 forks **[V]**. Workspace includes cedar-policy-symcc (SMT analysis), cedar-language-server, cedar-wasm, formatter **[V]**.
- **Language [V]** docs.cedarpolicy.com: scope `principal/action/resource` with `==`, `in`, `is`, `is ... in ...`; `when`/`unless`; annotations; `like` with `*` wildcard only (no regex); `has`; sets with `contains`/`containsAny`; records; `context`. `in` is transitive and reflexive. A missing attribute in `when` makes the policy not match (error → skipped).
- **Evaluation [V]**: any satisfied `forbid` → Deny; else any satisfied `permit` → Allow; else Deny. Errored policies are skipped and reported in diagnostics. Determining policies: the satisfied permits for Allow, the satisfied forbids for a forbid-Deny, **empty for a default Deny**. So "why was this refused" has no policy to point at when nothing allowed it; we must say "no permit matched" ourselves.
- **Templates [V]**: slots `?principal` and `?resource` only, in scope on the right of `==`/`in`; linked policies follow template edits. Docs warn templates couple policy store to user lifecycle.
- **Hierarchy [V/M]**: entities carry parents; `in` is the ancestor test. A channel path can be modelled as a chain of `Channel` entities, each with the next shorter path as parent, so `resource in Channel::"payments"` is a prefix test. I ran exactly this (3-deep chain) and it worked. Cost: the caller must supply the chain plus every attribute entity used. The paper says slicing "performs well when ... P and R have relatively few ancestors" **[V, arXiv 2403.04651 HTML]**, so shallow channel paths are fine. Alternative: `resource.path like "payments/*"` with a string attribute, which needs no chain but cannot express "opened by a member of team X" any better.
- **Partial evaluation [V/S]**: docs.rs lists feature `tpe` (type-aware partial evaluation and batched authorization, "preferred over partial-eval") and `partial-eval` as experimental, "unstable and subject to breaking changes in any release"; `entity-manifest` deprecated in favour of `tpe`. v4.16.0 release notes (2026-12-16) say they plan to deprecate partial-eval, permissive-validate, partial-validate and entity-manifest **[V]**. TPE returns residuals grouped as satisfied/false/error/residual and supports `reauthorize` with concrete data (Lean spec) **[V]**. A snippet suggested a partial request may leave only the principal unknown **[S, truncated]**. I did not test TPE. AgentCore Gateway uses partial evaluation to hide tools that would always be denied **[S]**.
- **Formal/analysis [V]**: Lean model and differential testing (arXiv 2407.01688, "How We Built Cedar"); SMT analysis crate cedar-policy-symcc 0.10.0 (2026-12-16); paper reports analysis queries averaging 75.1 ms **[V]** (that is analysis, not request latency).
- **Published performance [V]**: the Cedar paper's introduction claims 28.7x-35.2x faster than OpenFGA and 42.8x-80.8x faster than Rego on randomly generated inputs, and 10x-18x from slicing with a templates-based encoding. Authors are Cedar's own team; the benchmark section was beyond what I could read. README gives no numbers **[V]**. Teleport/Doyensec comparison (2025-06-04) gives only pass/fail against 50 ms thresholds and says not to use it to compare engines **[V]**. regorus's README claims its RVM is 1.35-2.15x faster than Cedar on adapted benchmarks (vendor claim, pinned hardware) **[V]**. These conflict in direction; treat both as vendor claims.
- **Adopters**: AWS Verified Permissions (since 2023) **[R]**; Amazon Bedrock AgentCore Policy, GA 2026-03-03, Cedar over MCP tool calls, default-deny, schema generated from the gateway's MCP tool manifest, `LOG_ONLY` vs `ENFORCE` modes **[S]**; NVIDIA OpenShell **[S]**. Third-party evaluation: Figma's DSL post (2024-03-13) did not mention Cedar **[V]**.
- **Limits**: no regex, no loops, no user-defined functions; strings only via `like`; no I/O (bounded policies terminate) **[V]**. JSON policy format exists (`PolicyFromJsonError` in docs.rs) **[V]**; I did not inspect its schema.

## 2. OPA / Rego, regorus

- regorus 0.15.0 published 2026-11-09 (max version), 13.4M downloads **[V]**; README: "mostly compliant" with OPA v1.2.0, defaults to Rego v1, `no_std`, custom builtins in Rust, coverage reporting; missing builtins include globs.match, graphql, several JWT and netcidr suites, crypto by design. README mentions no partial evaluation, explain or decision log **[V]**. My build: 90 s, 162 crates, 9.8 MB **[M]**. Rego example from the OPA docs reads like logic programming (`some x in xs`, rules with several bodies as OR) **[V]**. Not an engineer-friendly "permit/forbid" shape. Explain: you would hand-build it (rule that returns a reason set). OPA's Compile API / partial evaluation is a Go server feature **[R]**; not available in regorus per README.

## 3. OpenFGA / SpiceDB / Zanzibar

- Neither embeds in a Rust process; both are Go servers (a sidecar/service) **[R]**. OpenFGA conditions are CEL, cost cap 100 by default, `Expand` ignores conditions, ListObjects has no pagination and varies with model complexity **[S]**. SpiceDB caveats are CEL; `LookupResources`/`LookupSubjects` exist; several recent advisories about LookupResources returning incomplete results or conditional-as-unconditional permission (CVE-2025-65111 and later) **[S]**. Postgres datastore exists for both **[R]**. Rust-native ReBAC: I found none worth adopting. Oso's open-source library is deprecated (post dated 2023-12-18) **[S]**. Airbnb Himeji (Medium, 2021) and Figma (2024-03-13, first-hand) are the useful engineering accounts, see section 7.
- Fit: great for "who is in what group, inherited", poor for "origin and opener" attribute conditions. Tuples would need to be written per task (opener, origin) which turns the question into data duplication.

## 4. Casbin (casbin-rs)

- crates.io casbin 3.0.0 published 2026-12-13 (4 days old, 1,189 downloads), prior 2.20.0 on 2026-02-04 **[V]**. Apache-2.0, 1.2k stars **[V]**. README lists ACL/RBAC/RBAC-with-domains/ABAC/RESTful models, adapter list not in README, no benchmark numbers, Enforcer is not thread-safe and needs `RwLock` **[V]**. sqlx-adapter supports Postgres **[S]**. keyMatch family exists in function_map.rs **[S]**. How `enforce` iterates policies: not verified; I believe it is a linear scan of policy rows **[R]**. Casbin gives allow/deny and `enforce_ex` explanation **[R]**. A major version bump 4 days ago means the API is not yet settled; I did not test.

## 5. Biscuit (biscuit-auth)

- biscuit-auth 7.0.0, 2026-12-10, after four alphas and an rc in Nov-Dec **[V]**; Apache-2.0 **[V]**. Properties **[V]**: public-key verified bearer token, offline attenuation (rights can only shrink), datalog blocks and checks, size ~258 B for one block and ~400 B attenuated in the README example; revocation is a non-goal (needs external state). Right use for us: carry "origin" as an attenuation chain, e.g. a webhook or orchestrator mints a token with `check if channel($c), $c.starts_with("payments/")`. Not a policy store. Version 7 is days old.

## 6. CEL (cel-rust)

- `cel` 0.16.1, 2026-11-24; `cel-interpreter` stopped at 0.10.0 on 2025-07-23, so the crate moved to `cel` **[V]**. cel-rust README: aims at full conformance, CI runs the cel-spec conformance suite, known failures listed in a separate file; cooperative cancellation and optional iteration budget; no cost estimator mentioned **[V]**. 736 stars **[V]**. 1.1 µs/eval, 51 crates, 29 s build **[M]**. CEL is what Google IAM conditions, Kubernetes ValidatingAdmissionPolicy, OpenFGA and SpiceDB use **[R/S]**. CEL has no notion of principal/resource/hierarchy; it is only the condition half.

## 7. AuthZEN

- OpenID Authorization API 1.0 is a **Final** specification, published 2026-01-11; approved after a vote 2025-12-23 to 2026-01-06 **[V]**. Endpoints (POST/JSON): `/access/v1/evaluation`, `/access/v1/evaluations` (batch, semantics `execute_all`/`deny_on_first_deny`/`permit_on_first_permit`), and search `/access/v1/search/subject`, `/resource`, `/action`, all optional per PDP, with opaque `next_token` paging **[V]**. Response `decision` boolean plus free-form `context` with `reason` as an example **[V]**. This maps cleanly onto "may X do Y" and onto candidate lookup (subject search). MCP tool-authorization profile still in progress **[S]**. Conformance programme in development **[S]**.

## 8. When home-grown stops scaling (first-hand vs vendor)

- First-hand: **Figma (2024-03-13)**: one `has_access?` method with boolean flags became unmanageable; checks were ~20% of DB load; they considered OPA, Zanzibar and Oso, "none really got to the core", and built a JSON-serializable triples DSL, deny overrides allow, data loading separate from policy logic, lazy loading with short-circuiting more than halved evaluation time **[V]**. **Airbnb Himeji (2021)**: duplicated permission checks across services drove a central Zanzibar-style tuple system **[S]**. Cloudflare: only an announcement of a migration, no architecture detail found **[S]**. I did not get GitHub, Slack, Oso, Aserto, Permit.io, Cerbos or AuthZed first-hand posts; those I saw were vendor pages (Cerbos "vs OpenFGA", Teleport) and are marketing.
- Lesson common to Figma: the trigger was rules multiplying with flags, and data loading tangled into policy. Both argue for a declarative rule set separate from loading, not for a general engine per se.

## 9. The example rule in four forms

Rule: agent owned by an account in team payments takes a task when: channel under `payments/`; channel opened by a member of payments; author in payments or agent `payments/orchestrator`; origin team payments.

**Cedar** (I ran this against cedar-policy 4.16.0; decision Allow, determining policy returned):
```
permit (
  principal is Agent,
  action == Action::"take",
  resource is Task in Channel::"payments"
) when {
  principal.owner in Team::"payments" &&
  resource.opener in Team::"payments" &&
  (resource.author in Team::"payments" || resource.author == Agent::"payments/orchestrator") &&
  resource.origin_team == Team::"payments"
};
```
Needs entities: Task (attrs author, opener, origin_team; parent = its channel), the channel chain, Agent (attr owner), User(s) with Team parents. Not run: schema validation.

**Rego** (ran in regorus 0.15.0 → true; team facts flattened into `input` by us, so there is no hierarchy in the policy):
```
package stafet
import rego.v1
default take := false
take if {
  startswith(input.task.channel, "payments/")
  input.agent.owner_team == "payments"
  input.task.opener_team == "payments"
  input.task.origin_team == "payments"
  author_ok
}
author_ok if input.task.author_team == "payments"
author_ok if input.task.author == "payments/orchestrator"
```

**Casbin** (not run; model syntax from memory **[R]**): model `r = agent, task`, `p = team`, matcher
`m = keyMatch(r.task.channel, p.team + "/*") && r.agent.owner_team == p.team && r.task.opener_team == p.team && r.task.origin_team == p.team && (r.task.author_team == p.team || r.task.author == p.team + "/orchestrator")`, with one policy row `p, payments`. Notable: the rule lives in the model file, the rows are only data; rules of this shape are not individually named in rows, so "which rule" is the row, not the clause.

**CEL condition** on a stored grant (ran in cel 0.16.1 → true):
`task.channel.startsWith("payments/") && agent.owner_team == "payments" && task.opener_team == "payments" && task.origin_team == "payments" && (task.author_team == "payments" || task.author == "payments/orchestrator")`

Readability: Cedar's scope line says who/what/where in one place, and `in` reads as membership; I would rank Cedar and CEL close, Rego harder (default rules, multi-body OR), Casbin hardest (rule in matcher string, arguments positional). Easiest to get wrong: Cedar - forgetting `has` on optional attributes (policy then silently does not match); CEL - nothing stops a misspelt field until runtime unless typed.

## 10. Candidate lookup ("which agents could take this task")

- Cedar: no supported inverse query in the stable API. TPE with unknown principal yields residual policies, which you would still evaluate per candidate **[S, untested]**; it is experimental and flagged for rework. The paper's slicing keys policies by principal and resource scope entities **[V]**, which is the hint for design, but the crate's `is_authorized` was linear in my test **[M]**.
- Rego/regorus: no partial evaluation per README **[V]**. OPA proper has a compile API **[R]**.
- Casbin: `get_implicit_users_for_permission`-style calls exist **[R]**, not verified.
- OpenFGA ListUsers / SpiceDB LookupSubjects solve it in the tuple store, with the caveats above **[S]**.
- AuthZEN subject search is the API shape, not an algorithm **[V]**.
- Practical answer for us: keep a relational index (agent -> team prefix, subscribed path prefixes) in Postgres, narrow with an indexed prefix query to a small candidate set, then run the engine on those few as the final check.

## 11. What I did not cover or verify
- Cedar paper section 5.2 numbers (couldn't read); Cedar JSON policy schema; TPE behaviour; Cedar schema/validator measurements; casbin-rs internals and performance; regorus RVM; Postgres tuple-store performance; GitHub/Slack/Cloudflare/Oso/Aserto/Permit.io/Cerbos/AuthZed first-hand posts; whether AWS's Verified Permissions indexing is in the open crate (my benchmark suggests not).
