//! Strict parsing of nanocodec's progressive High-profile parameter sets.
use nc_common::ColourInfo;
use nc_common::colour::read_video_signal_type;

use super::bits::Bits;
use super::dpb::{Marking, Mmco, Modification};
use super::{DecodeError, Result};
use crate::cabac::{CABAC_INIT_IDC_COUNT, SliceKind};
use crate::deblock::{DEBLOCK_IDC_NO_SLICE_EDGES, DEBLOCK_OFFSET_DIV2_MAX, DeblockControl};
/// `max_num_ref_frames` the emitted structures use (flat/L1T2: 1, L1T3: 2,
/// one more with a long-term reference).
const MAX_REFERENCE_FRAMES: u32 = 3;
#[derive(Debug, Clone, Copy)]
pub(super) struct Sps {
    /// `seq_parameter_set_id`.
    pub id: u32,
    pub cols: usize,
    pub rows: usize,
    pub width: usize,
    pub height: usize,
    pub max_num_ref_frames: usize,
    pub frame_num_gaps: bool,
    /// Colour signalling from the VUI (default when absent).
    pub colour: ColourInfo,
}
/// The slice header fields reconstruction and reference handling need.
#[derive(Debug, Clone)]
pub(super) struct SliceHeader {
    pub kind: SliceKind,
    /// `pic_parameter_set_id`.
    pub pps_id: u32,
    pub qp: u8,
    pub frame_num: u32,
    /// `ref_pic_list_modification()` commands of a P slice (§7.3.3.1).
    pub modifications: Vec<Modification>,
    /// `dec_ref_pic_marking()` of a reference picture (§7.3.3.3).
    pub marking: Marking,
    /// `cabac_init_idc` (0 for I slices, where it is absent).
    pub cabac_init_idc: u8,
    /// Deblocking control (§7.3.3).
    pub deblock: DeblockControl,
}
/// Largest parameter set id the encoder emits (it alternates 0 and 1).
const MAX_PARAMETER_SET_ID: u32 = 1;
/// Most modification commands accepted per slice (one list entry is active).
const MAX_MODIFICATIONS: usize = 4;
/// Most memory management operations accepted per slice.
const MAX_MMCOS: usize = 8;
pub(super) fn sps(data: &[u8]) -> Result<Sps> {
    let mut b = Bits::new(data);
    if b.bits(8)? != 100 {
        return Err(DecodeError::Unsupported("H264 profile"));
    }
    b.bits(8)?;
    b.bits(8)?;
    let id = parameter_set_id(&mut b)?;
    b.expect(1)?;
    b.expect(0)?;
    b.expect(0)?;
    if b.bit()? || b.bit()? {
        return Err(DecodeError::Unsupported("H264 scaling/bypass"));
    }
    b.expect(0)?;
    b.expect(2)?;
    let max_num_ref_frames = b.ue()?;
    if !(1..=MAX_REFERENCE_FRAMES).contains(&max_num_ref_frames) {
        return Err(DecodeError::Unsupported("H264 reference frame count"));
    }
    let frame_num_gaps = b.bit()?;
    let cols = b
        .ue()?
        .checked_add(1)
        .ok_or(DecodeError::Malformed("SPS width"))? as usize;
    let rows = b
        .ue()?
        .checked_add(1)
        .ok_or(DecodeError::Malformed("SPS height"))? as usize;
    if cols > 512 || rows > 512 || cols * rows > 32768 {
        return Err(DecodeError::Unsupported("picture allocation limit"));
    }
    if !b.bit()? || !b.bit()? {
        return Err(DecodeError::Unsupported("interlaced H264"));
    }
    let (mut left, mut right, mut top, mut bottom) = (0, 0, 0, 0);
    if b.bit()? {
        left = b.ue()? as usize;
        right = b.ue()? as usize;
        top = b.ue()? as usize;
        bottom = b.ue()? as usize;
    }
    if left != 0 || top != 0 || right >= 8 || bottom >= 8 {
        return Err(DecodeError::Unsupported("H264 crop"));
    }
    // VUI is not needed for reconstruction; fully consume the emitted
    // subset (§E.1.1) and keep the colour signalling for the caller.
    let mut colour = ColourInfo::default();
    if b.bit()? {
        if b.bit()? || b.bit()? {
            return Err(DecodeError::Unsupported("H264 VUI aspect/overscan"));
        }
        if b.bit()? {
            colour = read_video_signal_type(b.reader())?;
        }
        if b.bit()? {
            return Err(DecodeError::Unsupported("H264 VUI chroma location"));
        }
        if b.bit()? {
            b.bits(32)?;
            b.bits(32)?;
            b.bit()?;
        }
        for _ in 0..3 {
            if b.bit()? {
                return Err(DecodeError::Unsupported("H264 HRD"));
            }
        }
        if b.bit()? {
            b.bit()?;
            for _ in 0..6 {
                b.ue()?;
            }
        }
    }
    b.trailing()?;
    Ok(Sps {
        id,
        cols,
        rows,
        width: cols * 16 - 2 * right,
        height: rows * 16 - 2 * bottom,
        max_num_ref_frames: max_num_ref_frames as usize,
        frame_num_gaps,
        colour,
    })
}
/// Parse a picture parameter set; returns its `chroma_qp_index_offset`
/// (§7.4.2.2). Both chroma components must share it.
/// The fields of a PPS the decoder needs.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pps {
    /// `pic_parameter_set_id`.
    pub id: u32,
    /// `seq_parameter_set_id` of the SPS it refers to.
    pub sps_id: u32,
    /// `chroma_qp_index_offset` (equal to the second offset).
    pub chroma_qp_offset: i8,
}
pub(super) fn pps(data: &[u8]) -> Result<Pps> {
    let mut b = Bits::new(data);
    let id = parameter_set_id(&mut b)?;
    let sps_id = parameter_set_id(&mut b)?;
    if !b.bit()? || b.bit()? {
        return Err(DecodeError::Unsupported("H264 PPS entropy/order"));
    }
    for _ in 0..3 {
        b.expect(0)?;
    }
    if b.bit()? || b.bits(2)? != 0 {
        return Err(DecodeError::Unsupported("weighted prediction"));
    }
    for _ in 0..2 {
        if b.se()? != 0 {
            return Err(DecodeError::Unsupported("H264 PPS quantizer offset"));
        }
    }
    let chroma_offset = b.se()?;
    if !(-12..=12).contains(&chroma_offset) {
        return Err(DecodeError::Malformed("chroma_qp_index_offset"));
    }
    if !b.bit()? || b.bit()? || b.bit()? || !b.bit()? || b.bit()? {
        return Err(DecodeError::Unsupported("H264 PPS tools"));
    }
    if b.se()? != chroma_offset {
        return Err(DecodeError::Unsupported("separate Cr chroma QP offset"));
    }
    b.trailing()?;
    Ok(Pps {
        id,
        sps_id,
        chroma_qp_offset: chroma_offset as i8,
    })
}
/// A parameter set id of the emitted subset: 0, or 1 after a resolution
/// change (`params.rs`).
fn parameter_set_id(b: &mut Bits<'_>) -> Result<u32> {
    let id = b.ue()?;
    if id > MAX_PARAMETER_SET_ID {
        return Err(DecodeError::Unsupported("H264 parameter set id"));
    }
    Ok(id)
}
/// Parse a slice header; `reference` is whether `nal_ref_idc` is non-zero
/// (§7.3.3: `dec_ref_pic_marking()` is present only then).
pub(super) fn slice(data: &[u8], idr: bool, reference: bool) -> Result<(SliceHeader, &[u8])> {
    let mut b = Bits::new(data);
    b.expect(0)?;
    let kind = match b.ue()? {
        7 if idr => SliceKind::I,
        5 if !idr => SliceKind::P,
        _ => return Err(DecodeError::Unsupported("H264 slice type")),
    };
    let pps_id = parameter_set_id(&mut b)?;
    let frame_num = b.bits(4)?;
    let mut modifications = Vec::new();
    let mut marking = Marking::SlidingWindow;
    let mut cabac_init_idc = 0;
    if idr {
        b.ue()?;
        if b.bit()? {
            return Err(DecodeError::Unsupported("no_output_of_prior_pics_flag"));
        }
        marking = Marking::Idr {
            long_term: b.bit()?,
        };
    } else {
        if b.bit()? {
            return Err(DecodeError::Unsupported("P reference count override"));
        }
        if b.bit()? {
            modifications = list_modifications(&mut b)?;
        }
        if reference && b.bit()? {
            marking = Marking::Adaptive(memory_management_operations(&mut b)?);
        }
        cabac_init_idc = b.ue()?;
        if cabac_init_idc >= u32::from(CABAC_INIT_IDC_COUNT) {
            return Err(DecodeError::Malformed("cabac_init_idc"));
        }
    }
    let qp = 26i64 + i64::from(b.se()?);
    if !(0..=51).contains(&qp) {
        return Err(DecodeError::Malformed("slice QP"));
    }
    let deblock = deblocking_control(&mut b)?;
    b.align_cabac()?;
    let header = SliceHeader {
        kind,
        pps_id,
        qp: qp as u8,
        frame_num,
        modifications,
        marking,
        cabac_init_idc: cabac_init_idc as u8,
        deblock,
    };
    Ok((header, &data[b.position() / 8..]))
}
/// `disable_deblocking_filter_idc` and, unless it switches the filter off,
/// the two filter offsets (§7.3.3, ranges §7.4.3).
fn deblocking_control(b: &mut Bits<'_>) -> Result<DeblockControl> {
    let disable_idc = b.ue()?;
    if disable_idc > u32::from(DEBLOCK_IDC_NO_SLICE_EDGES) {
        return Err(DecodeError::Malformed("disable_deblocking_filter_idc"));
    }
    let mut control = DeblockControl {
        disable_idc: disable_idc as u8,
        ..DeblockControl::DEFAULT
    };
    if control.offsets_coded() {
        let mut offset = || -> Result<i8> {
            let value = b.se()?;
            if value.unsigned_abs() > DEBLOCK_OFFSET_DIV2_MAX.unsigned_abs().into() {
                return Err(DecodeError::Malformed("deblocking filter offset"));
            }
            Ok(value as i8)
        };
        control.alpha_offset_div2 = offset()?;
        control.beta_offset_div2 = offset()?;
    }
    Ok(control)
}
/// The `ref_pic_list_modification()` loop of list 0 (§7.3.3.1), after its flag.
fn list_modifications(b: &mut Bits<'_>) -> Result<Vec<Modification>> {
    let mut commands = Vec::new();
    loop {
        let command = match b.ue()? {
            0 => Modification::Subtract(b.ue()?),
            1 => Modification::Add(b.ue()?),
            2 => Modification::LongTerm(b.ue()?),
            3 => return Ok(commands),
            _ => return Err(DecodeError::Malformed("modification_of_pic_nums_idc")),
        };
        if commands.len() == MAX_MODIFICATIONS {
            return Err(DecodeError::Unsupported("H264 list modification count"));
        }
        commands.push(command);
    }
}
/// The `memory_management_control_operation` loop of
/// `dec_ref_pic_marking()` (§7.3.3.3), after its flag.
fn memory_management_operations(b: &mut Bits<'_>) -> Result<Vec<Mmco>> {
    let mut operations = Vec::new();
    loop {
        let operation = match b.ue()? {
            0 => return Ok(operations),
            1 => Mmco::ReleaseShortTerm(b.ue()?),
            2 => Mmco::ReleaseLongTerm(b.ue()?),
            3 => Mmco::ShortTermToLongTerm {
                difference_of_pic_nums_minus1: b.ue()?,
                long_term_frame_idx: b.ue()?,
            },
            4 => Mmco::MaxLongTermFrameIdx(b.ue()?),
            5 => return Err(DecodeError::Unsupported("MMCO 5")),
            6 => Mmco::CurrentToLongTerm(b.ue()?),
            _ => {
                return Err(DecodeError::Malformed(
                    "memory_management_control_operation",
                ));
            }
        };
        if operations.len() == MAX_MMCOS {
            return Err(DecodeError::Unsupported("H264 MMCO count"));
        }
        operations.push(operation);
    }
}
