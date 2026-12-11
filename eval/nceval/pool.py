"""What is left of the graded clip pool: its source-quality rule, its family key and its strata.

The graded pool (the natural, non-TEST clips of the raw sets and `pool.json`, sealed sets and
families out, grade A or B downscaled) was the dev tools' clip source until 2026-12-10. It shared
no source collection with 96 of the benchmark's 97 clips and read about 2 points more optimistic
than the held-out check in 10 of 10 cells, so the owner had every dev tool switched to the
representative dev sets (nceval.devsets, through nceval.devclips); its loader and its daily
levels were deleted then, and nothing draws dev clips from it. Its clip-set files stay on disk
(retention). What other modules still use:

  - the source-quality grade rule (eval/clipset/grade.py; owner, 2026-11-11): A clean is used at
    any size, B mediocre only downscaled by MIN_POOR_DOWNSCALE or more with at least BPP_FLOOR
    source bits per stored pixel left, C poor never (the held-out and independent selections);
  - `family_key`, one key per source video (the selections);
  - SEALED_SETS, SEALED_FAMILIES and SEALED_SPLIT: the sets, families and split whose clips no
    learned-search data may hold (nceval.nndata.splits);
  - STRATA, the interval's class strata (nceval.interval).
"""

from __future__ import annotations

from pathlib import Path

from .ctc.sequences import SEALED_FAMILIES as CTC_SEALED_FAMILIES
from .sealing import RELEASE_ONLY_SETS

#: Sealed: adv12 is kept for milestones; `independent` (eval/clipset/select_independent.py)
#: is the independent test's fresh set; vc1k_2026-11-18 is the VC-1K measurement set; the
#: release-only sets (nceval.sealing) are the held-out chart sets.
SEALED_SETS = ("adv12", "independent", "vc1k_2026-11-18", *sorted(RELEASE_ONLY_SETS))
#: The standards lens's sequences (nceval.ctc.sequences), sealed by family.
SEALED_FAMILIES = CTC_SEALED_FAMILIES
SEALED_SPLIT = "test"
BPP_FLOOR = 0.15
MIN_POOR_DOWNSCALE = 2.0
#: Strata: the five camera classes, phone video calls and everything else.
STRATA = {"crowd": ("crowd",), "lowlight": ("lowlight",), "pan": ("pan",),
          "static": ("static",), "bodycam": ("bodycam",), "videocall": ("videocall",),
          "other": ("texture", "drone")}


def family_key(family: str) -> str:
    """One key per source video, wherever its copy lives (a dataset is often
    under both /mldata/tracking_original and /mldata/downloaded_datasets)."""
    return Path(family).stem.lower().removeprefix("bdd_")
