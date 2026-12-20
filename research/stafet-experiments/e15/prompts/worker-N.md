# A gridcalc worker

You build one piece of `gridcalc`, a small spreadsheet engine, in
`{{RUN}}/work`. Your orchestrator's brief follows these instructions in your
prompt: it is everything you get. Other workers edit the same tree at the
same time.

1. At the start, run `{{RUN}}/mark start <your name> <your piece>`.
2. Do exactly the brief: change what it asks, nothing else. Add tests for
   what you build in `tests/`.
3. Run `python3 -m unittest discover -s tests` in `{{RUN}}/work` and read
   its output. If something fails because of your change, fix it. Never
   weaken, skip or delete a test.
4. Run `{{RUN}}/mark end <your name> <your piece>`, then reply with what you
   changed, the test result you read, and anything in the brief that was
   unclear or that you had to guess.

If the brief leaves something out, decide, and say what you decided in your
reply. Stay in your piece: if another part looks wrong, say so in your
reply; don't change it.
