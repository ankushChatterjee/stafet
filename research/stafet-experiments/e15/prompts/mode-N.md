## Your workers

Start workers with your Agent tool, `model: haiku`, at most 8 running at
once. You choose how many, when, and whether in the foreground or the
background. A worker sees only the prompt you give it, runs until its piece
is done, and returns its report to you; it cannot ask you anything while it
works.

Begin every worker's prompt with these two lines, then its brief:

    Read {{RUN}}/prompts/worker.md and follow it.
    You are <a short worker name, such as w3>; your piece is <a short piece name, such as lexer>.
