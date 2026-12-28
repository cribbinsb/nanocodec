//! H.266 §7.3.2.4 single-layer sequence parameter sets of the Main 10 and
//! Main 10 4:4:4 profiles (8 to 10 bits; 4:0:0, 4:2:0, 4:2:2 and 4:4:4).
//! Geometry, DPB and coding tools are parsed before any picture allocation.
use super::{
    DecodeError, Reader, Result,
    ptl::Profile,
    subpictures::Subpictures,
    tools::{Tools, Transforms},
    vui,
};
use nc_common::{BitDepth, ChromaFormat, DisplaySignal};

/// The deepest samples of the decoded profiles (H.266 A.3.5: Main 16 4:4:4,
/// `sps_bitdepth_minus8` in 0..=8).
const MAX_BIT_DEPTH: u32 = 16;
/// The deepest samples without the range extension (H.266 §7.4.3.22:
/// `sps_range_extension_flag` is 0 up to 10 bits).
const MAX_BASE_BIT_DEPTH: u32 = 10;
/// `log2TransformRange` without extended precision (H.266 §7.4.3.22).
const BASE_LOG2_RANGE: u32 = 15;
/// Extended precision's `log2TransformRange` margin over the depth, and cap.
const EXTENDED_RANGE_MARGIN: u32 = 6;
const MAX_LOG2_RANGE: u32 = 20;
/// `QpBdOffset = 6 · sps_bitdepth_minus8` (H.266 §7.4.3.4).
const QP_BD_OFFSET_STEP: i32 = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Partition {
    pub min_qt_log2: u8,
    pub mtt_depth: u8,
    pub max_bt_log2: u8,
    pub max_tt_log2: u8,
}
impl Partition {
    pub(super) fn parse(r: &mut Reader<'_>, min_cb: u32, ctu: u32, chroma: bool) -> Result<Self> {
        let qt = min_cb + r.ue(ctu.min(6) - min_cb, "VVC minimum quadtree size")?;
        let mtt_depth = r.ue(2 * (ctu - min_cb), "VVC MTT depth")? as u8;
        let max_bt_log2 = qt
            + if mtt_depth > 0 {
                r.ue(
                    if chroma { ctu.min(6) } else { ctu } - qt,
                    "VVC maximum binary tree size",
                )?
            } else {
                0
            };
        let max_tt_log2 = qt
            + if mtt_depth > 0 {
                r.ue(ctu.min(6) - qt, "VVC maximum ternary tree size")?
            } else {
                0
            };
        Ok(Self {
            min_qt_log2: qt as u8,
            mtt_depth,
            max_bt_log2: max_bt_log2 as u8,
            max_tt_log2: max_tt_log2 as u8,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // Independent flags mandated by SPS syntax.
pub(crate) struct Sequence {
    pub id: u8,
    pub profile: Profile,
    /// Whether the pictures have chroma planes (`sps_chroma_format_idc` 1
    /// to 3).
    pub chroma: bool,
    /// The chroma format of the pictures (`sps_chroma_format_idc`, Table 2);
    /// a monochrome sequence's pictures are 4:2:0 pictures whose chroma is
    /// never coded or output.
    pub format: ChromaFormat,
    pub ctu_log2: u8,
    pub dimensions: [u32; 2],
    pub crop: [u32; 4],
    pub subpictures: Subpictures,
    /// `BitDepth` of luma and chroma (one `sps_bitdepth_minus8`).
    pub depth: BitDepth,
    pub gdr: bool,
    pub resampling: bool,
    pub resolution_change: bool,
    pub entropy_sync: bool,
    pub entry_offsets: bool,
    pub poc_bits: u8,
    pub poc_msb_bits: Option<u8>,
    pub extra_ph: Vec<bool>,
    pub extra_sh: Vec<bool>,
    pub dpb: Vec<[u32; 3]>,
    pub min_cb_log2: u8,
    pub partition_override: bool,
    pub partitions: [Partition; 3],
    pub dual_tree: bool,
    pub max_transform_log2: u8,
    pub transforms: Transforms,
    pub tools: Tools,
    pub field_pictures: bool,
    pub signal: DisplaySignal,
    /// The range extension's tools (all off without it).
    pub range: RangeExtension,
}

/// `sps_range_extension()` (H.266 §7.3.2.22, §7.4.3.22).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)] // Independent flags mandated by SPS syntax.
pub(crate) struct RangeExtension {
    /// `sps_extended_precision_flag`: coefficients and transforms span
    /// `Max(15, BitDepth + 6)` bits.
    pub extended_precision: bool,
    /// `sps_ts_residual_coding_rice_present_in_sh_flag`.
    pub ts_rice_in_slice: bool,
    /// `sps_rrc_rice_extension_flag`: the extended Rice parameter
    /// derivation of regular residual coding.
    pub rice_extension: bool,
    /// `sps_persistent_rice_adaptation_enabled_flag`: `StatCoeff` across
    /// transform blocks.
    pub persistent_rice: bool,
    /// `sps_reverse_last_sig_coeff_enabled_flag`.
    pub reverse_last: bool,
}

impl RangeExtension {
    /// `sps_extension_present_flag` onward (§7.3.2.4): the range extension
    /// when flagged; the other extensions' data is skipped by `finish`.
    fn parse(r: &mut Reader<'_>, transform_skip: bool, depth: BitDepth) -> Result<(Self, bool)> {
        if !r.flag()? {
            return Ok((Self::default(), false));
        }
        let range = r.flag()?;
        let others = r.bits(7)? != 0;
        if !range {
            return Ok((Self::default(), others));
        }
        if depth.bits() <= MAX_BASE_BIT_DEPTH {
            return Err(DecodeError::Malformed("VVC range extension at 10 bits"));
        }
        let extended_precision = r.flag()?;
        let ts_rice_in_slice = transform_skip && r.flag()?;
        Ok((
            Self {
                extended_precision,
                ts_rice_in_slice,
                rice_extension: r.flag()?,
                persistent_rice: r.flag()?,
                reverse_last: r.flag()?,
            },
            others,
        ))
    }
}
/// The error of an SPS without `profile_tier_level`: a layer whose PTL is
/// in the VPS is not the base layer (§7.4.3.4); without a VPS it is invalid.
fn missing_ptl(refers_to_vps: bool) -> DecodeError {
    if refers_to_vps {
        DecodeError::Unsupported("VVC SPS of a non-base layer (PTL in the VPS)")
    } else {
        DecodeError::Malformed("VVC SPS without PTL or VPS")
    }
}

impl Sequence {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let id = r.bits(4)? as u8;
        // A VPS id above 0 (§7.4.3.4) is a layer of a multi-layer stream;
        // its base layer still carries its own PTL and DPB parameters (the
        // flag below), so it decodes as a single-layer stream.
        let refers_to_vps = r.bits(4)? != 0;
        let max_layer = r.bits(3)? as usize;
        if max_layer > 6 {
            return Err(DecodeError::Malformed("VVC temporal sublayers"));
        }
        let (chroma, format) = chroma_format(r.bits(2)?);
        let ctu_log2 = r.bits(2)? + 5;
        if ctu_log2 > 7 {
            return Err(DecodeError::Malformed("VVC CTU size"));
        }
        if !r.flag()? {
            return Err(missing_ptl(refers_to_vps));
        }
        let profile = Profile::parse(&mut r, max_layer)?;
        let gdr = r.flag()?;
        let resampling = r.flag()?;
        let resolution_change = resampling && r.flag()?;
        let (dimensions, crop, subpictures, depth) =
            geometry(&mut r, crop_units(chroma, format), ctu_log2 as u8)?;
        let entropy_sync = r.flag()?;
        let entry_offsets = r.flag()?;
        let (poc_bits, poc_msb_bits) = poc_widths(&mut r)?;
        let extra_ph = extra_bits(&mut r)?;
        let extra_sh = extra_bits(&mut r)?;
        let dpb = dpb(&mut r, max_layer)?;
        let min_cb = r.ue(4.min(ctu_log2 - 2), "VVC minimum coding block")? + 2;
        if dimensions
            .iter()
            .any(|&size| !size.is_multiple_of(1 << min_cb.max(3)))
        {
            return Err(DecodeError::Malformed("VVC coding-block alignment"));
        }
        let partition_override = r.flag()?;
        let intra_y = Partition::parse(&mut r, min_cb, ctu_log2, false)?;
        let dual_tree = chroma && r.flag()?;
        let intra_c = if dual_tree {
            Partition::parse(&mut r, min_cb, ctu_log2, true)?
        } else {
            intra_y.clone()
        };
        let inter = Partition::parse(&mut r, min_cb, ctu_log2, false)?;
        let max_transform_log2 = 5 + u8::from(ctu_log2 > 5 && r.flag()?);
        let transforms = Transforms::parse(&mut r, chroma, qp_bd_offset(depth))?;
        let tools = Tools::parse(
            &mut r,
            (chroma.then_some(format), depth, max_transform_log2),
            ctu_log2,
            poc_bits,
            dimensions,
            &transforms,
            refers_to_vps,
        )?;
        if r.flag()? {
            vui::hrd(&mut r, max_layer)?;
        }
        let field_pictures = field_pictures(&mut r, &profile)?;
        let signal = if r.flag()? {
            vui::parse(&mut r)?
        } else {
            DisplaySignal::default()
        };
        let (range, extension) =
            RangeExtension::parse(&mut r, transforms.skip_log2.is_some(), depth)?;
        r.finish(extension)?;
        Ok(Self {
            id,
            profile,
            chroma,
            format,
            ctu_log2: ctu_log2 as u8,
            dimensions,
            crop,
            subpictures,
            depth,
            gdr,
            resampling,
            resolution_change,
            entropy_sync,
            entry_offsets,
            poc_bits: poc_bits as u8,
            poc_msb_bits,
            extra_ph,
            extra_sh,
            dpb,
            min_cb_log2: min_cb as u8,
            partition_override,
            partitions: [intra_y, inter, intra_c],
            dual_tree,
            max_transform_log2,
            transforms,
            tools,
            field_pictures,
            signal,
            range,
        })
    }

    /// `QpBdOffset` (H.266 §7.4.3.4): the QP range below zero at this depth.
    pub fn qp_bd_offset(&self) -> i32 {
        qp_bd_offset(self.depth)
    }

    /// `log2TransformRange` (§7.4.3.22): 15, or with extended precision
    /// `Max(15, Min(20, BitDepth + 6))`: coefficients span
    /// `−2^range ..= 2^range − 1`.
    pub fn log2_transform_range(&self) -> u32 {
        if self.range.extended_precision {
            (self.depth.bits() + EXTENDED_RANGE_MARGIN).clamp(BASE_LOG2_RANGE, MAX_LOG2_RANGE)
        } else {
            BASE_LOG2_RANGE
        }
    }

    /// Log2 of `SubWidthC` and `SubHeightC` (Table 2): the chroma planes'
    /// subsampling.
    #[inline]
    pub fn subsampling(&self) -> (usize, usize) {
        self.format.subsampling()
    }

    /// A luma-sample size or position `(x, y)` in the samples of channel
    /// `chroma` (luma when false): divided by `SubWidthC` and `SubHeightC`
    /// for chroma.
    #[inline]
    pub fn scaled(&self, chroma: bool, (x, y): (usize, usize)) -> (usize, usize) {
        if chroma {
            let (sx, sy) = self.subsampling();
            (x >> sx, y >> sy)
        } else {
            (x, y)
        }
    }

    /// `SubWidthC` and `SubHeightC` (Table 2; 1 for monochrome): the unit
    /// of conformance and scaling window offsets.
    #[inline]
    pub fn crop_units(&self) -> [u32; 2] {
        crop_units(self.chroma, self.format)
    }
}

/// Whether `sps_chroma_format_idc` codes chroma, and the pictures' format
/// (Table 2; a monochrome sequence's pictures are 4:2:0).
fn chroma_format(idc: u32) -> (bool, ChromaFormat) {
    match idc {
        0 => (false, ChromaFormat::Yuv420),
        1 => (true, ChromaFormat::Yuv420),
        2 => (true, ChromaFormat::Yuv422),
        _ => (true, ChromaFormat::Yuv444),
    }
}

/// `SubWidthC` and `SubHeightC` of a format (Table 2; 1 when monochrome).
fn crop_units(chroma: bool, format: ChromaFormat) -> [u32; 2] {
    let (x, y) = if chroma { format.subsampling() } else { (0, 0) };
    [1 << x, 1 << y]
}

/// `QpBdOffset` of samples of `depth` (H.266 §7.4.3.4).
pub(crate) fn qp_bd_offset(depth: BitDepth) -> i32 {
    QP_BD_OFFSET_STEP * depth.above_eight() as i32
}

/// `sps_field_seq_flag`, which a frame-only profile forbids.
fn field_pictures(r: &mut Reader<'_>, profile: &Profile) -> Result<bool> {
    let field = r.flag()?;
    if field && profile.frame_only {
        return Err(DecodeError::Malformed("VVC field/frame constraint"));
    }
    Ok(field)
}

/// `sps_bitdepth_minus8` (H.266 §7.3.2.4): 8 to 16 bits.
fn bit_depth(r: &mut Reader<'_>) -> Result<BitDepth> {
    let bits = r.ue(MAX_BIT_DEPTH - 8, "VVC bit depth")? + 8;
    Ok(BitDepth::new(bits).expect("8 to 16 bits"))
}

/// `sps_log2_max_pic_order_cnt_lsb_minus4 + 4` and, with
/// `sps_poc_msb_cycle_flag`, `sps_poc_msb_cycle_len_minus1 + 1`.
fn poc_widths(r: &mut Reader<'_>) -> Result<(u32, Option<u8>)> {
    let poc_bits = r.bits(4)? + 4;
    if poc_bits > 16 {
        return Err(DecodeError::Malformed("VVC POC width"));
    }
    let msb_bits = if r.flag()? {
        Some(r.ue(31 - poc_bits, "VVC POC MSB cycle width")? as u8 + 1)
    } else {
        None
    };
    Ok((poc_bits, msb_bits))
}

fn extra_bits(r: &mut Reader<'_>) -> Result<Vec<bool>> {
    let bytes = r.bits(2)?;
    if bytes > 2 {
        return Err(DecodeError::Malformed("VVC extra header bytes"));
    }
    r.flags(bytes as usize * 8)
}
fn dpb(r: &mut Reader<'_>, max_layer: usize) -> Result<Vec<[u32; 3]>> {
    let every_layer = max_layer > 0 && r.flag()?;
    let mut layers = vec![[0; 3]; max_layer + 1];
    for layer in &mut layers[if every_layer { 0 } else { max_layer }..=max_layer] {
        let buffering = r.ue(15, "VVC DPB size")?;
        let reorder = r.ue(buffering, "VVC DPB reorder count")?;
        let latency = r.ue(u32::MAX - 1, "VVC DPB latency")?;
        *layer = [buffering + 1, reorder, latency];
    }
    if !every_layer {
        let highest = layers[max_layer];
        layers.fill(highest);
    }
    Ok(layers)
}

/// The largest picture width or height of a level-6.2 stream:
/// `Sqrt(MaxLumaPs · 8)` with `MaxLumaPs` 35 651 584 (H.266 A.4.1, Table A.1).
const MAX_PICTURE_SIDE: u32 = 16_888;
/// The luma samples of a picture of two such sides: the size bound without a
/// caller's limit.
pub(crate) const MAX_PICTURE_SAMPLES: u64 = MAX_PICTURE_SIDE as u64 * MAX_PICTURE_SIDE as u64;

/// The picture size, conformance window, subpictures and bit depth.
fn geometry(
    r: &mut Reader<'_>,
    units: [u32; 2],
    ctu_log2: u8,
) -> Result<([u32; 2], [u32; 4], Subpictures, BitDepth)> {
    let dimensions = [
        r.ue(MAX_PICTURE_SIDE, "VVC maximum width")?,
        r.ue(MAX_PICTURE_SIDE, "VVC maximum height")?,
    ];
    if dimensions.contains(&0) {
        return Err(DecodeError::Malformed("VVC empty dimensions"));
    }
    let mut crop = [0; 4];
    if r.flag()? {
        for value in &mut crop {
            *value = r.ue(4096, "VVC conformance crop")?;
        }
        if units[0] * (crop[0] + crop[1]) >= dimensions[0]
            || units[1] * (crop[2] + crop[3]) >= dimensions[1]
        {
            return Err(DecodeError::Malformed(
                "VVC conformance crop exceeds picture",
            ));
        }
    }
    let grid = dimensions.map(|size| size.div_ceil(1 << ctu_log2));
    let subpictures = Subpictures::parse(r, grid, dimensions, ctu_log2)?;
    Ok((dimensions, crop, subpictures, bit_depth(r)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{chroma_qp::ChromaQpTable, headers};
    use nc_common::ColourInfo;

    #[test]
    fn encoder_sps_has_equivalent_semantics() {
        let sizes = [(32, 32), (34, 66), (640, 360)];
        for ((width, height), ctu_log2) in sizes
            .into_iter()
            .flat_map(|size| headers::CTU_LOG2_RANGE.map(move |ctu| (size, ctu)))
        {
            let map = ChromaQpTable::hevc(3);
            let geometry = headers::Geometry::new(width, height, ctu_log2);
            let bytes = headers::sps(
                &geometry,
                ColourInfo::default(),
                &map,
                headers::Tools::default(),
                None,
                0,
            );
            let s = Sequence::parse(&bytes).unwrap();
            assert_eq!(
                s.dimensions,
                [geometry.coded_width as u32, geometry.coded_height as u32]
            );
            assert_eq!(s.ctu_log2, ctu_log2);
            assert_eq!(s.max_transform_log2, crate::transform_tree::MAX_TB_LOG2);
            assert!(!s.dual_tree);
            assert_eq!(s.partitions[0].mtt_depth, 0);
            for qp in 0..64 {
                assert_eq!(s.transforms.qp_tables[0].map(qp) as u32, map.map(qp as u32));
            }
            for end in 0..bytes.len() {
                assert!(Sequence::parse(&bytes[..end]).is_err());
            }
        }
    }

    #[test]
    fn timed_encoder_sps_parses() {
        let geometry = headers::Geometry::new(640, 360, headers::MIN_CTU_LOG2);
        for fixed_rate in [false, true] {
            let timing = headers::Timing {
                num_units_in_tick: 1001,
                time_scale: 30000,
                fixed_rate,
            };
            for layers in [1, 3] {
                let bytes = headers::sps_layered(
                    &geometry,
                    ColourInfo::default(),
                    &ChromaQpTable::hevc(0),
                    headers::Tools::default(),
                    Some(timing),
                    0,
                    layers,
                );
                let s = Sequence::parse(&bytes).unwrap();
                assert_eq!(s.ctu_log2, headers::MIN_CTU_LOG2);
            }
        }
    }

    #[test]
    fn rejects_depth_beyond_sixteen_bits_before_parsing_coding_tools() {
        let mut w = nc_common::BitWriter::new();
        w.put_bits(0, 8); // SPS/VPS ids.
        w.put_bits(0, 3);
        w.put_bits(1, 2);
        w.put_bits(0, 2);
        w.put_bit(true);
        w.put_bits(1, 7);
        w.put_bit(false);
        w.put_bits(120, 8);
        w.put_bit(true);
        w.put_bit(false);
        w.put_bit(false);
        w.byte_align_zero();
        w.put_bits(0, 8);
        w.put_bit(false);
        w.put_bit(false);
        w.put_ue(32);
        w.put_ue(32);
        w.put_bit(false);
        w.put_bit(false);
        w.put_ue(9);
        w.trailing_bits();
        assert!(matches!(
            Sequence::parse(&w.into_bytes()),
            Err(DecodeError::Malformed("VVC bit depth"))
        ));
    }

    #[test]
    #[ignore = "requires downloaded official VVC 8-bit corpus"]
    fn official_headers_parse() {
        let root = std::env::var_os("NC_VVC_CONFORMANCE").map_or_else(
            || {
                std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
                    .join("nanocodec-data/conformance/vvc/streams")
            },
            std::path::PathBuf::from,
        );
        for name in [
            "8b400_A_2",
            "8b400_B_2",
            "8b420_A_2",
            "8b420_B_2",
            "CodingToolsSets_A_2",
            "CodingToolsSets_B_2",
            "LOSSLESS_A_3",
            "QUANT_C_2",
            "QUANT_D_4",
        ] {
            let bytes = std::fs::read(root.join(name).join(format!("{name}.bit"))).unwrap();
            let mut count = 0;
            let mut sequence = None;
            let mut picture = None;
            let mut pictures = 0;
            let mut picture_header = None;
            for unit in nc_common::decode::annex_b_units(&bytes).unwrap() {
                if matches!(unit[1] >> 3, 0..=3 | 7..=10 | 19) {
                    let kind = unit[1] >> 3;
                    let rbsp = nc_common::decode::unescape_rbsp(&unit[2..]).unwrap();
                    let mut r = Reader::new(&rbsp);
                    if kind == 19 {
                        picture_header = Some(
                            super::super::PictureHeader::parse(
                                &mut r,
                                sequence.as_ref().unwrap(),
                                picture.as_ref().unwrap(),
                            )
                            .unwrap_or_else(|error| panic!("{name} PH {pictures}: {error}")),
                        );
                        r.finish(false).unwrap();
                    } else {
                        let header = super::super::SliceHeader::parse(
                            &rbsp,
                            kind,
                            sequence.as_ref().unwrap(),
                            picture.as_ref().unwrap(),
                            picture_header.as_ref(),
                        )
                        .unwrap_or_else(|error| panic!("{name} SH {pictures}: {error}"));
                        assert!(header.payload_offset < rbsp.len());
                        pictures += 1;
                    }
                    continue;
                }
                if matches!(unit[1] >> 3, 17 | 18) {
                    let rbsp = nc_common::decode::unescape_rbsp(&unit[2..]).unwrap();
                    super::super::Adaptation::parse(&rbsp)
                        .unwrap_or_else(|error| panic!("{name} APS: {error}"));
                    continue;
                }
                if unit[1] >> 3 == 16 {
                    let rbsp = nc_common::decode::unescape_rbsp(&unit[2..]).unwrap();
                    picture = Some(
                        super::super::pps::PictureParameters::parse(
                            &rbsp,
                            sequence.as_ref().unwrap(),
                        )
                        .unwrap_or_else(|error| panic!("{name} PPS: {error}")),
                    );
                    continue;
                }
                if unit[1] >> 3 != 15 {
                    continue;
                }
                let rbsp = nc_common::decode::unescape_rbsp(&unit[2..]).unwrap();
                let s = Sequence::parse(&rbsp).unwrap_or_else(|error| panic!("{name}: {error}"));
                assert_eq!(s.chroma, !name.starts_with("8b400"));
                sequence = Some(s);
                count += 1;
            }
            assert!(count > 0, "{name}");
            let expected = match name {
                "CodingToolsSets_A_2" => 2,
                "CodingToolsSets_B_2" => 9,
                "LOSSLESS_A_3" => 100,
                "QUANT_C_2" | "QUANT_D_4" => 3,
                _ => 49,
            };
            assert_eq!(pictures, expected, "{name}");
        }
    }
}
