"""The README's headline figures are the results site's data (tools/bench/readme_chart.py):
none is typed by hand, so the README cannot drift from what the results pages show."""
import json
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "bench"))
import readme_chart  # noqa: E402


def test_the_readme_figures_are_the_site_data():
    text = readme_chart.README.read_text()
    data = json.loads(readme_chart.SITE_DATA.read_text())
    assert text == readme_chart.readme_with(text, readme_chart.headline_blocks(data)), (
        "README.md differs from web/results/data/bp3.json: "
        "PYTHONPATH=eval python3 tools/bench/readme_chart.py --readme")


def test_a_changed_figure_is_caught():
    text = readme_chart.README.read_text()
    data = json.loads(readme_chart.SITE_DATA.read_text())
    for view in data["views"]:
        if view["dataset"] == "ours":
            view["values"]["nanocodec-h264@medium"]["clips"] += 1
    assert text != readme_chart.readme_with(text, readme_chart.headline_blocks(data))
