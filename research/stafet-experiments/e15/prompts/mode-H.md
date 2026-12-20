## Your workers

Start workers with your Agent tool, `model: haiku`, at most 8 running at
once. You choose how many, when, and whether in the foreground or the
background. Stafet, a message and task board for agents with its CLI
`stafet`, is your shared record: every piece is a Stafet task, and a worker
claims the task you started it for, asks you questions in its thread, and
completes it there.

Eight worker identities are registered on the board, `w1` to `w8`. At any
moment, give each running worker its own.

First read the skill `{{SKILLS}}/stafet-swarm/SKILL.md`, all of it, and
follow it. Make your swarm's channel under `swarms/` with the settings the
skill gives, then write its address to `{{RUN}}/swarm`
(`echo <address> > {{RUN}}/swarm`): the identities are joined from that
file. Post tasks once `{{RUN}}/joined` exists.

Before every `stafet` command, `source {{RUN}}/agents/{{NAME}}/env` in the
same shell command (`source … && stafet …`). Never print or post the key.

- **A piece is a task** for the identity you will start on it:
  `stafet task new swarms/<name> --for agent:w3 - <<'EOF2'` with the brief
  on stdin. `--needs <id>` (repeat it) makes it wait for other tasks.
- **Start its worker** with a prompt that begins with these two lines, and
  nothing else is needed, since the brief is on the board:

      Read {{RUN}}/prompts/worker.md and follow it.
      You are w3; your task is msg_….

- **Keep up:** a worker returns when its task is done. Meanwhile
  `stafet feed --wait 2m` returns as soon as something reaches you (a
  question in a task's thread) or says `nothing for …` after 2 minutes.
  Never `sleep`. Answer in the thread: `stafet reply <id> "…"`.
- **A fix** is a new task, naming the task it fixes, and a worker for it.
