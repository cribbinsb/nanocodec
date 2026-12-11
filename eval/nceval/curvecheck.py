"""The curve check: one point per held-out clip of each rated dataset ("ours" against the
history's stored RD curves; VC-1K and AOM-CTC paired against main only, having no stored
curves), each dataset reported apart. A REGRESSION GUARD before a stream-changing landing and
on each day's head. Its clips are the benchmark's own rated clips: it compares two builds and
may stop a change; nobody iterates variants against it (that would make it a tuning set).

    python3 -m nceval.curvecheck run --commit C [--main M] [--codec C ...]
        [--dataset ours|vc1k|ctc|all] [--json OUT]
    python3 -m nceval.curvecheck replay --day DAY [--main-day DAY]   # stored points (free)
    python3 -m nceval.curvecheck calibrate --day DAY                 # one point vs BD-J

Runs `tools/bench/curvecheck.py` (its module doc has the method). Never a tuning or ranking
target: the history clips are held out; it says pass or fail and names the worst clips.
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

CURVECHECK = Path(__file__).resolve().parents[2] / "tools" / "bench" / "curvecheck.py"


def main(argv: list[str] | None = None) -> None:
    raise SystemExit(subprocess.call([sys.executable, str(CURVECHECK),
                                      *(argv if argv is not None else sys.argv[1:])]))


if __name__ == "__main__":
    main()
