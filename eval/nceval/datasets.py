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
#: H.264 forced-skip experiment, 162+ clips at 150 frames on the screens' ladder, veryfast and
#: medium: forced blocks' properties, every arm's per-frame logs, per-clip BD-J of each arm
#: against its base (`tools/dev/forced_skip.py`, `tools/dev/forced_skip_fit.py`).
FORCED_SKIP_H264 = ROOT / "forced-skip-h264-2026-12-03"
