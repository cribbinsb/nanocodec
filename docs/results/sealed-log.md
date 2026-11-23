# Sealed-set log

Every measurement of a sealed clip set, in order: who, when, what was run, and why. A sealed set
whose clips were seen for anything but a release or publish measurement loses those clips
(`eval/clipset/sealed_exclusions.json`, which `tools/bench/plan.py --sealed` refuses). See
docs/benchmark-procedure.md section 12.

| # | Date | Set | Clips | Who | What and why | Consequence |
|---|---|---|---|---|---|---|
| 1 | 2026-11-23 | heldout_2026-11-23 | 16 (2 per class: pan, bodycam, texture, static, videocall, drone, crowd, lowlight; listed in `sealed_exclusions.json`) | bench-method agent | Coded and scored by every encoder and BP-2 variant to answer review 1 (`benchmark-procedure-response-2026-11-23.md`), and replayed by review 2 | Removed from the sealed set. They are replaced, with the pan/crowd top-up, by the written draw rule before any BP-3 measurement, and the result is sealed as `heldout_2026-11-23b` (task T6). All further design measurement uses pool or throwaway clips |
| 2 | 2026-11-23 | heldout_2026-11-23b (sealed) | 97: the 84 unseen kept clips of heldout_2026-11-23 and 13 redrawn | bench-method agent | Redrawn by `select_heldout.py redraw` (seed `heldout_2026-11-23b`, from families the first draw never drew; quotas: the class target less the unseen kept clips, pan and crowd to 12). Then built, graded, and `finalize-redraw` (outcome in `eval/clipset/heldout_2026-11-23b.outcome.json`); added to `nceval.sealing.RELEASE_ONLY_SETS` | Short of quota, because the collections hold no further families: pan 11 (pan is Caltech only, every set already drawn), lowlight 4, drone 2. A pan source needs a new collection; the owner or coordinator decides |
