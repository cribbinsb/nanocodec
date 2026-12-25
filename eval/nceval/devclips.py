"""The dev tools' clips: the day's stratified draw of the active dev set, the fast loop's
fixed-plus-random sample, and the whole active dev set. The one place a dev tool gets clips.

Why (owner, 2026-12-03): "you MUST STOP the structural failure of doing your local work on a
narrow unrepresentative sample". A day of fast loops on a fixed 12-clip set that leaned to still
content, and an offline replay on 5 clips, both flattered a change the adoption screen's first
stage rejected in 4 minutes. So no dev tool has a small hand-picked default any more. And
(owner, 2026-12-10: "switch the dev clips to the right ones"): the graded pool these drew from
shared no source collection with 96 of the benchmark's 97 clips, and its fast loop read about
2 points more optimistic than the held-out check in 10 of 10 cells. Every clip here is now a
representative dev set's (nceval.devsets: dev-A, twins of the benchmark's own sources, unused
VC-1K and AOM-CTC; dev-B its disjoint confirmation), with no way back to the pool:

  - `draw(pool, seed, ...)`: the adoption screen's draw (tools/bench/devscreen.py,
    `nceval.quick` stages 1 and 2): one clip per source family, groups in the BENCHMARK's clip
    mix (devsets.BENCHMARK_GROUPS; each stage too), at least bdj.MIN_POINTS ladder rungs within
    the 50 % source cap (the benchmark's rule), only dev-set clips (`check_unsealed`), rotating
    with `seed` (the UTC date by default, `default_seed`).
  - `day_sample(n, ...)`: today's stratified sample of n clips (a one-stage `draw`).
  - `loop_sample(n, ...)`: the fast loop's clips (owner's design, 2026-12-03: "a set of
    deliberately diverse and difficult examples that are fixed (say half) + a random but
    diverse other half"): the first n // 2 usable clips of the checked-in hard list
    (FIXED_LIST, each with why it is there) and a `day_sample` of the rest from the other
    families, whose quotas make up the benchmark mix the fixed half leaves short, each entry
    tagged with its half (FIXED, RANDOM) so a result can be read per half.
  - `dev_set_entries()`: every usable clip of the active dev set, for offline per-block models,
    fits and labels, which are cheap enough to run on all of it.
  - Hand-picked clips are for diagnosis only: `named(...)` gives their entries (dev-set clips
    only) and DIAGNOSTIC_BANNER is what a tool prints for them; their results carry
    `evidence: false`.

    python3 -m nceval.devclips [--n 24] [--seed DAY] [--set a|b]   # a day's draw of a dev set
"""

from __future__ import annotations

import argparse
import datetime
import json
import random
from pathlib import Path

from . import adoption, bdj, devsets, rate_ladder

REPO = Path(__file__).resolve().parents[2]
#: The fast loop's fixed half: an ordered list, hardest and most diverse first, one reason each.
FIXED_LIST = REPO / "eval" / "configs" / "fast-loop-fixed.json"
#: The benchmark's windows (tools/bench/plan.py SHORT_FRAMES, LONG_FRAMES): a clip of LONG
#: frames or more is coded at the long window.
SHORT, LONG = 150, 600
#: The shortest clip a sample takes, coded whole (plan.clip_frames): the benchmark codes its
#: AOM-CTC clips whole at 130 frames, and the dev sets' shortest clips (vcd2 calls standing in
#: for VC-1K strata, 16-17 fps) hold 91-105 frames, the seconds of a 150-frame clip at 30 fps.
MIN_FRAMES = 90
#: The fast loop's default size: the adoption screen's first stage (nceval.adoption.STAGES[0]).
LOOP_CLIPS = 16
#: The two halves of a loop sample.
FIXED, RANDOM = "fixed", "random"
DIAGNOSTIC_BANNER = "DIAGNOSTIC: hand-picked clips, not evidence"


def default_seed() -> str:
    """The day's draw (UTC): every screen of a day codes the same clips; tomorrow's differ."""
    return datetime.datetime.now(datetime.timezone.utc).date().isoformat()


def load_dev_set(which: str | None = None) -> list:
    """A representative dev set's clips (nceval.devsets.clips: the active set, dev-A, unless
    `which` names the confirmation set): the only clips a dev tool draws."""
    return devsets.clips(which or devsets.ACTIVE)


def enough_rungs(clip) -> bool:
    """Whether at least bdj.MIN_POINTS ladder rungs are within the clip's 50 % source cap: the
    benchmark's rule (it keeps a clip with 2 or 3 points, as 12 of its 97 "ours" clips are)."""
    return sum(rate_ladder.allowed(rate_ladder.scaled_kbps(rung, clip.width, clip.height,
                                                           clip.fps), clip.source_kbps)
               for rung in rate_ladder.LADDER_720P30_KBPS) >= bdj.MIN_POINTS


def usable(clip, min_frames: int = MIN_FRAMES) -> bool:
    """Whether a sample may take the clip: enough rungs and the frames."""
    return enough_rungs(clip) and clip.frames >= min_frames


def clip_entry(clip, frames: int) -> dict:
    """A dev clip as a screen's clip entry, coded at `frames`."""
    return {"name": clip.name, "width": clip.width, "height": clip.height, "fps": clip.fps,
            "source_kbps": round(clip.source_kbps, 1), "content_class": clip.content_class,
            "frames_available": frames, "family": clip.family, "grade": clip.grade,
            "dataset": clip.dataset}


def coded_frames(clip, made: dict[str, int]) -> int:
    """The window a clip is coded at: the long one when it is long enough, else the short one
    or the whole clip when it is shorter (MIN_FRAMES), unless its raw clip was made shorter
    before (`made`: {name: frames} of the raw clips made)."""
    return made.get(clip.name, LONG if clip.frames >= LONG else min(clip.frames, SHORT))


def group_of(clip) -> str:
    """The clip's benchmark-mix group (devsets.group)."""
    return devsets.group(clip.dataset, clip.content_class)


def class_quotas(available: dict[str, int], weights: dict[str, int], total: int) -> dict[str, int]:
    """Clips per class: `total` shared in proportion to `weights` by largest remainder; a
    class that would pass what it has `available` keeps all it has and the rest is shared
    again among the others."""
    if total > sum(available.values()):
        raise SystemExit(f"the dev set has {sum(available.values())} usable families, "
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
         min_frames: int = MIN_FRAMES, exact: bool = False,
         short_by: dict[str, float] | None = None) -> list[list[dict]]:
    """The adoption screen's clips, one list per stage: one clip per source family (none of
    `exclude_families`), drawn by `seed`, groups in the benchmark's clip mix
    (devsets.BENCHMARK_GROUPS; each stage too; `short_by` gives the weights instead, a loop's
    random half), enough ladder rungs within the 50 % cap, only dev-set clips; each coded at
    `coded_frames`. `exact` (the samples): every stage holds exactly its size, or the draw is
    refused."""
    rng = random.Random(f"nanocodec-adoption-draw:{seed}")
    made = made or {}
    candidates = [c for c in sorted(pool, key=lambda c: c.name) if usable(c, min_frames)]
    families: dict[str, dict[str, list]] = {}
    for clip in candidates:
        if clip.family not in exclude_families:
            families.setdefault(group_of(clip), {}).setdefault(clip.family, []).append(clip)
    available = {g: len(f) for g, f in families.items()}
    weights = short_by if short_by is not None else devsets.BENCHMARK_GROUPS
    quotas = class_quotas(available, {g: weights.get(g, 0) for g in available}, sum(stages))
    picked: dict[str, list] = {}
    for group, by_family in sorted(families.items()):
        names = sorted(by_family)
        rng.shuffle(names)
        # a family's longest clip (the long window, where keys and rate control show)
        picked[group] = [max(by_family[f], key=lambda c: (c.frames, rng.random()))
                         for f in names[:quotas[group]]]
    out, taken = [], {g: 0 for g in picked}
    for size in stages:
        stage_quotas = class_quotas({g: len(v) - taken[g] for g, v in picked.items()},
                                    {g: len(v) for g, v in picked.items()}, size)
        stage = []
        for group, n in stage_quotas.items():
            stage += [clip_entry(clip, coded_frames(clip, made))
                      for clip in picked[group][taken[group]:taken[group] + n]]
            taken[group] += n
        if exact and len(stage) != size:
            raise SystemExit(f"the draw {seed!r} gave {len(stage)} clips, not {size}")
        check_unsealed(stage)
        out.append(stage)
    return out


def day_sample(n: int, seed: str | None = None, pool: list | None = None,
               exclude_families: set[str] = frozenset(), made: dict[str, int] | None = None,
               min_frames: int = MIN_FRAMES, short_by: dict[str, float] | None = None
               ) -> list[dict]:
    """Today's (or `seed`'s) stratified sample of `n` clips of the active dev set."""
    if n <= 0:
        return []
    return draw(load_dev_set() if pool is None else pool, seed or default_seed(),
                exclude_families, (n,), made, min_frames, exact=True, short_by=short_by)[0]


def fixed_list() -> list[dict]:
    """The fixed half's list: [{"name", "why"}], in order."""
    return json.loads(FIXED_LIST.read_text())["clips"]


def fixed_half(n: int, pool: list, made: dict[str, int] | None = None,
               min_frames: int = MIN_FRAMES) -> list[dict]:
    """The first `n` usable clips (with `min_frames`) of the fixed hard list, as clip entries
    tagged FIXED: the fast loop's fixed half and the adoption screen's hard check."""
    by_name = {c.name: c for c in pool}
    missing = [e["name"] for e in fixed_list() if e["name"] not in by_name]
    if missing:
        raise SystemExit(f"{FIXED_LIST}: not in the active dev set: {missing}")
    fixed = [by_name[e["name"]] for e in fixed_list()
             if usable(by_name[e["name"]], min_frames)][:n]
    entries = [{**clip_entry(c, coded_frames(c, made or {})), "half": FIXED} for c in fixed]
    check_unsealed(entries)
    return entries


def shortfall(n: int, fixed: list[dict]) -> dict[str, float]:
    """The random half's group weights: what the benchmark mix asks of `n` clips less what
    the fixed half already holds (never below 0), so the whole sample follows the mix."""
    total = sum(devsets.BENCHMARK_GROUPS.values())
    held: dict[str, int] = {}
    for e in fixed:
        g = devsets.group(e["dataset"], e["content_class"])
        held[g] = held.get(g, 0) + 1
    return {g: max(0.0, n * w / total - held.get(g, 0))
            for g, w in devsets.BENCHMARK_GROUPS.items()}


def loop_sample(n: int = LOOP_CLIPS, seed: str | None = None, pool: list | None = None,
                made: dict[str, int] | None = None, min_frames: int = MIN_FRAMES) -> list[dict]:
    """The fast loop's clips: `fixed_half(n // 2)` and a `day_sample` of the rest from the
    other families, weighted by the mix the fixed half leaves short, each tagged with its
    half."""
    pool = load_dev_set() if pool is None else pool
    fixed = fixed_half(n // 2, pool, made, min_frames)
    rest = day_sample(n - len(fixed), seed, pool, {c["family"] for c in fixed}, made,
                      min_frames, shortfall(n, fixed))
    return fixed + [{**e, "half": RANDOM} for e in rest]


def dev_set_entries(made: dict[str, int] | None = None,
                    which: str = devsets.ACTIVE) -> list[dict]:
    """Every usable clip of a dev set (the active one unless told), as clip entries (offline
    per-block models, fits and labels; the confirmation set only to confirm)."""
    entries = [clip_entry(c, coded_frames(c, made or {})) for c in load_dev_set(which)
               if usable(c)]
    check_unsealed(entries)
    return entries


def named(names: list[str], made: dict[str, int] | None = None) -> list[dict]:
    """Hand-picked dev-set clips' entries (either set), for diagnosis only (print
    DIAGNOSTIC_BANNER)."""
    by_name = {c.name: c for which in (devsets.ACTIVE, devsets.CONFIRMATION)
               for c in load_dev_set(which)}
    unknown = [n for n in names if n not in by_name]
    if unknown:
        raise SystemExit(f"not in a dev set (nceval.devsets): {', '.join(unknown)}")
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
    """Refuse any clip that is not a dev-set clip (a derived clip by the clip it was made
    from, its `source`). The dev sets' clips are admitted on loading by the window seal
    (devsets.entries -> benchwindows.check; owner's sealed-window rule, sealed log 34): a
    window of a rated source that never overlaps a sealed window is dev material, a sealed
    window or anything outside the dev sets is not."""
    admitted = devsets.admitted()
    bad = [c["name"] for c in clips if c.get("source", c["name"]) not in admitted]
    if bad:
        raise SystemExit(f"refused: clips that are not dev-set clips (sealed, held out or "
                         f"never admitted; nceval.devsets): {bad[:6]}")


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description="a day's draw of a dev set (nceval.devsets)")
    p.add_argument("--n", type=int, default=24)
    p.add_argument("--seed")
    p.add_argument("--set", choices=(devsets.ACTIVE, devsets.CONFIRMATION),
                   default=devsets.ACTIVE)
    a = p.parse_args(argv)
    devsets.check_disjoint()
    for e in day_sample(a.n, a.seed, load_dev_set(a.set)):
        print(f"{e['dataset']:7s} {e['content_class']:10s} {e['name']}")


if __name__ == "__main__":
    main()
