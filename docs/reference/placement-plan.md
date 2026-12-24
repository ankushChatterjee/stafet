# Plan: which machine does the work

Status: proposed 2026-12-24, not built. A prototype of the rule was run on a
real board ([below](#what-was-tried)). It covers items 11, 12 and 13 of
[STATUS.md](../STATUS.md). When it is built, the rules move to
[04_tasks.md](../04_tasks.md), [06_handoff.md](../06_handoff.md) and
[13_runner.md](../13_runner.md), and this page goes.

## The problem

**Nothing chooses a machine.** The ranker orders agents, the board shows them
offers, and then whichever runner's waiting claim gets there first has the task.
For machines that are all alike that is right. For a mixed fleet:

| Today | Seen |
| --- | --- |
| Two idle runners race, whatever they are | 24 tasks: the "strong" one ran 10, the "weak" one 14 |
| A task goes to a machine without its harness | 3 attempts used up in seconds, then blocked |
| A machine that gives a task back gets it again at once | 52 times in 5 seconds in one run, 87 in another |
| An agent whose shared slots are full looks free | "none claimed it" 26 times in one evening |
| A runner cannot say it is full, though its machine is | load 87 on 12 cores |

The question "can this machine do it, and is it free?" is asked in six places,
each with a part of the answer: the claim (credentials only), the candidates
(credentials only), the return clock, the start clock, the load of a tie, and the
reason given to an author.

## The idea

Three things, each an extension of one that is there:

1. **A session says what its machine is and has room for now.** Its `labels`
   and `slots`, which exist. New: the runner measures the labels itself, and may
   say both again while it runs.
2. **Work says where it may run: `where`, a list, best first.** Each entry is a set of
   labels, matched as `wants` matches a post's. An agent may have one, a task may, or both.
3. **One rule compares them**, `stafet_core::place`, pure. Every place that asks
   the question asks it.

`wants` is which work an agent likes; `where` is which machines the work likes.
They are the same shape, matched by the same code.

### Who decides what

| | Decides | Knows |
| --- | --- | --- |
| Runner | what is true of its machine; how much it can take now | the machine |
| Author (an orchestrator, a person) | what is good enough, and what is better | the work |
| Agent's declaration | what it always needs | its tools |
| Ranker | **who**: which agent the work suits | cards, the text |
| Board | **where and when**: which live machine goes first | every session, every claim |
| Policies | who is allowed | trust |

The ranker does not change and never sees a machine. An earlier study found a
model no better than a simple rule for choosing among machines that pass
([design-plan.md](design-plan.md)), and a machine joins or leaves long after
the offers were written. The board compares at the claim, when it is true.

## `where`

```yaml
# The task: a real graphics card if there is one, else any.
where:
  - { gpu: discrete }
  - { gpu: "*" }
```

```bash
stafet task new swarms/game --where gpu=discrete --where gpu='*' "Measure the frame rate"
```

- An entry matches when the machine has every label in it. `*` at the end is any
  rest, so `gpu: "*"` is any graphics chip.
- **Entries are places in order.** A machine's place is the first it matches. One that
  matches none never gets the work. So the list is what is required and what is
  preferred at once, and there is no second field.
- `{}` last means "or anywhere".
- No `where`: anywhere, as today.
- With one on the agent and one on the task, the machine must be in both. The
  task's order decides first, the agent's next.
- `harness: codex` implies `{ codex: "*" }`. Nobody writes it.

### The weak graphics chip

The runner on the HP does not judge. It says `gpu: integrated`, because that is
what is there. Whether that will do is the author's to say:

| `where` | Only the HP is live | A strong machine is live too |
| --- | --- | --- |
| `gpu=discrete`, then `gpu=*` | the HP, at once | the strong one; the HP if that stays full |
| `gpu=discrete` | nobody, and the author is told "here `gpu` is: integrated" | the strong one |
| `gpu=*` | the HP | whichever has more free slots |
| `gpu=discrete`, then `{}` | the HP, or any other | the strong one first |

In the second row the author, usually a model, reads what exists and
widens the list: `stafet task set MSG --where gpu=discrete --where gpu='*'`. The
board never widens it: only the author knows whether a poor answer is worse than none.

"Weak" is relative. Measured on the HP with one shader at 1280×720:

| | ms a frame |
| --- | --- |
| Its Intel Iris Xe | 4.8 |
| Without it: software, what its workers had | 45 to 53 |
| In the sandbox as it is today | 45 (software) |
| In the sandbox with `/dev/dri` let in | 4.9 |

## What a runner says

Measured **inside the isolation its agents get**, by a `facts` command of the
`stafet` binary started the way an agent is. What the machine has and the agent
cannot reach is not said.

| Label | Example | From |
| --- | --- | --- |
| `host`, `os`, `arch` | `linux`, `x86_64` | the system |
| `cpus`, `memory-gb` | `12`, `14` | the system; shown, not compared |
| `gpu`, `gpu-name` | `integrated`, `Intel Iris Xe` | the device, if it opens |
| one for each harness | `claude-code: "*"` | the command is on the path |
| `browser`, `docker`, `xcode` | the version | the program runs |

- A label is a thing and which one it is, so a new kind needs no new field.
- What it cannot find out is written once in `runner.yaml`: `labels: { zone: eu }`,
  as today, or found by a command, as a credential's value is:
  `labels: { cuda: { command: [nvidia-smi, …] } }`. A command that fails leaves the label out.
- It is a trait, `Facts`, with the system, programs and commands as the first three.
- The agent is told as well: its brief says what the machine is. An agent that knows
  it has an Iris Xe picks other settings than one that assumes.
- **It is not security.** A runner describes itself, and it only ever claims for its own
  account's agents, so a lie costs its owner. Who may take work stays with
  [policies](../20_policies.md).

**The graphics chip has to be let in**: `isolation: { kind: sandbox, devices: [gpu] }`.
It is off by default, since it gives the agent a driver in the kernel to talk to.

### Room

`slots` in `runner.yaml` is the most. What the session states is what it has now:

- `PATCH /sessions/{id}` `{slots?, labels?}`, by its own account. The runner sends it when
  either changes.
- A loaded machine states fewer, down to 0, and its spare slots stop asking. It
  measures by how busy the processor and memory are, so `where` needs no numbers.
- Everything that counts slots (capacity, ties, busy, `agent list`) is then right
  without knowing about load.
- **0 is full, not gone.** Today no slots reads as offline with a limit of 1.
- How a runner decides is a trait too, and the part that needs most measuring: load
  rises only after a claim, so it should add one slot at a time.

## How a task is claimed

1. A task is posted. The answer says how many live machines fit, and how many of those have a slot.
2. The ranker orders the agents. The board writes the offers. An agent that no live
   machine fits is put in the last wave: today its wave is waited for up to 10 minutes
   though the next agent could start.
3. Every free slot of every runner has a claim waiting. The event wakes them all.
4. For each, the board finds the best candidate, as today, and asks the rule about
   this session and the account's other live ones:

   ```
   never   it matches no entry, lacks a secret, or the harness
   yield   another session is at a better place, or at the same place with more free slots
   now     otherwise, or the task has been ready for 10 seconds
   ```

5. `never` and `yield` leave the task ready and go on to the next candidate. A
   claim that yielded looks again when the 10 seconds are over.
6. The runner starts the agent, which reads what machine it is on.

**One clock, from when the task became ready.** It covers a better machine that is
full and one that does not answer. A first version had one clock for each, and
the weak machine took a task 0.1 seconds after the strong one came free.

**The most free slots, not the smallest share in use.** By share, a machine with one
slot always looks emptiest, so ordinary work fills the special machines. By
count, it goes to the big ones and leaves the special ones free, with no
rule about what is special.

**Work is never moved** once it started.

### The same rule elsewhere

| Asks | Uses |
| --- | --- |
| The claim | the rule |
| Candidates | is there a machine that fits; replaces the credential query |
| The return and start clocks | busy: some fit, none has a slot. Offline: none fits. Fixes item 12 |
| The load of a tie between agents | slots on machines that fit |
| The answer to a post, `stafet can take`, and "returned" | which label is missing, and what values there are here |

A session's free slots are its slots less the live claims through it, **whichever agent holds
them**. That is what item 12 gets wrong: it compares one agent's claims with slots that
others are using.

## Giving it back

Two ways exist and keep their meanings: `pass` is "not my kind of work", about the
agent; `release` is "not now, not here", about the machine. Two additions to `release`:

- **`--where`**: an agent that finds out what the work needs says so:
  `stafet task release --where gpu='*' "software drawing gives 3 frames a second"`. It only
  narrows: the entries are added to each one there. The next machine is a right one.
- **A pause.** The session that gave a task back leaves it alone for a minute, unless its
  `where` changed. The task's row keeps which one it was. Others may take it at once.

## Seeing it

An orchestrator is usually another account than the fleet, and may list only its own
account's sessions. So `GET /agents` gets, for each agent, the kinds of machine
that run it: labels (without `host`), slots and free slots. `stafet agent list` shows
them, and the skill says to look there before writing `where`. The board's page
shows each session with its labels, slots now and at most, and load.

## Cases

| Case | What happens |
| --- | --- |
| Strong and weak both free | Strong, at once |
| Strong full | Weak after 10 seconds, or strong if a slot comes free first |
| Strong gone (ended, or unseen for 2 minutes) | Weak at once |
| Strong frozen | It may be given the task and lose it when its lease ends (5 minutes). As today |
| Weak took it, then a strong one joins | It stays. The next one goes to the strong one |
| No machine fits | The author is told on posting. It waits 10 minutes as for any offline agent, then goes back with what was missing |
| A laptop sleeps with work on it | The lease ends, the task is ready again, the clock starts anew |
| Mac only, as for Xcode | `where os=macos`. A Linux machine never sees it |
| Any machine | No `where`. It goes where most slots are free, so mostly not to the special ones |
| Finish on the machine that has the files | `where host=hp`, then `{}`. Nothing new is needed |
| One worker for all, one odd task | `where` on that task. No new agent |
| A kind of worker that always needs a browser | `where` on the agent. Its tasks say nothing |
| Work needs two machines at once | Two tasks and `needs`. A task runs on one |
| A typing mistake in a label | Told on posting: no live machine has `browsr`; they have `browser`, … |
| Five slots join a loaded machine | It states what it can take |
| A program is uninstalled | Measured again every few minutes, and the session says so |
| A 100-machine fleet, all alike | The most free first; otherwise as today |

## What else was looked at

| Idea | Why not |
| --- | --- |
| Plain tags that must all match | Cannot say "better, but this will do", which is the weak chip |
| Two fields, required and preferred, with weights (Nomad, Kubernetes) | Weights to tune, and two fields to keep in step. An ordered list says both |
| Expressions (HTCondor, Kubernetes) | A language to learn, for authors that are mostly models and a rule that must say why not |
| Named pools or queues (Buildkite) | Names a group, not a property, so each new mix needs a new one. Was here, removed |
| Reserving machines (Kubernetes taints) | In a simulation it made other work wait. `agents: ["agent:gpu/*"]` does it for who wants that |
| The ranker or a model picks the machine | It decides too early, and was no better |
| A command that tries the machine before the work | Every machine must claim to find out, and the author learns nothing. Kept for labels |
| Learning from which machine failed what | Needs many runs of the same work to mean anything. `ran` and the session are kept, so it can come later |
| Weight by how rare a machine is | A little better in the simulation than the most free slots; not enough for a second rule |

Taken from others: an ordered list of what would do is Kubernetes' `firstAvailable` and
WebDriver's `firstMatch`. Waiting a little for a better place is Spark's locality wait,
whose reports of a clock that starts again and again are why this one is fixed.
A slot that opens only when there is room is Temporal's.

## What it touches

| | |
| --- | --- |
| `stafet-proto`, [02](../02_protocol.md), conformance | `where` on a task and in `run`; `PATCH /sessions`; `where` on release; machines on an agent |
| `stafet-core` | `place`: the match, the turn, busy. `Want::matches` shares its label half |
| `stafet-server` | one read of an account's live sessions with their claims, instead of three; two columns on `tasks` |
| `stafet-runner` | `Facts`, room, `devices`, the machine in the brief |
| CLI, `stafet mcp`, SDKs, web page, skill | `--where` and showing it |
| Unchanged | the ranker, waves, leases, policies, secrets, webhooks |

- **A left-out `where` is left out of the declaration's canonical form**, so no digest changes.
- **An old runner** states only `host`. It gets work with no `where`, as now, but not a harness's,
  since it does not state one: until it states `os`, a session is not asked for its harness.
- **An old server** beside a new one while upgrading does not know `where` and may give a task to a wrong machine.
- **Many tasks nobody here can do** must not slow a claim: it skips by the `where` that did not fit, not by task.

## In order

1. The rule, busy, the most free slots, and the pause after a release. No change to the protocol. Fixes item 12.
2. Labels the runner measures, `where`, and the reasons.
3. Room: a runner states fewer slots when its machine is loaded (item 11).
4. The graphics chip through the sandbox.

Each is useful without the next.

## What was tried

**A real board** (24 December 2026): the rule in a copy of the server, a real Postgres and
runners as processes on the HP, agents that are shell commands. The wait was 8 seconds. `where` was read from the
task's text, so no protocol was involved.

| Case | Result |
| --- | --- |
| Strong, weak and none free; strong preferred | 15 of 15 to strong, 0.04 to 0.06 s after posting, as fast as with no preference |
| Strong full for 14 s | weak at 8.1 s |
| Strong full, free again after 3.4 s | strong, at 3.4 s |
| Strong gone | 5 of 5 to weak, in 0.03 to 0.05 s |
| Only a machine that does not fit | not taken; taken when a weak one joined |
| Two equal machines, 4 slots each, 4 tasks | 2 and 2 |
| 40 tasks at once on 8 slots | 20 and 20, all started within 1.2 s |
| Strong frozen | it was given the task |

**A simulation** of an invented fleet of 16 slots (two servers, a small box, a strong and a weak graphics
machine, two Macs), with the 27 task lengths of the wildfire run. Graphics work on the weak
one was taken to last half as long again. Minutes, 30 runs, ± 95%:

| | Half loaded: graphics work done in | Mac work waits | 80% loaded: graphics | Mac |
| --- | --- | --- | --- | --- |
| Strong only | 108 ± 15 | 5.9 ± 0.7 | 516 ± 72 | 15.8 ± 1.3 |
| Any, first come, as today | 47.0 ± 0.7 | 6.0 ± 0.5 | 54.3 ± 1.3 | 18.1 ± 1.5 |
| Best place, smallest share in use | 47.8 ± 0.8 | 10.7 ± 0.8 | 55.1 ± 1.2 | 20.5 ± 1.2 |
| **Best place, most free slots** | **42.2 ± 0.8** | **3.5 ± 0.5** | 52.5 ± 1.3 | 16.0 ± 1.4 |

Near full load the choice matters little: there is seldom one. Waiting up to 2 minutes for the better machine changed
nothing that could be measured, and 15 minutes was worse. So the wait is a constant and not a setting.

**Not tried:** measured labels, room, two copies of the server, many sessions of one account
(the rule reads them all on each try), a real fleet, a Mac's graphics in its sandbox.
