# The second reference beside temporal layers (2026-12-04)

Defect 1 of the uniform-settings work (`uniform-settings-worklist-2026-12-04.md`): the
high-quality (HQ) second reference, the unified plan's (`structure.unified`) and `refs.second`'s,
is coded beside temporal layers in two codecs only. In the other four the plan and the layers
cancel. The syntax of all six can carry it. Nothing is built here; this note records what each
codec would need.

## How the engine decides

- `CodecBackend::SECOND_REFERENCE_WITH_LAYERS` (default `false`, `nc-encoder/src/backend.rs`):
  `true` in H.264 (`nc-h264/src/backend/codec_backend.rs`, since 2c97f3be2, 2026-11-15) and
  AV1 (`nc-av1/src/backend/codec_backend.rs`). HEVC, VP9, AV2 and VVC take the default.
- `encoder/construct.rs` `second_reference`: with `config.temporal_layers > 1` and the flag off,
  the plan and `refs.second` 2 step aside (no second reference for the whole stream, also in the
  flat mini-GOPs of an adaptive stream); an explicit `refs.second` 1 is refused.
- `encoder/construct.rs` `backend_defaults`: with a second reference asked for and the flag off,
  the codec's own `layers.*` defaults are dropped. Today only H.264 has layer defaults, and it has
  the flag, so this branch changes no shipped stream.
- The slot: `ltr::long_term_slot(temporal_layers)`, the slot after the layer pattern's
  (`structure::reference_slots`). The long-term reference with feedback (`ltr.interval`) already
  uses this slot beside layers in every codec that supports it (`construct.rs`
  `long_term_reference`), so every backend can already keep a picture in it while layers run.

## What is lost today

- Shipped presets: HEVC, VP9 and VVC are flat at every rung, so nothing shipped loses the plan.
  AV2 faster and fast are layered (gated L1T3), so their `structure.unified` value is inert
  (the 12-03 loop: AV2 faster streams unchanged with 1).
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
| VP9 | GOLDEN `ref_frame_idx` naming the HQ slot (`codec_backend.rs` builds `[primary, secondary, primary]`), refreshed by `refresh_frame_flags` | the same as AV1: the HQ slot is `long_term_slot`, outside the layer pattern's; refresh it only on T0 (and flat mini-GOP) frames; `extract.rs` (the layer extractor, which keeps base-layer frames by refresh mask) must still see a valid T0 sub-stream. Smallest of the four. |
| AV2 | AV1-like slots with order hints; `PhysicalSlots::AFTER_KEY` is set only when `temporal_layers == 1` (`codec_backend.rs`, "beside temporal layers the engine codes neither"), and layered streams use explicit references (`backend.rs` `explicit_references`) | a slot map with the HQ slot beside the layer pattern's under explicit references; order-hint reach as flat (`SECOND_REFERENCE_REACH`). |
| HEVC | a second short-term entry of the slice's RPS and list (`ref_idx_l0` 1, §7.3.7, §8.3.2; `KeptSlot::ShortTerm`); the LTR uses a long-term picture (`KeptSlot::LongTerm`) | the HQ picture must stay in every later picture's RPS (`foll` entries on frames that do not use it) and carry `TemporalId` 0 so T1/T2 pictures may reference it (§8.3.2 sub-layer rules); the simplest route is the long-term path the LTR already codes beside layers. TSA/STSA picture types stay valid only if no T>0 picture references a lower-layer picture coded after a T0 switch point: check against `headers.rs`. |
| VVC | RPL entries; `references.rs` lists the kept slot only when `temporal_layers == 1` (or an LTR is asked for); `enable_block_qp` is also flat-only (layered SPS goes to the decoder's general path) | an RPL entry (short- or long-term, `sps_long_term_ref_pics_flag` as the LTR does) for the HQ picture in every layered picture's lists, `TemporalId` 0 for HQ pictures; our decoder's layered path must accept it (the same limitation that keeps block QP flat-only). |

For each: set `SECOND_REFERENCE_WITH_LAYERS` only with a conformance pass of layered streams
with the plan on (`tools/ci/landing_conformance.py` covers layers; add plan-on layered rows),
then screen the plan at the layered rungs (AV2 faster and fast first: they are layered today).
