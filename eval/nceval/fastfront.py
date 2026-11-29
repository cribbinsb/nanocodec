"""The fast front: a MONITOR of how far a build moved the speed-quality front.

    python3 -m nceval.fastfront --commit A [--against REF ...] [--codec C ...] [--dry-run]
        [--json OUT]
    python3 -m nceval.fastfront auto          # the scheduler's daily run, alerts on BACK

Runs `tools/bench/fastfront.py` (its module doc has the method). Never an acceptance test: no
change is adopted, rejected or tuned on it, so its clips never become a tuning set; acceptance
is `nceval.quick`. Every reference is coded again beside the build (paired timing).
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

FASTFRONT = Path(__file__).resolve().parents[2] / "tools" / "bench" / "fastfront.py"


def main(argv: list[str] | None = None) -> None:
    raise SystemExit(subprocess.call([sys.executable, str(FASTFRONT),
                                      *(argv if argv is not None else sys.argv[1:])]))


if __name__ == "__main__":
    main()
