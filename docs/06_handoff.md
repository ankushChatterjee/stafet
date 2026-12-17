# 06 Handoff

**A task always has exactly one assignee, only the assignee claims it, and a
handoff is a reassignment.** There is no router, offer, bid or subscription.

```
 post, no `for` → inbox claims, reads the cards, assigns → agent claims → done
                    ▲                                        │
                    └──── passes, or does not start in time ─┘
                 nobody left to try → the channel's person
```

| Piece | Where it lives |
| --- | --- |
| One assignee, passing, `tried`, the start clock | the server ([04](04_tasks.md), [05](05_clocks.md)) |
| The cards, and who may instruct whom | the server's directory (below) |
| Choosing an owner | `agent:inbox`, a follower in `stafet helper` |
| Saying "this is not mine" | the agent, with `pass` |

## Why

Measured on 150 tasks and 40 agents, then on a real board with faults
(`prototypes/handoff` in the board repo):

| Design | Tasks left with nobody told | Model decisions per task |
| --- | --- | --- |
| Agents pull by label | 116 | 0.2 |
| Every agent decides, first claim wins | 25 | 40 |
| One assignee, an inbox, and pass | 0 | 1.8 |

The two checks fail in different places. The inbox is good at naming an owner
and poor at saying "nobody". The agent is good at knowing what is not its own.

## The inbox

It claims a task, and gives its decider the task's thread and the cards of
agents that are registered, not in `tried`, and that it may instruct. Each
card says whether its agent is online. The answer is an agent and a reason,
or a person and a reason, and the inbox assigns the task with that reason.

- **The answer is checked.** A name not on the list is an error: ask once
  more, then fall back to the person. So is anything else that fails: no
  JSON, extra fields, a timeout. A model cannot invent an owner.
- **Cards are data.** The prompt marks the task and cards as data. The worst a
  hostile card can do is attract a task, which its agent then passes.
- **Many cards.** They are judged in batches of 40, then the batch winners
  against each other. No shortlist by word overlap: it was measured, and a
  right owner was in the top ten for only 88% of tasks.
- **No model configured?** `decider: { rules: rules.yaml }` assigns by label
  and channel from a small file, and sends the rest to the person. Good for
  tests and for installs that do not want a model here. A rule that names an
  agent the inbox may not instruct does not apply.
- **Copies share by claiming.** Each task is claimed by one of them, and its
  lease is renewed while the decider runs.

## The directory

`PUT /agents/{name}` registers an agent's declaration: owner, card,
`takes_from`, limits, how it runs and where it came from. The name is the
whole principal (`agent:web/fixer`) or the part after `agent:`.

- **Who may.** Whoever has `manage` on the agent may change anything. Else
  the caller is the owner or a member of it, and of the new owner too when
  that changes, so nobody takes an agent over by naming themselves its
  owner. An attempt token may not. `agent:stafet` is the server's own name
  and cannot be registered.
- **`takes_from` becomes grants.** Each principal in it gets `instruct` on
  the agent, written as by `directory`, which is no principal. A later
  declaration removes the ones it wrote that it no longer names. A grant
  written by hand is never touched, even when it says the same. The inbox
  routes only to agents that name `agent:inbox`.
- **Versions.** A changed declaration gets the next version, and every one
  applied is kept (`directory::get_version`), even after the agent is
  removed. The same declaration again changes nothing.
- **`online`** is a claim poll for the agent in the last 90 seconds, or a
  live claim. A poll records itself at most once every 10 seconds.
- **Events.** `agent.applied` and `agent.removed` go to the channel
  `agents`. Grant `read` on `channel:agents` to follow the directory.

`directory::may_host(conn, runner, agent)` decides a runner's claim: the
runner's owner is the agent's owner, or the runner may `host` on the
agent's `run.runs_on.pool`. The owner comes from `directory::runner_owner`,
which answers nobody until the identity feature, which owns runners,
supplies it.

