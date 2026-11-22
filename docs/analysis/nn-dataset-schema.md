# nn dataset: shard schema (format version 4)

The labelled dataset that learned encoder models train and are judged on
(nn-lead's per-superblock policy network, the probe agent's trial gate and
controller oracle). The encoder writes it: `nanocodec encode ... --label-dump DIR`
(`crates/nc-encoder/src/labels.rs`, `crates/nc-cli/src/label_dump.rs`). It is
read only through `eval/nceval/nndata` (no private parsers).

## Guarantees

- **The stream is the preset's own.** The dump codes extra candidates and
  codes every candidate without a bound or early exit, but it chooses
  exactly as the preset does, among the candidates the preset would code.
  Every shard is generated next to a plain encode, and the two streams must
  be byte-identical, or the shard is quarantined. First shard: HEVC slow and
  medium, identical.
- **Only the kept coding is recorded.** When rate control re-codes a frame,
  the records of the discarded coding are dropped.
- **Costs are the engine's own J.** That is distortion plus λ·rate, all
  planes, with entropy-coded bits (`CodecBackend::node_trial_cost`), in the
  units the RD search compares.

## Layout

A shard is one encode, as one directory:

```
labels.json      {"format_version": 4, "codec", "candidate_slots": 6, "patch_side": 32, "tools": ["preset", ...]}
meta.json        provenance (written by nceval.nndata; see below)
frame/*.npy      one row per coded frame
sb/*.npy         one row per superblock (CTU), coding order
node/*.npy       one row per node the RD partition search decided
```

Each column is a plain `.npy` array whose first axis is the row. Key:
`(clip, start frame, frame, sb x, sb y)`. The same clip coded at two presets
has the same keys, for distillation.

### frame/

| column | dtype | meaning |
|---|---|---|
| index | u4 | input frame index |
| key | u1 | 1: key frame |
| temporal_layer | u1 | temporal layer |
| quantizer | u4 | the frame's planned quantizer (codec units: HEVC QP, AV1 qindex); a fixed-QP key is coded finer by the codec's key offset (HEVC at a 10 s period: 15 QP), which this column does not show |
| lambda | f4 | the backend's mode-decision λ at the quantizer it codes (`CodecBackend::lambda`): the scale of the frame's J; use it, not `quantizer`, for the rate-distortion trade-off |
| noise_sigma | f4 | pre-analysis noise σ (luma samples) |
| width, height | u4 | coded size |
| superblock_log2, min_block_log2 | u1 | the codec's block-size limits |

### sb/

All values are known before the superblock is coded, except `cost` and `ns`.

| column | dtype, shape | meaning |
|---|---|---|
| frame, x, y | u4 | input frame index, luma position |
| inside | u1 | wholly inside the coded picture |
| cost | f4 | coded J of the superblock; NaN at picture edges and where the backend has no node trials (H.264) |
| ns | u8 | wall time of the dump's coding of it (with the full candidate search, so slower than the preset; use tool_ns[0] for the preset's time), ns |
| luma_mean, luma_variance | f4 | source luma |
| gradient | f4 [2] | mean abs horizontal, vertical gradient |
| coherence | f4 | gradient structure-tensor coherence |
| block_variance | f4 [2] | mean and std of the 8x8 variances (pre-analysis) |
| static_share | f4 | share of 8x8 cells pre-analysis marks static |
| still | f4 [2] | share of cells marked still, mean still run (frames, cap 255) |
| zero_sad | f4 | zero-vector SAD per sample against the last source frame ("changed since last frame") |
| best_sad | f4 | motion search's best 8x8 SAD per sample |
| motion | f4 [4] | 8x8 field: mean mv x, y and std x, y (luma samples) |
| search_vector | i2 [2] | the superblock's search vector (quarter samples) |
| residual_energy | f4 | mean squared residual at the search vector |
| patch | u1 [32,32] | source luma, averaged down from the superblock (64: 2x2 means) |
| residual | i2 [32,32] | source minus reference at the whole-sample search vector, averaged the same way; 0 on key frames |
| tool_cost | f4 [T] | per tool slot (labels.json `tools`: slot 0 `preset`, then each `--label-tool`): the superblock's coded J coded with that tool flipped from the preset's setting, everything else (the rest of the frame, the state before it) as the preset; NaN where unpriced |
| tool_ns | u8 [T] | as tool_cost, wall time; slot 0 is the preset's real time (the search as the preset runs it, unlike `ns`) |

Pre-analysis and motion statistics are 0 on key frames and on the first
frame.

### node/

One row per node that the RD partition search decided (`rd_split.rs`):
key frames under `planner.key_rd_split`, inter frames under
`planner.rd_split`. At medium, HEVC and AV1 search only their key frames;
their slow rungs also search inter frames. A forced edge split has no row,
and its children are roots (parent -1).

| column | dtype, shape | meaning |
|---|---|---|
| frame, x, y, log2 | | node |
| sb | u4 | row of its superblock in `sb/` |
| parent | i4 | row of its parent node in `node/` (-1: root); parents come before children |
| planned | u1 | the slot the plan proposed, 255 for nodes below a planned leaf |
| chosen | u1 | the slot chosen (always the cheapest eligible one) |
| eligible | u1 | bit s: the preset would have coded slot s |
| plan_margin | f4 | the planner's margin: its rejected over its chosen cost estimate, at least 1 (1 where unknown, NaN below a planned leaf); the margin gates compare it with `planner.rd_split_margin` / `key_rd_margin` |
| gates | u1 | the preset's gates' verdicts at the node, bits: 1 the margin gate lets a planned leaf try the split, 2 a planned split try the leaf, 4 the context (and residual) gate lets a planned leaf try the split, 8 the context gate lets a planned split try the leaf; a gate that is off allows |
| has_inputs | u1 | 1 where `inputs` holds the planner's value-network inputs (0: key frames, static nodes, nodes below a planned leaf, nodes the planner did not weigh both ways) |
| inputs | u1 [11] | the trial value network's integer inputs at the node, exactly the bytes the planner computes (`crates/nc-encoder/src/trial_inputs.rs`, `TrialInputs`): train/serve parity |
| context | i1 [2] | the depth context (`depth_context.rs`): left/above neighbours' and co-located leaf log2 minus the node's (0 unknown; recorded only where the preset keeps the map, i.e. with `planner.rd_split_context`) |
| cost | f4 [6] | coded J of each slot, coded in full; NaN where the slot is not a candidate |
| ns | u8 [6] | wall time of coding each slot, ns |

The slots are 0 leaf, 1 quad split, then 2 horizontal, 3 vertical,
4 horizontal triple and 5 vertical triple (`PartitionShape::ALL`).

The candidates are the preset's candidates plus those its gates leave out:
the same depth window with no margin, context, residual or motion gate, and
every legal shape where a leaf is tried. Static nodes keep the plan.

#### Medium's inter search

Medium codes no inter RD partition search, so every medium job has a twin
with `planner.rd_split=1`, `planner.rd_split_context=0` and
`planner.rd_split_margin=0` (meta.json `job.params`; directory
`<codec>-medium-<rate>+planner.rd_split=1+...`), whose node/ rows cover
medium's inter frames with the gates off. Its stream is that configuration's,
not medium's.

### Tools (sb/tool_cost)

Each superblock inside the picture is coded, before its real coding, once
per tool slot as an undone trial: slot 0 exactly as the preset (its J equals
`cost`; the validator checks it), and slot t with tool t flipped from the
preset's value (on where the preset has it off, off where on), so
`tool_cost[t] - tool_cost[0]` is what running (or dropping) that tool on that
superblock alone changes, and `tool_ns[t] - tool_ns[0]` its time. The tools
(`nceval.nndata.generate.TOOL_CATALOGUE`) are `planner.rd_split`,
`planner.key_rd_split`, `quant.trellis`, `decision.winner_walk_steps`,
`decision.final_stage`, `decision.intra_rd_modes`,
`decision.intra_rd_transforms`. Labelled on the medium and slowest rungs.
Frame-level only, so not labelled per superblock: the second reference
(`refs.second`), the loop filters' searches (SAO, CDEF), `quant.trellis_states`
and `quant.trellis_key`. AV1's intra_rd tools are not labelled yet: their
trials leave state behind (the dump's stream then differs).

## Reading the costs and times

- **Split costs and times cover the whole subtree.** A split's children are
  searched by the same full rule, and its `ns` includes their searches. The
  child rows (`parent`) carry their own costs and times, so a split's own
  time is its `ns` minus its children's chosen-candidate times.
- **A superblock's `cost` equals its root node's chosen cost exactly**
  (first shard: max difference 0).
- **The causal context is not stored.** The left, above and co-located
  final depths, and the co-located superblock's previous decision and cost,
  are derived by join: every superblock and node of every frame is in the
  shard. `nceval.nndata` provides the join.

## Timing caveats

`ns` is wall time from a monotonic clock on whatever box made the shard. A
shared or loaded box makes it noisy: it is good for the order of magnitude
of a budget oracle, not for precise cost models. nn-lead takes precise
timing from its own quiet cloud runs. The noise is measured on a repeat
encode of a shard and stated in each version's card.

## Provenance (meta.json)

meta.json records:
- commit and binary hash;
- codec, preset, rate mode, QP or kbps, params;
- clip name, source path, dataset or camera, content class, grade,
  source kbps and the source file's sha256;
- start frame and frame count.

A version directory (`nn-data/vN/`) holds `manifest.json`, which lists
every shard's content hash, and a dataset card. A released version is never
edited: changes make vN+1.

## Known limits (v1)

- **Not recorded yet:**
  - leaf decisions (the final coded leaves' modes);
  - instruction counts.
- **H.264** has no node trials, so it gets `frame/` and `sb/` only, with no
  costs.
- **Spatial-layer encodes** are not labelled.
