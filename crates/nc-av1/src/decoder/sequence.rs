//! `sequence_header_obu()` (AV1 §5.5): every field of a sequence header of
//! the Main, High and Professional profiles (8-, 10- and 12-bit; 4:2:0,
//! 4:2:2, 4:4:4 and monochrome), with operating point 0 selected (§7.18
//! leaves the choice to the application; libaom and dav1d default to 0).
use nc_common::colour::{ColourDescription, matrix, primaries, read_code_points, transfer};
use nc_common::decode::{BitReader, DecodeError};
use nc_common::{BitDepth, ChromaFormat, ColourInfo};

/// `seq_profile` values (AV1 §6.4.1, Annex A.2): Main (8/10-bit 4:2:0 and
/// monochrome), High (adds 4:4:4), Professional (adds 4:2:2 and 12 bits).
const MAIN_PROFILE: u32 = 0;
const HIGH_PROFILE: u32 = 1;
const PROFESSIONAL_PROFILE: u32 = 2;
/// The 12-bit depth `twelve_bit` selects (Professional profile).
const TWELVE_BITS: u32 = 12;
/// `seq_level_idx` above which `seq_tier` is coded (AV1 §5.5.1).
const LEVEL_WITH_TIER: u32 = 7;
/// `SELECT_SCREEN_CONTENT_TOOLS` / `SELECT_INTEGER_MV` (AV1 §6.4.1): the
/// frame header chooses.
pub(crate) const SELECT_PER_FRAME: u8 = 2;
/// Largest picture accepted: the level 6.3 limits (AV1 Annex A.3,
/// `MaxHSize`, `MaxVSize`, `MaxPicSize`) bound memory and decoding time for
/// untrusted input. The side limits alone would admit a 16384x16384 picture
/// (about 400 MB per frame buffer). They bound each frame's size, not the
/// sequence's `max_frame_width/height`, which may be larger (level 31
/// streams; SVT-AV1 signals 65536x65536 with switch frames).
const MAX_WIDTH: usize = 16384;
const MAX_HEIGHT: usize = 8704;
pub(crate) const MAX_PICTURE_SIZE: usize = 35_651_584;

/// Refuse a frame of `width` x `height` (upscaled) luma samples beyond the
/// level 6.3 limits.
///
/// # Errors
/// `Unsupported` for a larger frame.
pub(crate) fn check_frame_size((width, height): (usize, usize)) -> Result<(), DecodeError> {
    if width > MAX_WIDTH || height > MAX_HEIGHT || width * height > MAX_PICTURE_SIZE {
        return Err(DecodeError::Unsupported("AV1 frame size limit"));
    }
    Ok(())
}

/// `OperatingPointIdc` bit of spatial layer 0 (AV1 §6.4.1).
const SPATIAL_LAYER_SHIFT: u32 = 8;
/// The four spatial-layer bits of `operating_point_idc` (after the shift).
const SPATIAL_LAYER_BITS: u32 = 0xF;
/// The eight temporal-layer bits of `operating_point_idc`.
const TEMPORAL_LAYER_BITS: u32 = 0xFF;

/// The decoder-relevant fields of a sequence header (names follow §5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // the specification's flags
pub(crate) struct Sequence {
    pub still_picture: bool,
    pub reduced_still_picture_header: bool,
    /// `decoder_model_info_present_flag` and the lengths it codes, which
    /// frame headers need to skip their buffer-removal times.
    pub decoder_model: Option<DecoderModel>,
    /// `equal_picture_interval`: frame headers carry no presentation time.
    pub equal_picture_interval: bool,
    /// `OperatingPointIdc` of the chosen operating point 0.
    pub operating_point_idc: u32,
    /// `decoder_model_present_for_this_op[]` for every operating point:
    /// frame headers code a removal time for each one present.
    pub operating_points: [OperatingPoint; MAX_OPERATING_POINTS],
    pub operating_point_count: usize,
    pub frame_width_bits: u32,
    pub frame_height_bits: u32,
    pub max_frame_width: usize,
    pub max_frame_height: usize,
    /// `frame_id_numbers_present_flag` with the two id lengths.
    pub frame_ids: Option<FrameIdLengths>,
    pub use_128x128_superblock: bool,
    pub enable_filter_intra: bool,
    pub enable_intra_edge_filter: bool,
    pub enable_interintra_compound: bool,
    pub enable_masked_compound: bool,
    pub enable_warped_motion: bool,
    pub enable_dual_filter: bool,
    pub enable_order_hint: bool,
    pub enable_jnt_comp: bool,
    pub enable_ref_frame_mvs: bool,
    /// `seq_force_screen_content_tools` (0, 1 or [`SELECT_PER_FRAME`]).
    pub force_screen_content_tools: u8,
    /// `seq_force_integer_mv` (0, 1 or [`SELECT_PER_FRAME`]).
    pub force_integer_mv: u8,
    /// `OrderHintBits` (0 without order hints).
    pub order_hint_bits: u32,
    pub enable_superres: bool,
    pub enable_cdef: bool,
    pub enable_restoration: bool,
    pub colour: ColourInfo,
    /// `BitDepth` (§5.5.2): 8, 10 or (Professional) 12, the same for luma
    /// and chroma.
    pub bit_depth: BitDepth,
    /// `subsampling_x`, `subsampling_y` as a format (4:2:0 for monochrome,
    /// whose chroma is output mid-grey).
    pub chroma_format: ChromaFormat,
    /// `mono_chrome`: one plane coded.
    pub mono_chrome: bool,
    pub separate_uv_delta_q: bool,
    pub film_grain_params_present: bool,
}

/// Most operating points a sequence header may code (5-bit count).
pub(crate) const MAX_OPERATING_POINTS: usize = 32;

/// `decoder_model_info()` lengths (AV1 §5.5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DecoderModel {
    pub buffer_delay_length: u32,
    pub buffer_removal_time_bits: u32,
    pub frame_presentation_time_bits: u32,
}

/// Per operating point: what frame headers code for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct OperatingPoint {
    pub idc: u32,
    pub decoder_model_present: bool,
}

/// `delta_frame_id_length_minus_2 + 2` and the full id length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameIdLengths {
    pub delta: u32,
    pub id: u32,
}

/// Highest `(spatial_id, temporal_id)` an `operating_point_idc` (§6.4.1)
/// includes; `(0, 0)` for `idc == 0` (every layer, no extension headers).
pub(crate) fn idc_highest_layers(idc: u32) -> (u8, u8) {
    let highest = |bits: u32| (u32::BITS - bits.leading_zeros()).saturating_sub(1) as u8;
    (
        highest((idc >> SPATIAL_LAYER_SHIFT) & SPATIAL_LAYER_BITS),
        highest(idc & TEMPORAL_LAYER_BITS),
    )
}

impl Sequence {
    /// Whether this operating point decodes the layer (§7.18: OBUs of other
    /// layers are dropped).
    pub(crate) fn in_operating_point(&self, temporal_id: u8, spatial_id: u8) -> bool {
        let idc = self.operating_point_idc;
        idc == 0
            || (idc >> temporal_id) & 1 != 0
                && (idc >> (SPATIAL_LAYER_SHIFT + u32::from(spatial_id))) & 1 != 0
    }
}

/// Parse a sequence header OBU payload.
///
/// # Errors
/// Truncated or malformed data, or a reserved `seq_profile`.
pub(crate) fn parse(payload: &[u8]) -> Result<Sequence, DecodeError> {
    let mut r = BitReader::new(payload);
    let profile = r.read_bits(3)?;
    if profile > PROFESSIONAL_PROFILE {
        return Err(DecodeError::Malformed("AV1 reserved seq_profile"));
    }
    let still_picture = r.read_bit()?;
    let reduced_still_picture_header = r.read_bit()?;
    let layers = if reduced_still_picture_header {
        if !still_picture {
            return Err(DecodeError::Malformed(
                "AV1 reduced header on a moving picture",
            ));
        }
        r.read_bits(5)?; // seq_level_idx[0]
        Layers::default()
    } else {
        Layers::parse(&mut r)?
    };
    let frame_width_bits = r.read_bits(4)? + 1;
    let frame_height_bits = r.read_bits(4)? + 1;
    let max_frame_width = r.read_bits(frame_width_bits)? as usize + 1;
    let max_frame_height = r.read_bits(frame_height_bits)? as usize + 1;
    let frame_ids = if !reduced_still_picture_header && r.read_bit()? {
        let delta = r.read_bits(4)? + 2;
        let id = r.read_bits(3)? + 1 + delta;
        Some(FrameIdLengths { delta, id })
    } else {
        None
    };
    let use_128x128_superblock = r.read_bit()?;
    let enable_filter_intra = r.read_bit()?;
    let enable_intra_edge_filter = r.read_bit()?;
    let mut tools = InterTools::default();
    if !reduced_still_picture_header {
        tools = InterTools::parse(&mut r)?;
    }
    let enable_superres = r.read_bit()?;
    let enable_cdef = r.read_bit()?;
    let enable_restoration = r.read_bit()?;
    let colour = color_config(&mut r, profile)?;
    let film_grain_params_present = r.read_bit()?;
    Ok(Sequence {
        still_picture,
        reduced_still_picture_header,
        decoder_model: layers.decoder_model,
        equal_picture_interval: layers.equal_picture_interval,
        operating_point_idc: layers.operating_points[0].idc,
        operating_points: layers.operating_points,
        operating_point_count: layers.operating_point_count,
        frame_width_bits,
        frame_height_bits,
        max_frame_width,
        max_frame_height,
        frame_ids,
        use_128x128_superblock,
        enable_filter_intra,
        enable_intra_edge_filter,
        enable_interintra_compound: tools.interintra_compound,
        enable_masked_compound: tools.masked_compound,
        enable_warped_motion: tools.warped_motion,
        enable_dual_filter: tools.dual_filter,
        enable_order_hint: tools.order_hint_bits > 0,
        enable_jnt_comp: tools.jnt_comp,
        enable_ref_frame_mvs: tools.ref_frame_mvs,
        force_screen_content_tools: tools.force_screen_content_tools,
        force_integer_mv: tools.force_integer_mv,
        order_hint_bits: tools.order_hint_bits,
        enable_superres,
        enable_cdef,
        enable_restoration,
        colour: colour.info,
        bit_depth: colour.bit_depth,
        chroma_format: colour.chroma_format,
        mono_chrome: colour.mono_chrome,
        separate_uv_delta_q: colour.separate_uv_delta_q,
        film_grain_params_present,
    })
}

/// Timing, decoder model and operating points of a full sequence header
/// (§5.5.1); a reduced still-picture header implies the defaults.
struct Layers {
    decoder_model: Option<DecoderModel>,
    equal_picture_interval: bool,
    operating_points: [OperatingPoint; MAX_OPERATING_POINTS],
    operating_point_count: usize,
}
impl Default for Layers {
    /// One operating point decoding everything, no timing information.
    fn default() -> Self {
        Self {
            decoder_model: None,
            equal_picture_interval: false,
            operating_points: [OperatingPoint::default(); MAX_OPERATING_POINTS],
            operating_point_count: 1,
        }
    }
}
impl Layers {
    fn parse(r: &mut BitReader<'_>) -> Result<Self, DecodeError> {
        let mut layers = Self::default();
        if r.read_bit()? {
            layers.equal_picture_interval = timing_info(r)?;
            if r.read_bit()? {
                layers.decoder_model = Some(decoder_model_info(r)?);
            }
        }
        let initial_display_delay_present = r.read_bit()?;
        layers.operating_point_count = r.read_bits(5)? as usize + 1;
        for point in &mut layers.operating_points[..layers.operating_point_count] {
            point.idc = r.read_bits(12)?;
            if r.read_bits(5)? > LEVEL_WITH_TIER {
                r.read_bit()?; // seq_tier
            }
            if let Some(model) = layers.decoder_model {
                point.decoder_model_present = r.read_bit()?;
                if point.decoder_model_present {
                    // decoder/encoder_buffer_delay, low_delay_mode_flag.
                    r.skip_bits(2 * model.buffer_delay_length as usize + 1)?;
                }
            }
            if initial_display_delay_present && r.read_bit()? {
                r.read_bits(4)?; // initial_display_delay_minus_1
            }
        }
        Ok(layers)
    }
}

/// The inter-coding tool flags of a full sequence header (§5.5.1).
#[allow(clippy::struct_excessive_bools)] // the specification's flags
struct InterTools {
    interintra_compound: bool,
    masked_compound: bool,
    warped_motion: bool,
    dual_filter: bool,
    jnt_comp: bool,
    ref_frame_mvs: bool,
    force_screen_content_tools: u8,
    force_integer_mv: u8,
    order_hint_bits: u32,
}
impl Default for InterTools {
    /// The values a reduced still-picture header implies.
    fn default() -> Self {
        Self {
            interintra_compound: false,
            masked_compound: false,
            warped_motion: false,
            dual_filter: false,
            jnt_comp: false,
            ref_frame_mvs: false,
            force_screen_content_tools: SELECT_PER_FRAME,
            force_integer_mv: SELECT_PER_FRAME,
            order_hint_bits: 0,
        }
    }
}
impl InterTools {
    fn parse(r: &mut BitReader<'_>) -> Result<Self, DecodeError> {
        let interintra_compound = r.read_bit()?;
        let masked_compound = r.read_bit()?;
        let warped_motion = r.read_bit()?;
        let dual_filter = r.read_bit()?;
        let order_hint = r.read_bit()?;
        let (jnt_comp, ref_frame_mvs) = if order_hint {
            (r.read_bit()?, r.read_bit()?)
        } else {
            (false, false)
        };
        let force_screen_content_tools = if r.read_bit()? {
            SELECT_PER_FRAME
        } else {
            u8::from(r.read_bit()?)
        };
        let force_integer_mv = if force_screen_content_tools > 0 {
            if r.read_bit()? {
                SELECT_PER_FRAME
            } else {
                u8::from(r.read_bit()?)
            }
        } else {
            SELECT_PER_FRAME
        };
        let order_hint_bits = if order_hint { r.read_bits(3)? + 1 } else { 0 };
        Ok(Self {
            interintra_compound,
            masked_compound,
            warped_motion,
            dual_filter,
            jnt_comp,
            ref_frame_mvs,
            force_screen_content_tools,
            force_integer_mv,
            order_hint_bits,
        })
    }
}

/// `timing_info()` (§5.5.3): returns `equal_picture_interval`.
fn timing_info(r: &mut BitReader<'_>) -> Result<bool, DecodeError> {
    r.skip_bits(64)?; // num_units_in_display_tick, time_scale
    let equal_picture_interval = r.read_bit()?;
    if equal_picture_interval {
        r.read_uvlc()?; // num_ticks_per_picture_minus_1
    }
    Ok(equal_picture_interval)
}

/// `decoder_model_info()` (§5.5.4).
fn decoder_model_info(r: &mut BitReader<'_>) -> Result<DecoderModel, DecodeError> {
    let buffer_delay_length = r.read_bits(5)? + 1;
    r.skip_bits(32)?; // num_units_in_decoding_tick
    let buffer_removal_time_bits = r.read_bits(5)? + 1;
    let frame_presentation_time_bits = r.read_bits(5)? + 1;
    Ok(DecoderModel {
        buffer_delay_length,
        buffer_removal_time_bits,
        frame_presentation_time_bits,
    })
}

/// What `color_config()` (§5.5.2) yields.
struct ColourConfig {
    info: ColourInfo,
    bit_depth: BitDepth,
    chroma_format: ChromaFormat,
    mono_chrome: bool,
    separate_uv_delta_q: bool,
}

/// `color_config()` (§5.5.2) of a stream of `profile`.
fn color_config(r: &mut BitReader<'_>, profile: u32) -> Result<ColourConfig, DecodeError> {
    let high_bitdepth = r.read_bit()?;
    let bits = match (high_bitdepth, profile == PROFESSIONAL_PROFILE) {
        (true, true) if r.read_bit()? => TWELVE_BITS,
        (true, _) => BitDepth::TEN.bits(),
        (false, _) => BitDepth::EIGHT.bits(),
    };
    let bit_depth = BitDepth::new(bits).expect("8, 10 and 12 are depths");
    // The High profile codes no `mono_chrome`: it is 4:4:4.
    let mono_chrome = profile != HIGH_PROFILE && r.read_bit()?;
    let description = if r.read_bit()? {
        Some(read_code_points(r)?)
    } else {
        None
    };
    if mono_chrome {
        let full_range = r.read_bit()?;
        return Ok(ColourConfig {
            info: ColourInfo {
                description,
                full_range,
            },
            bit_depth,
            chroma_format: ChromaFormat::Yuv420,
            mono_chrome,
            separate_uv_delta_q: false,
        });
    }
    let (full_range, chroma_format) = if description.is_some_and(is_srgb) {
        // sRGB: full range 4:4:4, which the Main profile does not allow.
        if profile == MAIN_PROFILE {
            return Err(DecodeError::Malformed("AV1 sRGB in the Main profile"));
        }
        (true, ChromaFormat::Yuv444)
    } else {
        let full_range = r.read_bit()?;
        let format = match profile {
            MAIN_PROFILE => ChromaFormat::Yuv420,
            HIGH_PROFILE => ChromaFormat::Yuv444,
            _ if bits == TWELVE_BITS => {
                let x = r.read_bit()?;
                let y = x && r.read_bit()?;
                ChromaFormat::from_subsampling(usize::from(x), usize::from(y))
                    .expect("a 4:2:0, 4:2:2 or 4:4:4 subsampling")
            }
            _ => ChromaFormat::Yuv422,
        };
        if format == ChromaFormat::Yuv420 {
            r.read_bits(2)?; // chroma_sample_position: informative
        }
        (full_range, format)
    };
    // §6.4.2: the identity matrix (RGB) requires 4:4:4.
    if description.is_some_and(|d| d.matrix == matrix::IDENTITY)
        && chroma_format != ChromaFormat::Yuv444
    {
        return Err(DecodeError::Malformed("AV1 identity matrix without 4:4:4"));
    }
    let separate_uv_delta_q = r.read_bit()?;
    Ok(ColourConfig {
        info: ColourInfo {
            description,
            full_range,
        },
        bit_depth,
        chroma_format,
        mono_chrome,
        separate_uv_delta_q,
    })
}

/// BT.709 primaries, the sRGB transfer and the identity matrix: what
/// `color_config` treats as sRGB (§5.5.2).
fn is_srgb(d: ColourDescription) -> bool {
    d.primaries == primaries::BT709 && d.transfer == transfer::SRGB && d.matrix == matrix::IDENTITY
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::BitWriter;

    /// A sequence header prefix (§5.5.1) of one operating point at level
    /// 31 (no limit signalled) up to `max_frame_width/height_minus_1`.
    fn header_up_to_size(width: u32, height: u32) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.put_bits(MAIN_PROFILE, 3);
        w.put_bits(0, 2); // still_picture, reduced_still_picture_header
        w.put_bits(0, 2); // timing_info_present, initial_display_delay_present
        w.put_bits(0, 5); // operating_points_cnt_minus_1
        w.put_bits(0, 12); // operating_point_idc[0]
        w.put_bits(31, 5); // seq_level_idx[0]
        w.put_bit(false); // seq_tier[0]
        let bits = 16;
        w.put_bits(bits - 1, 4);
        w.put_bits(bits - 1, 4);
        w.put_bits(width - 1, bits);
        w.put_bits(height - 1, bits);
        w.put_bits(0, 32); // the rest of the header, never reached
        while !w.is_byte_aligned() {
            w.put_bit(false);
        }
        w.into_bytes()
    }

    #[test]
    fn rejects_frames_beyond_level_6_3_but_not_sequence_maxima() {
        for (width, height) in [(16384, 16384), (16384, 2304), (4096, 8705), (16385, 16)] {
            assert_eq!(
                check_frame_size((width as usize, height as usize)),
                Err(DecodeError::Unsupported("AV1 frame size limit")),
                "{width}x{height}"
            );
            assert_ne!(
                parse(&header_up_to_size(width, height)),
                Err(DecodeError::Unsupported("AV1 frame size limit"))
            );
        }
        assert_eq!(check_frame_size((8192, 4352)), Ok(()));
    }
}
