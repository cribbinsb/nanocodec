"""The site's checks that need no browser: the results pages type no figures of their own
(their data, web/results/data, is tools/bench/preview.py's), the usage pages' example copies
follow their sources, the public mirror's held-back files, and the page-view counter.

The browser side (every figure a rendered results page shows is in its data) is
web/tests/results-pages.py.
"""

import json
import re

from nceval import site

FIGURE = re.compile(r"\d[\d,]*(?:\.\d+)?\s*(?:%|fps\b|kbps\b|×)")
# Method constants the pages' prose may name: the ladder's reference frame rate
# and the confidence level of the bootstrap intervals.
METHOD_CONSTANTS = {"30 fps", "95%", "95 %"}


def test_the_generated_files_are_regenerated_only_when_an_input_changed():
    assert site.inputs_changed("HEAD") is False
    assert site.INPUTS and all(not p.startswith("/") for p in site.INPUTS)


def test_pages_type_no_figures():
    pages = sorted((site.REPO / "web" / "results").glob("*.html"))
    assert pages
    for page in pages:
        text = re.sub(r"<(style|script)\b.*?</\1>|<[^>]+>", " ", page.read_text(), flags=re.S)
        typed = [f for f in FIGURE.findall(text) if f not in METHOD_CONSTANTS]
        assert not typed, (page.name, typed)


def test_the_mirror_holds_back_unpublished_datasets_and_dev_clips():
    held_back = [d for d in site.DATASETS.values() if not d.published]
    assert site.unpublished_paths() == [*(p for d in held_back for p in d.files),
                                        *site.DEV_ONLY_FILES]


def test_every_published_page_loads_the_page_view_counter_once():
    # Every page web/ publishes (tools/web/publish.sh copies web/ but tests/) loads
    # web/page-views.js, the one place the counter is set up; the docs' example
    # sources are shown as code, not site pages.
    web = site.REPO / "web"
    pages = [p for p in web.rglob("*.html")
             if not p.is_relative_to(web / "tests") and not p.is_relative_to(site.DOCS_EXAMPLES)
             and "node_modules" not in p.parts and "pkg" not in p.parts]
    assert len(pages) > 10
    for page in pages:
        text = page.read_text()
        assert text.count("page-views.js") == 1, page
        assert "goatcounter" not in text.lower(), f"{page}: counter settings belong in page-views.js"


def test_the_results_data_names_no_local_path():
    # The data files are published as they are (tools/web/publish.sh); until 2026-12-05 every
    # view's `source` held the report's absolute path on the measuring PC.
    def strings(node, key=""):
        if isinstance(node, dict):
            for k, v in node.items():
                yield from strings(v, k)
        elif isinstance(node, list):
            for v in node:
                yield from strings(v, key)
        elif isinstance(node, str):
            yield key, node

    files = sorted((site.REPO / "web" / "results" / "data").glob("*.json"))
    assert files
    for path in files:
        local = [(key, value) for key, value in strings(json.loads(path.read_text()))
                 if "/home/" in value or (key == "source" and value.startswith("/"))]
        assert not local, (path.name, local[:3])
