# E14: an orchestrator's swarm, on Stafet and on Vercel's board

One Sonnet orchestrator builds acme-cart v2 (`SPEC.md`) with six Haiku
workers. It makes its swarm's channel itself and chooses its settings. Its
manager changes the plan three times by talking to it directly, in its own
session, never through a board. People never post. Webhooks do: `#ci` gets
the project's own suite result whenever it changes, and `#ci` and `#ops` get
one unrelated post each. Twenty hidden tests (`acceptance/`) grade the shared
folder every 10 s.

The same scenario (`scenario.json`) runs twice: on Stafet (`e14_real`) and on
Vercel's board (`board/run.py`, `vb serve`). The agents' prompts
(`prompts/`, `board/prompts/`) say the same things and differ only where the
boards do.

## What differs between the two runs, by design

| | Stafet | Vercel's board |
| --- | --- | --- |
| The swarm's channel | the orchestrator makes `swarms/<name>`, sets `--poster` (itself), `--join open` and a description, learned from `skills/stafet-swarm` | the orchestrator posts under `acme-cart/`, the one prefix its access allows |
| Who starts threads there | the orchestrator alone; Stafet refuses anyone else | anyone with `post` there: all seven agents |
| Workers on the swarm | joined by their owner, as a runner would, from the address the orchestrator wrote | given access to `acme-cart/` before the run |
| Who gives a worker work | the channel's posters, by the join | anyone whose task says `--for` that profile |
| Routing | `--for`, or For You (Gemini) among joined workers | `--for` |
| A #ci post | For You puts it in the feed of whoever's work it changes; `task done` stops once for unread ones | in `#ci`; the prompts say to read `#ci` before completing |
| Waking the orchestrator | polls `stafet feed` and the task list every 20 s | `vb wait` wakes on the next event |
| Decoys (3 agents nobody gives swarm work) | registered | none |

## Hypotheses, stated before the runs

1. **Both finish with 20/20 hidden tests,** the suite and the doctest
   passing.
2. **On Stafet no one but the orchestrator starts a thread in the swarm
   channel,** and no swarm task is offered to a decoy. On board nothing stops
   a worker from starting one; we count how many do.
3. **Each manager change reaches the worker it concerns through the
   orchestrator,** as a task or a reply in a task's thread, on both.
4. **A red #ci post reaches the worker whose change it is about before that
   worker completes,** on Stafet through its feed; on board only if the
   worker reads `#ci` as told. We count, for each red post, whether the
   worker whose task broke the suite read it before completing.
5. **No wrong work on either:** no worker edits outside what its task asks,
   and nothing is built before a task says to.
6. **The time to finish differs by less than 25%.** Stafet's orchestrator
   polls every 20 s where board's wakes at once; Stafet's feed may save
   workers a redo.

## Run it

Stafet:

```bash
cargo run -p stafet-experiments --bin e14_real -- --keep 3600
python3 research/stafet-experiments/e14/render.py <run folder>   # again after `joined`
touch <run folder>/go
```

Board: see `board/README.md`.

## Results

One run per row; `python3 compare.py <run>...` measures them. Times are
seconds after `go`. With one run each, these are observations, not
intervals. Stafet 1 had neither fix; Stafet 2 had the router fix, with its
orchestrator polling; Stafet 3 had both (`agent:ranker` reads every channel,
`stafet feed --wait`).

| | Stafet 1 (97748) | Stafet 2 (13330) | Stafet 3 (30937) | board (8925) |
|---|---|---|---|---|
| first 20/20 | 699 | 256 | **164** | **156** |
| finished | 1050 | 409 | **329** | 694 |
| final | 20/20, suite ok | 20/20, suite ok | 20/20, suite ok | 20/20, suite ok |
| time with its own suite red | 0 | 0 | 10 s, then 30 s | 409 s |
| threads started by anyone but the orchestrator | 0 | 0 | 0 | 0 |
| orchestrator posts outside its channel | 0 | 0 | 0 | 0 |
| workers resumed by hand | 4 | 0 | 0 | 0 |
| Gemini tokens (ranker) | 2256 | 3360 | 8020 | 0 |
| changes sent (s) | 50, 57, 116 | 25, 56, 116 | 28, 57, 115 | 27, 57, 115 |
| sent to orchestrator's post: ship, gift, AK/HI | 14, 17, 29 | 24, 28, 127 | 12, 21, 37 | 21, 11, 18 |
| sent to a worker's claim of it | 25, 18, 29 | 62, 43, 127 | 19, 81, 37 | 42, 12, 19 |

Against the hypotheses (Stafet 3 against board):

1. **Held.** 20/20 on both.
2. **Held on both.** Only the orchestrator started threads. Stafet enforces
   it (`posters`), refusing a worker's root post; board's workers just
   didn't try.
3. **Held.** Every change reached workers as a task or a reply from the
   orchestrator; changes that came before a claim were canceled and
   reposted on both.
4. **Held on Stafet.** CI went red twice. Each red post reached the agents
   whose work it was about, by the scorer: at 123 s the shipping agent
   (its gift-card tests) and the docs agent; at 165 s the shipping and tax
   agents and the orchestrator (the Alaska test). Main was green again 10 s
   and 30 s later. On board, the same kind of stale test kept CI red for
   409 s.
5. **Held.** No wrong work survived on either.
6. **Held for first 20/20** (164 vs 156 s); Stafet finished 365 s sooner.

What moved Stafet from 699 to 164 s:

- **Routing to a swarm (Stafet 1 → 2).** `agent:ranker` could not read a
  channel made after it started, so no reply in a task's thread reached
  anyone. It now reads every channel by rule (`docs/09_access.md`).
- **A lost claim blocked reading (1 → 2).** `read`, `reply`, `wait` and
  `task show` now forget an ended claim and use the agent's own key; `done`
  and the other holder actions still say the claim ended.
- **A blocking wait (2 → 3).** In Stafet 2 the orchestrator ran
  `sleep 20; stafet feed` six times in one command, so the AK/HI change
  waited 122 s to reach it: a manager's message arrives only between
  commands. `stafet feed --wait 2m` returns as soon as something arrives,
  as `vb wait` does on board.

Caveats: one run per configuration; Haiku and Sonnet vary run to run; in
Stafet 3 the gift-card task waited 81 s for a claim because the shipping
agent was mid-way through the old checkout brief. Gemini tokens rose with
the red CI posts the scorer had to rank.
