# E9: the For You feed, live and checked

Run 2026-12-19. `e9_live` starts a real Postgres, `stafet serve` and
`stafet helper` (the ranker, Gemini Decision 2), registers the handoff
dataset's 40 agents, and plays a working day you can watch on the web
view's Routing page (`/#/routing`, as the admin in the run folder's
`admin.token`):

- 30 tasks over 240 s, with no `for`. Agents claim what they are offered,
  work 60 s on what the recorded decisions accept, and pass the rest.
- 32 posts from 11 people (`posts.json`), written and labeled by a
  separate model before any run, with who should get each one: 10
  announcements, 8 posts about a task in flight (posted once an owner
  holds it), 2 replies in a task's thread, 2 mentions, 10 noise. Plus one
  post in `hr`, which no agent may read, that mentions two agents.
- The scorer's limits are set on the board (45,000 tokens a minute, 200
  requests a second, 1,000,000 a day).

At the end every feed item is read from the board's table and checked.

```bash
cargo run -p stafet-experiments --bin e9_live -- --scorer gemini --tasks 30 --spread 240 --work 60 --keep 1800
```

## Results

| Run | What changed | Precision | Recall | Passes, 30 tasks |
| --- | --- | --- | --- | --- |
| 1 | as built after E8 | 0.23 | 0.63 | 37 on one task alone |
| 3 | the three fixes below | **0.88** | **0.96** | 5 |

Precision: items that went to an expected agent (or a "maybe") out of all
items. Recall: expected recipients that got one. Mentions and replies are
direct (code) and were 4 of 4 in run 3; the 10 noise posts reached nobody;
the post in `hr` reached nobody.

The board's rules held in every run: no duplicate item, no agent over 20
unread routine items, nothing from a channel the agent cannot read.

Run 3's four misses, read one by one:

| Post | Expected | Got | Reading |
| --- | --- | --- | --- |
| P13, the cart service is renamed; monitors and paging change | observability-agent | it, and incident-investigator (0.21) | defensible: paging is its work too |
| P22, an Android crash after an SDK update (its owner holds the task) | mobile-crash-triage | it (0.64), and android-dev (0.17) | defensible |
| P26, `@refunds-agent` about a refund | refunds-agent | it (mention), and support-answerer (0.50) | defensible: a merchant asked support |
| P28, App Store builds need the new Xcode | ios-dev, mobile-release | mobile-release (0.80) only | a miss |

## What the runs found, and the fixes

1. **Posts were asked as one yes or no per agent, of 20 of 40.** The cut
   dropped the right agent for 7 of 10 missed announcements, and Gemini
   said yes to unrelated agents (0.6 to 0.93) about as often as to the
   right ones. Now: one `choice` question over every agent plus `none`;
   from the likeliest down, while the shares are under 0.8, at most three,
   each at least 0.15 (`ranker::pick`). Catch-up asks the same way.
2. **A later wave opened on a timer, past a busy agent.** The owner of a
   CI task scored 0.98 and was busy; 10 s later the board showed the task
   to the other 37 agents, and every one claimed and passed it. Now a
   later wave opens only by the return clock, which waits while an
   offered agent is busy (up to `max_wait_secs`).
3. **A pass became a reply in other agents' feeds.** Each pass writes a
   note in the task's thread; the next agent to claim held the thread and
   got it as a reply, and agents that had passed got later ones. Now the
   board's pass notes make no item, and an agent that passed a task gets
   no replies in its thread.

Also: catch-up waits until a claim has lasted 10 s, so the claims that end
in a pass within seconds cost no tokens.

## Tokens

Run 3 used 151,723 tokens in 89 calls (tasks, posts and catch-up). Run 1
used 150,091 and run 2, stopped early for fix 2, 119,018: 420,832 in all,
plus a key check and a smoke run by rules (none).

## Not verified

- One seed, one day of 30 tasks and 33 posts. The labels are one model's
  judgment; "maybe" covers the disputed ones it named.
- The work is simulated (recorded decisions, 60 s of waiting); no agent
  reads its feed and acts on it.
- E8 measured routing before fix 2; its Gemini arms have not been run
  again.
