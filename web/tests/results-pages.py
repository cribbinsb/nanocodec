#!/usr/bin/env python3
"""Every figure the results pages (web/results/) show comes from their data (web/results/data,
tools/bench/preview.py).

Each page is loaded in Chromium at desktop and phone width, with every option
of every segmented control clicked in turn; after each render, every number in
the page's text must be one of the values in web/results/data/*.json (at any
display rounding) or one of the few setup constants the pages' own prose names
(NAMED_CONSTANTS). A figure typed into a page, or a value computed wrongly from
the data, fails the test. It also fails on any console error, on a page that
reports it could not load its data, and on horizontal page scroll at phone width.

Every page also carries the version banner under its title (common.js versionBanner): the
nanocodec version, commit and day its own data records, or "version not recorded" where the
data has none, and no prose on the page names another version; on altered data (a dataset, a
machine or a day at another version, versions removed) each build is shown with where it was used.

  python3 web/tests/results-pages.py
"""
import datetime
import functools
import http.server
import json
from decimal import ROUND_HALF_UP, Decimal
import re
import sys
import threading
from pathlib import Path

from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
# Each page and the data files it renders: its figures may come only from those.
PAGES = {"index.html": ("bp3",), "codecs.html": ("bp3",), "compliance.html": ("bp3",),
         "method.html": ("bp3",), "clips.html": ("clips", "bp3"), "svc.html": ("svc",),
         "history.html": ("history",), "decoders.html": ("decoders",)}
VIEWPORTS = {"desktop": (1280, 900), "phone": (400, 860)}
# Numbers that the pages' prose uses as names or setup facts, not results:
# resolutions and formats (720p, 4:2:0, 8-bit, 10-bit), product names
# (Ryzen 9 5950X, x264, x265, Cortex-A78AE, RTX 5090, H.264, AV1, ...), the
# 150-frame and 600-frame windows of the window study (5 s / 20 s, a key every
# 10 s) and the 95% bootstrap intervals.
NAMED_CONSTANTS = {"0", "0.04", "0.92", "1", "2", "3", "4", "5", "8", "9", "10", "20", "30", "95", "150", "180",
                   "264", "265", "360", "420", "600", "720", "5950", "5090", "78"}
NUMBER = re.compile(r"(?<![\w.])[−+-]?\d[\d,]*(?:\.\d+)?")
# Product and format names whose digits are not figures.
NAMES = re.compile(r"Ryzen 9 5950X|Cortex-A78AE|RTX 5090|H\.26[45]|x26[45]|AV[12]|VP9|"
                   r"4:2:0|\d+-bit|L\dT\d(?:_KEY)?|\d{3,4}p|ffmpeg\.wasm|dav[12]d|M\d+|rt \d+|"
                   r"p[47]|libvpx v[\d.]+|v\d+\.\d+\.\d+|SHA-256|\b[0-9a-f]{8,64}\b|SIMD128|NEON|AVX(?:2|-512)|"
                   r"\d{4}-\d{2}-\d{2}|[\w-]+\.(?:csv|json|py|md)|svc\d?")


NOT_RECORDED = "version not recorded"
# A nanocodec version named in a page's prose ("nanocodec 0.7.0", "release 0.7.0", "the 0.7.0 PGO
# release build", "nanocodec-0.7.0-x86_64"): each must be a version the banner shows.
PROSE_VERSION = re.compile(r"(?:nanocodec[ -]|release |the )(\d+\.\d+\.\d+)")


def _bp3_banner(bp3: dict) -> list[str]:
    builds = [v["build"].get("nanocodec") or {} for v in bp3["views"]]
    return [*(b.get("version", NOT_RECORDED).removeprefix("nanocodec ") for b in builds),
            *(b["commit"] for b in builds if "commit" in b), *(f"procedure {v['procedure']}" for v in bp3["views"])]


def _history_banner(history: dict) -> list[str]:
    newest = [s[-1] for v in history["views"].values() for s in v["series"].values() if s]
    days = {e["id"] for v in history["views"].values() for s in v["series"].values() for e in s}
    return [*(e.get("version", NOT_RECORDED).removeprefix("nanocodec ") for e in newest),
            *(f"commit {e['commit']}" for e in newest), f"{len(days)} daily builds"]


def _decoders_banner(decoders: dict) -> list[str]:
    words = [v["platform"]["nanocodec"].split() for v in decoders["views"].values()]
    return [*(w[1] for w in words), *(f"commit {w[2][:9]}" for w in words)]


# What each page's version banner must say, from the page's own data: every version (or
# "version not recorded"), every commit, and the procedure or range it covers. Which build goes
# with which machine or dataset is checked on altered data (check_associations).
BANNERS = {
    "index.html": lambda d: _bp3_banner(d["bp3"]), "codecs.html": lambda d: _bp3_banner(d["bp3"]),
    "compliance.html": lambda d: _bp3_banner(d["bp3"]), "method.html": lambda d: _bp3_banner(d["bp3"]),
    "clips.html": lambda d: _bp3_banner(d["bp3"]),
    "svc.html": lambda d: [d["svc"].get("version", NOT_RECORDED).removeprefix("nanocodec "),
                           f"commit {d['svc']['build'][:9]}"],
    "decoders.html": lambda d: _decoders_banner(d["decoders"]),
    "history.html": lambda d: _history_banner(d["history"]),
}


def load(names: tuple[str, ...]) -> dict:
    return {name: json.loads((WEB / "results" / "data" / f"{name}.json").read_text()) for name in names}


def check_banner(page, expected: list[str], problems: list[str], label: str) -> None:
    """The banner is the element right under the title, shows the version large, says
    everything `expected` lists, and no prose on the page names another nanocodec version."""
    banner = page.locator("main > h1 + .version-banner")
    if banner.count() != 1 or not banner.is_visible():
        problems.append(f"{label}: no version banner right under the title")
        return
    text = banner.inner_text()
    for part in expected:
        if part not in text:
            problems.append(f"{label}: version banner {text!r} does not say {part!r}")
    if banner.locator(".build").count() < 1 or banner.locator(".version-number, .not-recorded").count() < 1:
        problems.append(f"{label}: version banner {text!r} has no build or version element")
    if NOT_RECORDED in expected and banner.locator(".not-recorded").count() < 1:
        problems.append(f"{label}: 'version not recorded' is not marked .not-recorded")
    shown = set(banner.locator(".version-number").all_inner_texts())
    prose = page.evaluate("""() => { const main = document.querySelector('main').cloneNode(true);
        main.querySelector('.version-banner').remove(); document.body.append(main);
        const text = main.innerText; main.remove(); return text; }""")
    for version in sorted(set(PROSE_VERSION.findall(prose)) - shown):
        problems.append(f"{label}: the page names nanocodec {version} but the banner shows {sorted(shown) or NOT_RECORDED}")


def rendered_builds(browser, url: str, name: str, data: dict) -> tuple[list[str], object]:
    """Each `.build` of the banner of the page at `url` with data/`name`.json replaced by
    `data`, and the page (its context closed by the caller)."""
    width, height = VIEWPORTS["desktop"]
    page = browser.new_context(viewport={"width": width, "height": height}).new_page()
    page.route(f"**/results/data/{name}.json", lambda route: route.fulfill(
        status=200, content_type="application/json", body=json.dumps(data)))
    page.goto(url)
    page.wait_for_load_state("networkidle")
    return page.locator(".version-banner .build").all_inner_texts(), page


def check_associations(browser, base: str, problems: list[str]) -> None:
    """Altered data: each build is shown with the machines and datasets it was used on, a missing
    version is "version not recorded", and the page's prose follows its own record."""
    def expect(label, builds, wanted):
        if sorted(builds) != sorted(wanted):
            problems.append(f"{label}: banner builds {builds} are not {wanted}")

    bp3 = load(("bp3",))["bp3"]
    machine = {m: d["label"] for m, d in bp3["machines"].items()}
    odd = next(v for v in bp3["views"] if v["machine"] == "c8i" and v["dataset"] != bp3["views"][0]["dataset"])
    odd["build"]["nanocodec"]["version"] = "nanocodec 9.8.7"
    own = bp3["views"][0]["build"]["nanocodec"]
    day = datetime.date.fromisoformat(own["date"][:10]).strftime("%-d %b %Y")
    release = own["version"].removeprefix("nanocodec ")
    tail = f" · commit {own['commit']} · {day}"
    rest = [bp3["datasets"][v["dataset"]]["name"] for v in bp3["views"] if v["machine"] == "c8i" and v is not odd]
    others = list(dict.fromkeys(machine[v["machine"]] for v in bp3["views"] if v["machine"] != "c8i"))
    builds, page = rendered_builds(browser, f"{base}/index.html", "bp3", bp3)
    expect("one x86 dataset at another version", builds, [
        f"{release} ({machine['c8i']}: {', '.join(rest)}; {'; '.join(others)}){tail}",
        f"9.8.7 ({machine['c8i']}: {bp3['datasets'][odd['dataset']]['name']}){tail}"])
    page.context.close()
    for view in bp3["views"]:
        view["build"]["nanocodec"].pop("version", None)
    builds, page = rendered_builds(browser, f"{base}/index.html", "bp3", bp3)
    expect("bp3 without versions", builds, [f"{NOT_RECORDED}{tail}"])
    page.context.close()

    history = load(("history",))["history"]
    for series in history["views"]["c8g"]["series"].values():
        series[-1]["version"] = "nanocodec 9.8.7"
    last = history["views"]["c8i"]["series"][history["primary_key"]][-1]
    builds, page = rendered_builds(browser, f"{base}/history.html", "history", history)
    # the x86 frame's own record: its version where the data has one, its day as the page names it
    x86 = last["version"].removeprefix("nanocodec ") if last.get("version") else NOT_RECORDED
    day = datetime.date.fromisoformat(last["id"]).strftime("%-d %b %Y")
    expect("history, Arm's newest build at another version", builds, [
        f"{x86} ({machine['c8i']}) · commit {last['commit']} · {day}",
        f"9.8.7 ({machine['c8g']}) · commit {last['commit']} · {day}"])
    page.context.close()

    decoders = load(("decoders",))["decoders"]
    decoders["views"]["c8g"]["platform"]["nanocodec"] = "nanocodec 9.8.7 abcdef0123456789"
    dmachine = {m: d["label"] for m, d in decoders["machines"].items()}
    platform = decoders["views"]["c8i"]["platform"]
    _, release, commit = platform["nanocodec"].split()
    day = datetime.date.fromisoformat(platform["date"][:10]).strftime("%-d %b %Y")
    builds, page = rendered_builds(browser, f"{base}/decoders.html?machine=c8g", "decoders", decoders)
    expect("decoders, the Arm binary at another version", builds, [
        f"{release} ({dmachine['c8i']}) · commit {commit[:9]} · {day}", f"9.8.7 ({dmachine['c8g']}) · commit abcdef012 · {day}"])
    if "Ours is the 9.8.7 PGO release build of abcdef012" not in page.inner_text("main"):
        problems.append("decoders: the Arm note does not name the Arm binary's own build")
    page.context.close()

    svc = load(("svc",))["svc"]
    commit = svc["build"][:9]
    for version, banner, prose in ((None, f"{NOT_RECORDED} · commit {commit} · 27 Nov 2026", f"{commit} (version not recorded)"),
                                   ("nanocodec 9.8.7", f"9.8.7 · commit {commit} · 27 Nov 2026", f"nanocodec 9.8.7 ({commit})")):
        if version:
            svc["version"] = version
        builds, page = rendered_builds(browser, f"{base}/svc.html", "svc", svc)
        expect(f"svc with version {version}", builds, [banner])
        text = page.inner_text("main")
        if text.count(prose) < 2:  # the note under the banner and the Build row
            problems.append(f"svc with version {version}: the note and Build row do not both say {prose!r}")
        for named in PROSE_VERSION.findall(text):
            if named != (version or "").removeprefix("nanocodec "):
                problems.append(f"svc with version {version}: the page also names nanocodec {named}")
        page.context.close()

    # one point measured on another build (site --binary-for): credited to that build only
    svc.pop("version")
    ours = [r for r in svc["rows"] if r["ours"]]
    ours[0]["quality_build"] = {"commit": "b" * 40, "version": "nanocodec 9.8.7"}
    builds, page = rendered_builds(browser, f"{base}/svc.html", "svc", svc)
    expect("svc, one point on another build", builds, [
        f"{NOT_RECORDED} ({'; '.join(r['label'] for r in ours[1:])}) · commit {commit} · 27 Nov 2026",
        f"9.8.7 ({ours[0]['label']}) · commit bbbbbbbbb · 27 Nov 2026"])
    if f"nanocodec 9.8.7 (bbbbbbbbb) for {ours[0]['label']}" not in page.inner_text("main"):
        problems.append("svc, one point on another build: the note does not credit that point's build")
    page.context.close()

    # speeds come from a timing summary with its own (one per machine) build: never credited to
    # the quality builds; "timing build not recorded" where the summary names none
    machines = {m: d["label"] for m, d in svc["machines"].items()}
    for recorded, wanted in ((None, ["timing build not recorded"]),
                             ("d" * 40, [f"{machines['c8i']} timing build commit ddddddddd",
                                         f"{machines['c8g']} timing build not recorded"])):
        if recorded:
            svc["timing"]["c8i"]["build"] = recorded
        _, page = rendered_builds(browser, f"{base}/svc.html", "svc", svc)
        banner, text = page.inner_text(".version-banner"), page.inner_text("main")
        for part in wanted:
            if part not in banner or text.count(part) < 3:  # the banner, the note, the Build row
                problems.append(f"svc, timing build {recorded}: {part!r} not in the banner, note and Build row")
        if "quality" not in banner.lower():
            problems.append(f"svc: the banner {banner!r} does not say its builds are the quality builds")
        page.context.close()


def allowed_values(names: tuple[str, ...]) -> set[str]:
    """Every number in these data files at the roundings the pages use, without sign."""
    values: set[str] = set(NAMED_CONSTANTS)

    def add(x):
        if isinstance(x, bool):
            return
        if isinstance(x, (int, float)):
            for digits in (0, 1, 2, 3):
                values.add(f"{abs(x):.{digits}f}")
                # JavaScript's toFixed rounds an exact half up (1.25 -> 1.3), Python to even
                values.add(str(Decimal(repr(abs(x))).quantize(Decimal(1).scaleb(-digits),
                                                              ROUND_HALF_UP)))
            if x:
                values.add(f"{abs(x):g}")
        elif isinstance(x, str):
            for token in NUMBER.findall(x):
                values.add(token.lstrip("−+-").replace(",", ""))
        elif isinstance(x, dict):
            for k, v in x.items():
                add(k)
                add(v)
        elif isinstance(x, list):
            for v in x:
                add(v)

    data = load(names)
    add(list(data.values()))
    if "decoders" in data:
        for row in data["decoders"]["pc"]["webcodecs"]["rows"]:
            timing = row["decoders"].get("ours-chrome")
            if timing:
                add(1000 / timing["ms"])
    return values


def figures(text: str) -> list[str]:
    return [t.lstrip("−+-").replace(",", "") for t in NUMBER.findall(NAMES.sub(" ", text))]


def check_page(page, url: str, data_files: tuple[str, ...], problems: list[str], label: str) -> None:
    page.goto(url)
    page.wait_for_load_state("networkidle")
    allowed = allowed_values(data_files)
    check_banner(page, BANNERS[url.rsplit("/", 1)[1]](load(data_files)), problems, label)

    def scan(state: str) -> None:
        # Chart axes carry tick values, not results, and a <span class="version"> names a tool
        # version (libvmaf 3.2.1), not a figure: everything else is checked.
        text = page.evaluate("""() => {
            const main = document.querySelector('main').cloneNode(true);
            main.querySelectorAll('svg, .version').forEach((s) => s.remove());
            document.body.append(main);
            const text = main.innerText;
            main.remove();
            return text;
        }""")
        if "Could not load the results data" in text:
            problems.append(f"{label}: data did not load ({state})")
        for token in figures(text):
            if token not in allowed:
                problems.append(f"{label} [{state}]: figure {token!r} is not in the data")

    scan("default")
    if page.locator("footer .page-views-note").count() != 1:
        problems.append(f"{label}: no page-view notice in the footer (page-views.js)")

    def options() -> list[list[str]]:
        return [group.locator("button").all_text_contents() for group in page.locator(".segmented").all()]

    def fold_heights() -> list[float]:
        return page.locator(".fold").evaluate_all("(nodes) => nodes.map((n) => n.getBoundingClientRect().height)")

    # Every option of every control, the timing machine picker included; a click may
    # rebuild the controls, so each button is found again by its position.
    listed = options()
    closed = fold_heights()
    reports = load(("bp3",))["bp3"] if "bp3" in data_files else {}
    views = {(v["dataset"], v["machine"]): v for v in reports.get("views", [])}
    for g, group in enumerate(listed):
        for b in range(len(group)):
            button = page.locator(".segmented").nth(g).locator("button").nth(b)
            if not button.count() or button.is_disabled():
                continue
            button.click()
            page.wait_for_load_state("networkidle")
            scan(f"control {g} option {b}")
            # A selection never adds, removes or moves another control's options (owner,
            # 2026-12-12): every machine and dataset stays listed, in place.
            if options() != listed:
                problems.append(f"{label} [control {g} option {b}]: the controls' options changed "
                                f"from {listed} to {options()}")
            # ... and where one is picked that the other lacks, the other moves to one it has.
            pressed = page.evaluate("""() => Object.fromEntries([...document.querySelectorAll('.segmented')].map(
                (g) => [g.getAttribute('aria-label'), g.querySelector('button[aria-pressed="true"]')?.dataset.value]))""")
            pair = (pressed.get("Dataset"), pressed.get("Timing machine"))
            if views and all(pair) and pair not in views:
                problems.append(f"{label} [control {g} option {b}]: no report for the selected {pair}")
            if url.endswith("/index.html") and pair in views:
                view = views[pair]
                note = page.inner_text(".headline .note")
                metric = page.inner_text('[aria-label="Metric"] [aria-pressed="true"]')
                for part in [reports["datasets"][pair[0]]["name"], f"BD-{metric}",
                             f"{view['distinct_clips']} clips, {view['common_clips']} measurement windows"]:
                    if part not in note:
                        problems.append(f"{label}: headline missing {part!r} after choosing {pressed}")
            # The long texts (the procedure banner, the view's statement) are closed boxes of one
            # size whatever they say (common.js fold), so nothing below them moves.
            if fold_heights() != closed:
                problems.append(f"{label} [control {g} option {b}]: a closed text box changed size "
                                f"from {closed} to {fold_heights()}")
    # Each box opens to all of its text, and stays open when a selection fills it again.
    for f in range(len(closed)):
        box = page.locator(".fold").nth(f)
        box.locator(".fold-toggle").click()
        clipped = box.locator(".fold-body").evaluate("(n) => n.scrollHeight - n.clientHeight")
        if box.locator(".fold-toggle").get_attribute("aria-expanded") != "true" or clipped > 1:
            problems.append(f"{label}: text box {f} did not open (clipped by {clipped}px)")
    if closed:
        scan("text boxes open")
        machines = page.locator(".machine-control button:not([disabled])")
        machines.nth(machines.count() - 1).click()
        page.wait_for_load_state("networkidle")
        if page.locator(".fold.open").count() != len(closed):
            problems.append(f"{label}: an opened text box closed when the machine changed")
    if page.query_selector("main .hit"):
        # by keyboard: two points may sit close enough that one's target covers the other
        page.focus("main .hit")
        page.keyboard.press("Enter")
        scan("point selected")
    if page.query_selector("details.table-view"):
        page.click("details.table-view > summary")
        scan("table view")
    overflow = page.evaluate("document.documentElement.scrollWidth - document.documentElement.clientWidth")
    if overflow > 1:
        problems.append(f"{label}: page scrolls sideways by {overflow}px")


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args) -> None:
        pass


def main() -> int:
    handler = functools.partial(QuietHandler, directory=str(WEB))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}/results"
    problems: list[str] = []
    with sync_playwright() as p:
        browser = p.chromium.launch()
        for name, (width, height) in VIEWPORTS.items():
            context = browser.new_context(viewport={"width": width, "height": height})
            page = context.new_page()
            page.on("console", lambda m, n=name: problems.append(f"{n}: console {m.text}")
                    if m.type == "error" else None)
            page.on("pageerror", lambda e, n=name: problems.append(f"{n}: {e}"))
            for page_name, data_files in PAGES.items():
                check_page(page, f"{base}/{page_name}", data_files, problems, f"{name} {page_name}")
            context.close()
        check_associations(browser, base, problems)
        browser.close()
    server.shutdown()
    for problem in dict.fromkeys(problems):
        print(problem)
    print(f"results pages: {len(PAGES)} pages, {len(VIEWPORTS)} widths, "
          f"{'FAIL' if problems else 'ok'}")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
