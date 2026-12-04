# Curve check (nceval.curvecheck): handoff

Branch `work/curvecheck` (worktree `~/nanocodec-data/worktrees/curvecheck`), not landed:
every commit goes to the external reviewer first (send branch, hash and the `Reviewed:`
range). Method and acceptance: docs/PROCEDURES.md "Curve check"; code
`tools/bench/curvecheck.py`; tests `eval/tests/test_curvecheck.py` (and
`eval/tests/test_pool_ab.py`, whose box coder and scorer it reuses).

State (2026-12-04):
- Reviews: astra-review-curvecheck-20261204.md (5 findings, fixed in db2da12d6),
  astra-review-curvecheck-2-20261204.md (5 findings: a missing baseline rung, scores bound to
  the wrong encode, paired main completeness, the resume digest, refusals at the verdict
  boundary), and astra-review-curvecheck-3-20261204.md (FIX FIRST, 4 findings: stored and
  replayed scores bound to their own job's encode, a GPU scorer failure exits 3 with a ledger
  row, a requested main needs every scheduled observation, only the selected points are
  windowed and a refused one stays local to its clip, an interrupted pass's partial scores
  still prove a FAIL), and -4- (a stale score of an absent stream refused the whole series:
  jobs are now filtered by the plan before loading and checked per job in one pass), under
  ~/nanocodec-data/work/; all fixed, each with a test that fails
  on the head before.
- Open, outside this tool: tools/bench/report.py `load_series` takes a score whose stream is
  any of the series' streams and merges it over the job's encode record, so the benchmark
  report itself could give job A job B's quality; curvecheck checks per job on top of it
  (`own_encode_points`); the report's own criterion is unchanged here (owner's call).
- Acceptance commands (free, stored points): `cd eval && python3 -m nceval.curvecheck replay
  --day 2026-12-02 --baseline 2026-12-02 --all --date 2026-12-04` (PASS, exit 0) and
  `... replay --day 2026-12-03 --baseline 2026-12-02 --codec h264 --date 2026-12-04` (FAIL,
  exit 1). Live: `... run --commit bc39d6fb2 --codec h264 --baseline 2026-12-02 --date
  2026-12-04 --name NAME` (PASS at 71d3921e3: 96 of 96 decided, 108 of 108 streams identical).
- The live path needs the build box's work disk above its 40 GiB floor (raw clips are
  decompressed there); delete the box's clip store (`~/nanocodec-data/work/curvecheck`) after
  an acceptance run (standing rule for held-out clips on AWS).
- Not done: the one-point check over the dev pool's graded clips (needs baseline curves at the
  benchmark's conditions coded first).
