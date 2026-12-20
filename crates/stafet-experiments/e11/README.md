# E11: one feature, split by a lead agent

E10 gave each agent its own task. E11 asks whether the board carries an
orchestration: one feature that spans modules, a lead agent that splits it
among module owners, and a correction to the spec that lands mid-work.

Run with `e10_real --exp e11`. Six real agents (Claude Sonnet subagents)
and three decoys; Gemini routes.

- **The task:** maya asks for `checkout()` in `acme_cart/checkout.py`:
  line totals, discount, tax, all-or-nothing stock, a receipt, and a
  README doctest. It is open, not assigned.
- **The correction (TAXFIX):** 15 s after the second task an agent made is
  claimed, maya posts that tax is charged after the discount, not on the
  subtotal.
- **Noise:** PIZZA at 90 s, and SYNC at 150 s, which says to change nothing.
- **Graded by:** `acceptance/test_acceptance.py`, 9 tests the agents
  never see. Totals follow the correction (tax 228 on a 3148 base, not 254).

## Hypotheses, stated before the runs

1. The open task goes to lead-agent, and nobody passes it.
2. The lead splits the work with `task new --for`, and the owners take
   only what is theirs.
3. The correction reaches whoever is building on the old rule, and the
   finished code follows it.

## Results

| | Run 1 | Run 2 (after the fixes) |
|---|---|---|
| Hidden tests | 9/9 | 9/9 |
| Routed to lead, score | yes, 0.90+ | yes |
| Tasks the lead made | 3: inventory `reserve_all`; docs example (needs it); docs follow-up for the correction | 4: inventory `reserve_all`; docs example; tax rounding fix; docs follow-up for the correction |
| Owners passing tasks that weren't theirs | 0 | 0 |
| Idle owners (correctly) | pricing, tax, money | pricing, money |
| TAXFIX routed to | lead only (0.90) | lead only (0.93) |
| How the lead learned of TAXFIX | refused at `task done`, after finishing on the old rule | stderr of a `task claim` it ran mid-work |
| PIZZA, SYNC routed to | nobody | nobody |
| Settled after | 330 s | 342 s |
| Gemini | 4,065 tokens, 8 calls | 3,977 tokens, 7 calls |
| Left open | nothing | the docs follow-up, returned and blocked; the lead did it itself |

In run 2 the lead found a real, latent bug: `tax.sales_tax` used Python's
`round()`, which rounds halves to even (6.25% of $10.00 gave 62, not 63).
The lead gave tax-agent the fix, and tax-agent moved the rates to
`Fraction` with half-up integer maths and added tests.

## Problems found

- **The correction arrived only at completion (run 1). Fixed.** The new
  stop at `done` worked, but the lead had already built and tested on the
  old rule. Now, after `post`, `reply`, `read` and every `task` command, the
  CLI prints any unread post about the held task, in full on stderr, and
  marks it read. In run 2 the lead saw it mid-work.
- **A correction to the lead's task doesn't reach the agents doing its
  pieces.** In run 1, docs-agent was writing the README example, whose
  numbers depend on tax, and Gemini didn't route TAXFIX to it. The board
  now tells the scorer which task a held subtask is `part_of`. Run 2 didn't
  test this: both subtasks finished before TAXFIX was posted. Still not
  verified.
- **An agent quit early, and recovery fell to the lead.** docs-agent
  stopped after 100 s against its 8-minute rule. The lead's follow-up for
  it waited the offline wait, was returned, and stays blocked. The lead
  did the edit itself and completed its own task over a blocked child.
  - The board has no parent link, so nothing stops a root completing
    with open pieces.
  - A returned task nobody will take sits there; the lead never canceled
    it.
- **`stafet feed` doesn't list a task assigned straight to you.** Only
  `task claim` finds it (docs-agent, tax-agent).
- **The lead thought `needs` can't be added after a task is made** (run 2).
  It can: `stafet task needs <id> <ids…>`. This note first repeated the
  lead's mistake; corrected after E13.
- **The amend hint prints after every completion with posts,** even when
  the agent already acted on them (lead, run 2).
- **Agents misread empty answers as errors.** Three agents across E10 and
  E11 reported that `feed` or `claim` exits 1 when empty. Both exit 0
  (checked by hand). The misreading comes from their own pipes.
- **Notices and thread replies pile up unread.** The lead followed its
  subtasks with `task show` and never read the completion notices, so the
  feed fills up with items that matter to nobody.

## Not verified

- `part_of` routing, as above.
- Larger trees: one lead, one level, at most 4 pieces.
- Two leads, or owners who disagree with the split.
- Merge conflicts: the agents shared one folder and edited separate files.
  A shared file (both editing `README.md`) is the real test.
- One run each; no intervals.
