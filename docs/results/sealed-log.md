# Sealed-set log

Every measurement of a sealed clip set, in order: who, when, what was run, and why. A sealed set
whose clips were seen for anything but a release or publish measurement loses those clips
(`eval/clipset/sealed_exclusions.json`, which `tools/bench/plan.py --sealed` refuses). See
docs/benchmark-procedure.md section 12.

| # | Date | Set | Clips | Who | What and why | Consequence |
|---|---|---|---|---|---|---|
| 1 | 2026-11-23 | heldout_2026-11-23 | 16 (2 per class: pan, bodycam, texture, static, videocall, drone, crowd, lowlight; listed in `sealed_exclusions.json`) | bench-method agent | Coded and scored by every encoder and BP-2 variant to answer review 1 (`benchmark-procedure-response-2026-11-23.md`), and replayed by review 2 | Removed from the sealed set. They are replaced, with the pan/crowd top-up, by the written draw rule before any BP-3 measurement, and the result is sealed as `heldout_2026-11-23b` (task T6). All further design measurement uses pool or throwaway clips |
