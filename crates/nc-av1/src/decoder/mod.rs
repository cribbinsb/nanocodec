//! AV1 decoder. Compressed syntax is parsed independently of the encoder;
//! only normative prediction, inverse transform and filtering kernels are
//! shared.
//!
//! Module map:
//! - `obu`: OBU framing and tile group headers (AV1 §5.3, §5.11.1);
//! - `sequence`, `frame_header`: complete sequence and frame header syntax
//!   (§5.5, §5.9) for 8-bit 4:2:0 Main streams;
//! - `subset`: the frame-level gate naming tools the block layer does not
//!   decode yet (the conformance gap list);
//! - `block_size`: the 22 block sizes and `Partition_Subsize`;
//! - `block_info`: the decoder's per-4x4 block state and its contexts;
//! - `availability`: which neighbours intra prediction may read;
//! - `cdf`: the decoder's CDF set;
//! - `transform`, `coefficients`: transform sizes, types and the
//!   coefficient syntax of every transform size;
//! - `tile`: partitions, block syntax and reconstruction;
//! - `deblock`, `cdef`: the loop filters from the decoder's block state;
//! - `restoration`: superres upscaling and loop restoration (§7.16–17);
//! - `film_grain`: film grain synthesis of shown frames (§7.18.3).
//!
//! Reference slots (§7.20) carry each frame's picture, CDFs and the header
//! state later headers inherit, so layered (hierarchical-P) streams and their
//! lower operating points decode.
use super::{Dsp, Picture, PlaneIndex, coeff_cdf_q_ctx};
use crate::decoder_range::SymbolReader;
use block_size::BlockSize;
use cdf::Cdfs;
use frame_header::{FrameHeader, NUM_REF_FRAMES, PRIMARY_REF_NONE, SlotHeader};
use nc_common::PictureRecycler;
use nc_common::decode::{BitReader, DecodeError};
use sequence::Sequence;
use std::rc::Rc;

mod availability;
mod block_info;
mod block_size;
mod cdef;
mod cdf;
mod coefficients;
mod deblock;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "film grain is wired in with the output path (AV1 decoder handoff, piece 4)"
    )
)]
mod film_grain;
mod frame_header;
mod obu;
mod restoration;
mod sequence;
mod subset;
#[cfg(test)]
mod tests;
mod tile;
mod transform;

/// Luma border of reconstructed (reference) pictures: motion vectors may
/// point this far outside the frame.
const RECON_BORDER: usize = 64;
/// Largest temporal unit accepted: memory for untrusted input.
const MAX_TEMPORAL_UNIT_BYTES: usize = 256 * 1024 * 1024;

/// A decoded frame as kept in reference slots.
#[derive(Debug)]
struct SavedFrame {
    picture: Picture,
    cdfs: Cdfs,
    header: SlotHeader,
}

/// Stateful AV1 decoder: one temporal unit (low-overhead OBU format, as in
/// IVF) in, the frame it shows out.
#[derive(Debug)]
pub struct Decoder {
    sequence: Option<Sequence>,
    slots: [Option<Rc<SavedFrame>>; NUM_REF_FRAMES],
    dsp: Dsp,
    /// Released pictures: replaced references and outputs the caller
    /// returns ([`Decoder::recycle`]) become later reconstructions and
    /// outputs. Decoding writes every sample of the coded area before
    /// reading it, so their stale samples never reach the output.
    pictures: PictureRecycler,
    /// The block layer's per-frame state, reused by every frame.
    maps: tile::FrameMaps,
}
impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

/// A frame header waiting for its tile groups (`OBU_FRAME_HEADER`).
struct PendingFrame {
    header: FrameHeader,
}

impl Decoder {
    /// Start without sequence information or reference pictures.
    #[must_use]
    pub fn new() -> Self {
        Self {
            sequence: None,
            slots: std::array::from_fn(|_| None),
            dsp: Dsp::new(),
            pictures: PictureRecycler::default(),
            maps: tile::FrameMaps::new(),
        }
    }
    /// Return a picture [`Decoder::decode`] produced once the caller is done
    /// with it, so a later frame reuses its buffer instead of allocating.
    pub fn recycle(&mut self, picture: Picture) {
        self.pictures.give(picture);
    }
    /// Colour signalling of the active sequence header (`None` before the
    /// first one).
    #[must_use]
    pub fn colour(&self) -> Option<nc_common::ColourInfo> {
        self.sequence.as_ref().map(|s| s.colour)
    }
    /// Decode one temporal unit and return the frame it shows (the last one
    /// for spatial layers). A failed unit leaves the reference slots as the
    /// frames before the failing one left them.
    ///
    /// # Errors
    /// Returns [`DecodeError`] for malformed, truncated or unsupported syntax,
    /// missing references, or dimensions beyond the supported allocation limit.
    pub fn decode(&mut self, temporal_unit: &[u8]) -> Result<Picture, DecodeError> {
        if temporal_unit.len() > MAX_TEMPORAL_UNIT_BYTES {
            return Err(DecodeError::Unsupported("AV1 temporal unit size limit"));
        }
        let mut shown = None;
        let mut pending: Option<PendingFrame> = None;
        for unit in obu::split(temporal_unit)? {
            if unit.has_extension
                && let Some(seq) = &self.sequence
                && !seq.in_operating_point(unit.layer.temporal, unit.layer.spatial)
            {
                continue;
            }
            match unit.kind {
                obu::OBU_SEQUENCE_HEADER => self.sequence_header(unit.payload)?,
                obu::OBU_FRAME_HEADER | obu::OBU_REDUNDANT_FRAME_HEADER | obu::OBU_FRAME => {
                    if pending.is_some() {
                        // A redundant copy of the header being decoded.
                        continue;
                    }
                    let seq = self
                        .sequence
                        .ok_or(DecodeError::Malformed("AV1 frame before sequence header"))?;
                    let mut r = BitReader::new(unit.payload);
                    let header =
                        frame_header::parse(&mut r, &seq, &self.slot_headers(), unit.layer)?;
                    if let Some(index) = header.show_existing {
                        shown = Some(self.show_existing(index, &header)?);
                    } else if unit.kind == obu::OBU_FRAME {
                        r.align_zero()?;
                        shown = self.decode_frame(&header, r.remaining_bytes()?)?.or(shown);
                    } else {
                        pending = Some(PendingFrame { header });
                    }
                }
                obu::OBU_TILE_GROUP => {
                    let frame = pending.take().ok_or(DecodeError::Malformed(
                        "AV1 tile group without frame header",
                    ))?;
                    shown = self.decode_frame(&frame.header, unit.payload)?.or(shown);
                }
                obu::OBU_TILE_LIST => return Err(DecodeError::Unsupported("AV1 tile list OBUs")),
                // Temporal delimiters, metadata, padding and reserved types
                // (ignored, §6.2.2) carry nothing to decode.
                _ => {}
            }
        }
        shown.ok_or(DecodeError::Malformed("AV1 temporal unit shows no frame"))
    }

    /// A sequence header: a changed one starts a new coded video sequence,
    /// whose references are no longer valid.
    fn sequence_header(&mut self, payload: &[u8]) -> Result<(), DecodeError> {
        let seq = sequence::parse(payload)?;
        subset::check_sequence(&seq)?;
        if self.sequence != Some(seq) {
            self.slots.fill(None);
            self.sequence = Some(seq);
        }
        Ok(())
    }

    fn slot_headers(&self) -> [Option<&SlotHeader>; NUM_REF_FRAMES] {
        std::array::from_fn(|i| self.slots[i].as_deref().map(|s| &s.header))
    }

    fn slot(&self, index: u8) -> Result<&Rc<SavedFrame>, DecodeError> {
        self.slots[usize::from(index)]
            .as_ref()
            .ok_or(DecodeError::Malformed("AV1 reference to an empty slot"))
    }

    /// `show_existing_frame` (§7.21): output a slot; a key frame shown this
    /// way also refreshes every slot.
    fn show_existing(
        &mut self,
        index: usize,
        header: &FrameHeader,
    ) -> Result<Picture, DecodeError> {
        if header.film_grain.apply_grain {
            return Err(DecodeError::Unsupported("AV1 film grain"));
        }
        let saved = Rc::clone(self.slot(index as u8)?);
        let mut output = self.pictures.take(
            saved.header.size.upscaled_width,
            saved.header.size.height,
            0,
        )?;
        copy_visible(&saved.picture, &mut output);
        if header.refresh_frame_flags != 0 {
            self.refresh(&saved, header.refresh_frame_flags);
        }
        Ok(output)
    }

    /// Decode one frame from its tile data; returns its picture if shown.
    fn decode_frame(
        &mut self,
        header: &FrameHeader,
        tiles: &[u8],
    ) -> Result<Option<Picture>, DecodeError> {
        let params = subset::frame_parameters(header)?;
        let seq = self
            .sequence
            .ok_or(DecodeError::Malformed("AV1 frame before sequence header"))?;
        let superblock = if seq.use_128x128_superblock {
            BlockSize::BLOCK_128X128
        } else {
            BlockSize::BLOCK_64X64
        };
        let reference = if header.frame_type.is_intra() {
            None
        } else {
            let saved = Rc::clone(self.slot(header.ref_frame_idx[0])?);
            // Motion vectors scale from the reference's upscaled size to
            // this frame's coded size (§7.11.3.3).
            let reference = &saved.header.size;
            if (reference.upscaled_width, reference.height)
                != (header.size.width, header.size.height)
            {
                return Err(DecodeError::Unsupported("AV1 scaled references"));
            }
            Some(saved)
        };
        let cdfs = Box::new(if header.primary_ref_frame == PRIMARY_REF_NONE {
            Cdfs::new(coeff_cdf_q_ctx(params.base_q_idx))
        } else {
            let primary = header.ref_frame_idx[usize::from(header.primary_ref_frame)];
            self.slot(primary)?.cdfs.clone()
        });
        let group = obu::tile_group(tiles, &header.tiles)?;
        if group.start != 0 || group.end + 1 != header.tiles.count() {
            return Err(DecodeError::Unsupported(
                "AV1 frames split into tile groups",
            ));
        }
        let tile_data = group.data;
        // Blocks cover whole 8x8 units beyond the frame size (§7.21).
        let (coded_width, coded_height) = super::coded_picture_size(params.width, params.height);
        let coded = subset::FrameParameters {
            width: coded_width,
            height: coded_height,
            ..params.clone()
        };
        let recon = self
            .pictures
            .take(coded_width, coded_height, RECON_BORDER)?;
        let mut state = tile::FrameDecoder::new(
            coded,
            cdfs,
            &self.dsp,
            reference.as_ref().map(|saved| &saved.picture),
            recon,
            &mut self.maps,
            tile::SequenceTools {
                superblock,
                filter_intra: seq.enable_filter_intra,
                intra_edge_filter: seq.enable_intra_edge_filter,
                cdef: seq.enable_cdef,
            },
        );
        let mut reader = SymbolReader::new(tile_data)?.adapting(!header.disable_cdf_update);
        state.tiles(&mut reader)?;
        // The post-decode filters (§7.14–7.17): deblocking, CDEF,
        // superres, loop restoration, which also reads deblocked rows.
        state.deblock((params.width, params.height));
        let boundaries = state
            .restoration
            .as_ref()
            .map(|_| restoration::StripeBoundaries::save(&state.recon, &header.size))
            .transpose()?;
        state.cdef();
        let tile::FrameDecoder {
            recon,
            cdfs,
            restoration: units,
            ..
        } = state;
        let mut recon = self.upscale(recon, &header.size)?;
        if let (Some(boundaries), Some(units)) = (&boundaries, &units) {
            restoration::apply(&mut recon, boundaries, units.units(), &header.size)?;
        }
        // References clamp to the frame size (§7.11.3.3).
        let (width, height) = (header.size.upscaled_width, header.size.height);
        if (recon.width(), recon.height()) != (width, height) {
            recon.replicate_beyond(width, height);
        }
        recon.extend_borders();
        let output = if header.show_frame {
            let mut output = self.pictures.take(width, height, 0)?;
            copy_visible(&recon, &mut output);
            Some(output)
        } else {
            None
        };
        let saved = Rc::new(SavedFrame {
            picture: recon,
            cdfs: cdfs.saved(),
            header: slot_header(header),
        });
        // Our hold on the reference ends here, so a slot the refresh
        // replaces can hand its picture back for reuse instead of freeing
        // it (with the hold, every frame allocated and zeroed a new one).
        drop(reference);
        self.refresh(&saved, header.refresh_frame_flags);
        if let Ok(unused) = Rc::try_unwrap(saved) {
            self.pictures.give(unused.picture);
        }
        Ok(output)
    }

    /// The frame `coded` (after CDEF) at its upscaled width (§7.16): itself
    /// without superres, else a new picture, `coded` going back for reuse.
    fn upscale(
        &mut self,
        coded: Picture,
        size: &frame_header::FrameSize,
    ) -> Result<Picture, DecodeError> {
        if size.width == size.upscaled_width {
            return Ok(coded);
        }
        let (width, height) = super::coded_picture_size(size.upscaled_width, size.height);
        let mut upscaled = self.pictures.take(width, height, RECON_BORDER)?;
        restoration::superres_upscale(&coded, size, &mut upscaled)?;
        self.pictures.give(coded);
        Ok(upscaled)
    }

    /// Keep `saved` in the slots `refresh` names (§7.20); pictures no slot
    /// holds any more are released for reuse.
    fn refresh(&mut self, saved: &Rc<SavedFrame>, refresh: u8) {
        for (slot, held) in self.slots.iter_mut().enumerate() {
            if refresh & (1 << slot) != 0
                && let Some(replaced) = held.replace(Rc::clone(saved))
                && let Ok(frame) = Rc::try_unwrap(replaced)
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
                picture.plane_mut(plane).view_mut().fill(value);
            }
            picture.extend_borders();
            *slot = Rc::new(SavedFrame {
                picture,
                cdfs: slot.cdfs.clone(),
                header: slot.header.clone(),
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
                    return subset::frame_parameters(&header).unwrap();
                }
                _ => {}
            }
        }
        panic!("temporal unit without a frame");
    }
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

/// Copy the top-left `output`-sized part of a decoded picture into `output`.
fn copy_visible(picture: &Picture, output: &mut Picture) {
    for plane in PlaneIndex::ALL {
        let source = picture.plane(plane).view();
        let mut dest = output.plane_mut(plane).view_mut();
        for y in 0..dest.height() {
            let w = dest.width();
            dest.row_mut(y).copy_from_slice(&source.row(y)[..w]);
        }
    }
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
