"""The results site's data and the README's headline facts are generated (by land.sh) and figure-checked.

The browser side (every figure a rendered page shows is in that page's data) is
web/tests/results-pages.py; these are the checks that need no browser.
"""

import json
import re

from nceval import site

FIGURE = re.compile(r"\d[\d,]*(?:\.\d+)?\s*(?:%|fps\b|kbps\b|×)")
NUMBER = re.compile(r"(?<![\w.])\d+(?:\.\d+)?")
# Method constants the pages' prose may name: the ladder's reference frame rate
# and the confidence level of the bootstrap intervals.
METHOD_CONSTANTS = {"30 fps", "95%"}
# Names in the README block whose digits are not figures.
NAMES = re.compile(r"Ryzen 9 5950X|x264|H\.264|AV1|VP9|AV2|720p30|720p|MS-SSIM|PSNR-YUV|VMAF v1|EPYC 9R45"
                   r"|c8a\.large|Orin Nano|\b[0-9a-f]{8}\b|(?:release|crate version) \d+\.\d+\.\d+")


def test_the_generated_files_are_regenerated_only_when_an_input_changed():
    assert site.inputs_changed("HEAD") is False
    assert site.INPUTS and all(not p.startswith("/") for p in site.INPUTS)


def test_readme_figures_are_only_in_the_generated_block():
    text = site.README.read_text()
    begin, end = text.index(site.README_BEGIN), text.index(site.README_END)
    outside = text[:begin] + text[end:]
    assert not FIGURE.findall(outside)


def test_readme_block_figures_are_in_the_data():
    text = site.README.read_text()
    block = text[text.index(site.README_BEGIN) + len(site.README_BEGIN):text.index(site.README_END)]
    # the buffer statement's figures are the buffer-use report's (nceval.buffer_note), not chart data
    block = block.replace(site.buffer_note.statement(), "")
    caption = site.buffer_note.caption()
    block = block.replace(caption[:-len(site.buffer_note.HEADING) - 1], "")
    chart = json.loads((site.SITE_DATA / "chart.json").read_text())
    # the method's settings the block states (ladder, window, the speed records' clips and rung)
    allowed = {str(x) for x in (*chart["ladder_kbps"], *chart["low_ladder_kbps"], chart["frames"],
                                *(v for k, v in chart["timed_on"].items() if k != "rate_mode"))}
    # the regimes' labels ("up to 600 kbps", "600 kbps–4 Mbps")
    allowed.update(n for r in chart.get("rate_regimes", []) for n in NUMBER.findall(r["label"]))
    for view in chart["views"]:
        if view.get("clips"):
            allowed.add(str(view["clips"]))
        allowed.update(str(v) for v in view.get("tools", {}).values())
        for values in view["values"].values():
            for x in [values["j"], *values["fps"].values(),
                      *(values.get(k) for k in ("j_low", "j_upper", "clips_low", "clips_upper"))]:
                if x is not None:
                    allowed.update({f"{abs(x):.0f}", f"{abs(x):.1f}"})
    allowed.add(str(sum(1 for p in chart["points"].values()
                        if p["ours"] and p["preset"] == site.DEFAULT_PRESET)))
    figures = NUMBER.findall(NAMES.sub(" ", block))
    assert figures and all(f in allowed for f in figures), \
        [f for f in figures if f not in allowed]


def test_pages_type_no_figures():
    pages = sorted((site.REPO / "web" / "results").glob("*.html"))
    assert pages
    for page in pages:
        text = re.sub(r"<[^>]+>", " ", page.read_text())
        typed = [f for f in FIGURE.findall(text) if f not in METHOD_CONSTANTS]
        assert not typed, (page.name, typed)


def test_command_lines_are_the_harness_settings():
    chart = json.loads((site.SITE_DATA / "chart.json").read_text())
    x264 = chart["points"][site.TUNED_ZERO]["cbr_command"]
    assert "--tune zerolatency,psnr" in x264 and "--bframes 0" in x264 and "--threads 1" in x264
    svt = chart["points"]["svtav1-m12"]["cbr_command"]
    assert svt.startswith("SvtAv1EncApp --rtc 1 --preset 12") and "--lp 1" in svt
    ours = chart["points"]["nanocodec-h264@fast"]["cbr_command"]
    assert ours.startswith("nanocodec encode --codec h264") and ours.endswith("--preset fast")


def test_fixed_qp_speeds_are_the_lens_timing():
    """Every plotted fixed-QP point sits at its encoder's timing on the lens's own
    encodes (the lens timing record of that machine), never at the lens run's fps
    or the CBR chart's timing on other clips; the record covers the lens's sequences."""
    from nceval.ctc.conditions import AOM_LD
    timing = site.lens_timing()
    chart = json.loads((site.SITE_DATA / "chart.json").read_text())
    view = next((v for v in chart["views"] if v["id"] == "qp"), None)
    if view is None:
        return
    family_test = {family: test for test, family in view["lens_names"].items()}
    for platform, record in timing.items():
        assert set(record["sequences"]) == {s.name for s in AOM_LD.sequences}, platform
        assert record["frames"] == AOM_LD.frames, platform
    for family, value in view["values"].items():
        for platform, fps in value["fps"].items():
            if fps is None:
                continue
            assert fps == timing[platform]["points"][family_test[family]]["fps"], (family, platform)


def test_speed_captions_name_the_release_build(tmp_path, monkeypatch):
    release = tmp_path / "release.json"
    release.write_text(json.dumps({"version": "0.3.0", "commit": "1a2b3c4d", "build": "PGO"}))
    monkeypatch.setattr(site, "RELEASE_FILE", release)
    record = {"points": {"nanocodec-av1": {"build": "1a2b3c4d"},
                         "nanocodec-h264": {"build": "1a2b3c4d"},
                         "nanocodec-vp9": {"build": "0f0f0f0f"}}}
    assert site.timed_builds(record) == "release 0.3.0, PGO build (1a2b3c4d); 0f0f0f0f for 1"


def test_build_labels_name_the_crate_version():
    """A release commit is named by its release; any other known commit as a development
    build with the crate version it carries; an unknown one by its name alone."""
    assert site.build_label("b33ba3bb") == "release 0.3.0 (b33ba3bb)"
    assert site.build_label("b33ba3bb", "PGO") == "release 0.3.0, PGO build (b33ba3bb)"
    assert site.build_label("d007869b", "plain") == ("development build d007869b, plain "
                                                     "(crate version 0.1.0)")
    assert site.build_label("0f0f0f0f") == "0f0f0f0f"


def test_every_measurement_names_its_build(tmp_path, monkeypatch):
    """The site check fails for a data file, or a chart view, with no 'measured on' record."""
    files = {site.SITE_DATA / "svc.json": json.dumps({"rows": []}),
             site.SITE_DATA / "chart.json": json.dumps({"views": [{"id": "dev-psnr"}]}),
             site.SITE_DATA / "clips.json": json.dumps({}),
             site.SITE_DATA / "hardware.json": json.dumps(
                 {"measured": {"caption": "x", "builds": [], "reference_only": "NVENC"}})}
    problems = site.provenance_problems(files)
    assert [p.split(":")[0] for p in problems] == ["svc.json", "chart.json view dev-psnr"]


def test_outside_datasets_carry_their_credit_and_licence():
    """A view on a published outside dataset (site.DATASETS) names it with its licence
    wherever its numbers are: the chart and clips data both carry the credit."""
    chart = json.loads((site.SITE_DATA / "chart.json").read_text())
    clips = json.loads((site.SITE_DATA / "clips.json").read_text())
    for clipset, dataset in site.DATASETS.items():
        if not dataset.published:
            continue
        assert any(v["clipset"] == clipset for v in chart["views"])
        for data in (chart, clips):
            facts = data["datasets"][clipset]
            assert facts["credit"] == dataset.credit and dataset.licence in facts["credit"]
            assert facts["url"].startswith("https://")


def test_unpublished_datasets_are_nowhere_on_the_site():
    """A held-back dataset (Dataset.published False) has no view, clip table or caption in
    the site data, and no page names it (the pages take dataset wording from the data)."""
    held_back = [(clipset, d) for clipset, d in site.DATASETS.items() if not d.published]
    chart = json.loads((site.SITE_DATA / "chart.json").read_text())
    clips = json.loads((site.SITE_DATA / "clips.json").read_text())
    pages = [p.read_text() for p in site.SITE_DATA.parent.glob("*.*") if p.suffix in (".html", ".js")]
    for clipset, dataset in held_back:
        assert not any(v["clipset"] == clipset for v in chart["views"])
        assert clipset not in chart["clipsets"] and clipset not in chart["datasets"]
        assert clipset not in clips["datasets"]
        assert not any(clipset in name for name in clips["sets"])
        for text in (json.dumps(chart), json.dumps(clips), *pages):
            assert dataset.short not in text and dataset.url not in text
    assert site.unpublished_paths() == [*(p for _, d in held_back for p in d.files),
                                        *site.DEV_ONLY_FILES]
    for name in clips["sets"]:
        assert "vc1k_dev" not in name  # development clips are never on the site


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
