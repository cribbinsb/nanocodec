# Uniform settings worklist (2026-12-04)

Owner, 2026-12-04: "these 'wonky differences' are exactly what lead to an explosion of
complexity and repeated mistakes. Any difference needs to be understood and documented if real,
else assumed to be a bug or noise, and fixed."

Source: [the generated matrix](settings-matrix.md) (`python3 tools/dev/settings_table.py`, main
ce40fbb68), enforced by `tools/ci/check_uniform_settings.py` with its shrink-only allowlist
`tools/ci/uniform_settings_allowlist.txt` (land.sh pre-land, `tools/ci/check.sh`,
`eval/tests/test_uniform_settings.py`). Method as in
[the search/skip audit](search-skip-settings-audit-2026-12-04.md).

## Counts

| | rows |
|---|---|
| shared rows (441 registered engine parameters + 25 role rows `nonbase.`/`key.`/`light.`) | 466 |
| uniform: one value at every rung of every codec | 268 |
| differ only along the ladder, the same in every codec, monotone | 6 |
| non-uniform | 192 |
| class A: tagged codec reason (`decision.rank_dc_weight`); A? untagged (`resolution.adaptive`) | 1 + 1 |
| class B: figures with a date in the pin's comment, outside noise | 44 |
| class B(noise): first interval crosses 0, or every score under 0.3: counts as C | 15 |
| class C: no reason, "tuned here", "not screened", "pinned before" | 131 |
| differences (codec x rung, ladder x codec, identity files) | 810, 15 explained by a tag or the slowest-rung bundle, 795 allowlisted |
| codec identity in shared code | `still_camera.rs` unexplained; `construct.rs` (QP range), `encoder_info.rs`, `presets.rs` (names) have codec reasons |

The B/C split is a heuristic over comment text (a row is the worst of its pins); the matrix
quotes each comment. The check trusts only explicit `Codec reason:` / `Measured:` tags, so the
44 B rows stay allowlisted until someone confirms the cited figure is for that codec and rung
and adds the tag (each such tag deletes allowlist lines). No reasons were added in this task.

## Ordered worklist (biggest expected effect first)

"Uniform" is the value to test; "check" is the cheapest deciding check, the free 16-clip
instruction loop at both ends of the affected range, from `eval/`:
`python3 -m nceval.quick --codec C --arm RUNG:param=value --fast-loop --local`. A loop ranks;
a pass goes to the local screen, a loss over ~0.3 at both ends becomes a `Measured:` tag.

| # | difference | uniform means | check (both ends) | state |
|---|---|---|---|---|
| 1 | `decision.lambda_scale`: H.264 0.6625 (all rungs), VVC 0.8 fast end / 0.9125 medium on; others 1 | engine 1, or a `Codec reason:` if the codec's cost domain differs (H.264's SATD-domain λ) | H.264 veryfast and slower `decision.lambda_scale=1`; VVC faster and veryslow `=1` | open |
| 2 | `planner.lambda_scale`: H.264, AV1 2; HEVC 2.58 (3.16 faster); AV2 2.58; VP9 2.38 (2.05 faster, non-monotone); VVC 4 | engine 2, or a calibration named as a codec reason | HEVC faster+veryslow, VP9 veryfast+slower, VVC faster+veryslow, AV2 faster+slower `=2` | open |
| 3 | `layers.count`: 3 at every H.264 rung, AV1 veryfast/faster, AV2 faster/fast; 1 elsewhere (owner L1T2 benchmark: layers about -12 %) | the value most codecs' fast end takes after the check; L1T2/L1T3 is a structure, not a codec property | HEVC faster+fast, VP9 veryfast+fast, VVC faster+fast `layers.count=3` (+`layers.adaptive=1`); prior: HEVC faster `count 2` screen +0.37 upper bound (12-03, not landed) | partly settled (2026-12-04): H.264 pins tagged `Measured:`; Measured-pending (fast loop 2026-12-04, instructions, 16 clips, `layers.count=1`): AV2 fast dJ -3.51 % instr +5.39 % score -2.50 [-4.76, -0.62], AV2 faster -0.82 [-3.87, +2.13], AV1 veryfast +0.03 [-2.76, +2.57], AV1 faster +1.56 [-0.67, +3.75]: no paid screen yet (coordinator); HEVC/VVC layer losses are confounded by the lost plan ([second reference beside layers](second-reference-beside-layers-2026-12-04.md)) |
| 4 | `structure.unified`: checkerboard in AV1, VP9, AV2 (0 1 0 along the ladder); off at H.264; on at HEVC/VVC faster to slower | one monotone band per codec, the same rungs for all codecs | AV1 faster+slow `=1`, VP9 faster+slow `=1`, AV2 faster+slow `=1` | settled 2026-12-04 (0e0a72752): the plan steps aside for an every-frame `refs.second`, ladders monotone; H.264, AV1 fast and VVC tagged `Measured:`; HEVC faster open (off: +0.10 [-0.52, +0.86]) |
| 5 | `rate.in_frame` (+`_proactive`): on at AV1 and AV2 every rung, off elsewhere | one value; it is rate control, not syntax | HEVC and VP9 faster+slower `rate.in_frame=1` | Measured-pending (fast loop 2026-12-04, `rate.in_frame=1` + proactive): HEVC faster dJ +0.11 % instr -0.26 % score +0.03 [-0.46, +0.66]; slower dJ -0.42 % instr -0.69 % score -0.49 [-1.76, +0.63]; no paid screen yet; VP9 inert until `coded_bits` (backend-hooks agent) |
| 6 | `rate.cadence_scale`: H.264 1 / 1.4, VP9 1.4 / 1.30 at the fast end, AV2 0.7 at faster; 0 elsewhere | engine 0, or one value for all | H.264 veryfast+slower `=0`; VP9 veryfast+fast `=0`; AV2 faster `=0` | visible 2026-12-04 (9f538be4d): 0 no longer falls back to the hidden `RateModel::cadence_scale`; values in force AV1 1.4, HEVC 1.2, VP9 1.2 (1.4/1.30 fast end), H.264 1.4, AV2 1 (0.7 faster), VVC 1: uniform value still to decide |
| 7 | `quant.trellis_lambda_scale`: H.264 1.3 and VP9 1.139 from medium, AV1 0.8 everywhere; 1 elsewhere | engine 1 | AV1 veryfast+slower `=1`; H.264 and VP9 medium+slower `=1` | open |
| 8 | `decision.intra_gate_variance` (+`nonbase.`): H.264 16, HEVC 0, VP9 6.857, others 64; slowest 16 / VVC 59 | engine 64, or the gate's lambda form (`decision.intra_gate_lambdas`) everywhere | H.264, HEVC, VP9 at both ends `=64` | open |
| 9 | `decision.winner_walk_steps` / `decision.subpel_walk`: VP9 3 at every rung; H.264 2-3 from medium; AV1/AV2 sub-pel walk 2 at the fast end; others 0 until slower | one monotone band (slow end) for all | VP9 veryfast+medium `winner_walk_steps=0`; AV1 veryfast+fast `subpel_walk=0` | open |
| 10 | The fitted linear shifts (`*_shift_*`: 19 rows of `analysis.window_exit`, `analysis.zero_gate`, `decision.skip_no_refine`, `decision.subpel_seed`) set only in H.264, HEVC and VVC `DEFAULT_PARAMS`, so they act at medium alone; every other rung pins 0 | 0 everywhere (the fixed gates), or carried to every rung of every codec | H.264, HEVC, VVC medium with all shifts `=0` (one arm per codec) | open |
| 11 | `decision.subpel_quarter_needs_half_move`: on at the fast rungs of H.264, HEVC, VP9, VVC; off at AV1, AV2 | 1 across the fast range | AV2 faster+fast `=1` (AV1 fast loop -0.66 [-1.48, -0.05], veryfast -0.14: audit 12-04) | open (next arm of the audit) |
| 12 | `analysis.zero_gate_cell`: 64 / 32 / 0 checkerboard in HEVC, VP9, H.264 | 64 across the fast range (audit 12-04: 64 beat 32 and 0 wherever both were tried) | AV1 and AV2 faster+fast `=64`; VVC faster+fast `=64` | open (audit arms 3-5) |
| 13 | `decision.intra_split_lambdas`: H.264 0.651, HEVC 2 (1 slower, 0 veryslow); others 0 | a codec reason if the finer intra size exists only in H.264 (`I_NxN`) and HEVC (`PART_NxN`): confirm inert elsewhere (identical streams), then tag | `preset_identity` with the value set at AV1/VVC medium: identical means tag `Codec reason:` | open (explain) |
| 14 | `gate.interp_search_max_gain`: AV1 0.25 everywhere, others 1 (no comment) | a codec reason if only AV1 (and AV2?) code switchable interpolation; VP9 does too | VP9 veryfast+slower `=0.25`; identity at H.264/HEVC/VVC | open |
| 15 | `planner.split_selector_scale`: H.264 1, others 0.5; HEVC/VVC slower 0.35 / 0.45 (non-monotone) | 0.5 everywhere | H.264 veryfast+slower `=0.5`; HEVC and VVC slower `=0.5` | open |
| 16 | `analysis.window_half_width` (+`nonbase.`, `analysis.hme_range_x`): H.264 and VP9 veryfast narrow | measured 12-04 (audit): narrowing loses +1.0 to +2.0 % J elsewhere; widening H.264 +0.30 / +0.11 | none: add `Measured:` tags citing the audit rows | explain (tag only) |
| 17 | `decision.static_zero_vector`, `decision.static_skip`, `decision.early_skip`, `decision.static_skip_chroma_scale` | - | - | in progress (static fast path agent) |
| 18 | `layers.propagation` (+`_flat`, `_grid`, `_prekey`): on in AV1/AV2/VVC `DEFAULT_PARAMS` (the same four values duplicated, review closing note), HEVC slow/veryslow, VVC checkerboard | one engine default with the resolved preset values preserved | - | in progress (H.264 layer propagation agent; review items 1-2, the propagation feed) |
| 19 | Key-frame rate rows: `rate.still_level_damping`, `rate.key_cap_buffer` (+`_first`, `_still`), `rate.key_still_boost`, `rate.key_level_*`, `rate.first_key_*`, `rate.base_mc_aq_qp`, `rate.key_aq_qp` | per docs/handoff/key-frame-size.md and docs/handoff/uniform-settings.md (several measured there) | add `Measured:` tags where those records hold the codec and rung; loop the rest at both ends | open (mostly explain) |
| 20 | `light.*` and `nonbase.*` overlay rows (25 non-uniform role rows: the light overlay's planner/decision values at HEVC, VP9) | the base value, or one overlay shared by all codecs that use it | per codec at its overlay's two end rungs | open |

### From the per-codec analysis review (astra, 2026-12-04, main ce40fbb68)

| # | difference | action | state |
|---|---|---|---|
| R3 | One shared sub-pixel decision takes a codec-private threshold: `decision.rs:759` takes the max of a backend absolute variance floor and the shared λ-relative threshold; only H.264 overrides it (`h264.subpel_skip_variance`), others 0 | move the absolute floor into `DecisionParams` (both units kept, H.264's effective value, legacy overrides, regular/light roles): exact clean-up, `preset_identity` only | open |
| R4a | HEVC `backend/key_cost.rs:231` and VP9 `recon.rs:218` hand-compute the DC predictor AV2 takes from nc-dsp `intra_prediction.rs:106` | share it: exact, identity only | done 2026-12-04 (5fbb87391, identity 387/387) |
| R4b | Key-leaf plane coverage: AV1/VP9 price three planes, AV2/HEVC/VVC luma only | an explicit field of the shared key-leaf request; then loop AV2, HEVC at medium+fastest with three planes (first diagnosis: parent/split decisions on strong chroma edges over flat luma) | open (unexplained) |
| R5 | `still_camera.rs:36` selects `planner.noise_split` by codec identity ("only AV1 was measured"): a profile override, not syntax | try AV2 then HEVC on noisy stationary footage (split opportunities and accepted child skips first); the check lists it as `identity crates/nc-encoder/src/still_camera.rs 1` | open (allowlisted) |
| R1, R2 | propagation feed (missing measurements as zero reuse; carry from the wrong predictor) | - | in progress (other agents) |
| R6 | copy reporting uneven across codecs | - | in progress (other agents) |

Class A, per the review: native QP ranges, legal partition shapes, transform layouts, entropy
costs and reference availability have concrete codec reasons. Rows 1, 2, 13 and 14 may turn
out to be such (cost domain, syntax that exists in one codec only); then the fix is a
`Codec reason:` tag at the pin, which the check accepts and which shrinks the allowlist.

No loops were run for this list (none of the three optional confirmations): every row above
names its deciding arm.
