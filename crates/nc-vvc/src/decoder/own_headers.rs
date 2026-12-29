//! The own-stream fast path's headers: our streams' SPS and PPS (partitioning,
//! colour, ALF), slice headers and reference lists, read straight into the
//! decoder's sequence and picture state.

use super::{ALF_APS_IDS, SPS_BITS_BEFORE_CTU_SIZE, SPS_PREFIX_BITS};
use crate::chroma_qp::ChromaQpTable;
use crate::headers;
use nc_common::Picture;
use nc_common::decode::{BitReader, DecodeError, Result};

/// The coding-tree constraints of an SPS whose fields before them are
/// those of `geometry` (§7.3.2.4); only our configurations
/// (`Partitioning::of_modes`) are accepted.
fn parse_partitioning(bytes: &[u8], geometry: &headers::Geometry) -> Result<headers::Partitioning> {
    let mut r = BitReader::new(bytes);
    r.skip_bits(headers::sps_bits_before_partitioning(geometry))?;
    headers::read_partitioning(&mut r, geometry.ctu_log2)
}

/// Bits of our PPS before `pps_init_qp_minus26` that follow the coded size:
/// the cropping, scaling-window, output-flag, no-partition, ID-mapping and
/// CABAC-init flags.
const PPS_FLAGS_AFTER_SIZE: usize = 6;

/// The flags between the default active list sizes and the initial QP: RPL1
/// index, weighted prediction and biprediction, wraparound.
const PPS_FLAGS_AFTER_LISTS: usize = 4;

/// PPS and SPS ids and the mixed-NAL flag before the coded size.
const PPS_PREFIX_BITS: usize = 11;

/// Our PPS's chroma tool offsets after their presence flag: two zero ue/se
/// offsets of one bit each and three flags.
const PPS_CHROMA_TOOL_OFFSET_BITS: usize = 5;

/// The deblocking control, override and disabled flags before the deblocking
/// offsets.
const PPS_FLAGS_BEFORE_DEBLOCK_OFFSETS: usize = 3;

/// The settings of one of our own PPSs ([`headers::pps`]): the fields that
/// vary (block QP, slice chroma offsets and the deblocking offsets) are read, and the PPS
/// must be exactly the one our encoder writes with them.
pub(super) fn parse_own_pps(
    bytes: &[u8],
    geometry: &headers::Geometry,
) -> Result<headers::PpsTools> {
    const UNSUPPORTED: DecodeError = DecodeError::Unsupported("VVC PPS tools");
    let mut r = BitReader::new(bytes);
    r.skip_bits(PPS_PREFIX_BITS)?;
    r.read_ue()?; // pps_pic_width_in_luma_samples
    r.read_ue()?; // pps_pic_height_in_luma_samples
    r.skip_bits(PPS_FLAGS_AFTER_SIZE)?;
    r.read_ue()?; // default active L0 minus one
    r.read_ue()?; // default active L1 minus one
    r.skip_bits(PPS_FLAGS_AFTER_LISTS)?;
    r.read_se()?; // pps_init_qp_minus26
    let block_qp = r.read_bit()?;
    let slice_chroma_offsets = r.read_bit()?;
    if slice_chroma_offsets {
        r.skip_bits(PPS_CHROMA_TOOL_OFFSET_BITS)?;
    }
    r.skip_bits(PPS_FLAGS_BEFORE_DEBLOCK_OFFSETS)?;
    let mut offset = || -> Result<i8> { i8::try_from(r.read_se()?).map_err(|_| UNSUPPORTED) };
    let deblock = crate::filter::Offsets {
        beta_div2: offset()?,
        tc_div2: offset()?,
    };
    let tools = headers::PpsTools {
        block_qp,
        deblock,
        slice_chroma_offsets,
    };
    if bytes == headers::pps(geometry, tools) {
        Ok(tools)
    } else {
        Err(UNSUPPORTED)
    }
}

pub(super) fn parse_sps(bytes: &[u8]) -> Result<SequenceInfo> {
    let mut r = BitReader::new(bytes);
    // The level is informative here: the SPS is compared whole below.
    r.skip_bits(headers::SPS_BITS_BEFORE_LEVEL)?;
    let level_idc = r.read_bits(8)?;
    let mut r = BitReader::new(bytes);
    // The subset has a fixed 48-bit prefix (IDs, PTL without GCI/subprofiles),
    // which holds `sps_log2_ctu_size_minus5` after its first 13 bits.
    r.skip_bits(SPS_BITS_BEFORE_CTU_SIZE)?;
    let ctu_log2 = r.read_bits(2)? as u8 + headers::MIN_CTU_LOG2;
    if !headers::CTU_LOG2_RANGE.contains(&ctu_log2) {
        return Err(DecodeError::Unsupported("VVC CTU size"));
    }
    r.skip_bits(SPS_PREFIX_BITS - SPS_BITS_BEFORE_CTU_SIZE - 2)?;
    let gdr = r.read_bit()?; // sps_gdr_enabled_flag
    r.skip_bits(1)?; // resampling
    let cw = r.read_ue()? as usize;
    let ch = r.read_ue()? as usize;
    // CTUs crossing the right or bottom edge split implicitly (§7.3.11.4).
    if cw == 0
        || ch == 0
        || cw > headers::MAX_DIMENSION
        || ch > headers::MAX_DIMENSION
        || !cw.is_multiple_of(headers::CODED_SIZE_MULTIPLE)
        || !ch.is_multiple_of(headers::CODED_SIZE_MULTIPLE)
    {
        return Err(DecodeError::Unsupported("VVC coded dimensions"));
    }
    let (mut width, mut height) = (cw, ch);
    if r.read_bit()? {
        let left = r.read_ue()?;
        let right = r.read_ue()? as usize;
        let top = r.read_ue()?;
        let bottom = r.read_ue()? as usize;
        if left != 0 || top != 0 || right >= cw / 2 || bottom >= ch / 2 {
            return Err(DecodeError::Malformed("VVC conformance window"));
        }
        width -= 2 * right;
        height -= 2 * bottom;
    }
    let geometry = headers::Geometry {
        width,
        height,
        coded_width: cw,
        coded_height: ch,
        ctu_log2,
        partitioning: headers::Partitioning::QUADTREE,
    };
    let geometry = geometry.with_partitioning(parse_partitioning(bytes, &geometry)?);
    let mut r = BitReader::new(bytes);
    r.skip_bits(headers::sps_bits_before_mts(&geometry))?;
    let transforms = headers::Tools {
        mts: headers::read_mts(&mut r)?,
        large_transforms: headers::read_large_transforms(bytes, &geometry)?,
        ..headers::Tools::default()
    };
    let mut r = BitReader::new(bytes);
    r.skip_bits(headers::sps_head(&geometry, transforms, 0).bit_len())?;
    let chroma_qp = ChromaQpTable::parse(&mut r)?;
    let tools = headers::Tools {
        mts: transforms.mts,
        large_transforms: transforms.large_transforms,
        ..headers::read_sps_tools(&mut r)?
    };
    let timing = headers::read_sps_timing(&mut r)?;
    let colour = read_colour(&mut r)?;
    // The DPB size says whether the stream keeps the long-term slot's
    // picture and an anchor beside it, and the POC LSB length whether it is
    // held long; the other tool flags were read above.
    let kept = [(false, false), (true, false), (true, true)];
    let tools = kept
        .into_iter()
        .flat_map(|kept| [(kept, false), (kept, true)])
        .map(|((listed, keeps_anchor), held)| headers::Tools {
            keeps_anchor,
            gdr,
            ..tools.with_long_term_slot(listed, held)
        })
        .find(|&tools| {
            bytes == headers::sps(&geometry, colour, &chroma_qp, tools, timing, level_idc)
        })
        .ok_or(DecodeError::Unsupported("VVC SPS tools"))?;
    Ok(SequenceInfo {
        geometry,
        colour,
        chroma_qp,
        tools,
    })
}

/// The colour description of our SPS's VUI, `r` at `sps_vui_parameters_present_flag`.
fn read_colour(r: &mut BitReader<'_>) -> Result<nc_common::ColourInfo> {
    let mut colour = nc_common::ColourInfo::default();
    if r.read_bit()? {
        // The emitted colour-only VUI is exactly five bytes. Bound before reads.
        if r.read_ue()? != 4 {
            return Err(DecodeError::Unsupported("VVC VUI payload"));
        }
        r.align_zero()?;
        r.skip_bits(7)?; // fixed progressive/aspect/overscan/description flags
        colour.description = Some(nc_common::colour::read_code_points(r)?);
        colour.full_range = r.read_bit()?;
    }
    Ok(colour)
}

/// The slice header's ALF syntax (`None` without ALF in the SPS) and the
/// luma APS bank it names, if any.
fn slice_alf<'b>(
    r: &mut BitReader<'_>,
    tools: headers::Tools,
    alf_banks: &'b [Option<Box<crate::alf_aps::SignalledFilters>>; ALF_APS_IDS],
) -> Result<(
    Option<headers::SliceAlf>,
    Option<&'b crate::alf_aps::SignalledFilters>,
)> {
    let alf = if tools.alf {
        Some(if r.read_bit()? {
            let aps = match r.read_bits(headers::APS_ID_BITS)? {
                0 => None,
                1 => Some(r.read_bits(headers::APS_ID_BITS)? as u8),
                _ => return Err(DecodeError::Unsupported("VVC ALF APS count")),
            };
            r.skip_bits(2)?; // Cb and Cr flags, validated by the canonical header
            headers::SliceAlf::On { aps }
        } else {
            headers::SliceAlf::Off
        })
    } else {
        None
    };
    let bank = match alf {
        Some(headers::SliceAlf::On { aps: Some(id) }) => Some(
            alf_banks[usize::from(id)]
                .as_deref()
                .ok_or(DecodeError::Malformed("missing VVC ALF APS"))?,
        ),
        _ => None,
    };
    Ok((alf, bank))
}

/// What the decoder keeps from an accepted SPS.
pub(super) struct SequenceInfo {
    pub(super) geometry: headers::Geometry,
    pub(super) colour: nc_common::ColourInfo,
    pub(super) chroma_qp: ChromaQpTable,
    pub(super) tools: headers::Tools,
}

/// `poc` reduced to its `bits` LSBs (`ph_pic_order_cnt_lsb`, at most 16).
pub(super) fn poc_lsb(poc: u32, bits: u32) -> u16 {
    (poc & ((1 << bits) - 1)) as u16
}

/// What a slice of our own streams signals in its header.
pub(super) struct OwnSliceHeader<'b> {
    pub(super) poc: u16,
    pub(super) qp: u32,
    /// `sh_cb_qp_offset` and `sh_cr_qp_offset` (ours are equal; 0 without
    /// them in the PPS).
    pub(super) chroma_qp_offset: i8,
    /// `None` without ALF in the SPS.
    pub(super) alf: Option<headers::SliceAlf>,
    /// The luma ALF APS bank the slice names, if any.
    pub(super) bank: Option<&'b crate::alf_aps::SignalledFilters>,
    /// `ph_temporal_mvp_enabled_flag`; `None` without TMVP in the SPS.
    pub(super) temporal_mvp: Option<bool>,
    /// RPL0 of a P picture (`references.rs`).
    pub(super) references: crate::references::Syntax,
}

/// A picture of our own streams: its samples, POC and the POCs its RPL0
/// lists.
pub(super) struct OwnPicture {
    pub(super) picture: Picture,
    pub(super) poc: u16,
    pub(super) listed: Vec<u16>,
}

impl OwnPicture {
    pub(super) fn new(picture: Picture, poc: u16, listed: Vec<u16>) -> Self {
        Self {
            picture,
            poc,
            listed,
        }
    }
}

/// Parse the slice header (with its embedded picture header) of one of our
/// pictures, validated by regenerating it canonically; returns it and the
/// slice data after it.
pub(super) fn parse_slice_header<'a, 'b>(
    bytes: &'a [u8],
    (tools, pps): (headers::Tools, headers::PpsTools),
    inter_frame: bool,
    alf_banks: &'b [Option<Box<crate::alf_aps::SignalledFilters>>; ALF_APS_IDS],
) -> Result<(OwnSliceHeader<'b>, &'a [u8])> {
    let mut r = BitReader::new(bytes);
    r.skip_bits(1)?; // ph in slice header
    let gdr_or_irap = r.read_bit()?;
    r.skip_bits(1)?; // ph_non_ref_pic_flag
    let gdr = gdr_or_irap && r.read_bit()?;
    // Inter (and intra) slices allowed, PPS id 0.
    r.skip_bits(if inter_frame { 3 } else { 2 })?;
    let poc = r.read_bits(tools.poc_bits)? as u16;
    let kind = match (inter_frame, gdr) {
        (false, _) => headers::PictureKind::Idr,
        (true, false) => headers::PictureKind::Trailing,
        (true, true) => headers::PictureKind::Gdr {
            recovery_poc_cnt: r.read_ue()?,
        },
    };
    if pps.block_qp {
        // ph_cu_qp_delta_subdiv_intra_slice (and _inter_slice), ue(v) 0:
        // one bit each, validated by the canonical header below.
        r.skip_bits(1 + usize::from(inter_frame))?;
    }
    let temporal_mvp = (inter_frame && tools.temporal_mvp)
        .then(|| r.read_bit())
        .transpose()?;
    if inter_frame {
        r.skip_bits(4)?; // L1-zero flag, P slice type
    } else if poc != 0 {
        return Err(DecodeError::Malformed("VVC IDR POC"));
    } else {
        r.skip_bits(1)?; // no-output flag
    }
    if gdr && inter_frame {
        r.skip_bits(1)?; // sh_no_output_of_prior_pics_flag (GDR_NUT)
    }
    let (alf, bank) = slice_alf(&mut r, tools, alf_banks)?;
    let references = if inter_frame {
        read_reference_lists(&mut r, (poc, tools), temporal_mvp == Some(true))?
    } else {
        crate::references::Syntax {
            poc_bits: tools.poc_bits,
            long_term_refs: tools.long_term_refs,
            ..crate::references::Syntax::FLAT
        }
    };
    let qp = 26i64 + i64::from(r.read_se()?);
    if !(0..=i64::from(headers::MAX_QP)).contains(&qp) {
        return Err(DecodeError::Malformed("VVC QP"));
    }
    let qp = qp as u32;
    let chroma_offset = if pps.slice_chroma_offsets {
        let offset = i8::try_from(r.read_se()?)
            .ok()
            .filter(|offset| headers::CHROMA_QP_OFFSET_RANGE.contains(offset))
            .ok_or(DecodeError::Malformed("VVC slice chroma QP offset"))?;
        r.read_se()?; // sh_cr_qp_offset, validated by the canonical header
        Some(offset)
    } else {
        None
    };
    r.skip_bits(3)?; // SAO luma/chroma and sign hiding flags, validated by canonical header
    r.trailing_bits()?;
    let slice_qp = headers::SliceQp {
        block_qp: pps.block_qp,
        chroma_offset,
    };
    let prefix = headers::slice_layered(qp, kind, poc, alf, slice_qp, temporal_mvp, &references);
    if !bytes.starts_with(&prefix) {
        return Err(DecodeError::Unsupported("VVC slice header"));
    }
    Ok((
        OwnSliceHeader {
            poc,
            qp,
            chroma_qp_offset: chroma_offset.unwrap_or(0),
            alf,
            bank,
            temporal_mvp,
            references,
        },
        r.remaining_bytes()?,
    ))
}

/// A P slice's local RPL0 (up to `references::MAX_LISTED` entries, with
/// the SPS's `sps_long_term_ref_pics_flag` short- or long-term), the
/// long-term entries' POC LSBs, empty RPL1, active-reference override and
/// collocated reference (§7.3.7.1, §7.3.9, §7.3.10) of the picture at POC
/// LSBs `poc`, as `headers::slice_layered` writes them; the caller checks
/// the whole header against its canonical form.
fn read_reference_lists(
    r: &mut BitReader<'_>,
    (poc, tools): (u16, headers::Tools),
    temporal_mvp: bool,
) -> Result<crate::references::Syntax> {
    let mut syntax = crate::references::Syntax {
        poc_bits: tools.poc_bits,
        long_term_refs: tools.long_term_refs,
        ..crate::references::Syntax::FLAT
    };
    let count = r.read_ue()? as usize;
    if !(1..=syntax.distances.len()).contains(&count) {
        return Err(DecodeError::Unsupported("VVC RPL0 size"));
    }
    let mut previous = 0;
    for index in 0..count {
        // st_ref_pic_flag; a long-term entry's POC LSBs follow the list.
        if tools.long_term_refs && !r.read_bit()? {
            syntax.long_term[index] = true;
            continue;
        }
        // Cumulative delta, then strp_entry_sign_flag (earlier pictures).
        let distance = previous + r.read_ue_max(u32::from(u8::MAX), "abs_delta_poc_st")? + 1;
        r.skip_bits(1)?;
        syntax.distances[index] = distance;
        previous = distance;
    }
    let lsb_mask = (1u32 << tools.poc_bits) - 1;
    for index in (0..count).filter(|&index| syntax.long_term[index]) {
        let lsb = r.read_bits(tools.poc_bits)?; // poc_lsb_lt
        if r.read_bit()? {
            return Err(DecodeError::Unsupported("VVC long-term MSB cycle"));
        }
        // Our streams' long-term pictures lie within one LSB cycle.
        let distance = u32::from(poc).wrapping_sub(lsb) & lsb_mask;
        if distance == 0 {
            return Err(DecodeError::Malformed("VVC long-term reference to itself"));
        }
        syntax.distances[index] = distance;
    }
    syntax.count = count;
    r.read_ue()?; // RPL1, empty
    if count > 1 && r.read_bit()? {
        syntax.active = r.read_ue_max(1, "sh_num_ref_idx_active_minus1")? as usize + 1;
    }
    if temporal_mvp && syntax.active > 1 {
        r.read_ue()?; // sh_collocated_ref_idx
    }
    Ok(syntax)
}
