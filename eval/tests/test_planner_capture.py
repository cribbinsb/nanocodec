"""planner_capture's truth tool: the RD partition search on, over every depth, at the period."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "dev"))
import planner_capture  # noqa: E402


def test_the_truth_tool_searches_every_depth_ungated_at_the_period():
    name, settings = planner_capture.TRUTH_TOOL.format(period=4).split(":", 1)
    values = dict(s.split("=") for s in settings.split(","))
    assert name == "truth" and values["planner.rd_split"] == "1"
    assert values["planner.rd_split_deeper"] == values["planner.rd_split_shallower"] == "3"
    assert values["planner.rd_split_margin"] == values["planner.rd_split_context"] == "0"
    assert values["planner.rd_split_frame_period"] == "4"
