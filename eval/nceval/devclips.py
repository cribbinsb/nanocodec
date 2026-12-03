"""The dev tools' clips: the day's stratified draw of the graded dev pool, the fast loop's
fixed-plus-random sample, and the whole graded dev pool. The one place a dev tool gets clips.

Why (owner, 2026-12-03): "you MUST STOP the structural failure of doing your local work on a
narrow unrepresentative sample". A day of fast loops on a fixed 12-clip set that leaned to still
content, and an offline replay on 5 clips, both flattered a change the adoption screen's first
stage rejected in 4 minutes. So no dev tool has a small hand-picked default any more:

  - `draw(pool, seed, ...)`: the adoption screen's draw (tools/bench/devscreen.py,
    `nceval.quick` stages 1 and 2): one clip per source family, classes in the pool's clip mix
    (each stage too), every ladder rung within the 50 % source cap, never sealed or held out,
    rotating with `seed` (the UTC date by default, `default_seed`).
  - `day_sample(n, ...)`: today's stratified sample of n clips (a one-stage `draw`).
  - `loop_sample(n, ...)`: the fast loop's clips (owner's design, 2026-12-03: "a set of
    deliberately diverse and difficult examples that are fixed (say half) + a random but
    diverse other half"): the first n // 2 usable clips of the checked-in hard list
    (FIXED_LIST, each with why it is there) and a `day_sample` of the rest from the other
    families, each entry tagged with its half (FIXED, RANDOM) so a result can be read per half.
  - `graded_dev_pool()`: every usable clip of the graded dev pool (nceval.pool: TEST, adv12,
    the independent and held-out sets and their source families never enter it), for offline
    per-block models, which are cheap enough to run on all of it.
  - Hand-picked clips are for diagnosis only: `named(...)` gives their entries and
    DIAGNOSTIC_BANNER is what a tool prints for them; their results carry `evidence: false`.
"""

from __future__ import annotations

import datetime
import json
import random
from pathlib import Path

from . import adoption, rate_ladder

REPO = Path(__file__).resolve().parents[2]
CLIPSET_DIR = REPO / "eval" / "clipset"
#: The fast loop's fixed half: an ordered list, hardest and most diverse first, one reason each.
FIXED_LIST = REPO / "eval" / "configs" / "fast-loop-fixed.json"
#: The benchmark's windows (tools/bench/plan.py SHORT_FRAMES, LONG_FRAMES): a clip of LONG
#: frames or more is coded at the long window.
SHORT, LONG = 150, 600
#: The fast loop's default size: the adoption screen's first stage (nceval.adoption.STAGES[0]).
LOOP_CLIPS = 16
#: The two halves of a loop sample.
FIXED, RANDOM = "fixed", "random"
DIAGNOSTIC_BANNER = "DIAGNOSTIC: hand-picked clips, not evidence"
#: Pool clips no sample takes, with the reason.
SHORT_DECODES = {"pool_barscene": "decodes to 144 frames, not the 150 the pool lists",
                 "pool_barscene_pristine": "decodes to 144 frames, not the 150 the pool lists",
                 "external_antare_box_bwc_720p": "decodes to 100 frames, not the 150 the pool "
                                                 "lists",
                 "texture_aerial3200_720p": "decodes to 130 frames, not the 150 the pool lists",
                 "texture_stockholm_360p": "decodes to 130 frames, not the 150 the pool lists",
                 "texture_tunnelflag_720p": "decodes to 130 frames, not the 150 the pool lists"}


def default_seed() -> str:
    """The day's draw (UTC): every screen of a day codes the same clips; tomorrow's differ."""
    return datetime.datetime.now(datetime.timezone.utc).date().isoformat()


def load_graded_pool() -> list:
    """The graded dev pool's clips (nceval.pool.load_pool: sealed sets and families out)."""
    from . import pool
    from .config import load_paths
    return pool.load_pool(load_paths())


def whole_ladder(clip) -> bool:
    """Whether every rung of the ladder is within the clip's 50 % source cap (a clip with
    fewer rungs gives a short curve, and its BD-J a thin overlap)."""
    return all(rate_ladder.allowed(rate_ladder.scaled_kbps(rung, clip.width, clip.height,
                                                           clip.fps), clip.source_kbps)
               for rung in rate_ladder.LADDER_720P30_KBPS)


def usable(clip, min_frames: int = SHORT) -> bool:
    """Whether a sample may take the clip: the whole ladder, the frames, a reliable decode."""
    return whole_ladder(clip) and clip.frames >= min_frames and clip.name not in SHORT_DECODES


def clip_entry(clip, frames: int) -> dict:
    """A pool clip as a screen's clip entry, coded at `frames`."""
    return {"name": clip.name, "width": clip.width, "height": clip.height, "fps": clip.fps,
            "source_kbps": round(clip.source_kbps, 1), "content_class": clip.content_class,
            "frames_available": frames, "family": clip.family, "grade": clip.grade}


def coded_frames(clip, made: dict[str, int]) -> int:
    """The window a clip is coded at: the long one when it is long enough, unless its raw clip
    was made shorter before (`made`: {name: frames} of the raw clips made)."""
    return made.get(clip.name, LONG if clip.frames >= LONG else SHORT)


def class_quotas(available: dict[str, int], weights: dict[str, int], total: int) -> dict[str, int]:
    """Clips per class: `total` shared in proportion to `weights` by largest remainder; a
    class that would pass what it has `available` keeps all it has and the rest is shared
    again among the others."""
    if total > sum(available.values()):
        raise SystemExit(f"the dev pool has {sum(available.values())} usable families, "
                         f"not {total}")
    capped: dict[str, int] = {}
    while True:
        open_classes = [c for c in available if c not in capped]
        left = total - sum(capped.values())
        weight = sum(weights[c] for c in open_classes) or 1
        exact = {c: left * weights[c] / weight for c in open_classes}
        quotas = {c: int(exact[c]) for c in open_classes}
        by_remainder = sorted(open_classes, key=lambda c: (int(exact[c]) - exact[c], c))
        for c in by_remainder[:left - sum(quotas.values())]:
            quotas[c] += 1
        over = {c for c in open_classes if quotas[c] > available[c]}
        if not over:
            return {**capped, **quotas}
        capped.update({c: available[c] for c in over})


def draw(pool: list, seed: str, exclude_families: set[str] = frozenset(),
         stages: tuple[int, ...] = adoption.STAGES, made: dict[str, int] | None = None,
         min_frames: int = SHORT, exact: bool = False) -> list[list[dict]]:
    """The adoption screen's clips, one list per stage: one clip per source family (none of
    `exclude_families`), drawn by `seed`, classes in the pool's clip mix (each stage too), every
    ladder rung within the 50 % cap, never sealed or held out; each coded at `coded_frames`.
    `exact` (the samples): clips short of `min_frames` are left out before the quotas, so
    every stage holds exactly its size, or the draw is refused."""
    rng = random.Random(f"nanocodec-adoption-draw:{seed}")
    made = made or {}
    # the adoption draw leaves a clip short of the short window out after the draw (below), so
    # its sequence stays the one it has always been (one clip fewer); a sample filters first
    # (2026-12-03 review: loop_sample(16, "2026-12-04") gave 15 clips)
    filter_first = exact or min_frames > SHORT
    candidates = [c for c in sorted(pool, key=lambda c: c.name) if whole_ladder(c)
                  and c.name not in SHORT_DECODES
                  and (not filter_first or c.frames >= max(min_frames, SHORT))]
    weights: dict[str, int] = {}
    families: dict[str, dict[str, list]] = {}
    for clip in candidates:
        weights[clip.content_class] = weights.get(clip.content_class, 0) + 1
        if clip.family not in exclude_families:
            families.setdefault(clip.content_class, {}).setdefault(clip.family, []).append(clip)
    available = {c: len(f) for c, f in families.items()}
    quotas = class_quotas(available, weights, sum(stages))
    picked: dict[str, list] = {}
    for content_class, by_family in sorted(families.items()):
        names = sorted(by_family)
        rng.shuffle(names)
        # a family's longest clip (the long window, where keys and rate control show)
        picked[content_class] = [max(by_family[f], key=lambda c: (c.frames, rng.random()))
                                 for f in names[:quotas[content_class]]]
    out, taken = [], {c: 0 for c in picked}
    for size in stages:
        stage_quotas = class_quotas({c: len(v) - taken[c] for c, v in picked.items()},
                                    {c: len(v) for c, v in picked.items()}, size)
        stage = []
        for content_class, n in stage_quotas.items():
            for clip in picked[content_class][taken[content_class]:taken[content_class] + n]:
                # 2026-11-29: pool_tango_pristine lists 147 frames; the boxes refuse a clip
                # short of the window (box.py V9)
                if clip.frames >= SHORT:
                    stage.append(clip_entry(clip, coded_frames(clip, made)))
            taken[content_class] += n
        if exact and len(stage) != size:
            raise SystemExit(f"the draw {seed!r} gave {len(stage)} clips, not {size}")
        check_unsealed(stage)
        out.append(stage)
    return out


def day_sample(n: int, seed: str | None = None, pool: list | None = None,
               exclude_families: set[str] = frozenset(), made: dict[str, int] | None = None,
               min_frames: int = SHORT) -> list[dict]:
    """Today's (or `seed`'s) stratified sample of `n` clips of the graded dev pool."""
    if n <= 0:
        return []
    return draw(load_graded_pool() if pool is None else pool, seed or default_seed(),
                exclude_families, (n,), made, min_frames, exact=True)[0]


def fixed_list() -> list[dict]:
    """The fixed half's list: [{"name", "why"}], in order."""
    return json.loads(FIXED_LIST.read_text())["clips"]


def fixed_half(n: int, pool: list, made: dict[str, int] | None = None,
               min_frames: int = SHORT) -> list[dict]:
    """The first `n` usable clips (with `min_frames`) of the fixed hard list, as clip entries
    tagged FIXED: the fast loop's fixed half and the adoption screen's hard check."""
    by_name = {c.name: c for c in pool}
    missing = [e["name"] for e in fixed_list() if e["name"] not in by_name]
    if missing:
        raise SystemExit(f"{FIXED_LIST}: not in the graded dev pool: {missing}")
    fixed = [by_name[e["name"]] for e in fixed_list()
             if usable(by_name[e["name"]], min_frames)][:n]
    entries = [{**clip_entry(c, coded_frames(c, made or {})), "half": FIXED} for c in fixed]
    check_unsealed(entries)
    return entries


def loop_sample(n: int = LOOP_CLIPS, seed: str | None = None, pool: list | None = None,
                made: dict[str, int] | None = None, min_frames: int = SHORT) -> list[dict]:
    """The fast loop's clips: `fixed_half(n // 2)` and a `day_sample` of the rest from the
    other families, each tagged with its half."""
    pool = load_graded_pool() if pool is None else pool
    fixed = fixed_half(n // 2, pool, made, min_frames)
    rest = day_sample(n - len(fixed), seed, pool, {c["family"] for c in fixed}, made,
                      min_frames)
    return fixed + [{**e, "half": RANDOM} for e in rest]


def graded_dev_pool(made: dict[str, int] | None = None) -> list[dict]:
    """Every usable clip of the graded dev pool, as clip entries (offline per-block models)."""
    entries = [clip_entry(c, coded_frames(c, made or {})) for c in load_graded_pool()
               if usable(c)]
    check_unsealed(entries)
    return entries


def named(names: list[str], made: dict[str, int] | None = None) -> list[dict]:
    """Hand-picked pool clips' entries, for diagnosis only (print DIAGNOSTIC_BANNER)."""
    by_name = {c.name: c for c in load_graded_pool()}
    unknown = [n for n in names if n not in by_name]
    if unknown:
        raise SystemExit(f"not in the graded dev pool: {', '.join(unknown)}")
    entries = [clip_entry(by_name[n], coded_frames(by_name[n], made or {})) for n in names]
    check_unsealed(entries)
    return entries


def class_mix(entries: list[dict]) -> str:
    """`crowd 3, static 3, ...` (most first), for a tool's header."""
    counts: dict[str, int] = {}
    for e in entries:
        counts[e["content_class"]] = counts.get(e["content_class"], 0) + 1
    return ", ".join(f"{c} {k}" for c, k in sorted(counts.items(), key=lambda x: (-x[1], x[0])))


def describe_sample(entries: list[dict]) -> list[str]:
    """A loop sample's header lines: each half's clips and the class mix."""
    lines = [f"clips: {len(entries)}; class mix: {class_mix(entries)}"]
    for half in (FIXED, RANDOM):
        mine = [e for e in entries if e.get("half") == half]
        if mine:
            lines.append(f"  {half} half ({len(mine)}; {class_mix(mine)}):")
            lines += [f"    {e['name']} ({e['content_class']}, {e['width']}x{e['height']}, "
                      f"{e['frames_available']} frames)" for e in mine]
    return lines


def check_unsealed(clips: list[dict]) -> None:
    """Refuse a clip that is, or shares a source with, a sealed or held-out clip."""
    sealed: set[str] = set()
    for path in [CLIPSET_DIR / "fast-subset.json", CLIPSET_DIR / "history-set.json",
                 *CLIPSET_DIR.glob("heldout*.json")]:
        sealed |= strings(json.loads(path.read_text()))
    bad = [c["name"] for c in clips
           if {c["name"], c.get("source", c["name"]), c["family"]} & sealed]
    if bad:
        raise SystemExit(f"refused: dev clips that are sealed or held out: {bad}")


def strings(value) -> set[str]:
    if isinstance(value, str):
        return {value}
    if isinstance(value, dict):
        return set().union(*map(strings, value.values())) if value else set()
    if isinstance(value, list):
        return set().union(*map(strings, value)) if value else set()
    return set()
