"""Long-term nanocodec datasets: whole-pool records that several tools and agents reuse,
kept outside the main disk's budget (owner, 2026-12-03: "you can put persistent data in a
folder on /mldata as long as it's well named"; docs/PROCEDURES.md "Data retention").

Each dataset is a directory under ROOT with a README.md (what it is, the commands and commits
that made it, schema, size, date). Tools take a dataset's path from here as their default.
"""

from __future__ import annotations

import os
from pathlib import Path

#: Where the datasets live (NC_DATASETS_ROOT overrides it, e.g. on another machine).
ROOT = Path(os.environ.get("NC_DATASETS_ROOT", "/mldata/nanocodec-datasets"))

#: H.264 medium MV-range records, the exhaustive oracle and its reconstructions, 162 clips
#: (`tools/dev/mv_range.py`; docs/analysis/mv-search-range-2026-12-03.md).
MV_ORACLE = ROOT / "mv-oracle-2026-12-03"
#: H.264 veryfast and medium skip-test records with the test off, 162 clips, 2 rates, 30
#: frames, and the test-on / shipped per-encode totals (`tools/dev/fit_gate.py model`).
SKIP_RECORDS_H264 = ROOT / "skip-records-h264-2026-12-03"
#: H.264 veryfast forced-skip experiment (persist.reuse=1), 171 clips at 150 frames on the
#: screens' ladder: forced blocks' properties, every arm's per-frame logs, the replay's and the
#: real accepts by stratum, per-clip BD-J of each arm (`tools/dev/forced_skip.py`,
#: `tools/dev/forced_skip_fit.py`).
FORCED_SKIP_H264 = ROOT / "forced-skip-h264-2026-12-03"
#: Per 16x16 block what the shipped encode coded (copy, vector, residual, bits) and the static
#: gate's normalisers (step, lambda, noise, reference coded error, zero SAD, reuse state): H.264
#: and AV1 medium at rungs 300 / 800 / 1500, 162 clips, 30 frames (`tools/dev/mv_range.py
#: record`, `copy`, `gate`; docs/handoff/planner-fit.md).
GATE_RECORDS = ROOT / "gate-records-2026-12-03"
#: The partition planner's ground truth: every planned node's cost terms and the coded cost of
#: its leaf and split, AV1 medium / slow and HEVC medium at rung 800, 162 clips
#: (`tools/dev/planner_capture.py`; docs/handoff/planner-fit.md).
PLANNER_CAPTURE = ROOT / "planner-capture-2026-12-03"
#: The structure choice's labels with a frame of delay: every temporal pattern coded from the same
#: encoder state against pairs, 6,732 decisions, 181 dev-A clips, six codecs at three rungs each
#: (`eval/learned/structure_joint.py` fits them; docs/handoff/structure-model.md).
STRUCTURE_DELAY_LABELS = ROOT / "structure-delay-labels-20261223"
