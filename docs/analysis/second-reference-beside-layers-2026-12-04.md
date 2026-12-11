# The second reference beside temporal layers (2026-12-04)

Defect 1 of the uniform-settings work (`uniform-settings-worklist-2026-12-04.md`): the
high-quality (HQ) second reference, the unified plan's (`structure.unified`) and `refs.second`'s,
was coded beside temporal layers in two codecs only (five since 2026-12-09: VP9, HEVC, AV2). In
VVC the plan and the layers still cancel. The syntax of all six can carry it. This note records what
each codec needs.

## How the engine decides

- `CodecBackend::SECOND_REFERENCE_WITH_LAYERS` (default `false`, `nc-encoder/src/backend.rs`):
  `true` in H.264 (`nc-h264/src/backend/codec_backend.rs`, since 2c97f3be2, 2026-11-15),
  AV1 (`nc-av1/src/backend/codec_backend.rs`), VP9 (2026-12-09, branch
  `work/vp9-second-ref-layers`), HEVC and AV2 (2026-12-09). VVC takes the default.
- Which frames refresh the slot: `encoder/frame_schedule.rs` `is_high_quality` makes HQ
  frames the base-layer (T0) frames beside layers, and the cadence's base frames in a flat
  mini-GOP. With a hold (`refs.second_hold`), a held frame at the codec's reach is replaced
  only by a base-layer frame (`second_reference.rs` `refreshes`, 2026-12-09). Before that fix
  a T1/T2 frame could refresh the slot, and the base-layer sub-stream would hold a different
  frame there.
- Under a FIXED layer pattern the plan alone carries nothing. A T0 frame's primary reference
  is the previous T0 frame, which is also the held HQ frame (`apply` needs the held frame to be
  older than the primary). So the plan acts in the flat mini-GOPs of an adaptive stream;
  `refs.second` 1 and a hold also reach T1/T2 frames.
- `encoder/construct.rs` `second_reference`: with `config.temporal_layers > 1` and the flag off,
  the plan and `refs.second` 2 step aside (no second reference for the whole stream, also in the
  flat mini-GOPs of an adaptive stream); an explicit `refs.second` 1 is refused.
- `encoder/construct.rs` `backend_defaults`: with a second reference asked for and the flag off,
  the codec's own `layers.*` defaults are dropped. The note said only H.264 had layer defaults;
  AV2 has them too (`layers.propagation` 0.8 and its `_flat`, `_grid`, `_prekey`, the flat
  propagation). The slowest rung's shared bundle (`presets/slowest.toml`, `refs.second` 2)
  enables the second reference, so AV2 Slower never got that propagation, though its preset
  file said it inherited it. Its 2026-11-29 timed gate (dJ +0.00 %) measured identical streams.
  With AV2's flag the defaults apply (preset_identity: AV2 Slower cbr300/k300 changes on all three
  clips), so AV2's flag is a stream change at Slower as well as Fast. VVC's slowest rung may have
  the same trap while VVC lacks the flag.
- The slot: `ltr::long_term_slot(temporal_layers)`, the slot after the layer pattern's
  (`structure::reference_slots`). The long-term reference with feedback (`ltr.interval`) already
  uses this slot beside layers in every codec that supports it (`construct.rs`
  `long_term_reference`), so every backend can already keep a picture in it while layers run.

## What is lost today

- Shipped presets: HEVC, VP9 and VVC are flat at every rung, so nothing shipped loses the plan.
  AV2 faster and fast are layered (gated L1T3), so their `structure.unified` value was inert
  (the 12-03 loop: AV2 faster streams unchanged with 1). With AV2's flag, Fast's inherited 1
  would act in its flat mini-GOPs.
- VP9 measured with the plan kept beside layers (2026-12-09, local fast loop, 40 clips, CPU =
  instructions, ranking only; base main's flat default): medium `layers.count=3` dJ +5.25 %,
  dCPU -4.29 %, score +4.55 [+1.63, +7.28]; veryfast `layers.count=3` + `structure.unified=1`
  dJ +4.91 %, dCPU -1.54 %, score +4.27 [+1.99, +6.41]. With the plan kept, layering still
  loses on VP9; the plan acts only in flat mini-GOPs (above).
- Measurements: every "layers on HEVC/VVC" test also switched the plan off. VVC faster with the
  plan off alone loses score +2.01 [+0.67, +3.70] (loop 2026-12-04), so a large part of the
  12-02 VVC faster layers loss (+3.76 [+1.71, +5.92]) may be the lost plan, not the layers. The
  HEVC plan is worth less (HEVC faster off: +0.10 [-0.52, +0.86]). Row 3 (`layers.count`) should be
  re-measured on these codecs once they carry the plan beside layers.

## What each codec needs

| codec | how the second reference is signalled flat | beside layers it needs |
|---|---|---|
| H.264 | done: long-term picture placed by explicit list commands (§8.2.4.3); every picture carrying it is T0 or in a flat mini-GOP | - |
| AV1 | done: one more `ref_frame_idx` entry and refresh bit beside the layer pattern's (§5.9.2); HQ frames have `temporal_id` 0 | - |
| VP9 | GOLDEN `ref_frame_idx` naming the HQ slot (`codec_backend.rs` builds `[primary, secondary, primary]`), refreshed by `refresh_frame_flags` | done (2026-12-09): the flag only. The engine's slot and refresh rule fit VP9 as they are: HQ frames are T0 and refresh slot 0 as well, so `access_unit_layer` classes them T0. Tests: `nc-vp9/tests/second_reference_layers.rs` (own-decoder exact, base-layer sub-stream exact, layer by refresh mask equals the coded layer). Conformance: the `layerssecond` case and the existing `layers`/`timed`/`l1t2`/`l1t3` rows, which now carry the plan. |
| AV2 | AV1-like slots with order hints; `PhysicalSlots::AFTER_KEY` is set only when `temporal_layers == 1` (`codec_backend.rs`, "beside temporal layers the engine codes neither"), and layered streams use explicit references (`backend.rs` `explicit_references`) | the flag, and `PhysicalSlots` whenever the second reference is on: without it a T1/T2 frame's second reference names a slot AV2 emptied at the key. Done (2026-12-09, one stream-changing change after its screen): AV2 Fast now carries the plan in its flat mini-GOPs and AV2 Slower the Default's layer propagation (above). The map writes each refresh into an AV2 slot no kept engine slot occupies, so an upper-layer frame never replaces a picture a base-layer frame names. Tests: `nc-av2/tests/second_reference_layers.rs`. Conformance: `layerssecond` (avmdec, dav2d, ours). |
| HEVC | a second short-term entry of the slice's explicit RPS and list (`ref_idx_l0` 1, §7.3.7, §8.3.2; `KeptSlot::ShortTerm`); the LTR uses a long-term picture (`KeptSlot::LongTerm`) | done (2026-12-09): the flag only. `long_term_set` already keeps the HQ picture in every P slice's explicit RPS (used, or a foll entry) and slot 0's T0 picture, layered or not. HQ pictures are T0, so every sub-layer may reference them (§8.3.2). With `sps_temporal_id_nesting_flag` 1 no picture with a lower TemporalId can lie between (§7.4.3.2.1). Layered pictures are TRAIL_N/TRAIL_R (no TSA/STSA). The DPB size already counts the kept picture. Tests: `nc-hevc/tests/second_reference_layers.rs`. Conformance: `layerssecond` (HM, ffmpeg, ours). Every HEVC preset is flat: exact. |
| VVC | RPL entries; `references.rs` lists the kept slot only when `temporal_layers == 1` (or an LTR is asked for); `enable_block_qp` is also flat-only (layered SPS goes to the decoder's general path) | an RPL entry (short- or long-term, `sps_long_term_ref_pics_flag` as the LTR does) for the HQ picture in every layered picture's lists, `TemporalId` 0 for HQ pictures; our decoder's layered path must accept it (the same limitation that keeps block QP flat-only). |

For each: set `SECOND_REFERENCE_WITH_LAYERS` only with a conformance pass of layered streams
with the plan on (`tools/ci/landing_conformance.py` covers layers; add plan-on layered rows),
then screen the plan at the layered rungs (AV2 faster and fast first: they are layered today).
