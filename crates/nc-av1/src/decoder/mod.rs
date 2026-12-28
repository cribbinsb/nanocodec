//! AV1 decoder. Compressed syntax is parsed independently of the encoder;
//! only normative prediction, inverse transform and filtering kernels are
//! shared.
//!
//! Module map:
//! - `instance`: the public [`Decoder`], which runs the decoding process
//!   (`Core`, generic over the sample type: `u8` for 8-bit sequences,
//!   `u16` for 10- and 12-bit ones) the current sequence needs;
//! - `obu`: OBU framing and tile group headers (AV1 §5.3, §5.11.1);
//! - `sequence`, `frame_header`: complete sequence and frame header syntax
//!   (§5.5, §5.9) of the Main, High and Professional profiles;
//! - `subset`: the frame-level gate naming tools the block layer does not
//!   decode yet (the conformance gap list);
//! - `block_size`: the 22 block sizes and `Partition_Subsize`;
//! - `block_info`: the decoder's per-4x4 block state and its contexts;
//! - `motion`, `mv_stack`: the motion store and the reference MV stack
//!   (§7.10.2) of inter blocks;
//! - `availability`: which neighbours intra prediction may read;
//! - `cdf`: the decoder's CDF set;
//! - `transform`, `coefficients`: transform sizes, types and the
//!   coefficient syntax of every transform size;
//! - `tile`: partitions, block syntax and reconstruction;
//! - `deblock`, `cdef`: the loop filters from the decoder's block state;
//! - `restoration`: superres upscaling and loop restoration (§7.16–17);
//! - `film_grain`: film grain synthesis of shown frames (§7.18.3);
//! - analysis (feature `analysis`): block records of each decoded frame
//!   (`Decoder::collect_stats`, `tile::analysis`).
//!
//! Reference slots (§7.20) carry each frame's picture, CDFs and the header
//! state later headers inherit, so layered (hierarchical-P and spatial SVC)
//! streams and their lower operating points decode.
//!
//! Packet loss and reference drift: AV1 frame headers reference slot indices
//! (`0..7`), not frame numbers. If a spatial enhancement (`S1`) frame is lost
//! in transport without being stripped or repaired, a subsequent inter `S1`
//! frame that references the same slot will silently decode against the stale
//! picture still occupying that slot (matching `dav1d` and `libaom`). Avoiding
//! enhancement drift is the transport/encoder's responsibility: receivers strip
//! `S1` until an `S1`-only intra repair or key unit arrives, or report per-layer
//! loss (`Encoder::report_layer_loss`) so the encoder emits an `S1` repair.
use super::{Dsp, PlaneIndex, coeff_cdf_q_ctx};
use crate::cdf::ResetCounters;
use crate::motion_field::{
    MotionField, ProjectionSource, SavedMotion, TemporalField, reference_sides,
};
use crate::segment_id::SegmentMap;
use block_size::{BlockSize, MI_SIZE_LOG2};
use cdf::Cdfs;
use frame_header::{FrameHeader, NUM_REF_FRAMES, PRIMARY_REF_NONE, SlotHeader};
use nc_common::colour::matrix;
use nc_common::decode::{BitReader, DecodeError};
#[cfg(feature = "analysis")]
use nc_common::stream_stats::StreamStats;
use nc_common::{
    Allowance, BitDepth, DecodeLimits, FrameNeeds, Picture, PictureRecycler, ShownPicture,
};
use nc_dsp::Pixel;
use nc_dsp::restoration::Av1LrScratch;
use sequence::Sequence;
use std::sync::Arc;

mod availability;
mod block_info;
use crate::block_size;
mod cdef;
mod cdf;
mod coefficients;
mod deblock;
mod extract;
mod film_grain;
mod frame_header;
mod instance;
mod motion;
mod mv_stack;
mod obu;
pub(crate) mod packet;
mod restoration;
mod sequence;
mod strided;
mod subset;
#[cfg(test)]
mod tests;
mod tile;
mod transform;

pub use extract::{Av1StreamExtractor, ExtractedTemporalUnit, lowest_spatial_operating_point};
pub use instance::Decoder;

/// Luma border of reconstructed (reference) pictures: motion vectors may
/// point this far outside the frame.
const RECON_BORDER: usize = 64;
/// Largest temporal unit accepted: memory for untrusted input.
const MAX_TEMPORAL_UNIT_BYTES: usize = 256 * 1024 * 1024;
/// Highest operating point index an AV1 sequence header can signal
/// (`operating_points_cnt_minus_1` is a 5-bit field, AV1 §5.5.1).
pub const MAX_OPERATING_POINT: u8 = (sequence::MAX_OPERATING_POINTS - 1) as u8;

/// 4x4 and 8x8 units of a 16x16 luma block.
const UNITS_4X4: usize = 16;
const UNITS_8X8: usize = 4;
/// Most bytes of state per 16x16 luma block of the frame being decoded: the
/// deblocking maps, two segment maps, and the CDEF units' flags.
const WORKING_BYTES: usize = UNITS_4X4 * (deblock::UNIT_BYTES + 2) + UNITS_8X8;
/// The same of each frame: its saved motion and segment map.
const FRAME_BYTES: usize = UNITS_8X8 * SavedMotion::UNIT_BYTES + UNITS_4X4;

/// A decoded frame as kept in reference slots.
#[derive(Debug)]
struct SavedFrame<T: Pixel> {
    picture: Picture<T>,
    cdfs: Cdfs,
    header: SlotHeader,
    spatial_id: u8,
    /// The vectors kept for temporal prediction (empty unless the
    /// sequence uses it).
    motion: SavedMotion,
    /// The segment map later frames may keep or predict from (`None`: the
    /// frame did not enable segmentation, every id 0).
    segments: Option<Arc<SegmentMap>>,
}

/// The decoding process of one sample type (`docs/handoff/high-bit-depth.md`):
/// `u8` decodes 8-bit sequences, `u16` 10- and 12-bit ones; [`Decoder`] holds the
/// one the current sequence needs. One temporal unit (low-overhead OBU
/// format, as in IVF) in, the frame it shows out.
#[derive(Debug)]
pub(crate) struct Core<T: Pixel> {
    sequence: Option<Sequence>,
    slots: [Option<Arc<SavedFrame<T>>>; NUM_REF_FRAMES],
    /// `RefValid` (§7.20): with frame ids, a slot whose frame is further
    /// back than a delta can name is invalid until refreshed, so a stale
    /// slot cannot match a later id after the ids wrap.
    ref_valid: [bool; NUM_REF_FRAMES],
    dsp: Dsp,
    /// Released pictures: replaced references and outputs the caller
    /// returns ([`Decoder::recycle`]) become later reconstructions and
    /// outputs. Decoding writes every sample of the coded area before
    /// reading it, so their stale samples never reach the output.
    pictures: PictureRecycler<T>,
    /// The block layer's per-frame state, reused by every frame.
    maps: tile::FrameMaps<T>,
    /// The buffer of the current frame's projected motion field.
    field: MotionField,
    /// Loop restoration's window and row buffers, reused by every frame.
    restoration: Av1LrScratch<T>,
    /// The frame the last successful [`Decoder::decode_shown`] showed,
    /// held until the next decode.
    shown: Option<Arc<SavedFrame<T>>>,
    /// That frame with film grain (§7.18.3), when its parameters apply
    /// grain: what is shown in its place (references stay grain-free).
    grain: Option<Picture<T>>,
    /// Whether shown frames get the film grain their parameters signal.
    /// Off shows the grain-free picture, as `aomdec --skip-film-grain` and
    /// `dav1d --filmgrain 0` do: what quality is scored on, since the grain
    /// is noise by design.
    apply_film_grain: bool,
    /// The unit being decoded is shown to nobody ([`Self::decode_unshown`]).
    unshown: bool,
    /// The caller's limits, and what the pictures and block state take of them.
    allowance: Allowance,
    /// Selected operating point index into the sequence header's
    /// `operating_point_idc[]` table (`0` = highest quality, AV1 §7.18).
    operating_point: u8,
    /// `spatial_id` of the latest frame shown across `decode_shown`,
    /// `decode_with_layer` or `decode`.
    last_spatial_id: Option<u8>,
}
impl<T: Pixel> Default for Core<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// A frame whose tile groups are still arriving: its header and the
/// coded tiles so far.
struct PendingFrame<'a> {
    header: FrameHeader,
    spatial_id: u8,
    tiles: Vec<&'a [u8]>,
}

impl<'a> PendingFrame<'a> {
    /// Add the tiles of the tile group in `data`, which must continue
    /// from the last tile added (§7.5: tile groups in order).
    fn add_group(&mut self, data: &'a [u8]) -> Result<(), DecodeError> {
        let info = &self.header.tiles;
        let group = obu::tile_group(data, info)?;
        if group.start != self.tiles.len() {
            return Err(DecodeError::Malformed("AV1 tile group out of order"));
        }
        self.tiles.extend(group.tiles(info.tile_size_bytes)?);
        Ok(())
    }
    /// Every tile of the frame has arrived.
    fn complete(&self) -> bool {
        self.tiles.len() == self.header.tiles.count()
    }
}

/// The motion field (§7.9) of the frame of `header`, in the buffer
/// `field`: it projects from the references' kept vectors one superblock
/// row at a time, as the tiles decode (none when the frame does not use
/// them).
fn temporal_field<'a, T: Pixel>(
    field: &'a mut MotionField,
    header: &FrameHeader,
    seq: &Sequence,
    references: &'a [Option<Arc<SavedFrame<T>>>; frame_header::TOTAL_REFS],
) -> TemporalField<'a> {
    let sources = std::array::from_fn(|name| {
        references[name]
            .as_ref()
            .filter(|_| header.use_ref_frame_mvs)
            .map(|saved| ProjectionSource {
                order_hint: saved.header.order_hint,
                ref_order_hints: &saved.header.ref_order_hints,
                motion: (!saved.header.frame_type.is_intra()).then_some(&saved.motion),
            })
    });
    let mi = (header.size.mi_cols(), header.size.mi_rows());
    field.resize(mi);
    TemporalField::new(field, seq.order_hint_bits, mi, header.order_hint, &sources)
}

impl<T: Pixel> Core<T> {
    /// The decoder of a sequence of another sample type, carrying the
    /// caller's settings (operating point, film grain, analysis) over; no
    /// sequence, references or shown frame. Takes `&mut self` because the
    /// analysis build moves the statistics over.
    fn successor<U: Pixel>(&mut self) -> Core<U> {
        let mut next = Core::<U>::within(std::mem::take(&mut self.allowance));
        next.operating_point = self.operating_point;
        next.apply_film_grain = self.apply_film_grain;
        next.last_spatial_id = self.last_spatial_id;
        #[cfg(feature = "analysis")]
        {
            next.maps.stats = self.maps.stats.take();
        }
        next
    }

    /// Forget every frame; the sequence and the caller's settings stay.
    fn restart(&mut self) {
        self.release_shown();
        for frame in self.slots.iter_mut().filter_map(Option::take) {
            if let Ok(frame) = Arc::try_unwrap(frame) {
                self.pictures.give(frame.picture);
            }
        }
        self.ref_valid = [true; NUM_REF_FRAMES];
        self.last_spatial_id = None;
    }

    /// Whether the active sequence is monochrome.
    fn is_monochrome(&self) -> bool {
        self.sequence.is_some_and(|s| s.mono_chrome)
    }

    /// The active sequence's `BitDepth` (8 before the first one).
    fn bit_depth(&self) -> BitDepth {
        self.sequence.map_or(BitDepth::EIGHT, |s| s.bit_depth)
    }

    /// The samples' bit depth: 8 in the `u8` instance, else the sequence's.
    fn depth(&self) -> BitDepth {
        tile::depth_of::<T>(self.bit_depth())
    }

    /// Start without sequence information or reference pictures.
    #[must_use]
    pub fn new() -> Self {
        Self::within(Allowance::default())
    }

    /// [`Self::new`], keeping to `allowance`.
    fn within(allowance: Allowance) -> Self {
        Self {
            sequence: None,
            slots: std::array::from_fn(|_| None),
            ref_valid: [true; NUM_REF_FRAMES],
            dsp: Dsp::new(),
            pictures: PictureRecycler::charging(allowance.memory()),
            allowance,
            maps: tile::FrameMaps::new(),
            field: MotionField::default(),
            restoration: Av1LrScratch::default(),
            shown: None,
            grain: None,
            apply_film_grain: true,
            unshown: false,
            operating_point: 0,
            last_spatial_id: None,
        }
    }

    /// Start collecting coding-tool analysis into `stats` (block records,
    /// and per-frame tallies unless [`StreamStats::records_only`]) from the
    /// next frame on. Decoding is unchanged.
    #[cfg(feature = "analysis")]
    pub fn collect_stats(&mut self, stats: StreamStats) {
        self.maps.stats = Some(stats);
    }

    /// The analysis collected so far, if enabled: the block records of the
    /// last decoded frame and the tallies of every completed one.
    #[cfg(feature = "analysis")]
    #[must_use]
    pub fn stats(&self) -> Option<&StreamStats> {
        self.maps.stats.as_ref()
    }

    /// Complete the analysis and hand it over; collection stops.
    #[cfg(feature = "analysis")]
    pub fn take_stats(&mut self) -> Option<StreamStats> {
        let mut stats = self.maps.stats.take()?;
        stats.finish();
        Some(stats)
    }
    /// Show frames with (`true`, the default) or without the film grain
    /// their parameters signal; references are grain-free either way.
    pub fn set_film_grain(&mut self, apply: bool) {
        self.apply_film_grain = apply;
    }
    /// Keep to `limits` from the next frame on.
    pub fn set_limits(&mut self, limits: DecodeLimits) {
        self.allowance.set_limits(limits);
    }

    /// Earlier frames the reference slots hold.
    fn kept_frames(&self) -> usize {
        let mut buffers: Vec<_> = self.slots.iter().flatten().map(Arc::as_ptr).collect();
        buffers.sort_unstable();
        buffers.dedup();
        buffers.len()
    }
    /// Select the operating point (`0`..=`operating_points_cnt_minus_1`, at
    /// most [`MAX_OPERATING_POINT`], default `0` = highest quality, AV1 §7.18,
    /// §6.4.1). OBUs whose `(temporal_id, spatial_id)` falls outside the
    /// operating point's `operating_point_idc` mask are discarded without
    /// decoding.
    ///
    /// # Errors
    /// Returns [`DecodeError::Unsupported`] if `operating_point > MAX_OPERATING_POINT`
    /// or, once a sequence header has been decoded, if `operating_point` is
    /// outside `0..operating_points_cnt`.
    pub fn set_operating_point(&mut self, operating_point: u8) -> Result<(), DecodeError> {
        if operating_point > MAX_OPERATING_POINT {
            return Err(DecodeError::Unsupported("AV1 operating point out of range"));
        }
        if let Some(seq) = &mut self.sequence {
            let op = usize::from(operating_point);
            if op >= seq.operating_point_count {
                return Err(DecodeError::Unsupported("AV1 operating point out of range"));
            }
            seq.operating_point_idc = seq.operating_points[op].idc;
        }
        self.operating_point = operating_point;
        Ok(())
    }
    /// Active operating point index (`0` by default).
    #[must_use]
    pub fn operating_point(&self) -> u8 {
        self.operating_point
    }
    /// Return a picture [`Decoder::decode`] produced once the caller is done
    /// with it, so a later frame reuses its buffer instead of allocating.
    pub fn recycle(&mut self, picture: Picture<T>) {
        self.pictures.give(picture);
    }
    /// Colour signalling of the active sequence header (`None` before the
    /// first one).
    #[must_use]
    pub fn colour(&self) -> Option<nc_common::ColourInfo> {
        self.sequence.as_ref().map(|s| s.colour)
    }
    /// Maximum frame dimensions (`max_frame_width`, `max_frame_height`) of the
    /// active sequence header (`None` before the first one).
    #[must_use]
    pub fn max_frame_size(&self) -> Option<(usize, usize)> {
        self.sequence
            .as_ref()
            .map(|s| (s.max_frame_width, s.max_frame_height))
    }
    /// `spatial_id` (`0` on single-layer or base-layer TUs, `1` on enhancement
    /// TUs) of the latest shown frame.
    #[must_use]
    pub fn shown_spatial_id(&self) -> Option<u8> {
        self.last_spatial_id
    }
    /// Decode one temporal unit and return `(picture, spatial_id)` for the
    /// highest spatial layer shown in the selected operating point, or `None`
    /// when every frame OBU in the unit belonged to a dropped temporal/spatial
    /// layer (`AV1 §7.18`). When `Ok(None)` or `Err` is returned, the
    /// previously shown picture ([`Decoder::shown`]) is retained.
    ///
    /// # Errors
    /// As [`Decoder::decode`].
    pub fn decode_with_layer(
        &mut self,
        temporal_unit: &[u8],
    ) -> Result<Option<(Picture<T>, u8)>, DecodeError> {
        let Some(saved) = self.decode_unit(temporal_unit)? else {
            return Ok(None);
        };
        let grain = self.add_grain(&saved)?;
        let view = match &grain {
            Some(g) => frame_window(g, &saved.header.size),
            None => visible(&saved),
        };
        let mut output =
            self.pictures
                .take_with_format(view.width(), view.height(), view.chroma_format(), 0)?;
        view.copy_to(&mut output);
        let spatial_id = saved.spatial_id;
        self.release_shown();
        self.last_spatial_id = Some(spatial_id);
        self.grain = grain;
        self.shown = Some(saved);
        Ok(Some((output, spatial_id)))
    }
    /// Decode one temporal unit and return `(picture, spatial_id)` for every
    /// shown spatial layer in the selected operating point in OBU order (matching
    /// `dav1d --alllayers 1` and `aomdec --all-layers`). When the operating
    /// point drops every OBU in the unit (`Ok(vec![])`) or decoding fails,
    /// [`Decoder::shown`] is retained.
    ///
    /// # Errors
    /// As [`Decoder::decode`].
    pub fn decode_all_layers(
        &mut self,
        temporal_unit: &[u8],
    ) -> Result<Vec<(Picture<T>, u8)>, DecodeError> {
        let frames = self.decode_unit_frames(temporal_unit, true)?;
        let mut outputs = Vec::with_capacity(frames.len());
        let mut last_state = None;
        for saved in frames {
            let grain = self.add_grain(&saved)?;
            let view = match &grain {
                Some(g) => frame_window(g, &saved.header.size),
                None => visible(&saved),
            };
            let mut output = self.pictures.take_with_format(
                view.width(),
                view.height(),
                view.chroma_format(),
                0,
            )?;
            view.copy_to(&mut output);
            outputs.push((output, saved.spatial_id));
            if let Some((_, Some(prev_grain))) = last_state.replace((saved, grain)) {
                self.pictures.give(prev_grain);
            }
        }
        if let Some((saved, grain)) = last_state {
            self.release_shown();
            self.last_spatial_id = Some(saved.spatial_id);
            self.grain = grain;
            self.shown = Some(saved);
        }
        Ok(outputs)
    }
    /// Decode one temporal unit and show its frame (at [`Core::shown`]),
    /// returning whether the unit showed a new
    /// frame (`false` when the selected operating point dropped all of it).
    ///
    /// # Errors
    /// As [`Decoder::decode`].
    pub fn decode_and_show(&mut self, temporal_unit: &[u8]) -> Result<bool, DecodeError> {
        let Some(saved) = self.decode_unit(temporal_unit)? else {
            return Ok(false);
        };
        let grain = self.add_grain(&saved)?;
        self.release_shown();
        self.last_spatial_id = Some(saved.spatial_id);
        self.grain = grain;
        self.shown = Some(saved);
        Ok(true)
    }

    /// Decode a temporal unit whose picture nobody wants, for the frames that
    /// refer to it: a frame that refreshes no slot is skipped, and the others
    /// get no film grain. Nothing is shown afterwards.
    ///
    /// # Errors
    /// As [`Decoder::decode_any_depth`].
    pub fn decode_unshown(&mut self, temporal_unit: &[u8]) -> Result<(), DecodeError> {
        self.release_shown();
        self.unshown = true;
        let decoded = self.decode_unit(temporal_unit);
        self.unshown = false;
        self.shown = decoded?;
        self.release_shown();
        Ok(())
    }

    /// The visible samples (the upscaled frame size) of the frame the last
    /// successful [`Decoder::decode_shown`] or [`Decoder::decode_with_layer`]
    /// showed.
    #[must_use]
    pub fn shown(&self) -> Option<ShownPicture<'_, T>> {
        let saved = self.shown.as_deref()?;
        Some(match &self.grain {
            Some(grain) => frame_window(grain, &saved.header.size),
            None => visible(saved),
        })
    }

    /// `saved` with film grain added (§7.18.3), or `None` when its
    /// parameters apply none or grain is switched off.
    fn add_grain(&mut self, saved: &SavedFrame<T>) -> Result<Option<Picture<T>>, DecodeError> {
        let params = &saved.header.film_grain;
        if !self.apply_film_grain || !params.apply_grain {
            return Ok(None);
        }
        let size = (saved.header.size.upscaled_width, saved.header.size.height);
        let format = saved.picture.chroma_format();
        let mut output = self.pictures.take_with_format(size.0, size.1, format, 0)?;
        let kernels = self.dsp.at(self.depth());
        let mc_identity = self.sequence.is_some_and(|seq| {
            seq.colour
                .description
                .is_some_and(|d| d.matrix == matrix::IDENTITY)
        });
        film_grain::apply(
            kernels,
            (params, mc_identity),
            &saved.picture,
            size,
            &mut output,
        )?;
        Ok(Some(output))
    }

    /// Drop the hold on the shown frame; its picture is reused once no
    /// slot holds it either.
    fn release_shown(&mut self) {
        if let Some(grain) = self.grain.take() {
            self.pictures.give(grain);
        }
        if let Some(frame) = self.shown.take().and_then(|f| Arc::try_unwrap(f).ok()) {
            self.pictures.give(frame.picture);
        }
    }

    /// The frame one temporal unit shows (`None` only when every frame OBU in
    /// the unit was filtered out by `operating_point_idc`, `AV1 §7.18`, or had
    /// `show_frame == 0`).
    fn decode_unit(
        &mut self,
        temporal_unit: &[u8],
    ) -> Result<Option<Arc<SavedFrame<T>>>, DecodeError> {
        Ok(self.decode_unit_frames(temporal_unit, false)?.pop())
    }

    /// All shown frames in `temporal_unit` (when `all_layers` is `true`) or
    /// only the final shown frame (when `all_layers` is `false`). A failed
    /// unit keeps the slots' `RefValid` as they were: its frame header may
    /// have marked them (§7.20) from a `current_frame_id` that garbage or a
    /// damaged frame carried, and the next good frame would then be refused.
    fn decode_unit_frames(
        &mut self,
        temporal_unit: &[u8],
        all_layers: bool,
    ) -> Result<Vec<Arc<SavedFrame<T>>>, DecodeError> {
        let ref_valid = self.ref_valid;
        let frames = self.decode_unit_frames_inner(temporal_unit, all_layers);
        if frames.is_err() {
            self.ref_valid = ref_valid;
        }
        frames
    }

    /// [`Decoder::decode_unit_frames`] without the rollback.
    fn decode_unit_frames_inner(
        &mut self,
        temporal_unit: &[u8],
        all_layers: bool,
    ) -> Result<Vec<Arc<SavedFrame<T>>>, DecodeError> {
        if temporal_unit.len() > MAX_TEMPORAL_UNIT_BYTES {
            return Err(DecodeError::Unsupported("AV1 temporal unit size limit"));
        }
        let mut shown: Vec<Arc<SavedFrame<T>>> = Vec::new();
        let mut dropped_or_unshown = false;
        let mut pending: Option<PendingFrame> = None;
        for unit in obu::split(temporal_unit)? {
            if unit.has_extension
                && !matches!(
                    unit.kind,
                    obu::OBU_SEQUENCE_HEADER | obu::OBU_TEMPORAL_DELIMITER
                )
                && let Some(seq) = &self.sequence
                && !seq.in_operating_point(unit.layer.temporal, unit.layer.spatial)
            {
                dropped_or_unshown = true;
                continue;
            }
            match unit.kind {
                obu::OBU_SEQUENCE_HEADER => self.sequence_header(unit.payload)?,
                obu::OBU_FRAME_HEADER | obu::OBU_REDUNDANT_FRAME_HEADER | obu::OBU_FRAME => {
                    if pending.is_some() {
                        // A redundant copy of the header being decoded.
                        continue;
                    }
                    // No sequence header yet: the key frame carrying it was lost.
                    let seq = self.sequence.ok_or(DecodeError::MissingKey)?;
                    let mut r = BitReader::new(unit.payload);
                    let header =
                        frame_header::parse(&mut r, &seq, &self.slot_headers(), unit.layer)?;
                    let size = (header.size.upscaled_width, header.size.height);
                    if self.allowance.limits().picture_samples.is_none() {
                        sequence::check_frame_size(size)?;
                    }
                    if let Some(index) = header.show_existing {
                        let existing = self.show_existing(index, &header)?;
                        if !all_layers
                            && let Some(prev) = shown.pop()
                            && let Ok(unused) = Arc::try_unwrap(prev)
                        {
                            self.pictures.give(unused.picture);
                        }
                        shown.push(existing);
                        continue;
                    }
                    if let Some(ids) = seq.frame_ids {
                        self.mark_ref_frames(header.current_frame_id, ids);
                    }
                    let mut frame = PendingFrame {
                        header,
                        spatial_id: unit.layer.spatial,
                        tiles: Vec::new(),
                    };
                    if unit.kind == obu::OBU_FRAME {
                        r.align_zero()?;
                        frame.add_group(r.remaining_bytes()?)?;
                    }
                    pending = Some(frame);
                }
                obu::OBU_TILE_GROUP => {
                    pending
                        .as_mut()
                        .ok_or(DecodeError::Malformed(
                            "AV1 tile group without frame header",
                        ))?
                        .add_group(unit.payload)?;
                }
                obu::OBU_TILE_LIST => return Err(DecodeError::Unsupported("AV1 tile list OBUs")),
                // Temporal delimiters, metadata, padding and reserved types
                // (ignored, §6.2.2) carry nothing to decode.
                _ => {}
            }
            if let Some(frame) = pending.take_if(|p| p.complete()) {
                if self.unshown && frame.header.refresh_frame_flags == 0 {
                    // No later frame can refer to it or inherit its state
                    // (both only through slots, §7.20).
                    dropped_or_unshown = true;
                    continue;
                }
                if let Some(new_shown) =
                    self.decode_frame(&frame.header, frame.spatial_id, &frame.tiles)?
                {
                    if !all_layers
                        && let Some(prev) = shown.pop()
                        && let Ok(unused) = Arc::try_unwrap(prev)
                    {
                        self.pictures.give(unused.picture);
                    }
                    shown.push(new_shown);
                } else {
                    dropped_or_unshown = true;
                }
            }
        }
        if pending.is_some() {
            return Err(DecodeError::Malformed("AV1 frame missing tile group"));
        }
        if !shown.is_empty() || dropped_or_unshown {
            Ok(shown)
        } else {
            Err(DecodeError::Malformed("AV1 temporal unit shows no frame"))
        }
    }

    /// A sequence header: a changed one starts a new coded video sequence,
    /// whose references are no longer valid. Its depth must be this
    /// instance's ([`Decoder`] picks the instance before).
    fn sequence_header(&mut self, payload: &[u8]) -> Result<(), DecodeError> {
        let mut seq = sequence::parse(payload)?;
        if !instance::fits::<T>(seq.bit_depth) {
            return Err(DecodeError::Unsupported(
                "AV1 bit depth of another instance",
            ));
        }
        let op = usize::from(self.operating_point);
        if op >= seq.operating_point_count {
            return Err(DecodeError::Unsupported("AV1 operating point out of range"));
        }
        seq.operating_point_idc = seq.operating_points[op].idc;
        if self.sequence != Some(seq) {
            self.slots.fill(None);
            self.sequence = Some(seq);
        }
        Ok(())
    }

    fn slot_headers(&self) -> [Option<&SlotHeader>; NUM_REF_FRAMES] {
        std::array::from_fn(|i| {
            self.slots[i]
                .as_deref()
                .filter(|_| self.ref_valid[i])
                .map(|s| &s.header)
        })
    }

    /// `mark_ref_frames()` (§7.20) for a frame with `current_frame_id`
    /// `current`: slots more than `2^delta` frames back become invalid.
    fn mark_ref_frames(&mut self, current: u32, ids: sequence::FrameIdLengths) {
        let range = 1 << ids.id;
        for (valid, slot) in self.ref_valid.iter_mut().zip(&self.slots) {
            if let Some(slot) = slot
                && (current + range - slot.header.frame_id) % range > (1 << ids.delta)
            {
                *valid = false;
            }
        }
    }

    /// The inter tools of the frame of `header`.
    ///
    /// # Errors
    /// A reference more than twice the frame's size or under a sixteenth
    /// (§7.11.3.3).
    fn inter_tools(
        header: &FrameHeader,
        seq: &Sequence,
        references: &[Option<Arc<SavedFrame<T>>>; frame_header::TOTAL_REFS],
    ) -> Result<tile::InterTools, DecodeError> {
        let mut scales = [None; frame_header::TOTAL_REFS];
        for (scale, saved) in scales.iter_mut().zip(references) {
            if let Some(saved) = saved {
                let size = &saved.header.size;
                *scale = tile::scale_sizes(
                    (size.upscaled_width, size.height),
                    (header.size.width, header.size.height),
                )?;
            }
        }
        Ok(tile::InterTools {
            interpolation_filter: header.interpolation_filter,
            switchable_motion_mode: header.is_motion_mode_switchable,
            allow_warped_motion: header.allow_warped_motion,
            interintra: seq.enable_interintra_compound,
            dual_filter: seq.enable_dual_filter,
            masked_compound: seq.enable_masked_compound,
            jnt_comp: seq.enable_jnt_comp,
            use_ref_frame_mvs: header.use_ref_frame_mvs,
            ref_offsets: std::array::from_fn(|name| {
                frame_header::relative_distance(seq, header.order_hint, header.order_hints[name])
            }),
            saved_sides: seq.enable_ref_frame_mvs.then(|| {
                reference_sides(seq.order_hint_bits, header.order_hint, &header.order_hints)
            }),
            scales,
        })
    }

    /// The reference frames of an inter frame by reference name (index 0,
    /// `INTRA_FRAME`, empty); none for intra frames.
    ///
    /// # Errors
    /// An empty slot.
    fn references(
        &self,
        header: &FrameHeader,
    ) -> Result<[Option<Arc<SavedFrame<T>>>; frame_header::TOTAL_REFS], DecodeError> {
        let mut references: [Option<Arc<SavedFrame<T>>>; frame_header::TOTAL_REFS] =
            Default::default();
        if header.frame_type.is_intra() {
            return Ok(references);
        }
        for (name, &index) in header.ref_frame_idx.iter().enumerate() {
            references[name + 1] = Some(Arc::clone(self.slot(index)?));
        }
        Ok(references)
    }

    fn slot(&self, index: u8) -> Result<&Arc<SavedFrame<T>>, DecodeError> {
        self.slots[usize::from(index)]
            .as_ref()
            .ok_or(DecodeError::MissingReference)
    }

    /// `show_existing_frame` (§7.21): output a slot; a key frame shown this
    /// way also refreshes every slot.
    fn show_existing(
        &mut self,
        index: usize,
        header: &FrameHeader,
    ) -> Result<Arc<SavedFrame<T>>, DecodeError> {
        let saved = Arc::clone(self.slot(index as u8)?);
        if header.refresh_frame_flags != 0 {
            self.refresh(&saved, header.refresh_frame_flags);
        }
        Ok(saved)
    }

    /// Check a frame of `size` against the caller's limits before anything is
    /// allocated for it.
    fn admit(&mut self, size: (usize, usize)) -> Result<(), DecodeError> {
        self.allowance.admit(&FrameNeeds {
            size,
            default_samples: sequence::MAX_PICTURE_SIZE as u64,
            kept_frames: self.kept_frames(),
            working_bytes: WORKING_BYTES,
            frame_bytes: FRAME_BYTES,
        })
    }

    /// Decode one frame from its coded tiles; returns it if shown.
    fn decode_frame(
        &mut self,
        header: &FrameHeader,
        spatial_id: u8,
        tiles: &[&[u8]],
    ) -> Result<Option<Arc<SavedFrame<T>>>, DecodeError> {
        let params = subset::frame_parameters(header);
        let seq = self
            .sequence
            .ok_or(DecodeError::Malformed("AV1 frame before sequence header"))?;
        self.admit((header.size.upscaled_width, header.size.height))?;
        let superblock = if seq.use_128x128_superblock {
            BlockSize::BLOCK_128X128
        } else {
            BlockSize::BLOCK_64X64
        };
        let references = self.references(header)?;
        let inter_tools = Self::inter_tools(header, &seq, &references)?;
        let cdfs = Box::new(if header.primary_ref_frame == PRIMARY_REF_NONE {
            Cdfs::new(coeff_cdf_q_ctx(params.base_q_idx))
        } else {
            let primary = header.ref_frame_idx[usize::from(header.primary_ref_frame)];
            self.slot(primary)?.cdfs.clone()
        });
        // Without the frame-end update (§7.4 `disable_frame_end_update_cdf`)
        // the slots keep the CDFs the frame started from.
        let start_cdfs = header.disable_frame_end_update_cdf.then(|| cdfs.clone());
        // Blocks cover whole 8x8 units beyond the frame size (§7.21).
        let (coded_width, coded_height) = super::coded_picture_size(params.width, params.height);
        let coded = subset::FrameParameters {
            width: coded_width,
            height: coded_height,
            ..params
        };
        let recon = self.pictures.take_with_format(
            coded_width,
            coded_height,
            seq.chroma_format,
            RECON_BORDER,
        )?;
        let previous_segments =
            self.previous_segments(header, &params, (coded_width, coded_height))?;
        let temporal = temporal_field(&mut self.field, header, &seq, &references);
        let depth = tile::depth_of::<T>(seq.bit_depth);
        let mut state = tile::FrameDecoder::new(
            coded,
            cdfs,
            &self.dsp,
            std::array::from_fn(|name| references[name].as_ref().map(|saved| &saved.picture)),
            recon,
            &mut self.maps,
            tile::SequenceTools {
                superblock,
                filter_intra: seq.enable_filter_intra,
                intra_edge_filter: seq.enable_intra_edge_filter,
                cdef: seq.enable_cdef,
                mono_chrome: seq.mono_chrome,
                chroma_format: seq.chroma_format,
                bit_depth: seq.bit_depth,
            },
            inter_tools,
            temporal,
        );
        state.previous_segments = previous_segments;
        state.tiles(&header.tiles, tiles, !header.disable_cdf_update)?;
        // The post-decode filters (§7.14–7.17): deblocking, CDEF,
        // superres, loop restoration, which also reads deblocked rows.
        state.deblock();
        let boundaries = state
            .restoration
            .as_ref()
            .map(|_| {
                restoration::StripeBoundaries::save(&state.recon, &header.size, depth, &self.dsp)
            })
            .transpose()?;
        state.cdef();
        let tile::FrameDecoder {
            recon,
            cdfs,
            restoration: units,
            saved_motion,
            ..
        } = state;
        let mut recon = self.upscale(recon, &header.size, depth)?;
        if let (Some(boundaries), Some(units)) = (&boundaries, &units) {
            restoration::apply(
                (self.dsp.at(depth), &mut self.restoration),
                &mut recon,
                boundaries,
                units.units(),
                &header.size,
            )?;
        }
        finish_reference(&mut recon, seq.mono_chrome, &header.size, depth);
        let saved = Arc::new(SavedFrame {
            picture: recon,
            cdfs: start_cdfs.map_or_else(|| cdfs.saved(), |start| *start),
            header: slot_header(header),
            spatial_id,
            motion: saved_motion.unwrap_or_default(),
            segments: params.segments.map(|_| self.maps.segments.clone().into()),
        });
        // Our hold on the references ends here, so a slot the refresh
        // replaces can hand its picture back for reuse instead of freeing
        // it (with the hold, every frame allocated and zeroed a new one).
        drop(references);
        self.refresh(&saved, header.refresh_frame_flags);
        if header.show_frame {
            return Ok(Some(saved));
        }
        if let Ok(unused) = Arc::try_unwrap(saved) {
            self.pictures.give(unused.picture);
        }
        Ok(None)
    }

    /// `load_previous_segment_ids` (§7.20): the primary reference's segment
    /// map, when the frame enables segmentation and the map covers its
    /// `coded` size (else every previous id is 0).
    fn previous_segments(
        &self,
        header: &FrameHeader,
        params: &subset::FrameParameters,
        (width, height): (usize, usize),
    ) -> Result<Option<Arc<SegmentMap>>, DecodeError> {
        if params.segments.is_none() || header.primary_ref_frame == PRIMARY_REF_NONE {
            return Ok(None);
        }
        let primary = header.ref_frame_idx[usize::from(header.primary_ref_frame)];
        let mi = (width >> MI_SIZE_LOG2, height >> MI_SIZE_LOG2);
        Ok(self
            .slot(primary)?
            .segments
            .clone()
            .filter(|map| map.covers(mi)))
    }

    /// The frame `coded` (after CDEF) at its upscaled width (§7.16): itself
    /// without superres, else a new picture, `coded` going back for reuse.
    fn upscale(
        &mut self,
        coded: Picture<T>,
        size: &frame_header::FrameSize,
        depth: BitDepth,
    ) -> Result<Picture<T>, DecodeError> {
        if size.width == size.upscaled_width {
            return Ok(coded);
        }
        let (width, height) = super::coded_picture_size(size.upscaled_width, size.height);
        let format = coded.chroma_format();
        let mut upscaled = self
            .pictures
            .take_with_format(width, height, format, RECON_BORDER)?;
        restoration::superres_upscale(&coded, size, &mut upscaled, depth, &self.dsp)?;
        self.pictures.give(coded);
        Ok(upscaled)
    }

    /// Keep `saved` in the slots `refresh` names (§7.20); pictures no slot
    /// holds any more are released for reuse.
    fn refresh(&mut self, saved: &Arc<SavedFrame<T>>, refresh: u8) {
        for (slot, held) in self.slots.iter_mut().enumerate() {
            if refresh & (1 << slot) != 0 {
                self.ref_valid[slot] = true;
            }
            if refresh & (1 << slot) != 0
                && let Some(replaced) = held.replace(Arc::clone(saved))
                && let Ok(frame) = Arc::try_unwrap(replaced)
            {
                self.pictures.give(frame.picture);
            }
        }
    }

    /// Test hook: overwrite every reference picture with `value`, as a
    /// decoder that lost a frame would hold wrong references.
    #[cfg(test)]
    pub(crate) fn corrupt_references(&mut self, value: u8) {
        for slot in self.slots.iter_mut().flatten() {
            let mut picture = slot.picture.clone();
            for plane in PlaneIndex::ALL {
                picture
                    .plane_mut(plane)
                    .view_mut()
                    .fill(T::from_i32(i32::from(value)));
            }
            picture.extend_borders();
            *slot = Arc::new(SavedFrame {
                picture,
                cdfs: slot.cdfs.clone(),
                header: slot.header.clone(),
                spatial_id: slot.spatial_id,
                motion: slot.motion.clone(),
                segments: slot.segments.clone(),
            });
        }
    }

    /// Test hook: the block-layer parameters of the frame in `temporal_unit`,
    /// parsed against the current state (and its own sequence header).
    #[cfg(test)]
    fn peek_header(&self, temporal_unit: &[u8]) -> subset::FrameParameters {
        let mut seq = self.sequence;
        for unit in obu::split(temporal_unit).unwrap() {
            match unit.kind {
                obu::OBU_SEQUENCE_HEADER => seq = Some(sequence::parse(unit.payload).unwrap()),
                obu::OBU_FRAME => {
                    let mut r = BitReader::new(unit.payload);
                    let header = frame_header::parse(
                        &mut r,
                        &seq.unwrap(),
                        &self.slot_headers(),
                        unit.layer,
                    )
                    .unwrap();
                    return subset::frame_parameters(&header);
                }
                _ => {}
            }
        }
        panic!("temporal unit without a frame");
    }
}

/// Make the decoded `recon` of a frame of `size` a reference and output
/// picture: mid-grey chroma for a monochrome sequence (§7.18 output
/// process: `1 << (BitDepth - 1)`), samples beyond the frame repeating its
/// edge (references clamp to the frame size, §7.11.3.3) and the borders.
fn finish_reference<T: Pixel>(
    recon: &mut Picture<T>,
    mono_chrome: bool,
    size: &frame_header::FrameSize,
    depth: BitDepth,
) {
    if mono_chrome {
        for plane in [PlaneIndex::U, PlaneIndex::V] {
            recon
                .plane_mut(plane)
                .view_mut()
                .fill(T::from_i32(depth.mid()));
        }
    }
    let (width, height) = (size.upscaled_width, size.height);
    if (recon.width(), recon.height()) != (width, height) {
        recon.replicate_beyond(width, height);
    }
    recon.extend_borders();
}

/// What a slot keeps of `h` for later frame headers (§7.20).
fn slot_header(h: &FrameHeader) -> SlotHeader {
    SlotHeader {
        frame_id: h.current_frame_id,
        frame_type: h.frame_type,
        size: h.size,
        order_hint: h.order_hint,
        ref_order_hints: h.order_hints,
        showable: h.showable_frame,
        global_motion: h.global_motion,
        loop_filter_deltas: h.loop_filter.deltas,
        segmentation: h.segmentation.features,
        film_grain: h.film_grain,
    }
}

/// The visible samples of a decoded frame: its upscaled size, from the
/// top left of the (8x8-padded) picture.
fn visible<T: Pixel>(saved: &SavedFrame<T>) -> ShownPicture<'_, T> {
    frame_window(&saved.picture, &saved.header.size)
}

/// The visible samples (the upscaled frame size) of `picture`.
fn frame_window<'a, T: Pixel>(
    picture: &'a Picture<T>,
    size: &frame_header::FrameSize,
) -> ShownPicture<'a, T> {
    ShownPicture::window(picture, (0, 0), (size.upscaled_width, size.height))
        .expect("the picture covers the frame")
}

/// The temporal layer of an emitted temporal unit: its frame OBU's
/// `temporal_id` (0 without an extension header), what operating-point
/// selection (§7.18) compares against the layers it keeps.
///
/// # Errors
///
/// Malformed OBU framing, or a temporal unit without a frame.
pub fn temporal_unit_layer(temporal_unit: &[u8]) -> Result<u8, DecodeError> {
    obu::split(temporal_unit)?
        .into_iter()
        .find(|unit| matches!(unit.kind, obu::OBU_FRAME | obu::OBU_FRAME_HEADER))
        .map(|unit| unit.layer.temporal)
        .ok_or(DecodeError::Malformed("temporal unit without a frame"))
}

/// Every coded frame's `(temporal_id, spatial_id)` in `temporal_unit`, in OBU
/// order (AV1 §5.3.3).
///
/// # Errors
///
/// Malformed OBU framing, or a temporal unit without a frame.
pub fn temporal_unit_layers(temporal_unit: &[u8]) -> Result<Vec<(u8, u8)>, DecodeError> {
    let layers: Vec<(u8, u8)> = obu::split(temporal_unit)?
        .into_iter()
        .filter(|unit| matches!(unit.kind, obu::OBU_FRAME | obu::OBU_FRAME_HEADER))
        .map(|unit| (unit.layer.temporal, unit.layer.spatial))
        .collect();
    if layers.is_empty() {
        return Err(DecodeError::Malformed("temporal unit without a frame"));
    }
    Ok(layers)
}

/// Rebuild `temporal_unit` keeping every layer-shared OBU (temporal delimiter,
/// sequence header) and only the extension OBUs where `keep(temporal_id,
/// spatial_id)` returns `true` (AV1 §7.18 / RTP selective forwarding).
///
/// # Errors
///
/// Malformed OBU framing.
pub fn filter_temporal_unit_layers(
    temporal_unit: &[u8],
    mut keep: impl FnMut(u8, u8) -> bool,
) -> Result<Vec<u8>, DecodeError> {
    let mut out = Vec::with_capacity(temporal_unit.len());
    for unit in obu::split(temporal_unit)? {
        if !unit.has_extension || keep(unit.layer.temporal, unit.layer.spatial) {
            out.extend_from_slice(unit.raw);
        }
    }
    Ok(out)
}
