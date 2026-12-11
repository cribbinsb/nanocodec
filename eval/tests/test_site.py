"""The site's checks that need no browser: the results pages type no figures of their own
(their data, web/results/data, is tools/bench/preview.py's), the usage pages' example copies
follow their sources, the public mirror's held-back files, and the page-view counter.

The browser side (every figure a rendered results page shows is in its data) is
web/tests/results-pages.py.
"""

import re
import sys

from nceval import site

sys.path.insert(0, str(site.REPO / "tools" / "web"))
import check_public_paths as public_paths  # noqa: E402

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
    # Published as committed (tools/web/publish.sh); until 2026-12-05 every view's `source`
    # was the report's absolute path on the measuring PC. One check: check_public_paths.py.
    data = site.REPO / "web" / "results" / "data"
    assert sorted(data.glob("*.json"))
    assert public_paths.scan([data]) == {}


def test_the_public_path_check_refuses_a_data_file_naming_a_local_path(tmp_path):
    (tmp_path / "clean.json").write_text('{"source": "history-c8i.json", "url": "x/y.json"}')
    assert public_paths.scan([tmp_path]) == {}
    (tmp_path / "history.json").write_text('{"source": "/srv/reports/history-c8i.json"}')
    (tmp_path / "bp3.json").write_text('{"note": "see ~/reports"}')
    (tmp_path / "module.wasm").write_bytes(b"\0asm\x01\0\0\0/home/someone/.cargo/registry/x.rs")
    assert sorted(p.name for p in public_paths.scan([tmp_path])) == [
        "bp3.json", "history.json", "module.wasm"]
