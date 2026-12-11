# Reuse through motion: does above-target error persist along coherent vectors? (2026-12-04)

Measurement only. No encoder change. This tests a reviewer's quality idea: the reuse term
refines a degraded still cell, but it forgets the cell's history when the source moves. The
idea is to carry the history along the motion vector instead, re-verify the error at the new
place and refine it on referenced frames. Scope (coordinator): coherent whole-pel translations,
8-sample-aligned vectors on the previous reference first, full CBR runs with periodic keys,
moving-detail content and occlusion controls.

Tool: `tools/dev/reuse_motion.py` (definitions are in its module doc). Data:
`/mldata/nanocodec-datasets/reuse-motion-2026-12-04` (README). Build: main 9c85b51c5.

## 1. What the reuse term calls "above target" and when it forgets

- Target (`reuse.rs:495`): `min(restore, coded_error * (level_step / coded_step)^2)`.
  `restore` is the error a cell had before a coding made it worse by more than `SPREAD`
  (`follow`, `reuse.rs:924`). The second term is its last key or refinement error, scaled to
  the inter level.
- Gate (`reuse.rs:570`, `576`): the cell is refined when its error is above
  `target * SPREAD + change` (`change` is the source's own frame-to-frame change), when it is
  refinable at its price step (`error > step'^2/12`), and at most once per doubling of reuse.
- Price: the step is divided by `sqrt(1 + R)`, where `R` is the cell's still run length (its
  measured reuse).
- Forgetting (`track`, `reuse.rs:862`; `follow`, `reuse.rs:926`): if the cell's static run is 0,
  or the source moved since the cell was measured, then error, restore and attempt are reset.
  The same happens when the source change exceeds the old error. Only zero-vector copies keep
  a history.
- So a pan never builds a history at all: every cell's source moves each frame.

## 2. Method

- Records come from `mv_range.py record`. For each 16x16 block of each frame they hold the
  coded vector (the leaf at the block's top-left), residual or not, and the reconstruction SSE
  against the source. `record` now also keeps each frame's bytes and its rate-control state
  (diagnostic columns only; streams are identical).
- Two data sets:
  - P2: 20 clips with at least 300 frames each (5 pan, 6 crowd, 4 static, 3 lowlight,
    1 drone, 1 bodycam), AV1 and H.264 medium, rungs 300 and 800. This is the benchmark's CBR
    command with keys at frames 0 and 150. The box's disk quota left H.264 with 13 clips at
    r300 and 9 at r800.
  - P1: the whole graded pool (162 clips, first 30 frames), from `gate-records-2026-12-03`.
- Chain: each inter block's ancestor is the block its vector points at in the reference frame.
  The ancestor's error is the overlap-weighted mean of the blocks it covers. Its state comes
  from the block it overlaps most. The term's `follow` and target are applied along the chain,
  and the level step is the median of the inter frames' steps within +-4 frames.
- Persistent for n reference frames: the block and its last n ancestors are all above target.
- Link classes: zero; pel8 (whole-pel, both components multiples of 8 samples: the first
  population); other whole-pel; sub-pel. A vector is coherent when it is within 1 sample of the
  median of its 4 neighbours. "Moving persistent" means a coherent nonzero link that is
  persistent for 1 or more frames.
- Natural-repair survival: find blocks re-coded with a residual whose error fell by more than
  two spreads below their ancestor's. Follow each along its chain while it stays a spread below
  the pre-repair error. The figure is the mean number of later frames per unit of repaired
  area.
- Prize (upper bound): repair each moving chain once, where its carried history is first
  verified, down to `max(target, level^2/12/(1+R))`. Bits use the high-rate model
  `128 * log2(error / repaired)` per block, priced at the frame's lambda (SSE per bit; checked:
  lambda/step^2 = 0.136 in both codecs). Two pricings:
  - bound: the repair survives the chain's whole measured length, and only chains that pay
    are counted;
  - measured: the repair survives as long as natural repairs measurably did.

## 3. Results

**AV1 medium, rung 300, 300 frames, keys at 0 and 150** (`av1-medium-r300`)

| class | clips | pel8 persistent area % | moving persistent area % | its share of SSE % | excess over target, % of SSE | median persistence (ref frames) | inherited, no residual % | refinable at its price % | natural-repair survival, moving / zero (frames) | prize D/λR: chain-length bound / measured survival | repair bits, % of inter bits |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| ALL | 20 | 0.07 | 24.5 | 41.5 | 31.8 | 8+ | 67 | 43 | 16.5 / 28.0 | 6.6 / 1.4 | 9.6 |
| bodycam | 1 | 0.09 | 51.1 | 70.0 | 56.4 | 8+ | 63 | 30 | 10.1 / 17.9 | 5.4 / 0.6 | 10.4 |
| crowd | 6 | 0.01 | 25.6 | 41.8 | 31.4 | 8+ | 78 | 48 | 17.4 / 23.6 | 6.7 / 1.4 | 11.0 |
| drone | 1 | 0.00 | 1.7 | 6.2 | 5.0 | 8+ | 57 | 60 | 48.8 / 60.9 | 9.1 / 8.2 | 2.2 |
| lowlight | 3 | 0.13 | 43.7 | 64.4 | 53.0 | 8+ | 62 | 30 | 12.7 / 16.1 | 8.8 / 1.4 | 7.5 |
| pan | 5 | 0.16 | 37.7 | 60.4 | 46.2 | 8+ | 64 | 43 | 13.1 / 17.9 | 6.7 / 1.1 | 15.2 |
| static | 4 | 0.00 | 2.3 | 4.4 | 3.3 | 8+ | 67 | 63 | 63.1 / 63.1 | 7.9 / 8.1 | 2.9 |

**AV1 medium, rung 800, 300 frames** (`av1-medium-r800`)

| class | clips | pel8 persistent area % | moving persistent area % | its share of SSE % | excess over target, % of SSE | median persistence (ref frames) | inherited, no residual % | refinable at its price % | natural-repair survival, moving / zero (frames) | prize D/λR: chain-length bound / measured survival | repair bits, % of inter bits |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| ALL | 20 | 0.04 | 26.7 | 51.5 | 39.6 | 8+ | 57 | 61 | 12.2 / 24.5 | 9.3 / 2.0 | 7.5 |
| bodycam | 1 | 0.05 | 51.4 | 70.3 | 55.7 | 8+ | 48 | 47 | 9.9 / 14.8 | 6.3 / 1.1 | 10.4 |
| crowd | 6 | 0.00 | 30.4 | 52.8 | 40.5 | 8+ | 65 | 66 | 12.5 / 20.7 | 11.1 / 1.9 | 8.3 |
| drone | 1 | 0.00 | 3.5 | 7.0 | 4.9 | 8+ | 56 | 71 | 24.8 / 37.3 | 7.5 / 6.7 | 2.4 |
| lowlight | 3 | 0.08 | 42.7 | 64.5 | 52.9 | 8+ | 47 | 50 | 10.6 / 12.9 | 12.0 / 1.7 | 5.7 |
| pan | 5 | 0.08 | 39.4 | 67.9 | 52.3 | 8+ | 55 | 61 | 10.7 / 15.0 | 8.7 / 1.9 | 11.5 |
| static | 4 | 0.00 | 3.4 | 6.6 | 4.9 | 8+ | 57 | 76 | 29.4 / 51.6 | 9.7 / 6.7 | 2.5 |

**H.264 medium, rung 300, 300 frames (13 of 20 clips)** (`h264-medium-r300`)

| class | clips | pel8 persistent area % | moving persistent area % | its share of SSE % | excess over target, % of SSE | median persistence (ref frames) | inherited, no residual % | refinable at its price % | natural-repair survival, moving / zero (frames) | prize D/λR: chain-length bound / measured survival | repair bits, % of inter bits |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| ALL | 13 | 0.04 | 6.6 | 16.9 | 12.4 | 8+ | n/a (H.264: not skip) | 56 | 13.1 / 26.0 | 19.0 / 2.9 | 5.3 |
| bodycam | 1 | 0.39 | 15.1 | 20.1 | 16.4 | 4-7 | n/a (H.264: not skip) | 19 | 6.8 / 10.1 | 14.3 / 0.7 | 8.6 |
| crowd | 5 | 0.00 | 7.6 | 13.5 | 10.3 | 8+ | n/a (H.264: not skip) | 74 | 12.2 / 24.2 | 14.8 / 1.9 | 5.8 |
| drone | 1 | 0.00 | 1.3 | 3.3 | 2.4 | 8+ | n/a (H.264: not skip) | 91 | 28.6 / 62.4 | 7.4 / 11.4 | 2.2 |
| lowlight | 3 | 0.04 | 7.5 | 24.3 | 20.9 | 8+ | n/a (H.264: not skip) | 59 | 12.7 / 17.0 | 23.4 / 2.2 | 3.8 |
| pan | 1 | 0.04 | 14.6 | 28.9 | 19.8 | 4-7 | n/a (H.264: not skip) | 45 | 8.3 / 14.0 | 29.0 / 3.3 | 12.4 |
| static | 2 | 0.00 | 1.0 | 1.5 | 1.0 | 8+ | n/a (H.264: not skip) | 89 | 54.7 / 89.1 | 7.8 / 19.5 | 2.4 |

**H.264 medium, rung 800, 300 frames (9 of 20 clips)** (`h264-medium-r800`)

| class | clips | pel8 persistent area % | moving persistent area % | its share of SSE % | excess over target, % of SSE | median persistence (ref frames) | inherited, no residual % | refinable at its price % | natural-repair survival, moving / zero (frames) | prize D/λR: chain-length bound / measured survival | repair bits, % of inter bits |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| ALL | 9 | 0.01 | 13.6 | 31.1 | 25.4 | 8+ | n/a (H.264: not skip) | 80 | 9.8 / 22.6 | 19.9 / 1.9 | 3.8 |
| crowd | 4 | 0.00 | 24.0 | 38.3 | 31.2 | 8+ | n/a (H.264: not skip) | 82 | 8.8 / 15.2 | 19.3 / 1.5 | 5.7 |
| drone | 1 | 0.00 | 2.1 | 4.8 | 3.5 | 8+ | n/a (H.264: not skip) | 95 | 20.0 / 35.5 | 12.8 / 13.0 | 1.9 |
| lowlight | 3 | 0.04 | 15.8 | 41.8 | 36.4 | 8+ | n/a (H.264: not skip) | 67 | 9.6 / 14.4 | 38.8 / 3.2 | 3.2 |
| static | 1 | 0.00 | 1.2 | 1.6 | 1.1 | 8+ | n/a (H.264: not skip) | 97 | 23.9 / 93.9 | 11.1 / 13.6 | 1.6 |

Whole pool, first 30 frames (gate-records-2026-12-03, 162 clips), ALL row only:

| set | moving persistent area % | SSE % | pel8 persistent area % | survival moving / zero | D/λR bound / measured |
|---|--:|--:|--:|--:|--:|
| av1-medium-r300 | 22.2 | 35.8 | 0.12 | 6.3 / 8.0 | 5.4 / 0.9 |
| av1-medium-r800 | 27.7 | 50.3 | 0.09 | 5.0 / 7.5 | 10.5 / 1.2 |
| h264-medium-r300 | 9.8 | 18.3 | 0.13 | 5.3 / 6.1 | 8.1 / 1.0 |
| h264-medium-r800 | 17.8 | 33.2 | 0.10 | 4.6 / 6.5 | 15.3 / 1.7 |

Calibration of the definition: the same offline rule applied to zero-vector chains flags
11.5-16.8 % of the area as persistent (AV1, P2). The real term's own state on the same encodes
marks 16 % of the area as owed (block mean of the `OWES` flag) but refines only 0.52-0.62 %. Its
noise, refinability, price and doubling gates cut that population by about 25-30x. The moving
populations above are on the same footing: they are what the term's bookkeeping would carry,
not what it would refine.

## 4. Findings

- **The first population, pel8 on the previous reference, is negligible: 0.00-0.16 % of the
  area persistent, in every set and class (pans 0.08-0.16 %).** Pans move in sub-pel and
  non-8-aligned vectors, and 57-79 % of the moving persistent area is sub-pel (AV1). Pel8 does
  not size the idea; only all vectors do.
- With every coherent vector, the population is large but mostly not damage:
  - AV1 medium: 25-27 % of the area, holding 41-52 % of the inter SSE; pans 38-39 %, crowds
    26-30 %, bodycam 51 %, lowlight 43 %; static 2-3 % and drone 2-4 %.
  - H.264 medium: 7-14 % of the area.
  - Median persistence is 8 or more reference frames.
  - In AV1, 55-67 % is inherited without a residual.
  - Under the same definition the zero-vector population is 12-17 %, and the real term refines
    only 1/25-1/30 of the matching zero-vector set. Most of it is the QP cadence's slow decay
    after fine frames and plain sub-pel or noise fluctuation, not a repairable defect.
- **Repairs do not last on moving content.**
  - P2: a natural repair survives 10-17 later frames on moving chains against 23-28 on zero
    chains. On pans it is 10.7-13.1 against 15-18; on bodycam 7-10.
  - P1 (30-frame windows): 4.6-6.3 against 6.1-8.0.
- **Prize, upper bounds:**
  - The chain-length bound says repairs pay 5-20x their bits' price.
  - With the measured survival, D/λR is 1.1-1.9 on AV1 pans and crowds (H.264 1.5-3.3 on its few
    such clips), 0.6-1.1 on bodycam, and
    1.4-2.9 over all P2 clips.
  - The high-rate bits model undercounts real bits at low rate (dead zone, signalling, block AQ
    averaging offsets over its quantizer square). On this project, single-frame models with no
    carry-over have mispriced changes 30-100x. Read 1-2 as break-even or loss.
  - An oracle repair would cost 4-15 % of the inter bits, which rate control would take back
    from other blocks.
  - Static and drone clips show D/λR 7-19, but on 1-3.5 % of the area. That content is still
    or nearly still, which the term already follows at the zero vector.
- **Overlap.** AV1 medium already runs layer propagation (`nc-av1/src/backend.rs:891`,
  strength 0.8, flat), which carries reuse along coded vectors MB-tree style. A repair through
  motion would price the same carried reuse again from the measured-error side. H.264 medium
  has no propagation.
- **What this cannot see.**
  - Rate control re-spends the bits.
  - Interaction with propagation.
  - The source-noise allowance, since the records have no motion-compensated source change, so
    noisy content is over-counted.
  - 16x16 records, not the term's 8x8 cells.
  - Block bits: modelled, not counted.
  - The 6 of 20 H.264 clips lost per rung to the box's disk quota (P1 covers H.264 on the whole
    pool at 30 frames).

## 5. Recommendation

1. Not material as specified. The 8-aligned whole-pel population is under 0.2 % of the area
   on every class, pans included.
2. The wider moving population is large on paper (pans 38-39 % of the area), but measured
   repair survival on moving content is about half that on still content. With it, the repair
   is near break-even (D/λR 1.1-1.9 before real bit overheads), and AV1 medium already prices
   that reuse through layer propagation.
3. Do not design a QP change from this. If anyone wants a test, use the smallest one that would
   decide it:
   - AV1 medium only, with the pan and crowd classes in the day's draw;
   - refine moving-persistent blocks (carried history re-verified at the new location, all
     vectors, persistence of 2 or more) on base frames only, at the term's price with `R` set
     to the measured survival (about 10);
   - one arm on the local screen's fast loop, judged on its front score.
4. Expect it to fail unless real bit costs come in well under the high-rate model.
5. Any further gain on this content more likely lies in layer propagation's carried shares
   (which already follow motion) than in a second, error-triggered mechanism.
