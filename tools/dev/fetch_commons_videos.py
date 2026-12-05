#!/usr/bin/env python3
"""Fetch more Wikimedia Commons videos of the benchmark's own categories, for the representative
dev set (docs/PROCEDURES.md "Representative dev set"). The same rules as the collection the
benchmark was drawn from (/mldata/downloaded_datasets/other/wikimedia_commons_videos/LICENCE.txt):
original uploads only, at least MIN_HEIGHT lines, MIN_SECONDS to MAX_SECONDS, at most MAX_BYTES,
licence CC0, public domain or CC BY (no share-alike), nothing imported from video-sharing sites;
every file already in that collection (by SHA-1, sealed or not) is skipped, so no benchmark clip
is fetched again. Clips and frames are never published.

    python3 tools/dev/fetch_commons_videos.py OUT_DIR [--per-category 30] [--dry-run]

Writes OUT_DIR/<category>/<file> and appends OUT_DIR/selected.csv (the collection's columns).
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import threading
import time
from concurrent.futures import ThreadPoolExecutor
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

API = "https://commons.wikimedia.org/w/api.php"
#: A generic client name (no user or project detail).
USER_AGENT = "video-dataset-fetcher/1.0 (research dataset builder)"
EXISTING = Path("/mldata/downloaded_datasets/other/wikimedia_commons_videos/selected.csv")
MIN_HEIGHT, MIN_SECONDS, MAX_SECONDS, MAX_BYTES = 1080, 10.0, 180.0, 300 * 2 ** 20
LICENCES = ("CC0", "Public domain", "PD", "CC BY 2.0", "CC BY 2.5", "CC BY 3.0", "CC BY 4.0")
#: Category -> Commons full-text searches (file namespace, video files), the benchmark's
#: categories first.
SEARCHES = {
    "aerial_drone": ("drone aerial video", "aerial footage drone flight", "drone video landscape",
                     "drone video city", "aerial view video", "drone footage river",
                     "drone footage coast", "drone footage village", "drone footage bridge",
                     "drone footage forest", "drone footage castle", "drone flyover"),
    "night_lowlight": ("night city video", "night street video", "fireworks video",
                       "night traffic video", "night video lights", "evening street video",
                       "night market video", "illumination night video", "candle video"),
    "music_dance": ("concert video", "orchestra performance video", "dance performance video",
                    "live music stage video", "choir performance video", "folk dance video",
                    "band playing video", "street musician video", "ballet video"),
    "city_traffic": ("city traffic video", "street traffic video", "pedestrians street video",
                     "tram street video", "railway station people video", "escalator video",
                     "market street video", "crossing street video"),
    "festivals": ("festival parade video", "carnival parade video", "procession video",
                  "festival crowd video", "celebration street video"),
    "water": ("waterfall video", "river water video", "sea waves video", "fountain video",
              "lake water video", "rapids video"),
    "landscape_mountain": ("mountain landscape video", "landscape panorama video",
                           "valley video", "hills landscape video"),
    "weather": ("snow falling video", "rain video", "storm clouds video", "fog video",
                "wind trees video"),
    "sport": ("football match video", "sport competition video", "skiing video",
              "cycling race video", "basketball video"),
    "people_talking": ("interview video", "speech video", "lecture video", "talking video"),
}


#: Requests are serial; a 429 or 503 waits its Retry-After (Wikimedia's rate limits), up to
#: RETRIES times.
RETRIES = 8
#: Parallel file downloads (upload.wikimedia.org); API searches stay serial.
DOWNLOADS = 3


def opened(url: str, timeout: int):
    """urlopen with Wikimedia's Retry-After honoured on 429 / 503."""
    for attempt in range(RETRIES):
        try:
            return urllib.request.urlopen(urllib.request.Request(
                url, headers={"User-Agent": USER_AGENT}), timeout=timeout)
        except urllib.error.HTTPError as e:
            if e.code not in (429, 503) or attempt == RETRIES - 1:
                raise
            time.sleep(float(e.headers.get("retry-after") or 30) + 1)
    raise RuntimeError("unreachable")


def api(params: dict) -> dict:
    q = urllib.parse.urlencode({**params, "format": "json"})
    with opened(f"{API}?{q}", 60) as r:
        return json.loads(r.read())


def candidates(term: str, limit: int = 200) -> list[dict]:
    d = api({"action": "query", "generator": "search", "gsrsearch": f"filetype:video {term}",
             "gsrnamespace": 6, "gsrlimit": limit, "prop": "imageinfo",
             "iiprop": "url|size|sha1|mime|extmetadata|metadata"})
    out = []
    for page in (d.get("query", {}).get("pages") or {}).values():
        ii = (page.get("imageinfo") or [{}])[0]
        meta = ii.get("extmetadata", {})
        lic = meta.get("LicenseShortName", {}).get("value", "")
        seconds = next((float(m["value"]) for m in ii.get("metadata") or []
                        if m.get("name") in ("length", "playtime_seconds")
                        and str(m.get("value", "")).replace(".", "", 1).isdigit()), 0.0)
        credit = meta.get("Credit", {}).get("value", "")
        out.append({"title": page["title"], "licence": lic,
                    "author": meta.get("Artist", {}).get("value", "")[:200],
                    "credit": credit[:200], "page": ii.get("descriptionurl", ""),
                    "url": ii.get("url", ""), "bytes": ii.get("size", 0),
                    "sha1": ii.get("sha1", ""), "width": ii.get("width", 0),
                    "height": ii.get("height", 0), "seconds": seconds,
                    "imported": any(s in credit.lower() for s in ("youtube", "vimeo", "flickr"
                                                                   " video"))})
    return out


def acceptable(c: dict) -> bool:
    lic_ok = any(c["licence"].startswith(x) for x in LICENCES) and "SA" not in c["licence"]
    return (lic_ok and not c["imported"] and min(c["width"], c["height"]) >= MIN_HEIGHT and
            MIN_SECONDS <= c["seconds"] <= MAX_SECONDS and 0 < c["bytes"] <= MAX_BYTES)


def fetch(c: dict, dest: Path) -> None:
    tmp = dest.with_suffix(dest.suffix + ".part")
    h = hashlib.sha1()
    with opened(c["url"], 600) as r, tmp.open("wb") as f:
        while chunk := r.read(1 << 20):
            h.update(chunk)
            f.write(chunk)
    if h.hexdigest() != c["sha1"]:
        tmp.unlink()
        raise RuntimeError(f"SHA-1 mismatch for {c['title']}")
    tmp.rename(dest)


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("out", type=Path)
    p.add_argument("--per-category", type=int, default=30)
    p.add_argument("--dry-run", action="store_true")
    p.add_argument("--max-gb", type=float, default=60.0,
                   help="stop when OUT_DIR holds this much (the /mldata disk is shared)")
    a = p.parse_args()
    known = {r["sha1"] for r in csv.DictReader(EXISTING.open())}
    index = a.out / "selected.csv"
    if index.exists():
        known |= {r["sha1"] for r in csv.DictReader(index.open())}
    fields = ["title", "cat", "licence", "author", "credit", "page", "url", "bytes", "sha1",
              "width", "height", "seconds"]
    a.out.mkdir(parents=True, exist_ok=True)
    new_index = not index.exists()
    lock = threading.Lock()
    with index.open("a", newline="") as fh, ThreadPoolExecutor(DOWNLOADS) as pool:
        w = csv.DictWriter(fh, fields, extrasaction="ignore")
        if new_index:
            w.writeheader()

        def one(c: dict, cat: str) -> None:
            name = c["title"].removeprefix("File:").replace("/", "_").replace(" ", "_")
            dest = a.out / cat / name
            dest.parent.mkdir(exist_ok=True)
            try:
                fetch(c, dest)
            except (OSError, RuntimeError) as e:
                print(f"  FAILED {name}: {e}", flush=True)
                return
            with lock:
                w.writerow({**c, "cat": cat})
                fh.flush()
            print(f"{cat}: {name} ({c['bytes'] >> 20} MB, {c['licence']})", flush=True)

        budget = a.max_gb * 2 ** 30 - sum(f.stat().st_size for f in a.out.rglob("*")
                                         if f.is_file())
        for cat, terms in SEARCHES.items():
            chosen = []
            for term in terms:
                for c in candidates(term):
                    if len(chosen) >= a.per_category or c["sha1"] in known or \
                            not acceptable(c) or c["bytes"] > budget:
                        continue
                    known.add(c["sha1"])
                    budget -= c["bytes"]
                    chosen.append(c)
            print(f"{cat}: {len(chosen)} new to fetch", flush=True)
            if not a.dry_run:
                list(pool.map(lambda c, cat=cat: one(c, cat), chosen))


if __name__ == "__main__":
    main()
