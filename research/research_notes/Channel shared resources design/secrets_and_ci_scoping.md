# Secrets managers and CI/CD systems: scoping, inheritance, add flows, approval, audit (as of Dec 2026)

Method note: facts below come from official docs fetched in this session (via a summarising fetch tool, so exact wording is as the tool quoted it) and from search-result summaries for incidents/reports. Items marked UNVERIFIED were not opened at the primary source. Where a page did not state something, that is recorded as a Gap, not guessed. One fetched page (1Password docs) contained an embedded instruction aimed at an AI reader; it was ignored.

## 1. GitHub Actions: levels, precedence, environments, forks, OIDC, incidents

### Takeaway
GitHub defines a secret at the place it lives (org, repo, or environment) and org secrets are *attached* to repos by an access policy. The lowest level wins on a name clash. Environment secrets are the only level with an approval gate (required reviewers, wait timer, branch rules). Withholding from forks is a platform default, but the trigger `pull_request_target` re-grants secrets and has been the main real-world failure; third-party actions and write-access users remain big leaks.

### Cited Findings
- Three levels: repository, environment, organization. Org secrets are shared across repos "using an access policy"; org owners create them. — [Using secrets](https://docs.github.com/en/actions/security-guides/using-secrets-in-github-actions)
- Org secret repository-access policy: all repos, private repos only, or a selected list; GitHub CLI default is private repos only. Org-level secrets are not accessible to private repos on GitHub Free. — [Using secrets](https://docs.github.com/en/actions/security-guides/using-secrets-in-github-actions)
- Precedence: "If a secret with the same name exists at multiple levels, the secret at the lowest level takes precedence." Repo overrides org; environment overrides both. — [Secrets reference](https://docs.github.com/en/actions/reference/security/secrets)
- Limits: 1,000 org secrets, 100 repo secrets, 100 environment secrets; 48 KB each; if a repo can see >100 org secrets only the first 100 alphabetically are usable (a silent truncation). Names: letters/digits/underscore, stored upper-case, unique within the repo/org/enterprise. — [Secrets reference](https://docs.github.com/en/actions/reference/security/secrets)
- Who can add: repo secrets need write access (org repos); environment secrets need admin on org repos; org secrets need org owner. — [Using secrets](https://docs.github.com/en/actions/security-guides/using-secrets-in-github-actions)
- Secrets are encrypted client-side with libsodium sealed boxes before reaching GitHub (the adder encrypts to a repo public key); GitHub can still decrypt to inject into runs, so it is not "no-one-can-read" at the service level. Actions can read a secret only if the workflow explicitly references it. — [Secrets concept](https://docs.github.com/en/actions/concepts/security/secrets)
- "Any user with write access to your repository has read access to all secrets configured in your repository" (write access can run a workflow that prints/exfiltrates them). — [Security hardening](https://docs.github.com/en/actions/security-for-github-actions/security-guides/security-hardening-for-github-actions)
- Environments: up to 6 required reviewers (people or teams), only one needs to approve; optional "prevent self-review"; wait timer in minutes; deployment branch/tag patterns; custom protection rules via GitHub Apps; "Allow administrators to bypass" is on by default. Environment secrets are released to a job only after the rules pass. — [Environments](https://docs.github.com/en/actions/deployment/targeting-different-environments/using-environments-for-deployment)
- Environment plan gating: on Free, environments for public repos only; if a repo becomes private, protection rules and environment secrets are ignored. — [Environments](https://docs.github.com/en/actions/deployment/targeting-different-environments/using-environments-for-deployment)
- Fork PRs: "With the exception of GITHUB_TOKEN, secrets are not passed to the runner when a workflow is triggered from a forked repository." Secrets are also not passed automatically to reusable workflows and are unavailable to Dependabot-triggered workflows (Dependabot has its own secret store). An unset secret silently evaluates to an empty string. — [Using secrets](https://docs.github.com/en/actions/security-guides/using-secrets-in-github-actions)
- `pull_request_target` workflows are privileged ("may have repository write access and access to referenced secrets"); docs say avoid it and never check out untrusted PR code in it. Self-hosted runners let anyone who can open a fork PR reach secrets. — [Security hardening](https://docs.github.com/en/actions/security-for-github-actions/security-guides/security-hardening-for-github-actions)
- OIDC: instead of stored cloud credentials, a job gets a signed token whose claims (`sub`, `environment`, `ref`, `repository`, `repository_owner`, `job_workflow_ref`) a cloud provider matches against a trust policy. Default `sub` e.g. `repo:octo-org/octo-repo:environment:Production`. Org/repo admins can customize `sub` via REST API; docs recommend at least one condition so untrusted repos cannot obtain tokens. — [OIDC reference](https://docs.github.com/en/actions/reference/security/oidc); hardening page states the aim is to "stop storing these credentials as long-lived secrets" — [Security hardening](https://docs.github.com/en/actions/security-for-github-actions/security-guides/security-hardening-for-github-actions)
- Pin actions to a full commit SHA; tags "can be moved or deleted". — [Security hardening](https://docs.github.com/en/actions/security-for-github-actions/security-guides/security-hardening-for-github-actions)
- Incident, tj-actions/changed-files (CVE-2025-30066): tags v1 through v45.0.7 were repointed on 14-15 March 2025 to a malicious commit that dumped runner secrets into workflow logs (double-base64); reportedly AWS keys, GitHub PATs, npm tokens, private RSA keys; one advisory says >23,000 repos affected; listed in CISA KEV (per CVE records). Fix: v46+, pin to SHA, rotate. — [heise](https://heise.de/-10321430), [BleepingComputer](https://www.bleepingcomputer.com/news/security/supply-chain-attack-on-popular-github-action-exposes-ci-cd-secrets/amp/), [NVD](https://nvd.nist.gov/vuln/detail/CVE-2025-30066). Exact counts differ by source; I did not open the GitHub advisory.
- Incident, Shai-Hulud npm worm: Sept 2025 wave stole npm tokens and GitHub secrets and planted workflows that sent the `secrets` context to a webhook/logs; Shai-Hulud 2.0 (Nov 2025) one count: 621 packages, ~25,000 repos, 14,206 leaked secrets of which 2,485 still valid; it registered hosts as a self-hosted runner. It also harvested from AWS Secrets Manager, GCP Secret Manager (MITRE). A May 2026 "Mini Shai-Hulud" wave scraped tokens from Actions runner memory (Socket via SC World). — [Wiz](https://www.wiz.io/blog/shai-hulud-npm-supply-chain-attack), [GitGuardian](https://blog.gitguardian.com/shai-hulud-2/), [MITRE S9008](https://attack.mitre.org/software/S9008/), [SC World](https://www.scworld.com/news/new-mini-shai-hulud-attack-targets-npm-ecosystem). Figures are from search snippets (UNVERIFIED at primary).
- 2026 `pull_request_target` abuse: "hackerbot-claw" (21 Feb-2 Mar 2026; 3 of 5 successful attacks used `pull_request_target` + checkout of fork code), kubernetes-el pwn request (5 Mar 2026, token stolen, malicious commits pushed), "prt-scan" AI-assisted campaign flagged 2 Apr 2026 (~475 malicious PRs in ~26 hours per a secondary report). — [InfoQ](https://infoq.com/news/2026/03/ai-bot-github-actions-exploit/), [StepSecurity](https://www.stepsecurity.io/blog/kubernetes-el-compromised-how-a-pwn-request-exploited-a-popular-emacs-package), [CSA](https://labs.cloudsecurityalliance.org/research/csa-research-note-github-actions-prt-scan-supply-chain-2026/)
- GitHub's platform response (per Wiz): `actions/checkout@v7` blocks fork checkouts in untrusted triggers from 18 Jun 2026; backported to older majors 20 Jul 2026; Workflow Execution Protections GA 17 Sep 2026; default event policy blocking `pull_request_target` in *public* repos scheduled 2 Dec 2026 (enforcement status at time of writing not confirmed; one source said already in effect). Still working: `issue_comment`/`repository_dispatch`, script injection via `${{ }}` in `run:`, artifact poisoning via `workflow_run`, non-ephemeral self-hosted runners, private/internal repos not covered by the default policy. "Require approval for all external contributors" does not gate `pull_request_target`. — [Wiz](https://www.wiz.io/blog/github-actions-security-pwn-request-reckoning)

### Inferences
- GitHub's model has three real separations worth copying: (a) who may *define* (owner/admin) vs who may *use* (write access to a repo that has the secret) vs who may *release* (environment reviewers); (b) a gate attached to the *use site* (environment) not the secret; (c) default withholding for untrusted origins. Its failures are exactly where the use site runs attacker-influenced code: any write-access user, any third-party step, any privileged trigger.
- "Lowest level wins" is simple but lets a repo admin shadow an org secret silently; the docs page fetched did not mention any UI that shows the effective result.

### Gaps
- Variables (non-secret) precedence: believed same lowest-level rule but not confirmed in a fetched page.
- Org-secret "attach to repo" audit/log view and enterprise-level secrets not researched.
- GitHub Actions audit-log events for secret access: not researched.

## 2. GitLab CI/CD variables

### Takeaway
GitLab inherits down a group tree *implicitly and recursively*: anything set on a group reaches every descendant project unless narrowed by protected/environment scope. Precedence is explicit and documented; "hidden" gives write-only entry.

### Cited Findings
- Levels and who adds: instance (administrator), group (Owner), project (Maintainer). Subgroup variables inherited recursively; if group and subgroup both define a name, the closest subgroup wins. — [GitLab CI/CD variables](https://docs.gitlab.com/ci/variables/)
- Precedence high→low: policy-execution variables; manual job variables; pipeline variables (run page, schedules, API, triggers); **project**; **group**; **instance**; dotenv reports; `.gitlab-ci.yml` variables; deployment variables; predefined. "The highest-precedence value that exists overrides all lower-precedence values." — [GitLab CI/CD variables](https://docs.gitlab.com/ci/variables/)
- Protected: available only to pipelines on protected branches/tags; MR pipelines can optionally access them. Masked: `[MASKED]` in logs, ≥8 chars, single line, not a guarantee (docs recommend a secrets manager). Default visibility for new variables became Masked in GitLab 18.3. — [GitLab CI/CD variables](https://docs.gitlab.com/ci/variables/)
- Hidden ("Masked and hidden"): can only be chosen at creation; value can never be revealed in the UI again but jobs can use it. This is a write-only entry. — [GitLab CI/CD variables](https://docs.gitlab.com/ci/variables/)
- Environment scope: All (`*`), a specific environment, or a wildcard; group-level scope needs Premium/Ultimate; not offered for instance variables. — [GitLab CI/CD variables](https://docs.gitlab.com/ci/variables/)
- Limits: 8,000 variables per project; 1,000 per group on GitLab.com (30,000 self-managed). — [GitLab CI/CD variables](https://docs.gitlab.com/ci/variables/)
- Risk stated in docs: code in `.gitlab-ci.yml` can leak variables; fork pipelines cannot read parent variables by default, but running an MR pipeline in the parent for a fork's change makes all variables available. — [GitLab CI/CD variables](https://docs.gitlab.com/ee/ci/variables/) (search summary of the same page)

### Inferences
- What goes wrong with inherited group variables (reasoned from the documented rules, not from a sourced incident): a new project created or moved into a group silently receives every group variable; a variable added to a high group reaches projects whose owners never agreed; project-over-group precedence means a project can silently shadow a group value. Group-level environment scope being paid-only means the free tier has only protected-branch narrowing. I found no sourced post-mortem specifically on this; treat as hypothesis.

### Gaps
- No practitioner incident write-up on GitLab group-variable over-exposure found in one search (results were only docs). 
- GitLab's "effective variables for this project" UI behaviour: only that a project's settings lists the group variables available to it (search summary); not verified.

## 3. HCP Terraform variable sets (cleanest "define once, attach to many")

### Takeaway
Variable sets are first-class objects owned by an org or project, then *applied* to workspaces/projects/globally. Sensitive variables are write-only. A "priority" flag lets the owner prevent downstream override.

### Cited Findings
- Sets are "reusable collections of variables" owned by an organization or a project; org-owned sets can "apply globally" (all existing and future workspaces) or to selected projects/workspaces; project-owned sets apply to the whole project or selected workspaces. Removing a set from one workspace does not delete it elsewhere. — [Managing variables](https://developer.hashicorp.com/terraform/cloud-docs/workspaces/variables/managing-variables)
- Precedence: run-specific values (`-var`, `TF_VAR_`) beat workspace variables, which beat variable-set values (UI shows OVERWRITTEN); variables in one set can overwrite another's; **priority** sets override everything at more specific scopes, including CLI flags and tfvars. Two global sets cannot declare the same key (error). — [Managing variables](https://developer.hashicorp.com/terraform/cloud-docs/workspaces/variables/managing-variables)
- Sensitive = write-only: value cannot be read in UI or API; users with read-write can set a new value but not change other attributes (delete and recreate instead). Values encrypted via Vault transit. Can still leak via outputs/state if config prints them. — [Managing variables](https://developer.hashicorp.com/terraform/cloud-docs/workspaces/variables/managing-variables)

### Inferences
- Priority flag is the one documented "parent cannot be overridden by child" control found in this research; otherwise child-wins is the norm (GitHub, Terraform), except GitLab where project beats group but pipeline beats both.
- Rejecting duplicate global keys (an error, not a silent winner) is a design alternative to precedence.

### Gaps
- Audit/run-level view of "which sets applied to this run" not checked.

## 4. Vault / OpenBao

### Takeaway
Vault separates policy (path ACLs) from storage and from identity; its distinctive ideas are namespaces, dynamic per-consumer leased credentials, and response wrapping for hand-off.

### Cited Findings
- Namespaces: each is "a mini-Vault instance" with own engines, auth methods, policies, identities; delegated admins can create child namespaces; parents can assert policies on child identities via `group-policy-application`. Whether all parent policies auto-apply to children was not stated. Enterprise/HCP only. — [Namespaces](https://developer.hashicorp.com/vault/docs/enterprise/namespaces)
- Dynamic secrets: credentials created on demand per role, each with a lease (default TTL 1h, max 24h), revoked at expiry; every service gets unique credentials, so audit identifies the service instance. — [Database secrets engine](https://developer.hashicorp.com/vault/docs/secrets/databases)
- Response wrapping: the response is placed in the cubbyhole of a single-use token with its own short TTL (`X-Vault-Wrap-TTL`); only one party can unwrap; an already-unwrapped/expired token signals interception; `sys/wrapping/lookup` lets the recipient verify creation path. — [Response wrapping](https://developer.hashicorp.com/vault/docs/concepts/response-wrapping)

### Inferences
- Response wrapping is the established answer to "hand a secret to someone/something without the intermediary seeing it" and gives built-in tamper evidence; relevant to a coordinator that relays a grant to a runner.

### Gaps
- Policy path syntax, templated policies, OpenBao differences, KV v2 versioning not fetched.

## 5. Doppler, Infisical, 1Password

### Takeaway
Doppler and Infisical both model project → environment → (config|folder), with overlay/import mechanics and references; only Infisical (enterprise) has approval workflows and access requests. 1Password scopes machine access by vault.

### Cited Findings
- Doppler: each project has root configs dev/stg/prd; branch configs inherit from the root of their environment; changes to the root flow down; a branch holds its own overrides as an overlay; duplicating a branch inherits from the same root; personal configs (`dev_personal`) per user. — [Branch configs](https://docs.doppler.com/docs/branch-configs). Doppler secret-referencing page returned 404; not covered.
- Infisical change policies: per environment, create automatic change requests; approvers approve, then a separate merge step; self-approval toggle; auto-approval rules; bypass (only the request creator can bypass; admins alerted). Enterprise tier only. Policies described by environment; path scoping not described on that page. — [PR workflows](https://infisical.com/docs/documentation/platform/pr-workflows)
- Infisical imports bypass approval unless "Require Approval for Imported Secrets" is on; an import that ignores the policy reads source directly, so source changes skip approval. — [PR workflows](https://infisical.com/docs/documentation/platform/pr-workflows)
- Infisical access requests: user picks environment, secret path (`/**` for subtree), permission (Read/Create/Edit/Delete), duration (capped by policy Max Time Period), justification; sequential approver steps with min approvals; approvers can shorten duration or revoke later; bypass for break-glass. Enterprise only. — [Access requests](https://infisical.com/docs/documentation/platform/access-controls/access-requests)
- Infisical references: `${KEY}`, `${env.KEY}`, `${env.folder.KEY}`, `${@project.env.KEY}`; the reader must have read access to every referenced scope or it stays unresolved; max 100 references per value; "the value from the bottom-most import wins"; one import level searched, not transitive; destination key overrides imported value. — [Secret reference](https://infisical.com/docs/documentation/platform/secret-reference)
- 1Password: service-account tokens are scoped to specific vaults or Environments with chosen permissions; up to 100 service accounts; Connect server is a self-hosted REST API for high-volume/low-latency. — [Service accounts](https://www.1password.dev/service-accounts/). Whether vault access can be changed after creation was not stated (commonly believed fixed at creation; UNVERIFIED).

### Inferences
- Infisical's access request is the closest documented "non-admin requests, owner approves, time-boxed, path-scoped, revocable" flow. The import-bypasses-approval gotcha is a general lesson: any "attach/include" mechanism needs the same gate as a direct edit.

### Gaps
- Doppler references/service-token scoping, 1Password Environments, Doppler/Infisical add CLI commands (e.g. `doppler secrets set`, `infisical secrets set`) not fetched.

## 6. AWS Secrets Manager / Parameter Store, Kubernetes, External Secrets Operator

### Cited Findings
- AWS: access control via IAM identity policies, resource-based policies, and ABAC; AWS recommends not giving end users administrator permissions because enabling rotation needs IAMFullAccess; rotation via Lambda; KMS key per secret; cross-account access and replication are separate permissions. — [Secrets Manager auth](https://docs.aws.amazon.com/secretsmanager/latest/userguide/auth-and-access.html)
- Kubernetes: Secrets are namespaced; "A user who can create a Pod that uses a Secret can also see the value of that Secret"; `list` access implicitly reveals contents; Secrets are base64, unencrypted in etcd by default; use separate namespaces, short-lived secrets, audit alerts. — [Secrets good practices](https://kubernetes.io/docs/concepts/security/secrets-good-practices/)
- External Secrets Operator: a SecretStore is namespaced and maps to one external API instance, cannot be referenced across namespaces; cross-namespace use needs a ClusterSecretStore. — [ESO SecretStore](https://external-secrets.io/latest/api/secretstore/)

### Inferences
- K8s shows "use implies read": whoever can run a workload with a secret can extract it. Same as GitHub write-access. Mitigation is not hiding but brokering (proxy/dynamic credentials).
- ESO's store-vs-cluster-store split is the cleanest example of defining a *connection to a secret source* separately from the *secret*, with a wider scope requiring a different, more privileged object.

### Gaps
- Parameter Store path hierarchy and IAM path-prefix policies, ESO ClusterSecretStore namespace conditions, ClusterExternalSecret not fetched.

## 7. Define-once vs attach-to-many, add flows, write-only, requests (cross-cutting)

### Takeaway
Products that separate definition from attachment: Terraform variable sets, GitHub org secrets (policy of repos), ESO stores, Vault policies/roles, Infisical imports/references, Doppler branch configs. Products where the secret lives in its scope: GitHub repo/environment secrets, GitLab project variables (group variables are attach-by-inheritance).

### Cited Findings
- Write-only entry exists in: Terraform sensitive variables, GitLab hidden variables (creation-time only), GitHub (adder encrypts client-side, UI never shows value back though GitHub can decrypt). Sources as above.
- Non-admin request + owner approval: Infisical Access Requests and Change Requests (enterprise). No equivalent found for GitHub, GitLab or Terraform in this research (not searched exhaustively).
- Approval gate at use time: GitHub environment required reviewers (release of secret to a job only after approval).

### Inferences
- Three separable gates appear: define/add, attach/scope, release/use. Mature products let different people own each.
- Effective-set view: I did not find documentation of a first-class "resolved/effective secrets at this node" view in GitHub or GitLab; Terraform shows OVERWRITTEN flags; Infisical shows import source labels. Treat as a gap and a differentiator opportunity.

### Gaps
- Systematic check of "effective permissions" views across products not done.

## 8. Sprawl, over-sharing and practitioner data

### Cited Findings
- GitGuardian State of Secrets Sprawl 2026 (5th ed., 17 Mar 2026, 2025 data): ~28.65M new hardcoded secrets on public GitHub, +34% YoY; AI-service secret leaks 1,275,105, +81%; Claude Code co-authored commits leaked at ~2x baseline (3.2% vs 1.5%); 24,008 unique secrets in MCP config files, 2,117 valid; internal repos ~6x more likely than public to contain hardcoded secrets; 64% of valid secrets from 2022 still not revoked in 2026; 28% of sprawl occurs only outside code repos (collaboration tools). — [GitGuardian blog](https://blog.gitguardian.com/the-state-of-secrets-sprawl-2026/), [The Hacker News](https://thehackernews.com/2026/03/the-state-of-secrets-sprawl-2026-9.html), [Help Net Security](https://www.helpnetsecurity.com/2026/03/27/gitguardian-exposed-credentials-risk-report/). Figures from secondary coverage; full PDF not opened.

### Inferences
- The "64% still valid after 4 years" and "28% outside code" data argue for: expiry by default, rotation tracking, and keeping secret values out of chat/message content.

### Gaps
- Verizon DBIR, surveys on over-shared secrets, and HN/Reddit comparison threads on which model is easiest to use correctly were not found/searched: no sourced practitioner ranking. Do not cite one.

## 9. Rotation and versioning

### Cited Findings
- Vault dynamic secrets rotate by lease expiry (default TTL 1h, max 24h), each consumer with unique credentials. — [Vault DB engine](https://developer.hashicorp.com/vault/docs/secrets/databases)
- AWS Secrets Manager rotates via Lambda functions. — [AWS auth page](https://docs.aws.amazon.com/secretsmanager/latest/userguide/auth-and-access.html). Staging labels (AWSCURRENT/AWSPREVIOUS) not verified in a fetched page.
- Incident guidance for tj-actions: rotate all secrets exposed in the window. — [NVD/Aqua summaries via search](https://nvd.nist.gov/vuln/detail/CVE-2025-30066)
- GitHub: referencing an unset secret yields empty string, so a deleted/renamed shared secret fails silently. — [Using secrets](https://docs.github.com/en/actions/security-guides/using-secrets-in-github-actions)

### Inferences
- Where a value is referenced by name from many consumers (GitHub org secret, Terraform set, ESO), rotation is one edit; where it is copied (per-repo secrets), rotation is N edits. Define-once/attach-many makes rotation tractable; the silent-empty-string failure suggests a product should error loudly on a missing grant.

### Gaps
- Doppler/Infisical/1Password rotation features not researched; Infisical/Doppler secret version history not fetched.
