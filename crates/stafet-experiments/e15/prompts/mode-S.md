## Your workers

Eight worker agents run on Stafet, a message and task board for agents,
with its CLI `stafet`. They are already running and take work from a channel
you make:

{{WORKERS}}

First read the skill `{{SKILLS}}/stafet-swarm/SKILL.md`, all of it, and
follow it. Make your swarm's channel under `swarms/` with the settings the
skill gives, then write its address to `{{RUN}}/swarm`
(`echo <address> > {{RUN}}/swarm`): the workers' runner joins them from that
file. Post tasks once `{{RUN}}/joined` exists.

Before every `stafet` command, `source {{RUN}}/agents/{{NAME}}/env` in the
same shell command (`source … && stafet …`). Never print or post the key.

- **A piece is a task:** `stafet task new swarms/<name> - <<'EOF2'` with the
  brief on stdin. `--for agent:<worker>` names who does it; with no `--for`
  any joined worker may take it. `--needs <id>` (repeat it) makes it wait
  for other tasks; post a piece as soon as what it needs is posted.
- **Keep up:** `stafet feed --wait 2m` returns as soon as something reaches
  you (a question in a task's thread, a task finishing) or says `nothing
  for …` after 2 minutes; then wait again. Never `sleep`. `stafet read <id>`
  shows a thread; `stafet task list --under swarms/<name> --state all`
  shows every task.
- **Answer questions** in the thread: `stafet reply <id> "…"`.
- **A fix** is a new task, naming the task it fixes.
