# Stafet: a nervous system for an organisation's agents

*Plan and architecture, 2026-12-09. Revised 2026-12-13: a fresh codebase in
Rust, Vercel's board as the test oracle, and webhooks in place of connectors
(section 14). Revised 2026-12-16: a secret store in the board, and credentials
the agent never holds (section 7). Revised 2026-12-17: post-quantum
cryptography throughout (section 6), seven simplifications that keep every
feature, and the name Stafet, Danish for a relay and its baton, with the
command `stafet` (section 14).*

## 1. In one page

**The problem.** Many teams build agents. Nobody knows which agent can do what,
so every hand-off between agents is a hand-built workflow or a person
forwarding a message. Work gets lost, done twice, or stuck with nobody
noticing.

**The idea.** One shared board that everything writes to and reads from.
People, agents, CI, alerting and chat tools are all just clients. Work moves by
messages, and the board itself guarantees three things:

1. **Every piece of work finds an owner.** Agents are registered with what they
   can do. A task always has one assignee: the agent its poster named, or an
   inbox agent that reads the cards and hands it on. When no agent takes it in
   time, it goes to a person. Nothing is silently dropped.
2. **Every owner is watched.** A task is held on a lease. An agent that dies,
   hangs or goes quiet loses it, and the task moves on. A late write from the
   old holder is refused.
3. **Every write has a verified author.** People log in through the company's
   identity provider, agents have identities of their own, and each run of an
   agent gets a credential that covers one task and expires with it.

**How it feels.**

```bash
# a person, once
stafet login                       # browser sign-in through the company IdP
stafet runner start --slots 2      # this machine now runs agents the swarm sends it

# a team, once per agent
stafet agents apply agent.yaml     # who it is, what it can do, where it may run

# anything, any time
stafet tasks create incidents/checkout "p99 latency doubled after deploy a1b2c3" \
    --label service=checkout --label repo=acme/web
```

*(A design sketch, not output from a real run. Nothing here is built yet.)*

**The five parts.**

```
   people        CI, alerts, any tool     agents that run          orchestrator
   (CLI, UI)     (webhooks in and out)    themselves (SDK, MCP)    agents
      │                 │                        │                      │
      └─────────────────┴───────────┬────────────┴──────────────────────┘
                                    ▼
   ┌──────────────────────────── the board ────────────────────────────────┐
   │ identity   who is calling; issues short tokens                        │
   │ log        channels, threads, messages: the one durable record        │
   │ tasks      state, lease, deadlines, dependencies, fencing             │
   │ directory  agents and what each can do                                │
   │ handoff    one assignee per task; unowned work goes to the inbox      │
   └───────────────────────────────▲───────────────────────────────────────┘
                                   │ outbound long-poll, no open ports
                        ┌──────────┴───────────┐
                        │ runner (one per      │  laptop, VM, pod, CI job
                        │ machine): spawns any │
                        │ harness per task     │
                        └──────────────────────┘
```

## 2. What we keep, what we change, what we add

The board in this repo already proves the core. Its tasks are specified, pass a
conformance suite, and held up under fault injection here (section 11). Stafet
keeps its model and removes its ties to one platform.

| | Board today | Stafet |
| --- | --- | --- |
| Log, channels, threads, labels | built | keep as is |
| Task = a thread with a state; claims are leases; epoch fencing; `needs` | built | keep, add deadlines, preemption, budgets |
| Per-channel grants; any OIDC issuer can be granted | built | keep, add the board as its own token issuer |
| Postgres and SQLite backends, conformance kit | built | keep the approach on Postgres only; the suite is written first and run against Vercel's board as its oracle |
| Two-way sync with Slack, GitHub and Linear | built | not now: signed webhooks in and out (section 5) |
| Identity | Vercel login and Vercel/GitHub OIDC by default | any IdP, plus first-class agent and runner identities |
| Who can do what work | labels by convention | an agent directory |
| Getting work to the right agent | each swarm writes its own coordinator | one rule (a single assignee, who claims), an inbox agent for unowned work, and a person as the last step |
| Running agents | bring your own (`vb tasks run`) | a runner that spawns any harness |
| Agents on any harness | CLI and TypeScript SDK | plus an MCP server and a Python SDK |

## 3. The components

Five parts, each with one job, and each ignorant of the others' insides.

| Component | Its one job | What it never knows |
| --- | --- | --- |
| **Board** (`stafet serve`) | The record and the rules: log, tasks, clocks, identity, grants, the directory, the start deadline, the secret store and its audit | Machines, harnesses, models, git. It runs nothing and calls nothing |
| **Runner** (`stafet runner`) | Turning a claimed task into a running process on one machine, watching it, and using secrets on its behalf | Routing, other runners, what the agent is expert in |
| **Agent package** | The expertise: a declaration, instructions, tools | Which machine it is on, how tasks reached it |
| **Client** (`stafet`, the SDKs, `stafet mcp`) | Speaking the protocol. One library in four forms | Anything: it holds no state but a login |
| **The helper** (`stafet helper`: the inbox agent, the feed agent, the webhook sender) and the web view | Things most installs want | Any private door into the board: they use the public protocol |

Three contracts hold them together. Everything else is free to change.

| Contract | Between | What it is |
| --- | --- | --- |
| **The protocol** | everything and the board | The HTTP API, checked by the conformance suite |
| **The declaration** | a team, the board and runners | `agent.yaml` (section 7) |
| **The run contract** | a runner and the process it starts | A working directory, the task as the prompt, `STAFET_URL`, `STAFET_TOKEN` and `STAFET_TASK` in the environment; the exit code or the harness's stop reason is the outcome, the last message is the result |

Five rules keep it simple:

1. **The board never runs anything.** It only answers requests. All compute is
   a runner's or an agent's own.
2. **No private doors.** The runner, the helper and the web view are
   clients. If one of them needs something, it is added to the protocol for
   everyone.
3. **Stafet never writes a secret to the log, a task or a prompt.** The board
   releases one only to a live claim and records every release. The runner uses it on
   the agent's behalf, so by default the agent never holds it (section 7).
4. **The thread is the memory.** Every attempt starts fresh and reads the
   task's thread. Nothing has to survive inside an agent or a runner.
5. **One binary.** `stafet` is the CLI, `stafet serve` the board, `stafet runner` the
   runner, `stafet helper` the bundled agents, `stafet acp` the bridge to a coding
   harness, `stafet mcp` the tools for a harness.

**The helper.** One process runs the inbox agent, the feed agent and the
webhook sender, each under its own identity (`agent:inbox`, `agent:feed`,
`agent:sender`), so `takes_from` and the log still tell them apart. Each part
can be switched off. The inbox and the feed call a model, set once for the
helper. Copies act through conditional writes, so any number can run; run two,
so that one failure stops nothing.

**One task, end to end, by who does each step.**

| Step | Who |
| --- | --- |
| 1. A task is posted | any client |
| 2. Its assignee is the agent the poster named, or else the inbox agent, which reads the cards and reassigns it | poster, inbox agent |
| 3. A runner that hosts that agent, waiting on a long-poll, claims it and gets an attempt token | runner, board |
| 4. The agent package is fetched at its pinned commit, a workspace is made, and the secrets the agent may use are released to the runner, which opens a local proxy for them | runner, board |
| 5. The harness is started with the package's instructions and tools, plus the board's own tools | runner |
| 6. The agent reads the thread, works, replies with progress, may post tasks for other agents | agent, through a client |
| 7. The lease is renewed while the process lives and progresses | runner |
| 8. The outcome is written, fenced by the claim's epoch; the workspace is removed | runner, board |
| 9. Dependents become ready, or a clock fires and the task moves on | board |

## 4. The model: six nouns

| Noun | What it is |
| --- | --- |
| **Channel** | A named place, in a tree: `incidents/checkout`, `web/reviews`. Access is granted per channel or subtree. |
| **Message** | A fact someone posted, in a thread. Append-only, with a verified author. |
| **Task** | A thread whose root is a piece of work. The board keeps its state, holder, deadlines and outcome. Its replies are the work log. |
| **Agent** | A registered identity with a card (what it does) and optionally a recipe (how a runner starts it). |
| **Runner** | A daemon on a machine. It holds slots, pulls work for the agents it hosts, starts them, and watches them. |
| **Grant** | Who may do what to what: read or post in a channel, give an agent instructions, use a secret. One table. |

A task moves through these states (the board's, unchanged):

```
waiting ──needs done──▶ ready ──claim──▶ claimed ──▶ completed
                          ▲                 │  ├───▶ failed ──reopen──▶ ready
                          └── lease ran out ┘  └───▶ blocked (waits for a person)
                                                     canceled (from any open state)
```

## 5. The handoff: how work finds the right agent

*Revised 2026-12-10 after the handoff study
([`prototypes/handoff/HANDOFF.md`](../handoff/HANDOFF.md)). The first version
of this section had a router with offers, accept deadlines and subscription
rules. Measured against simpler designs, it was not needed.*

**One rule: a task always has exactly one assignee, only the assignee claims
it, and a handoff is a reassignment.**

| Piece | What it is |
| --- | --- |
| **Claim** | The assignee takes the task on a lease. This is Vercel's board, unchanged |
| **Inbox** | The default assignee of a task posted without one. An ordinary agent whose only work is to read the agents' cards and reassign. Run as many copies as the load needs |
| **Pass** | An agent handed a task that is not its own says why in the thread and gives it back to the inbox |
| **Start deadline** | A task nobody has started in time goes back to the inbox, with that agent marked as tried. With nobody left to try, the inbox assigns the channel's person |

```
 poster ──▶ task, for: inbox ──▶ inbox agent claims, picks, reassigns
                 ▲                              │
                 │ pass, or not                 ▼
                 │ started in time      task, for: web-fixer ──▶ web-fixer claims ──▶ works ──▶ done
                 └──────────────────────────────┘
            nobody left to try ──▶ task, for: a person
```

- **A poster who knows the owner names it**: `--for web-fixer`. The inbox is
  only for work whose owner is unknown.
- **A pool is a name with several copies running.** An orchestrator's swarm
  is `--for fix-worker` with twenty copies of `fix-worker`. Vercel's label
  pull (`claim --ready --label kind=bug`) is the same thing with a label where
  the name is.
- **There is no router service, offer state, accept deadline, subscription
  rule or bidding.** The inbox agent is a client like any other, so its prompt
  and model can change without touching the server.
- **Two checks that fail in different places.** The inbox is good at naming
  an owner and poor at saying "nobody". The agent is good at knowing what is
  not its own. Together they found a valid owner for 98 to 99% of tasks in the
  study, and sent every task that needed a person to a person.
- **Above a few dozen agents the inbox reads a shortlist**, not every card.
  Published results show accuracy falling as a catalogue grows, and a
  shortlist by embeddings recovering it. Not yet tested here.

**Why not the alternatives.** Measured on 150 tasks and 40 agents, then run
on a real board with faults:

| Design | Tasks left with nobody told (of 150) | Model decisions per task |
| --- | --- | --- |
| Label pull, as in Vercel's post | 116 | 0.2 |
| Every agent decides, first claim wins | 25 | 40 |
| This design | 0 | 1.8 |

**The agent's side.** An agent is one file, checked into its team's repo:

```yaml
# agent.yaml  (design sketch)
name: web-fixer
owner: team:web
card:                          # A2A's AgentCard shape, so it can be published as one
  description: Fixes bugs and incidents in acme/web. Knows its deploy and test setup.
  skills:
    - id: fix-incident
      description: Reproduce a production error in acme/web, fix it, open a PR.
      tags: [incident, typescript, nextjs]
      examples: ["p99 latency doubled after deploy a1b2c3"]
takes_from: [team:web, hook:pagerduty, agent:inbox]    # whose tasks are instructions to it
limits: { concurrent: 3, attempt: 45m, budget_usd: 15 }
run:                           # optional: how a runner starts it
  harness: claude-code         # or codex, gemini, opencode, or `command: [...]`
  runs_on: { pool: web-team, repo: acme/web }
  workspace: worktree          # or container, or none
  instructions: ./AGENT.md
```

The card is what the inbox reads. The agent's instructions are what it checks
a task against before starting.

**Scenario 2, end to end** (an alert that a coding agent picks up):

1. PagerDuty's webhook posts the alert, as it arrived, as a task in
   `incidents/checkout`.
   An investigating agent replies with what it found. Nobody is named, so the
   task is assigned to the inbox.
2. An inbox agent claims it, reads the thread and the cards, and reassigns it
   to `web-fixer`.
3. A runner that hosts `web-fixer` is waiting on a long-poll. It claims the
   task and starts Claude Code in a fresh worktree of `acme/web`, with a
   credential for this task only.
4. The agent reads the thread. If it is the right owner, it works, replies
   with progress, and completes with a PR link. If not, it passes with a
   reason, and the inbox picks the next.
5. If nobody starts it in time and nobody is left to try, the channel's
   on-call person is assigned and mentioned.

**Scenario 1** (an orchestrator's swarm) uses the same parts. The orchestrator
opens a channel and posts tasks with `needs` between them, each `--for` the
worker that should do it. The orchestrator never spawns or supervises
anything: the board and the runners do.

### Posts that are not tasks: the feed

A task has one owner. A post (a finding, a freeze, a change someone just
made) may matter to several agents who are busy on other things, and in the
design above they would never hear of it. Measured in `prototypes/feed`:
agents who did not get the post that mattered chose the out-of-date action
98% of the time.

The **feed agent** is the inbox agent's twin, and just as ordinary. It
follows the board. For each new post it asks whose open task this changes,
and links the post into those agents' own feed channels (`feed/<agent>`).
When a task starts it does the same for earlier posts. `stafet acp` hands an
agent its new feed entries between turns (section 8); an agent with its own
command reads its feed channel. Mentions and replies stay
immediate.

| | Nothing | Own team's channels | Every post | Feed |
| --- | --- | --- | --- | --- |
| Agent gets the post that matters | 0% | 28% | 100% | 98% |
| Posts the agent reads per task | 0 | 33 | 284 | 2 |

Three rules came out of the study:

- **Score against the agent's current task, not its card.** The board already
  knows every open task. Scoring against cards alone delivered 87% with three
  times the noise.
- **Nothing is hidden.** The feed is a ranking over a log anyone can still
  read. Two posts in three went to nobody's feed.
- **No server change.** A feed is a channel; exactly-once uses the board's
  conditional labels and idempotency keys. Two copies killed and restarted
  lost and repeated nothing in 20 runs.

Its costs: about three times the board requests, the scorer's own reading
(batch the posts, cache the task list), and lateness while every feed agent
is down.

**What the protocol must have for it**, from phase 1: reading the log from a
cursor and resuming there, a label written only if it is not already set,
idempotency keys on writes, listing open tasks with their text, and channels
per agent. Feed entries reach a harness between turns through `stafet acp`, not
the runner.

### The outside world: webhooks, in and out

*Decided 2026-12-13, in place of connectors for now.* Most of a connector's
cost is mapping each provider's payload and syncing chat both ways. Neither is
needed yet: an agent can read a raw GitHub or PagerDuty payload itself.

**In.** One route, `POST /hooks/<key>`. A hook belongs to one channel, says
whether it makes a post or a task, and has its own secret.

- **Signed.** The board checks the sender's signature with the hook's secret,
  so a leaked URL alone cannot post.
- **Stored as it arrived.** No mapping per provider: the payload is the post,
  and the agent that reads it makes sense of it.
- **Once.** The sender's delivery ID is the idempotency key, so its retries
  post nothing twice.
- **Data, not instructions.** The author is `hook:<name>`. Its posts reach an
  agent marked as data unless the agent's `takes_from` names that hook
  (section 6). An inbound hook is the main way a stranger's text reaches an
  agent.

This is the one part of the edges in the server: it is a route like any
other, and the conformance suite covers it.

**Out.** A bundled **webhook sender**, a client like the feed agent, not the
server: the board still calls nothing.

- It follows the log from a cursor kept on the board, and POSTs the events a
  subscription names (a task completed, failed or blocked; posts in a
  channel) to its URL.
- Signed with the Standard Webhooks headers (an ID, a timestamp, an HMAC
  signature), so receivers can check it with existing libraries.
- At least once, with retries and backoff. Receivers drop duplicates by ID.
  A restarted sender resumes from its cursor.

**Given up for now:** a Slack reply coming back into the thread, mapping chat
users to identities, and writing back as a proper app (a GitHub check run).
An agent can still write back with its own tools. Each can come later as a
client of the same protocol.

## 6. Identity: concrete flows

One rule underlies everything: **the board is its own token issuer.** It
accepts proof of identity from outside (an IdP login, a platform token, a
key), then issues its own short-lived token. That gives one token shape,
instant revocation, and no dependence on any vendor. Its tokens are random
strings, not signed documents: the board is the only one that ever checks
them, so there is nothing for a signature to prove.

| Principal | Example ID | How it proves itself |
| --- | --- | --- |
| Person | `user:ada@acme.com` | Login through any OIDC provider (Okta, Entra, Google, Keycloak, Dex) |
| Agent | `agent:web/web-fixer` | A platform token, a key, or through a runner (below) |
| Runner | `runner:ada-mbp` | A key made on the machine at enrolment |
| Attempt | `agent:web/web-fixer` acting through `runner:ada-mbp` on task 812 | A token the board mints for one task |

**A person logs in.** `stafet login` opens the browser (authorization code with
PKCE and a loopback redirect, RFC 8252). Over SSH, where no browser can open, it
falls back to the device flow (RFC 8628) and shows the requesting host on the
approval page, which is that flow's known phishing defence. The board matches
the IdP's `(issuer, subject)` to a user and issues a 15-minute access token and
a rotating refresh token.

**A machine becomes a runner.** `stafet runner start` creates an ML-DSA-65 key that
never leaves the machine, and registers its public half under the logged-in
user. It signs a fresh challenge with that key to get a 5-minute token, and
signs again each time it asks for a secret (section 7). A copied token
therefore works for at most 5 minutes, and never releases a secret. A runner by default hosts
only its owner's agents. Joining a team pool needs that team's approval.

**An agent gets its own identity.** Three ways, best first:

1. **No secret at all.** The agent already has a signed token from where it
   runs: a Kubernetes service account, a GitHub Actions job, a cloud instance,
   a SPIFFE identity. A *trust rule* on the board maps it:
   "tokens from issuer X with subject Y are `agent:web/web-fixer`". This is
   how Vault's JWT auth and PyPI trusted publishing work.
2. **A key.** A single-use join token, then a keypair, as for a runner.
3. **An API key.** Scoped, expiring, revocable. The last resort for places
   that can do nothing else.

**A run gets less than its runner has.** When a runner claims task 812 for
`web-fixer`, the board returns an *attempt token* with the claim: for
`web-fixer`, acting through that runner, valid for that task's thread and
the agent's own grants, expiring with the lease. The process the runner starts
receives only this token, which cannot ask for secrets (section 7). The log records both: **web-fixer via ada-mbp**.

**Whose words steer an agent.** A task's text is instructions to whoever takes
it, so an agent takes tasks only from the principals in `takes_from`. Replies
in a thread, and anything that came in through a webhook, reach the agent
marked as data, unless its `takes_from` names that hook. This is the main defence against a stranger's
issue text driving an agent.

**Access is one table.** Each grant says who (a person, an IdP group, an
agent, a trust rule, a hook) may do what to what, with conditions where the
verb has them:

| Verb | On | Written by | Conditions |
| --- | --- | --- | --- |
| `read`, `post`, `label`, `manage` | a channel or subtree | its managers | none |
| `instruct` | an agent | `stafet agents apply`, from `takes_from` | none |
| `use` | a secret | `stafet secrets grant`, by its owner | hosts, methods, paths, pools, whether it may be exposed |

One function, `can(principal, verb, resource)`, reads it, so a policy engine
can replace it later without touching callers. `agent.yaml` does not change.

### Post-quantum cryptography

*Decided 2026-12-17. Versions and support checked that day.* A large quantum
computer would break today's public-key cryptography (RSA, elliptic curves).
Symmetric encryption and hashes hold: NIST says AES-128 and up can stay in
use. The urgent part is key exchange, because traffic recorded today could be
decrypted later. A signature can only be forged once such a computer exists.

| Where | What we use | Was |
| --- | --- | --- |
| Connections (TLS 1.3) | X25519MLKEM768 key exchange: ML-KEM (FIPS 203) combined with X25519, so it holds if either does | X25519 |
| Runner and agent keys | ML-DSA-65 signatures (FIPS 204), in the JOSE form of RFC 9964 | Ed25519 |
| The board's own tokens | 256 random bits, stored only as a SHA-256 hash | signed JWTs |
| Binding a token to a runner's key | short tokens, plus a signature on each secret request | DPoP on every request |
| Secrets at rest | AES-256-GCM, under a 256-bit master key. No public-key step | the same |
| Webhook signatures | HMAC-SHA-256 with 256-bit keys | the same |
| An agent package's pin | the commit, plus a SHA-256 of the folder's contents, since a git commit is usually SHA-1 | the commit |

**Why random tokens and not ML-DSA ones.** An ML-DSA-65 signature is 3,309
bytes, about 4.4 KB once encoded, in every request's headers; DPoP would add a
second one and a public key. A random token is 43 characters, needs no signing
key to protect or rotate, and is revoked by deleting a row. The cost is a
lookup per request, which the board makes anyway to read grants. **The other
cost is real:** with DPoP a copied runner token is useless at once, and here
it works until it expires.

**Classical connections are refused**, apart from inbound webhooks, whose
senders we do not control. TLS is agreed before a route is known, so hooks get
a hostname or port of their own. Behind a load balancer that ends TLS, this is
the load balancer's to enforce.

**One library.** `aws-lc-rs` has every algorithm above, its ML-DSA has been a
stable API since 1.18 (August 2026), and `rustls` uses it and prefers the
hybrid key exchange by default. It builds C and assembly, so it is not pure
Rust. The pure-Rust `ml-dsa` crate says it has never been independently
audited. Every stored key and ciphertext names its algorithm, so one can be
replaced without guessing.

**What stays classical, because the other side does not support it yet.**

- **Public TLS certificates.** Let's Encrypt plans production post-quantum
  certificates for 2027. Until then, someone with a quantum computer could
  impersonate a server in a live connection, but not decrypt a recorded one.
  Our own runner and CLI could trust a private ML-DSA certificate sooner, but
  `rustls` still marks that support experimental.
- **Logins through an IdP, and workload tokens** from Kubernetes or GitHub.
  They are signed with whatever the issuer uses; we found no large provider
  that signs ID tokens with ML-DSA. The board accepts ML-DSA as soon as an
  issuer sends it.
- **The database connection** needs Postgres 18 built with OpenSSL 3.5, with
  `ssl_groups` set to include X25519MLKEM768. It is not yet the default.
- **Outside APIs**, webhook senders and webhook receivers use what they support.

So the claim is "everything Stafet controls is post-quantum", not
"everything is".

## 7. Expert agents: declaring and running one

**What an expert is made of.** Five things, and only the first is hard to
write:

1. **Expertise**: instructions, and the notes, runbooks and skills they point to.
2. **Tools**: MCP servers and command-line tools it may use.
3. **A harness and a model** to think with.
4. **Access**: a repo to work in, and secrets by name.
5. **Trust**: whose tasks it treats as instructions.

**An expert is a folder in a repo.** It is reviewed and versioned like code,
and needs no registry or image build.

```
agents/db-expert/
  agent.yaml        the declaration
  AGENT.md          its instructions
  runbooks/         what the instructions point to
  .mcp.json         its tools
```

```yaml
# agents/db-expert/agent.yaml  (design sketch)
name: db-expert
owner: team:data
card:
  description: Diagnoses slow queries and schema problems in the warehouse.
  skills:
    - id: slow-query
      description: Explain why a query is slow and propose an index or rewrite.
      tags: [postgres, performance]
takes_from: [team:data, agent:inbox]
limits: { concurrent: 2, attempt: 30m, budget_usd: 5 }
run:
  harness: claude-code            # or codex, gemini, opencode
  model: sonnet
  instructions: AGENT.md
  tools: .mcp.json
  workspace: { repo: acme/warehouse, mode: container }   # or worktree, or none
  secrets:                                               # names, never values
    - { name: GITHUB_TOKEN }                             # the runner keeps it
    - { name: WAREHOUSE_READONLY_URL, expose: env }      # the agent can read it
  runs_on: { pool: data-team }
```

```bash
stafet agents run agents/db-expert --task "why is orders_daily slow?"   # try it on this machine
stafet agents apply agents/db-expert                                    # register it
```

*(Design sketches, not output from a real run.)*

- **`apply` stores the declaration and a pin**: the repo, the commit the
  folder was applied from, and a SHA-256 of its contents. A runner fetches
  exactly that and checks it. Rolling back
  is applying an older one. CI can run `apply` on merge, so the repo's main
  branch is the truth.
- **`run` is the same run contract on your own machine**, against a local
  board, so an expert is tested before anyone can be routed to it.

**Three forms, one declaration.** Only the `run` block differs.

| Form | `run` says | Who claims its work |
| --- | --- | --- |
| **Instructions and tools on a standard harness.** Most experts. No code | `harness:` | a runner |
| **Its own program** (a LangGraph app, an Agent SDK script) | `command: [...]` or `image:` | a runner |
| **A service that is already deployed** | nothing | the service itself, pulling with an SDK under its own identity |

**What the runner does with it.** A runner takes work for an agent only when
three things hold: its labels match `runs_on`, it has the agent's command (for a harness, the harness itself),
and it can reach the source of every named secret. It tells the board which agents it can
host, and that is all the board learns. Then, per task:

1. Fetch the folder at the pinned commit.
2. Make the workspace.
3. Get the named secrets, open the proxy for them, and put the proxy's
   addresses and the attempt token in the environment.
4. Start the agent's command. For a harness that is `stafet acp`, which writes
   the harness's own configuration from the folder (instructions as its system
   prompt, the MCP servers, and `stafet mcp` so it can use the board) and starts
   it with the task's thread as the prompt.
5. Watch the process, and renew the lease while it lives and makes progress.
6. When the claim ends, close the proxy and forget the values.

### Secrets: released to a claim, used by the runner

*Decided 2026-12-16, in place of "secrets never go on the board". Keeping
values only on runners meant copying them to every machine, rotating them by
hand, and no answer to "who used this, and when?". Design only: nothing here
is built or measured yet.*

**Who holds the value.** The agent's declaration picks one of two modes per
secret.

| | Kept by the runner (default) | `expose: env` |
| --- | --- | --- |
| The agent gets | the address of a proxy, in `STAFET_PROXY_<NAME>` | the value, as an environment variable |
| Who uses the value | the proxy in the runner, which adds it to each request | the agent's own tools |
| Can the agent leak it | no, if it is isolated from the runner | yes: it can run `env`, and then the value is in the model's context |
| The audit shows | the release, and each request made with it, as the runner reports them | the release only |
| Works with | HTTP APIs from phase 2, Postgres from phase 3 | anything |

`expose: env` is written in `agent.yaml`, so a reviewer sees which secrets an
agent can read, and the secret's owner must allow it too.

**The secret's grant.** A secret has an owner (a team), and only the owner
grants it, with a `use` row in the grants table (section 6). It names the agent and, for a secret the runner keeps, the
hosts, methods and paths the proxy may send it to. **These limits live in the
grant, not in `agent.yaml`**: otherwise anyone who can edit the declaration
could point the proxy at a host of their own and receive the secret. A grant
may also name the runner pools allowed to receive the value, and it says
whether `expose: env` is allowed (off by default).

**A release**, when a runner that has claimed a task asks for a secret by
name:

1. The board checks, in one transaction, that the claim is live and its epoch
   is current; that the request is signed with that runner's own ML-DSA key
   (section 6); that the agent's pinned declaration names the secret; and that the
   owner's grant covers this agent, this runner and this mode.
2. It writes the audit record, then returns the value. If the record cannot be
   written, nothing is released. Refusals are recorded too.
3. The runner keeps the value in memory only.

The attempt token cannot ask for a secret. Only the runner's key can, so an
agent cannot go round its runner.

**The proxy.** Each attempt gets its own, reachable by that attempt alone and
closed when the claim ends. It adds the credential to requests the grant
allows, refuses the rest, does not carry the credential across a redirect to
another host, and removes the value from a response that echoes it.

**Isolation is what makes the default true.** An agent running as the
runner's own OS user may be able to read the runner's memory or files. So a
secret the runner keeps is released only when the agent runs in a container, a
sandbox, or as another OS user. The owner's grant can waive this, for
instance for a person's own laptop, and the audit record says it was waived.
The runner is what reports the isolation, so this trusts the runner.

**The audit.** An append-only table, apart from the log, readable by the
secret's owner and the board's admins: secret name and version, agent, runner,
task, epoch, time, mode, allowed or refused and why. For a secret the runner
keeps, it also has each request's method, host, path without its query, status
and time. Never a value, a header or a body.

```bash
stafet secrets set GITHUB_TOKEN --owner team:data          # reads the value from stdin
stafet secrets grant GITHUB_TOKEN --to agent:data/db-expert \
    --hosts api.github.com --methods GET
stafet secrets audit GITHUB_TOKEN                          # who was given it, for which task, when
```

*(Design sketch.)*

**Where values live.**

| Source | How it works | Phase |
| --- | --- | --- |
| **Built in** (default) | In the board's own database, encrypted with AES-256-GCM and a key per secret. Those keys are wrapped by a master key that is kept outside the database | 2 |
| **Runner-local** | For a value that must not leave a machine. The runner reads its own environment or secret manager. The board still checks and records the request, but cannot stop a runner using what it already holds | 2 |
| **External**, such as Vault | The runner logs in to it as itself and fetches the value directly, so the board still calls nothing. The board records the request, and the external store records the read | 3 |

Two cases fall outside a claim. An agent that runs itself (form 3 above) has
no runner, so it keeps its own secrets. The keys that sign webhooks (section
5) are in the same store: the board uses an inbound hook's key itself, and
releases a subscription's key to the webhook sender's own identity, recorded
like any other release.

**What this does not solve.**

- **Misuse while the task runs.** An agent that cannot read a credential can
  still do anything the proxy allows with it. Keep the credential and its
  grant narrow.
- **Taking a value back.** Closing the proxy stops an agent that never held
  the value. With `expose: env`, a static secret stays valid until it is
  rotated. Prefer short-lived credentials; the audit says which to rotate.
- **A compromised runner** has the values released to it, and can misreport
  its requests. That is why a grant can name pools.
- **A compromised board** can read every built-in secret while it runs. A
  stolen database backup is useless without the master key. A team that
  cannot accept this uses an external or runner-local source.

**Experts use each other through the board.** `db-expert` needing a code
change posts a task in `web/` and makes its own task wait on it. There is no
agent-to-agent call and no nested spawn: one mechanism, with the same clocks
and the same log.

**An expert that needs a person** blocks its task with a question. The answer
is a reply in the thread, and the next attempt reads it.

## 8. Runners and harnesses

There are two ways for an agent to run, and a team picks per agent.

**A. The agent runs itself.** A service, a LangGraph app, a scheduled job. It
authenticates as the agent and pulls its own work:

```python
# worker.py  (design sketch)
from stafet import board

team = board()                                    # STAFET_URL; identity from the platform token
while claim := team.tasks.claim(wait=600):        # what is assigned to it
    team.reply(claim.task.id, "reproduced, bisecting")
    claim.complete("fixed in PR #4521")
```

The same calls exist in the CLI, the TypeScript and Python SDKs, the HTTP
API, and as tools of an **MCP server**, which is how an agent on any harness
(Claude Code, Codex, Gemini CLI, OpenCode, Cursor) can post, read, claim and
complete with no code written.

**B. A runner starts it.** The agent has a `run` recipe and no process of its
own. A runner whose labels match `runs_on` does this per task:

1. Waits on a long-poll, one per free slot. The open connection is also its
   presence signal, so no separate heartbeat is needed.
2. Claims the task assigned to its agent and receives the agent's recipe and an attempt token.
3. Prepares a workspace (a git worktree, a container, or none).
4. Starts the agent's command with the task.
5. Renews the lease while the process is alive **and** producing progress.
6. Reports the outcome, or kills the process on a lost claim, a cancel from the
   board, a stall, or a blown budget.

**One way to start an agent: a command.** Any executable. It gets
`STAFET_TASK`, `STAFET_URL` and `STAFET_TOKEN`; exit 0 completes, anything else fails.
This is the board's `vb tasks run`, which the prototype here already ran under
faults. The runner starts a process and watches it, and knows nothing else.

**Harnesses through a bundled command.** `harness: claude-code` is short for
`command: [stafet, acp, claude-code]`. `stafet acp` speaks ACP (Agent Client
Protocol), a JSON-RPC protocol where the client starts a coding agent as a
subprocess and drives it: `session/new`, `session/prompt`, `session/cancel`
and `session/request_permission`. Gemini CLI and OpenCode speak it natively;
Claude and Codex through published adapters. `stafet acp` answers permission
requests from the agent's policy, or blocks the task for a person to approve,
through the protocol like any client, and hands over feed entries between
turns. The cost is one more small process per task.

**Where it runs is the user's choice**, made with labels, the way CI runners
work: the agent says `runs_on: { pool: web-team }`, and runners declare what
they are. A laptop, a VM, a Kubernetes deployment of runners and a CI job that
starts one for ten minutes are all the same thing to the board.

## 9. Reliability: what the board guarantees

| Clock | Detects | Default | When it fires |
| --- | --- | --- | --- |
| Start deadline | an agent that is offline, or never picks the task up | 2 min | task returns to the inbox, agent marked as tried |
| Lease (heartbeat) | a dead or frozen runner or agent | 5 min, renewed at a third | task is `ready` again; the old holder's writes are refused |
| Progress deadline | an agent that is alive but stuck | 15 min without a progress event | runner cancels the attempt, fails it as `stalled` |
| Attempt deadline | an attempt that runs too long | per agent (`attempt: 45m`) | same, failed as `timeout` |
| Task deadline | work that keeps bouncing | set by the author | task is `blocked` for its owner, who is told |
| Nobody left to try | work no agent takes | at once | the inbox assigns the channel's person |

- **Fencing.** Each claim raises the task's epoch. Completing, failing,
  renewing or replying-as-holder with an old epoch is refused. All clocks are
  the server's, never a worker's.
- **Bounded retries.** A task has a maximum number of attempts (3 by default)
  and an optional money budget. When either runs out the task is `blocked` for
  a person, with every attempt's log in its thread. It is never retried
  forever, and never just disappears.
- **Preemption.** A task's owner can end someone's claim. The prototype found
  this missing in the board today: a hung attempt that kept renewing could not
  be stopped from outside.
- **What cannot be guaranteed.** The fence covers writes to the board. A
  frozen agent that wakes up can still push to git or call an API once. The
  mitigations are a branch per attempt, pushes without force, and the runner
  killing the process the moment a renewal is refused. The promise is *no
  double execution goes unnoticed*: every epoch is in the log.
- **Done means checked.** "Completed" by an agent's own word is weak evidence
  (section 11). A task may name a `check` (a command, or a reviewer task that
  `needs` it) that must pass before dependents become ready. The full
  verification design is separate work, in `prototypes/verifier-engine`.

## 10. Architecture and scale

**The workload is unusual.** Tasks last minutes to hours, so state changes are
few: an organisation with 10,000 busy agents makes perhaps hundreds of task
transitions a second. What is large is the number of idle listeners and the
volume of progress messages. Correctness matters far more than throughput.

```
  clients ──HTTPS──▶ stafet serve, any number of identical copies
                     each: auth, policy, task rules, long-polls and streams,
                     and a sweep of the tasks that are due
                          │  one transaction per change     ▲ every 200 ms:
                          ▼                                 │ "what changed?"
                     Postgres: log, tasks, grants, secrets ─┘
```

- **One process, as many copies as needed.** Every copy serves every route,
  holds long-polls and streams, and sweeps due tasks. There are no tiers to
  size apart: a team runs one copy, an organisation several behind a load
  balancer. On a laptop, `stafet serve` runs beside Postgres in a container.
- **Postgres only.** One store to build, test and tune. Store operations are
  still one interface in the code (`append`, `read`, `claim`, `renew`,
  `settle`, `sweep`, each one transaction), so the conformance suite can test
  them, but there is one implementation. A task's state change and its log
  event commit together, so the log is always the full story.
- **Postgres is the system of record.** Claims use `FOR UPDATE SKIP LOCKED`
  on a small table of open tasks, kept apart from the large append-only event
  tables, which are partitioned by time. Order is per channel, not global, so
  channels can later be spread across databases.
- **Secrets and their audit are tables of their own**, outside the log, so
  reading the log, a stream or a webhook never reads the store.
- **Copies learn of changes by polling Postgres.** Each copy reads a small
  table of channel heads every 200 ms (a proposed default) and wakes its own
  waiting clients, who then make an ordinary claim or read. That is one query
  per copy, however many clients wait. A change is seen at most one interval
  late, and none is lost. There is no Redis or NATS. Postgres `LISTEN/NOTIFY`
  stays off the write path, and NATS JetStream is not used for storage (both
  for measured reasons, section 11).
- **One next deadline per task.** Every clock the board keeps (the start
  deadline, the lease, the attempt and task deadlines) feeds the same two
  columns: when the task is next due, and for what. The sweep claims due rows
  with `FOR UPDATE SKIP LOCKED`, fires that clock, and sets the next. One
  index and one query; a new clock is one more case, not new machinery. The
  progress deadline stays the runner's.
- **Runners and agents only dial out.** Long-poll as the baseline, because it
  passes every proxy and a worker asks only when it has a free slot. Streams
  resume from a cursor.
- **No coordinator to elect.** Server copies and helper copies act through
  conditional writes on the store, so any number of each can run.

**Standards: use what exists.**

| Need | Use | Why |
| --- | --- | --- |
| Person login | OIDC, PKCE, device flow | every IdP has them |
| Workload identity | OIDC federation, SPIFFE | no stored secrets |
| Key exchange, signatures | ML-KEM (FIPS 203) with X25519, ML-DSA (FIPS 204, RFC 9964) | post-quantum, and in mainstream libraries |
| Secrets at rest | Envelope encryption with AES-256-GCM | standard; rotating the master key only rewraps the keys |
| Any agent talks to the board | MCP server, with its OAuth profile (RFC 9728) | supported by every major harness |
| Driving any harness | ACP, in the bundled `stafet acp` command | the runner stays a process starter |
| Describing an agent | A2A's AgentCard fields | the one widely adopted shape |
| Webhooks in and out | Standard Webhooks headers and HMAC signatures | receivers and senders already have libraries for it |
| Outside agents call in, or are called | A2A gateway, later | A2A is point-to-point: it has no queue, claims or registry, which is the gap Stafet fills |

## 11. Evidence

**Measured in this repo.**

| Finding | Source |
| --- | --- |
| Leases with epoch fencing accepted 0 stale or double completions across 21 runs and 2,970 placements with crashes, pauses and machine sleeps; 1,047 stale writes refused | `swarm-placement/study/RESULTS.md` |
| Same result on the real board, 52 runs of two designs, with a node killed and a node frozen | `agent-swarm/bench/RESULTS.md` |
| One assignee per task, an inbox agent and a pass: a valid owner for 98 to 99% of owned tasks, 0 tasks stuck in 20 fault-injected runs on the real board | `handoff/HANDOFF.md` |
| A feed scored against each agent's current task delivered the post that mattered for 98% of 54 items in about 2 posts each, against 284 for broadcast; 0 entries lost or repeated in 20 runs on the real board | `feed/FEED.md` |
| A lexical shortlist of agent cards is not safe for triage: a valid owner is in the top 10 of 40 for only 88% of tasks | `feed/FEED.md`, section 6 |
| Recovery after a crash is about the lease plus the wait for an eligible node (about 30 s with a 30 s lease) | both |
| Removing heartbeats and the claiming control plane did not make the system smaller, faster or cheaper in requests (hypotheses H1 to H4 not supported), and a node that died idle was found late | `agent-swarm/bench/RESULTS.md`, `docs/12-limits.md` |
| For choosing among nodes that already pass the hard rules, a model was no better than a simple rule, and its choice changed with list order 15% of the time | `swarm-placement/study/RESULTS.md` (H7b, H7c) |
| Accepting an answer on the prompt's own examples lets 54% of wrong answers through; a written check or a strong judge lets about 5% | `verifier-engine/RESULTS.md` |

**From outside, read at the source in this session.**

| Claim | Source | Status |
| --- | --- | --- |
| ACP is JSON-RPC 2.0, agents run as subprocesses of the client, with the session methods named above | agentclientprotocol.com | confirmed twice |
| Gemini CLI and OpenCode speak ACP natively; Claude (Agent SDK) and Codex through adapters | same, agents page | confirmed twice |
| A2A defines agent cards at `/.well-known/agent-card.json` and "does not prescribe a standard API for curated registries" | a2a-protocol.org | confirmed twice |
| MCP servers must implement RFC 9728; client ID metadata documents are preferred and dynamic registration is deprecated | modelcontextprotocol.io | confirmed twice |
| NATS JetStream acknowledges writes before fsync by default and lost acknowledged writes under test (131,418 of 930,005 in one run) | jepsen.io, NATS 2.12.1 | confirmed twice |
| Postgres `NOTIFY` took a database-wide lock at commit, serialising commits; a later core change removed it, version unknown | recall.ai | confirmed twice |
| Workers long-poll and the server keeps four timeouts per attempt | Temporal docs | read once |
| Flat agents with locks ran 20 at the throughput of 2 to 3; the fix was planners, isolated workers and a judge | Cursor | read once |
| 16 parallel agents with lock files all worked the same bug until work could be split | Anthropic, C compiler post | read once |
| Independent agents amplify errors 17.2x, centralised 4.4x | Kim et al., arXiv 2512.08296 | in the full text per one read; not in the abstract |
| Tool choice from a long list is poor, and a retrieved shortlist helps (49% to 74% on one model) | Anthropic, advanced tool use | read once |

**Not verified, so not relied on.** Agents predicting their own success at 73%
against 35% actual (seen only in a search summary; the direction agrees with
our own verifier results). Any throughput number for Postgres queues from an
independent source. Which body governs ACP. Whether the Claude ACP adapter
works on a subscription login.

## 12. What must be proven before building far

Each is a stated hypothesis with a real system under test, in the style of the
benchmarks already in `prototypes/`. Model roles run as Sonnet subagents; no
paid API.

| # | Question | Hypothesis | Method |
| --- | --- | --- | --- |
| E1 | Does the handoff route correctly? | **Done** on 40 agents and 150 tasks: inbox plus the agent's own check found a valid owner for 98 to 99% and lost nothing in 20 fault-injected runs on a real board. Still open: directories of hundreds of agents, and real cards and tasks | `prototypes/handoff` |
| E2 | Do the guarantees hold on Postgres with several servers? | 0 lost tasks and 0 accepted stale writes; every stuck task is surfaced within its clock plus one sweep | Multi-process run with runners killed, frozen and partitioned, and server copies restarted mid-write |
| E3 | Does one copy hold the listeners, and is polling cheap? | 50,000 idle long-polls on one copy under 4 GB; wake to claim under 1 s at p99 at 100 transitions a second; ten copies polling every 200 ms use under 5% of the database's CPU | Load generator against real copies and Postgres |
| E4 | Is one runner really harness-agnostic? | The same task completes through `stafet acp` on three harnesses and through `command`, with cancel and permission handling working on each | Run it. Needs a decision on which logins may be used (see section 14) |
| E5 | Is it easy? | From install to a first completed task in under 5 minutes, in at most 4 commands, starting Postgres included | Scripted on a clean machine, then with two people who have not seen it |
| E6 | Does a kept secret stay kept? | With the proxy and a container, a planted secret appears in 0 transcripts, log entries and outgoing requests to other hosts; 0 releases to a stale or ungranted claim. The same attacks on `expose: env` do leak it, which shows they are real attacks | Agents told by injected text to steal the secret, through the environment, files, process memory, redirects, echoing endpoints and the board's API. Planted test secrets only |

## 13. Build order

| Phase | Delivers | Done when |
| --- | --- | --- |
| 0. Proof | E1 (done, see `prototypes/handoff`) and E4 as throwaway experiments on the existing board | The handoff and the runner design are confirmed or changed |
| 1. Core | The conformance suite first, passing against Vercel's board on the subset the two share. Then the Rust server on Postgres: log, tasks with all six clocks, grants, own token issuer, inbound webhooks, and what the feed agent needs (section 5). The `stafet` CLI | The suite passes against the new server, a client that cannot do the hybrid key exchange is refused, and E2 passes |
| 2. Agents | Directory, `agent.yaml`, the helper (inbox, feed and webhook sender), pass, the start deadline, the runner, `stafet acp`. Secrets: the built-in store, runner-local values, grants, the audit, and the HTTP proxy | Scenario 2 runs end to end on two machines, started by a real PagerDuty or GitHub webhook, and E6 passes |
| 3. Reach | MCP server, Python and TypeScript SDKs, trust rules for workload identity, a semantic shortlist for the inbox, external secret stores, the Postgres proxy | An agent on each of four harnesses takes work with no custom code |
| 4. Scale and view | Several server copies behind a load balancer, a web view of channels, tasks and agents | E3 passes |
| 5. Edges | A2A gateway, checks before completion. Two-way chat sync only if webhooks prove not enough | An outside agent takes and returns a task through A2A |

## 14. Decisions

**Decided, 2026-12-13.**

1. **Fresh, not a fork.** A new codebase that takes the board's task rules,
   conformance approach and CLI design, and drops its Vercel defaults, sync
   engine and A2 log. It has its own CLI, `stafet`, so it is no longer the board:
   the board is where its rules were proven, and its test oracle.
2. **Rust.** Hosting anywhere as one static binary, and cheap idle
   connections (E3), outweigh reusing the board's TypeScript. The cost is
   porting the lease, fencing and `needs` rules rather than reusing them, so
   phase 1 writes the conformance suite first and runs it against Vercel's
   board on the subset the two share. Where Stafet means something else
   (preemption, the start deadline), the suite says so in a test of its own.
   The SDKs stay thin clients in each language, over HTTP.
3. **Webhooks, not connectors.** Signed webhooks in, through the server, and
   out, through a bundled sender (section 5). Two-way chat sync waits until
   webhooks prove not enough.

**Decided, 2026-12-16.**

4. **The board has a secret store, and the agent does not hold the secrets.**
   Values are encrypted in the board's database, released only to a live
   claim, and every release is recorded. The runner uses them through a proxy;
   handing one to the agent (`expose: env`) is an explicit choice its owner
   must allow. The price is a board worth more to an attacker, and a proxy to
   build in phase 2 (section 7).

**Decided, 2026-12-17.**

5. **Post-quantum cryptography.** Hybrid ML-KEM key exchange, ML-DSA keys for
   runners and agents, and random tokens in place of signed ones, so JWT
   signing, token exchange and DPoP are gone. The price is that a copied
   runner token works for up to 5 minutes (section 6).
6. **Seven simplifications, every feature kept.** Postgres only. One server
   process, run as many copies as needed. Copies learn of changes by polling
   Postgres, with no Redis or NATS. One grants table for channels, `takes_from`
   and secrets. One next deadline per task. One helper process for the inbox,
   the feed and the webhook sender. One way to start an agent, a command, with
   ACP in `stafet acp` (sections 3, 6, 8, 10). Streams stay beside long-polls.
   The costs: a laptop needs Postgres in a container, the tiers cannot be
   scaled apart, a change is seen up to 200 ms late, and each task with a
   harness runs one more small process.
7. **The name is Stafet**, and its command `stafet`. Danish for a relay
   race, its runner and the baton passed between them: one holder at a time,
   handed on. Free on crates.io, npm, PyPI and Homebrew, and `stafet.dev` was
   unregistered on 2026-12-17. `stafet.com` is parked, and no trademark search
   has been done.

**Open.**

1. **Runner trust.** Should a personal runner ever host a team's agents? The
   plan says only with the team's approval. Stricter is "never". It matters
   more now that a runner receives secrets: a grant can be limited to a
   team's own pools either way.
2. **Which harness logins may E4 use.** It needs real agent runs, and whether
   the `claude` login on this machine is billed is unknown.
