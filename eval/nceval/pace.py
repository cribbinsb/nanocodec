"""The development loop's pace budgets, and the line each loop tool prints at its end.

CLAUDE.md "Pace targets" (owner, 2026-11-28): an idea's first answer in about 2 minutes, a
decision in about 15, a winner landed within about 30. A step that cannot meet its budget is
a tooling problem to fix, not a schedule to accept, so every loop tool (preset_identity,
pool_ab, frame_cost, the screens, land.sh) ends with its wall time against the budget of the
stage it serves and, when over, the component that took longest (docs/PROCEDURES.md "How to
go fast").
"""

from __future__ import annotations

#: Seconds each stage of a change may take (CLAUDE.md "Pace targets").
BUDGETS = {"first answer": 120, "decision": 15 * 60, "landed": 30 * 60}


def report(tool: str, seconds: float, stage: str, components: dict[str, float]) -> str:
    """One line: `tool`'s wall time against `stage`'s budget; over it, the largest of
    `components` (name -> seconds) is named as the cause."""
    budget = BUDGETS[stage]
    line = f"pace: {tool} took {seconds:.0f} s, budget {budget} s ({stage})"
    if seconds <= budget:
        return line + ": within"
    if not components:
        return line + ": OVER"
    name, worst = max(components.items(), key=lambda item: item[1])
    return line + f": OVER, mostly {name} ({worst:.0f} s)"
